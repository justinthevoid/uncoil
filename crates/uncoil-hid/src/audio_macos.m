// Native macOS system audio peak meter backed by Core Audio Process Taps (macOS 14.2+).
//
// Computes only a single peak scalar (0.0..1.0) inside the real-time IOProc callback using a lock-free
// atomic max. Audio samples are never buffered, logged, stored, or sent anywhere.

#import <CoreAudio/AudioHardware.h>
#import <CoreAudio/AudioHardwareTapping.h>
#import <CoreAudio/CATapDescription.h>
#import <Foundation/Foundation.h>
#include <dispatch/dispatch.h>
#include <math.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef struct UncoilAudioTap {
    AudioObjectID tap_id;
    AudioObjectID agg_id;
    AudioDeviceIOProcID io_proc_id;
    AudioStreamBasicDescription format;
    _Atomic uint32_t peak_bits;
    _Atomic bool dead;
    void *listener_queue;
    void *listener_block;
    bool listener_installed;
} UncoilAudioTap;

static OSStatus tap_io_proc(
    AudioObjectID in_device,
    const AudioTimeStamp *in_now,
    const AudioBufferList *in_input_data,
    const AudioTimeStamp *in_input_time,
    AudioBufferList *out_output_data,
    const AudioTimeStamp *in_output_time,
    void *in_client_data) {
    (void)in_device;
    (void)in_now;
    (void)in_input_time;
    (void)out_output_data;
    (void)in_output_time;

    UncoilAudioTap *ctx = (UncoilAudioTap *)in_client_data;
    if (!ctx || !in_input_data) {
        return noErr;
    }

    const AudioFormatFlags flags = ctx->format.mFormatFlags;
    const UInt32 bits = ctx->format.mBitsPerChannel;
    const bool is_float = (flags & kAudioFormatFlagIsFloat) != 0;
    const bool is_signed_int = (flags & kAudioFormatFlagIsSignedInteger) != 0;

    float peak = 0.0f;
    for (UInt32 b = 0; b < in_input_data->mNumberBuffers; b++) {
        const AudioBuffer *buf = &in_input_data->mBuffers[b];
        if (!buf->mData || buf->mDataByteSize == 0) {
            continue;
        }
        if (is_float && bits == 32) {
            const size_t count = buf->mDataByteSize / sizeof(float);
            const float *samples = (const float *)buf->mData;
            for (size_t i = 0; i < count; i++) {
                const float v = fabsf(samples[i]);
                if (isfinite(v) && v > peak) {
                    peak = v;
                }
            }
        } else if (is_signed_int && bits == 16) {
            const size_t count = buf->mDataByteSize / sizeof(int16_t);
            const int16_t *samples = (const int16_t *)buf->mData;
            for (size_t i = 0; i < count; i++) {
                const float v = fabsf((float)samples[i] / 32768.0f);
                if (v > peak) {
                    peak = v;
                }
            }
        } else if (is_signed_int && bits == 32) {
            const size_t count = buf->mDataByteSize / sizeof(int32_t);
            const int32_t *samples = (const int32_t *)buf->mData;
            for (size_t i = 0; i < count; i++) {
                const float v = fabsf((float)((double)samples[i] / 2147483648.0));
                if (v > peak) {
                    peak = v;
                }
            }
        }
    }

    if (peak > 1.0f) {
        peak = 1.0f;
    }
    if (peak > 0.0f) {
        uint32_t cur_bits = atomic_load_explicit(&ctx->peak_bits, memory_order_relaxed);
        uint32_t next_bits = 0;
        memcpy(&next_bits, &peak, sizeof(next_bits));
        for (;;) {
            float cur = 0.0f;
            memcpy(&cur, &cur_bits, sizeof(cur));
            if (peak <= cur) {
                break;
            }
            if (atomic_compare_exchange_weak_explicit(
                    &ctx->peak_bits, &cur_bits, next_bits, memory_order_relaxed, memory_order_relaxed)) {
                break;
            }
        }
    }

    return noErr;
}

