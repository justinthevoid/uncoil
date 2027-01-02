//! Key press notifications from Windows Raw Input or macOS IOHIDManager, for the reactive and ripple effects.
//!
//! PRIVACY: this module hands each key-down / key-up to a callback as a scan code and immediately forgets
//! it. It logs nothing, stores nothing and keeps no history. The daemon's callback turns the code into a
//! desk position on the spot (see `apps/uncoild/src/inputs.rs`). The listener only exists while the
//! active effect needs key presses; dropping it unregisters the device and ends its thread.

/// A running key listener. Dropping it unregisters input monitoring and stops its thread.
pub struct KeyListener {
    #[cfg(windows)]
    thread_id: u32,
    #[cfg(windows)]
    handle: Option<std::thread::JoinHandle<()>>,
    #[cfg(target_os = "macos")]
    run_loop: usize,
    #[cfg(target_os = "macos")]
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    #[cfg(target_os = "macos")]
    handle: Option<std::thread::JoinHandle<()>>,
}

/// Called for every key event: `make` = scan code, `e0` = extended-key prefix, `down` = pressed (false =
/// released). Runs on the listener thread.
pub type KeyCallback = Box<dyn FnMut(u16, bool, bool) + Send>;

impl KeyListener {
    /// Register for keyboard Raw Input (`RIDEV_INPUTSINK`, so presses arrive whichever window has focus) on
    /// a message-only window. `None` if Windows refused.
    #[cfg(windows)]
    pub fn start(callback: KeyCallback) -> Option<KeyListener> {
        let (tx, rx) = std::sync::mpsc::channel();
        let handle =
            std::thread::Builder::new().name("key-listener".into()).spawn(move || win::run(callback, tx)).ok()?;
        match rx.recv() {
            Ok(Some(thread_id)) => Some(KeyListener { thread_id, handle: Some(handle) }),
            _ => {
                let _ = handle.join();
                None
            }
        }
    }

    /// Listen via macOS IOHIDManager without seizing devices (`kIOHIDOptionsTypeNone`). Returns `None`
    /// without prompting if Input Monitoring permission is not already granted.
    #[cfg(target_os = "macos")]
    pub fn start(callback: KeyCallback) -> Option<KeyListener> {
        if !mac::has_listen_access() {
            return None;
        }
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_thread = stop.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = std::thread::Builder::new()
            .name("key-listener".into())
            .spawn(move || mac::run(callback, stop_thread, tx))
            .ok()?;
        match rx.recv() {
            Ok(Some(run_loop)) => Some(KeyListener { run_loop, stop, handle: Some(handle) }),
            _ => {
                let _ = handle.join();
                None
            }
        }
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    pub fn start(_callback: KeyCallback) -> Option<KeyListener> {
        None
    }
}

impl Drop for KeyListener {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            use windows_sys::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
            unsafe {
                PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0);
            }
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
        #[cfg(target_os = "macos")]
        {
            self.stop.store(true, std::sync::atomic::Ordering::Release);
            mac::stop(self.run_loop);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
            mac::release_run_loop(self.run_loop);
        }
    }
}

#[cfg(windows)]
mod win {
    use super::KeyCallback;
    use std::cell::RefCell;
    use std::sync::mpsc::Sender;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Input::{
        GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RIDEV_INPUTSINK,
        RIDEV_REMOVE, RID_INPUT, RIM_TYPEKEYBOARD,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, RegisterClassW, HWND_MESSAGE,
        MSG, RI_KEY_BREAK, RI_KEY_E0, RI_KEY_E1, WM_INPUT, WNDCLASSW,
    };

    thread_local! {
        static CALLBACK: RefCell<Option<KeyCallback>> = const { RefCell::new(None) };
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if msg == WM_INPUT {
            let mut raw: RAWINPUT = std::mem::zeroed();
            let mut size = std::mem::size_of::<RAWINPUT>() as u32;
            let got = GetRawInputData(
                lparam as HRAWINPUT,
                RID_INPUT,
                &mut raw as *mut RAWINPUT as *mut _,
                &mut size,
                std::mem::size_of::<RAWINPUTHEADER>() as u32,
            );
            if got != u32::MAX
                && got as usize >= std::mem::size_of::<RAWINPUTHEADER>()
                && raw.header.dwType == RIM_TYPEKEYBOARD
            {
                let kb = raw.data.keyboard;
                let flags = kb.Flags as u32;
                // 0xFF = keyboard overrun; E1 = Pause's odd sequence (no lighting needs it)
                if kb.MakeCode != 0xFF && flags & RI_KEY_E1 == 0 {
                    CALLBACK.with(|c| {
                        if let Some(f) = c.borrow_mut().as_mut() {
                            f(kb.MakeCode, flags & RI_KEY_E0 != 0, flags & RI_KEY_BREAK == 0);
                        }
                    });
                }
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    fn device(flags: u32, hwnd: HWND) -> RAWINPUTDEVICE {
        // generic desktop page, keyboard usage
        RAWINPUTDEVICE { usUsagePage: 0x01, usUsage: 0x06, dwFlags: flags, hwndTarget: hwnd }
    }

    pub fn run(callback: KeyCallback, ready: Sender<Option<u32>>) {
        CALLBACK.with(|c| *c.borrow_mut() = Some(callback));
        unsafe {
            let class = wide("UncoilKeyListener");
            let hinst = GetModuleHandleW(std::ptr::null());
            let mut wc: WNDCLASSW = std::mem::zeroed();
            wc.lpfnWndProc = Some(wndproc);
            wc.hInstance = hinst;
            wc.lpszClassName = class.as_ptr();
            // fails harmlessly when a previous listener already registered the class
            RegisterClassW(&wc);
            let title = wide("uncoil keys");
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                hinst,
                std::ptr::null(),
            );
            if hwnd.is_null() {
                let _ = ready.send(None);
                return;
            }
            let dev = device(RIDEV_INPUTSINK, hwnd);
            if RegisterRawInputDevices(&dev, 1, std::mem::size_of::<RAWINPUTDEVICE>() as u32) == 0 {
                DestroyWindow(hwnd);
                let _ = ready.send(None);
                return;
            }
            let _ = ready.send(Some(GetCurrentThreadId()));
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                DispatchMessageW(&msg);
            }
            let gone = device(RIDEV_REMOVE, std::ptr::null_mut());
            RegisterRawInputDevices(&gone, 1, std::mem::size_of::<RAWINPUTDEVICE>() as u32);
            DestroyWindow(hwnd);
        }
        CALLBACK.with(|c| *c.borrow_mut() = None);
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// Registers for keyboard Raw Input and unregisters again, twice (the window class is reused). The
    /// callback discards everything; no key is looked at.
    #[test]
    fn registers_and_stops_cleanly() {
        for _ in 0..2 {
            let l = KeyListener::start(Box::new(|_, _, _| {})).expect("raw input registration");
            drop(l);
        }
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn hid_usage_to_scancode(usage: u32) -> Option<(u16, bool)> {
    let pair = match usage {
        // Extended keys (e0 = true)
        0x58 => (0x1C, true), // Keypad Enter
        0xE4 => (0x1D, true), // Right Control
        0x46 => (0x37, true), // Print Screen
        0xE6 => (0x38, true), // Right Alt
        0x4A => (0x47, true), // Home
        0x52 => (0x48, true), // Up Arrow
        0x4B => (0x49, true), // Page Up
        0x50 => (0x4B, true), // Left Arrow
        0x4F => (0x4D, true), // Right Arrow
        0x4D => (0x4F, true), // End
        0x51 => (0x50, true), // Down Arrow
        0x4E => (0x51, true), // Page Down
        0x49 => (0x52, true), // Insert
        0x4C => (0x53, true), // Delete
        0xE3 => (0x5B, true), // Left GUI / Windows
        0xE7 => (0x5C, true), // Right GUI / Windows
        0x65 => (0x5D, true), // Application / Menu
        // Standard keys (e0 = false)
        0x29 => (0x01, false),                                // Escape
        0x1E..=0x26 => ((usage - 0x1E + 0x02) as u16, false), // 1..=9
        0x27 => (0x0B, false),                                // 0
        0x2D => (0x0C, false),                                // -
        0x2E => (0x0D, false),                                // =
        0x2A => (0x0E, false),                                // Backspace
        0x2B => (0x0F, false),                                // Tab
        0x14 => (0x10, false),                                // Q
        0x1A => (0x11, false),                                // W
        0x08 => (0x12, false),                                // E
        0x15 => (0x13, false),                                // R
        0x17 => (0x14, false),                                // T
        0x1C => (0x15, false),                                // Y
        0x18 => (0x16, false),                                // U
        0x0C => (0x17, false),                                // I
        0x12 => (0x18, false),                                // O
        0x13 => (0x19, false),                                // P
        0x2F => (0x1A, false),                                // [
        0x30 => (0x1B, false),                                // ]
        0x28 => (0x1C, false),                                // Enter
        0xE0 => (0x1D, false),                                // Left Control
        0x04 => (0x1E, false),                                // A
        0x16 => (0x1F, false),                                // S
        0x07 => (0x20, false),                                // D
        0x09 => (0x21, false),                                // F
        0x0A => (0x22, false),                                // G
        0x0B => (0x23, false),                                // H
        0x0D => (0x24, false),                                // J
        0x0E => (0x25, false),                                // K
        0x0F => (0x26, false),                                // L
        0x33 => (0x27, false),                                // ;
        0x34 => (0x28, false),                                // '
        0x35 => (0x29, false),                                // `
        0xE1 => (0x2A, false),                                // Left Shift
        0x31 => (0x2B, false),                                // \
        0x1D => (0x2C, false),                                // Z
        0x1B => (0x2D, false),                                // X
        0x06 => (0x2E, false),                                // C
        0x19 => (0x2F, false),                                // V
        0x05 => (0x30, false),                                // B
        0x11 => (0x31, false),                                // N
        0x10 => (0x32, false),                                // M
        0x36 => (0x33, false),                                // ,
        0x37 => (0x34, false),                                // .
        0x38 => (0x35, false),                                // /
        0xE5 => (0x36, false),                                // Right Shift
        0xE2 => (0x38, false),                                // Left Alt
        0x2C => (0x39, false),                                // Space
        0x39 => (0x3A, false),                                // Caps Lock
        0x3A..=0x43 => ((usage - 0x3A + 0x3B) as u16, false), // F1..=F10
        0x53 => (0x45, false),                                // Num Lock
        0x47 => (0x46, false),                                // Scroll Lock
        0x44 => (0x57, false),                                // F11
        0x45 => (0x58, false),                                // F12
        _ => return None,
    };
    Some(pair)
}

#[cfg(target_os = "macos")]
mod mac {
    use super::{hid_usage_to_scancode, KeyCallback};
    use std::ffi::{c_char, c_void};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::Sender;
    use std::sync::Arc;

    type CfAllocatorRef = *const c_void;
    type CfDictionaryRef = *const c_void;
    type CfMutableDictionaryRef = *mut c_void;
    type CfNumberRef = *const c_void;
    type CfRunLoopObserverRef = *mut c_void;
    type CfRunLoopRef = *mut c_void;
    type CfStringRef = *const c_void;
    type IoHidManagerRef = *mut c_void;
    type IoHidValueRef = *const c_void;
    type IoHidElementRef = *const c_void;

    const K_IOHID_REQUEST_TYPE_LISTEN_EVENT: u32 = 1;
    const K_IOHID_ACCESS_TYPE_GRANTED: u32 = 0;
    const K_IOHID_OPTIONS_TYPE_NONE: u32 = 0;
    const K_CF_NUMBER_SINT32_TYPE: isize = 3;
    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CF_RUN_LOOP_ENTRY: usize = 1 << 0;
    const HID_PAGE_KEYBOARD: u32 = 0x07;

    type InputValueCallback = unsafe extern "C" fn(*mut c_void, i32, *mut c_void, IoHidValueRef);
    type CfRunLoopObserverCallBack = unsafe extern "C" fn(CfRunLoopObserverRef, usize, *mut c_void);

    #[repr(C)]
    struct CfRunLoopObserverContext {
        version: isize,
        info: *mut c_void,
        retain: Option<unsafe extern "C" fn(*const c_void) -> *const c_void>,
        release: Option<unsafe extern "C" fn(*const c_void)>,
        copy_description: Option<unsafe extern "C" fn(*const c_void) -> CfStringRef>,
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        static kCFAllocatorDefault: CfAllocatorRef;
        static kCFRunLoopDefaultMode: CfStringRef;
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;
        fn CFStringCreateWithCString(alloc: CfAllocatorRef, c_str: *const c_char, encoding: u32) -> CfStringRef;
        fn CFNumberCreate(alloc: CfAllocatorRef, the_type: isize, value_ptr: *const c_void) -> CfNumberRef;
        fn CFDictionaryCreateMutable(
            alloc: CfAllocatorRef,
            capacity: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> CfMutableDictionaryRef;
        fn CFDictionarySetValue(dict: CfMutableDictionaryRef, key: *const c_void, value: *const c_void);
        fn CFRunLoopObserverCreate(
            alloc: CfAllocatorRef,
            activities: usize,
            repeats: u8,
            order: isize,
            callout: CfRunLoopObserverCallBack,
            context: *mut CfRunLoopObserverContext,
        ) -> CfRunLoopObserverRef;
        fn CFRunLoopAddObserver(rl: CfRunLoopRef, observer: CfRunLoopObserverRef, mode: CfStringRef);
        fn CFRunLoopRemoveObserver(rl: CfRunLoopRef, observer: CfRunLoopObserverRef, mode: CfStringRef);
        fn CFRunLoopObserverInvalidate(observer: CfRunLoopObserverRef);
        fn CFRunLoopGetCurrent() -> CfRunLoopRef;
        fn CFRunLoopRun();
        fn CFRunLoopStop(rl: CfRunLoopRef);
        fn CFRetain(cf: *const c_void) -> *const c_void;
        fn CFRelease(cf: *const c_void);
    }

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOHIDCheckAccess(request_type: u32) -> u32;
        fn IOHIDManagerCreate(alloc: CfAllocatorRef, options: u32) -> IoHidManagerRef;
        fn IOHIDManagerSetDeviceMatching(manager: IoHidManagerRef, matching: CfDictionaryRef);
        fn IOHIDManagerRegisterInputValueCallback(
            manager: IoHidManagerRef,
            callback: InputValueCallback,
            context: *mut c_void,
        );
        fn IOHIDManagerScheduleWithRunLoop(manager: IoHidManagerRef, run_loop: CfRunLoopRef, mode: CfStringRef);
        fn IOHIDManagerUnscheduleFromRunLoop(manager: IoHidManagerRef, run_loop: CfRunLoopRef, mode: CfStringRef);
        fn IOHIDManagerOpen(manager: IoHidManagerRef, options: u32) -> i32;
        fn IOHIDManagerClose(manager: IoHidManagerRef, options: u32) -> i32;
        fn IOHIDValueGetElement(value: IoHidValueRef) -> IoHidElementRef;
        fn IOHIDValueGetIntegerValue(value: IoHidValueRef) -> isize;
        fn IOHIDElementGetUsagePage(element: IoHidElementRef) -> u32;
        fn IOHIDElementGetUsage(element: IoHidElementRef) -> u32;
    }

    pub fn has_listen_access() -> bool {
        unsafe { IOHIDCheckAccess(K_IOHID_REQUEST_TYPE_LISTEN_EVENT) == K_IOHID_ACCESS_TYPE_GRANTED }
    }

    pub fn stop(run_loop: usize) {
        if run_loop != 0 {
            unsafe { CFRunLoopStop(run_loop as CfRunLoopRef) };
        }
    }

    pub fn release_run_loop(run_loop: usize) {
        if run_loop != 0 {
            unsafe { CFRelease(run_loop as *const c_void) };
        }
    }

    unsafe extern "C" fn on_input_value(
        context: *mut c_void,
        _result: i32,
        _sender: *mut c_void,
        value: IoHidValueRef,
    ) {
        if context.is_null() || value.is_null() {
            return;
        }
        let elem = IOHIDValueGetElement(value);
        if elem.is_null() || IOHIDElementGetUsagePage(elem) != HID_PAGE_KEYBOARD {
            return;
        }
        let usage = IOHIDElementGetUsage(elem);
        if let Some((make, e0)) = hid_usage_to_scancode(usage) {
            let down = IOHIDValueGetIntegerValue(value) != 0;
            let cb = &mut *(context as *mut KeyCallback);
            cb(make, e0, down);
        }
    }

    unsafe fn matching_keyboard() -> CfMutableDictionaryRef {
        let dict = CFDictionaryCreateMutable(
            kCFAllocatorDefault,
            2,
            std::ptr::addr_of!(kCFTypeDictionaryKeyCallBacks),
            std::ptr::addr_of!(kCFTypeDictionaryValueCallBacks),
        );
        if dict.is_null() {
            return dict;
        }
        let page_key =
            CFStringCreateWithCString(kCFAllocatorDefault, c"DeviceUsagePage".as_ptr(), K_CF_STRING_ENCODING_UTF8);
        let usage_key =
            CFStringCreateWithCString(kCFAllocatorDefault, c"DeviceUsage".as_ptr(), K_CF_STRING_ENCODING_UTF8);
        let page: i32 = 1;
        let usage: i32 = 6;
        let page_val = CFNumberCreate(kCFAllocatorDefault, K_CF_NUMBER_SINT32_TYPE, (&page as *const i32).cast());
        let usage_val = CFNumberCreate(kCFAllocatorDefault, K_CF_NUMBER_SINT32_TYPE, (&usage as *const i32).cast());
        if !page_key.is_null() && !page_val.is_null() {
            CFDictionarySetValue(dict, page_key, page_val);
        }
        if !usage_key.is_null() && !usage_val.is_null() {
            CFDictionarySetValue(dict, usage_key, usage_val);
        }
        for cf in [page_key, usage_key, page_val, usage_val] {
            if !cf.is_null() {
                CFRelease(cf);
            }
        }
        dict
    }

    struct EntryCtx<'a> {
        rl: CfRunLoopRef,
        stop: &'a AtomicBool,
        ready: Option<Sender<Option<usize>>>,
    }

    unsafe extern "C" fn on_run_loop_entry(_observer: CfRunLoopObserverRef, _activity: usize, info: *mut c_void) {
        if info.is_null() {
            return;
        }
        let ctx = &mut *(info as *mut EntryCtx<'_>);
        let Some(tx) = ctx.ready.take() else {
            return;
        };
        if ctx.stop.load(Ordering::Acquire) {
            let _ = tx.send(None);
            CFRunLoopStop(ctx.rl);
            return;
        }
        CFRetain(ctx.rl as *const c_void);
        if tx.send(Some(ctx.rl as usize)).is_err() {
            CFRelease(ctx.rl as *const c_void);
            CFRunLoopStop(ctx.rl);
        } else if ctx.stop.load(Ordering::Acquire) {
            CFRunLoopStop(ctx.rl);
        }
    }

    unsafe fn run_loop_until_stopped(rl: CfRunLoopRef, stop: &AtomicBool, ready: Sender<Option<usize>>) {
        if stop.load(Ordering::Acquire) {
            let _ = ready.send(None);
            return;
        }
        let mut ctx = EntryCtx { rl, stop, ready: Some(ready) };
        let mut observer_ctx = CfRunLoopObserverContext {
            version: 0,
            info: (&mut ctx as *mut EntryCtx<'_>).cast(),
            retain: None,
            release: None,
            copy_description: None,
        };
        let observer = CFRunLoopObserverCreate(
            kCFAllocatorDefault,
            K_CF_RUN_LOOP_ENTRY,
            0,
            0,
            on_run_loop_entry,
            &mut observer_ctx,
        );
        if observer.is_null() {
            if let Some(tx) = ctx.ready.take() {
                let _ = tx.send(None);
            }
            return;
        }
        CFRunLoopAddObserver(rl, observer, kCFRunLoopDefaultMode);
        if !stop.load(Ordering::Acquire) {
            CFRunLoopRun();
        }
        CFRunLoopRemoveObserver(rl, observer, kCFRunLoopDefaultMode);
        CFRunLoopObserverInvalidate(observer);
        CFRelease(observer);
        if let Some(tx) = ctx.ready.take() {
            let _ = tx.send(None);
        }
    }

    pub fn run(callback: KeyCallback, stop: Arc<AtomicBool>, ready: Sender<Option<usize>>) {
        unsafe {
            let manager = IOHIDManagerCreate(kCFAllocatorDefault, K_IOHID_OPTIONS_TYPE_NONE);
            if manager.is_null() {
                let _ = ready.send(None);
                return;
            }
            let matching = matching_keyboard();
            if matching.is_null() {
                CFRelease(manager);
                let _ = ready.send(None);
                return;
            }
            IOHIDManagerSetDeviceMatching(manager, matching);
            CFRelease(matching);

            let cb_ptr = Box::into_raw(Box::new(callback));
            IOHIDManagerRegisterInputValueCallback(manager, on_input_value, cb_ptr.cast());
            let rl = CFRunLoopGetCurrent();
            IOHIDManagerScheduleWithRunLoop(manager, rl, kCFRunLoopDefaultMode);
            if IOHIDManagerOpen(manager, K_IOHID_OPTIONS_TYPE_NONE) != 0 {
                IOHIDManagerUnscheduleFromRunLoop(manager, rl, kCFRunLoopDefaultMode);
                CFRelease(manager);
                drop(Box::from_raw(cb_ptr));
                let _ = ready.send(None);
                return;
            }
            run_loop_until_stopped(rl, &stop, ready);
            IOHIDManagerUnscheduleFromRunLoop(manager, rl, kCFRunLoopDefaultMode);
            IOHIDManagerClose(manager, K_IOHID_OPTIONS_TYPE_NONE);
            CFRelease(manager);
            drop(Box::from_raw(cb_ptr));
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        type CfRunLoopTimerRef = *mut c_void;
        type TimerCallBack = unsafe extern "C" fn(CfRunLoopTimerRef, *mut c_void);

        #[link(name = "CoreFoundation", kind = "framework")]
        extern "C" {
            fn CFAbsoluteTimeGetCurrent() -> f64;
            fn CFRunLoopTimerCreate(
                alloc: CfAllocatorRef,
                fire_date: f64,
                interval: f64,
                flags: usize,
                order: isize,
                callout: TimerCallBack,
                context: *mut c_void,
            ) -> CfRunLoopTimerRef;
            fn CFRunLoopAddTimer(rl: CfRunLoopRef, timer: CfRunLoopTimerRef, mode: CfStringRef);
            fn CFRunLoopRemoveTimer(rl: CfRunLoopRef, timer: CfRunLoopTimerRef, mode: CfStringRef);
            fn CFRunLoopTimerInvalidate(timer: CfRunLoopTimerRef);
        }

        unsafe extern "C" fn noop_timer(_timer: CfRunLoopTimerRef, _info: *mut c_void) {}

        #[test]
        fn immediate_stop_after_ready_never_deadlocks() {
            let start = Instant::now();
            for _ in 0..50 {
                let stop_flag = Arc::new(AtomicBool::new(false));
                let stop_thread = stop_flag.clone();
                let (tx, rx) = mpsc::channel();
                let handle = std::thread::spawn(move || unsafe {
                    let rl = CFRunLoopGetCurrent();
                    let timer = CFRunLoopTimerCreate(
                        kCFAllocatorDefault,
                        CFAbsoluteTimeGetCurrent() + 3600.0,
                        0.0,
                        0,
                        0,
                        noop_timer,
                        std::ptr::null_mut(),
                    );
                    assert!(!timer.is_null());
                    CFRunLoopAddTimer(rl, timer, kCFRunLoopDefaultMode);
                    run_loop_until_stopped(rl, &stop_thread, tx);
                    CFRunLoopRemoveTimer(rl, timer, kCFRunLoopDefaultMode);
                    CFRunLoopTimerInvalidate(timer);
                    CFRelease(timer);
                });
                let rl = rx.recv_timeout(Duration::from_secs(2)).expect("ready").expect("run loop");
                stop_flag.store(true, Ordering::Release);
                stop(rl);
                handle.join().expect("listener thread panicked");
                release_run_loop(rl);
            }
            assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
        }

        #[test]
        fn pre_stopped_run_loop_exits_without_entering() {
            let stop_flag = Arc::new(AtomicBool::new(true));
            let stop_thread = stop_flag.clone();
            let (tx, rx) = mpsc::channel();
            let handle = std::thread::spawn(move || unsafe {
                let rl = CFRunLoopGetCurrent();
                run_loop_until_stopped(rl, &stop_thread, tx);
            });
            assert_eq!(rx.recv_timeout(Duration::from_secs(2)).expect("ready"), None);
            handle.join().expect("listener thread panicked");
        }
    }
}

#[cfg(test)]
mod scancode_map_tests {
    use super::hid_usage_to_scancode;
    use uncoil_core::scancode;

    #[test]
    fn every_scancode_shape_has_a_hid_usage() {
        let mapped: Vec<&str> = (0x04u32..=0xE7)
            .filter_map(hid_usage_to_scancode)
            .filter_map(|(make, e0)| scancode::shape_name(make, e0))
            .collect();
        let expected: Vec<&str> = (0u16..0x80)
            .flat_map(|m| [scancode::shape_name(m, false), scancode::shape_name(m, true)])
            .flatten()
            .collect();
        for name in expected {
            assert!(mapped.contains(&name), "missing HID usage mapping for {name}");
        }
        assert_eq!(hid_usage_to_scancode(0x1A).and_then(|(m, e)| scancode::shape_name(m, e)), Some("W"));
        assert_eq!(hid_usage_to_scancode(0x52).and_then(|(m, e)| scancode::shape_name(m, e)), Some("Up Arrow"));
        assert_eq!(hid_usage_to_scancode(0xE3).and_then(|(m, e)| scancode::shape_name(m, e)), Some("Left Windows"));
        assert_eq!(hid_usage_to_scancode(0x00), None);
    }
}