void uncoil_audio_tap_close(UncoilAudioTap *ctx) {
    if (!ctx) {
        return;
    }
    @autoreleasepool {
        if (ctx->listener_installed) {
            AudioObjectPropertyAddress restarted_addr = {
                kAudioHardwarePropertyServiceRestarted,
                kAudioObjectPropertyScopeGlobal,
                kAudioObjectPropertyElementMain,
            };
            dispatch_queue_t queue = (__bridge_transfer dispatch_queue_t)ctx->listener_queue;
            AudioObjectPropertyListenerBlock block =
                (__bridge_transfer AudioObjectPropertyListenerBlock)ctx->listener_block;
            ctx->listener_queue = NULL;
            ctx->listener_block = NULL;
            ctx->listener_installed = false;
            AudioObjectRemovePropertyListenerBlock(kAudioObjectSystemObject, &restarted_addr, queue, block);
            if (queue) {
                // Drain any callback already queued before ARC releases queue/block and we free ctx.
                dispatch_sync(queue, ^{
                });
            }
        }
        if (ctx->io_proc_id != NULL && ctx->agg_id != kAudioObjectUnknown) {
            AudioDeviceStop(ctx->agg_id, ctx->io_proc_id);
            AudioDeviceDestroyIOProcID(ctx->agg_id, ctx->io_proc_id);
            ctx->io_proc_id = NULL;
        }
        if (ctx->agg_id != kAudioObjectUnknown) {
            AudioHardwareDestroyAggregateDevice(ctx->agg_id);
            ctx->agg_id = kAudioObjectUnknown;
        }
        if (@available(macOS 14.2, *)) {
            if (ctx->tap_id != kAudioObjectUnknown) {
                AudioHardwareDestroyProcessTap(ctx->tap_id);
                ctx->tap_id = kAudioObjectUnknown;
            }
        }
    }
    free(ctx);
}

UncoilAudioTap *uncoil_audio_tap_open(void) {
    if (@available(macOS 14.2, *)) {
        @autoreleasepool {
            CATapDescription *desc = [[CATapDescription alloc] initMonoGlobalTapButExcludeProcesses:@[]];
            if (!desc) {
                return NULL;
            }
            desc.name = @"uncoil Audio Meter";
            desc.muteBehavior = CATapUnmuted;
            desc.privateTap = YES;

            AudioObjectID tap_id = kAudioObjectUnknown;
            OSStatus st = AudioHardwareCreateProcessTap(desc, &tap_id);
            if (st != noErr || tap_id == kAudioObjectUnknown) {
                return NULL;
            }

            AudioObjectPropertyAddress uid_addr = {
                kAudioTapPropertyUID,
                kAudioObjectPropertyScopeGlobal,
                kAudioObjectPropertyElementMain,
            };
            CFStringRef tap_uid_cf = NULL;
            UInt32 uid_size = sizeof(tap_uid_cf);
            st = AudioObjectGetPropertyData(tap_id, &uid_addr, 0, NULL, &uid_size, &tap_uid_cf);
            if (st != noErr || !tap_uid_cf) {
                AudioHardwareDestroyProcessTap(tap_id);
                return NULL;
            }
            NSString *tap_uid = (__bridge_transfer NSString *)tap_uid_cf;

            AudioObjectPropertyAddress fmt_addr = {
                kAudioTapPropertyFormat,
                kAudioObjectPropertyScopeGlobal,
                kAudioObjectPropertyElementMain,
            };
            AudioStreamBasicDescription fmt;
            memset(&fmt, 0, sizeof(fmt));
            UInt32 fmt_size = sizeof(fmt);
            st = AudioObjectGetPropertyData(tap_id, &fmt_addr, 0, NULL, &fmt_size, &fmt);
            if (st != noErr) {
                AudioHardwareDestroyProcessTap(tap_id);
                return NULL;
            }

            NSString *agg_uid = [NSString stringWithFormat:@"io.github.justinthevoid.uncoil.tap.%@",
                                                           [[NSUUID UUID] UUIDString]];
            NSDictionary *agg_desc = @{
                @kAudioAggregateDeviceNameKey : @"uncoil Audio Meter",
                @kAudioAggregateDeviceUIDKey : agg_uid,
                @kAudioAggregateDeviceIsPrivateKey : @YES,
                @kAudioAggregateDeviceIsStackedKey : @NO,
                @kAudioAggregateDeviceTapAutoStartKey : @YES,
                @kAudioAggregateDeviceSubDeviceListKey : @[],
                @kAudioAggregateDeviceTapListKey : @[
                    @{
                        @kAudioSubTapUIDKey : tap_uid,
                        @kAudioSubTapDriftCompensationKey : @YES,
                    },
                ],
            };

            AudioObjectID agg_id = kAudioObjectUnknown;
            st = AudioHardwareCreateAggregateDevice((__bridge CFDictionaryRef)agg_desc, &agg_id);
            if (st != noErr || agg_id == kAudioObjectUnknown) {
                AudioHardwareDestroyProcessTap(tap_id);
                return NULL;
            }

            UncoilAudioTap *ctx = calloc(1, sizeof(UncoilAudioTap));
            if (!ctx) {
                AudioHardwareDestroyAggregateDevice(agg_id);
                AudioHardwareDestroyProcessTap(tap_id);
                return NULL;
            }
            ctx->tap_id = tap_id;
            ctx->agg_id = agg_id;
            ctx->format = fmt;
            atomic_init(&ctx->peak_bits, 0);
            atomic_init(&ctx->dead, false);

            AudioObjectPropertyAddress restarted_addr = {
                kAudioHardwarePropertyServiceRestarted,
                kAudioObjectPropertyScopeGlobal,
                kAudioObjectPropertyElementMain,
            };
            dispatch_queue_t queue =
                dispatch_queue_create("io.github.justinthevoid.uncoil.audio-listener", DISPATCH_QUEUE_SERIAL);
            if (queue) {
                AudioObjectPropertyListenerBlock block =
                    [^(UInt32 in_number_addresses, const AudioObjectPropertyAddress *in_addresses) {
                        (void)in_number_addresses;
                        (void)in_addresses;
                        atomic_store_explicit(&ctx->dead, true, memory_order_relaxed);
                    } copy];
                st = AudioObjectAddPropertyListenerBlock(kAudioObjectSystemObject, &restarted_addr, queue, block);
                if (st == noErr) {
                    ctx->listener_queue = (__bridge_retained void *)queue;
                    ctx->listener_block = (__bridge_retained void *)block;
                    ctx->listener_installed = true;
                }
            }

            st = AudioDeviceCreateIOProcID(agg_id, tap_io_proc, ctx, &ctx->io_proc_id);
            if (st != noErr || !ctx->io_proc_id) {
                uncoil_audio_tap_close(ctx);
                return NULL;
            }

            st = AudioDeviceStart(agg_id, ctx->io_proc_id);
            if (st != noErr) {
                uncoil_audio_tap_close(ctx);
                return NULL;
            }

            return ctx;
        }
    }
    return NULL;
}

bool uncoil_audio_tap_take_peak(UncoilAudioTap *ctx, float *out_peak) {
    if (!ctx || !out_peak || atomic_load_explicit(&ctx->dead, memory_order_relaxed)) {
        return false;
    }
    uint32_t bits = atomic_exchange_explicit(&ctx->peak_bits, 0, memory_order_relaxed);
    float v = 0.0f;
    memcpy(&v, &bits, sizeof(v));
    if (!isfinite(v) || v < 0.0f) {
        *out_peak = 0.0f;
    } else if (v > 1.0f) {
        *out_peak = 1.0f;
    } else {
        *out_peak = v;
    }
    return true;
}
