//! Display power state from Windows (`GUID_CONSOLE_DISPLAY_STATE`) or macOS (IOKit + CoreGraphics), like
//! Synapse's "turn off lighting when the display turns off".

use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayState {
    Off,
    On,
    Dimmed,
}

impl DisplayState {
    pub fn as_str(self) -> &'static str {
        match self {
            DisplayState::Off => "off",
            DisplayState::On => "on",
            DisplayState::Dimmed => "dimmed",
        }
    }
}

static STATE: AtomicU8 = AtomicU8::new(1);
static SYSTEM_WAKES: AtomicU32 = AtomicU32::new(0);

pub fn current() -> DisplayState {
    match STATE.load(Ordering::Relaxed) {
        0 => DisplayState::Off,
        2 => DisplayState::Dimmed,
        _ => DisplayState::On,
    }
}

/// Counts confirmed OS sleep -> wake cycles (even if suspend was shorter than a debounce window).
pub fn system_wakes() -> u32 {
    SYSTEM_WAKES.load(Ordering::Relaxed)
}

/// Compute whether any display is awake from an online-display query.
/// - `online_ok && online_asleep.is_empty()` => zero online displays (external monitor off / headless) => `false`.
/// - `online_ok && !online_asleep.is_empty()` => `true` iff any online display has `asleep == false`.
/// - `!online_ok` => fallback to `main_id != 0 && !main_asleep(main_id)` (never treat `kCGNullDirectDisplay == 0` as awake).
#[cfg(any(target_os = "macos", test))]
fn resolve_display_awake(
    online_ok: bool,
    online_asleep: &[bool],
    main_id: u32,
    main_asleep: impl FnOnce(u32) -> bool,
) -> bool {
    if online_ok {
        !online_asleep.is_empty() && online_asleep.iter().any(|&asleep| !asleep)
    } else {
        main_id != 0 && !main_asleep(main_id)
    }
}

/// Start watching on a background thread. Windows posts the current state right after registering;
/// macOS reads the current display sleep state immediately and watches IOKit power notifications.
pub fn spawn_watcher() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        #[cfg(windows)]
        std::thread::Builder::new().name("display-watcher".into()).spawn(win::run).expect("spawn display watcher");
        #[cfg(target_os = "macos")]
        std::thread::Builder::new().name("display-watcher".into()).spawn(mac::run).expect("spawn display watcher");
    });
}

#[cfg(windows)]
mod win {
    use super::STATE;
    use std::sync::atomic::Ordering;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Power::{RegisterPowerSettingNotification, POWERBROADCAST_SETTING};
    use windows_sys::Win32::System::SystemServices::GUID_CONSOLE_DISPLAY_STATE;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, RegisterClassW,
        TranslateMessage, DEVICE_NOTIFY_WINDOW_HANDLE, HWND_MESSAGE, MSG, PBT_POWERSETTINGCHANGE, WM_POWERBROADCAST,
        WNDCLASSW,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if msg == WM_POWERBROADCAST && wparam as u32 == PBT_POWERSETTINGCHANGE && lparam != 0 {
            let pbs = &*(lparam as *const POWERBROADCAST_SETTING);
            let g = &pbs.PowerSetting;
            let want = &GUID_CONSOLE_DISPLAY_STATE;
            if g.data1 == want.data1
                && g.data2 == want.data2
                && g.data3 == want.data3
                && g.data4 == want.data4
                && pbs.DataLength >= 1
            {
                STATE.store(pbs.Data[0], Ordering::Relaxed);
            }
            return 1;
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    pub fn run() {
        unsafe {
            let class = wide("UncoilDisplayWatcher");
            let hinst = GetModuleHandleW(std::ptr::null());
            let mut wc: WNDCLASSW = std::mem::zeroed();
            wc.lpfnWndProc = Some(wndproc);
            wc.hInstance = hinst;
            wc.lpszClassName = class.as_ptr();
            if RegisterClassW(&wc) == 0 {
                return;
            }
            let title = wide("uncoil");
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
                return;
            }
            if RegisterPowerSettingNotification(hwnd, &GUID_CONSOLE_DISPLAY_STATE, DEVICE_NOTIFY_WINDOW_HANDLE) == 0 {
                DestroyWindow(hwnd);
                return;
            }
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use super::{resolve_display_awake, STATE, SYSTEM_WAKES};
    use std::ffi::{c_char, c_void};
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    type CfRunLoopRef = *mut c_void;
    type CfRunLoopSourceRef = *mut c_void;
    type CfRunLoopTimerRef = *mut c_void;
    type CfStringRef = *const c_void;
    type IoNotificationPortRef = *mut c_void;
    type IoObject = u32;
    type IoService = u32;
    type IoConnect = u32;

    const K_IO_MESSAGE_DEVICE_WILL_POWER_OFF: u32 = 0xe000_0210;
    const K_IO_MESSAGE_DEVICE_HAS_POWERED_ON: u32 = 0xe000_0230;
    const K_IO_MESSAGE_CAN_SYSTEM_SLEEP: u32 = 0xe000_0270;
    const K_IO_MESSAGE_SYSTEM_WILL_SLEEP: u32 = 0xe000_0280;
    const K_IO_MESSAGE_SYSTEM_WILL_NOT_SLEEP: u32 = 0xe000_0290;
    const K_IO_MESSAGE_SYSTEM_HAS_POWERED_ON: u32 = 0xe000_0300;
    const K_IO_GENERAL_INTEREST: &[u8] = b"IOGeneralInterest\0";
    const DISPLAY_WRANGLER: &[u8] = b"IODisplayWrangler\0";
    const K_IO_MAIN_PORT_DEFAULT: u32 = 0;

    static ROOT_PORT: AtomicU32 = AtomicU32::new(0);
    static SYSTEM_SLEEPING: AtomicBool = AtomicBool::new(false);
    static HAD_SYSTEM_SLEEP: AtomicBool = AtomicBool::new(false);

    type PowerCallback = unsafe extern "C" fn(*mut c_void, IoService, u32, *mut c_void);
    type TimerCallback = unsafe extern "C" fn(CfRunLoopTimerRef, *mut c_void);

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGMainDisplayID() -> u32;
        fn CGGetOnlineDisplayList(max_displays: u32, online_displays: *mut u32, display_count: *mut u32) -> i32;
        fn CGDisplayIsAsleep(display: u32) -> i32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        static kCFAllocatorDefault: *const c_void;
        static kCFRunLoopDefaultMode: CfStringRef;
        fn CFAbsoluteTimeGetCurrent() -> f64;
        fn CFRunLoopGetCurrent() -> CfRunLoopRef;
        fn CFRunLoopAddSource(rl: CfRunLoopRef, source: CfRunLoopSourceRef, mode: CfStringRef);
        fn CFRunLoopAddTimer(rl: CfRunLoopRef, timer: CfRunLoopTimerRef, mode: CfStringRef);
        fn CFRunLoopTimerCreate(
            allocator: *const c_void,
            fire_date: f64,
            interval: f64,
            flags: usize,
            order: isize,
            callout: TimerCallback,
            context: *mut c_void,
        ) -> CfRunLoopTimerRef;
        fn CFRunLoopRun();
        fn CFRelease(cf: *const c_void);
    }

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IORegisterForSystemPower(
            refcon: *mut c_void,
            the_port_ref: *mut IoNotificationPortRef,
            callback: PowerCallback,
            notifier: *mut IoObject,
        ) -> IoConnect;
        fn IODeregisterForSystemPower(notifier: *mut IoObject) -> i32;
        fn IOServiceClose(connect: IoConnect) -> i32;
        fn IOAllowPowerChange(kernel_port: IoConnect, notification_id: isize) -> i32;
        fn IONotificationPortCreate(main_port: u32) -> IoNotificationPortRef;
        fn IONotificationPortDestroy(notify: IoNotificationPortRef);
        fn IONotificationPortGetRunLoopSource(notify: IoNotificationPortRef) -> CfRunLoopSourceRef;
        fn IOServiceMatching(name: *const c_char) -> *mut c_void;
        fn IOServiceGetMatchingService(main_port: u32, matching: *mut c_void) -> IoService;
        fn IOServiceAddInterestNotification(
            notify_port: IoNotificationPortRef,
            service: IoService,
            interest_type: *const c_char,
            callback: PowerCallback,
            ref_con: *mut c_void,
            notification: *mut IoObject,
        ) -> i32;
        fn IOObjectRelease(object: IoObject) -> i32;
    }

    fn sync_from_display() {
        let mut displays = [0u32; 32];
        let mut count: u32 = 0;
        let rc = unsafe { CGGetOnlineDisplayList(displays.len() as u32, displays.as_mut_ptr(), &mut count) };
        let mut asleep = [false; 32];
        let n = if rc == 0 { (count as usize).min(displays.len()) } else { 0 };
        for i in 0..n {
            asleep[i] = unsafe { CGDisplayIsAsleep(displays[i]) != 0 };
        }
        let main_id = if rc == 0 { 0 } else { unsafe { CGMainDisplayID() } };
        let awake = resolve_display_awake(rc == 0, &asleep[..n], main_id, |id| unsafe { CGDisplayIsAsleep(id) != 0 });
        STATE.store(u8::from(awake), Ordering::Relaxed);
        if awake && HAD_SYSTEM_SLEEP.swap(false, Ordering::Relaxed) {
            SYSTEM_WAKES.fetch_add(1, Ordering::Relaxed);
        }
    }

    unsafe extern "C" fn power_callback(
        _refcon: *mut c_void,
        _service: IoService,
        message_type: u32,
        message_argument: *mut c_void,
    ) {
        let root_port = ROOT_PORT.load(Ordering::Relaxed);
        match message_type {
            K_IO_MESSAGE_CAN_SYSTEM_SLEEP => {
                if root_port != 0 {
                    IOAllowPowerChange(root_port, message_argument as isize);
                }
            }
            K_IO_MESSAGE_SYSTEM_WILL_SLEEP => {
                SYSTEM_SLEEPING.store(true, Ordering::Relaxed);
                HAD_SYSTEM_SLEEP.store(true, Ordering::Relaxed);
                STATE.store(0, Ordering::Relaxed);
                if root_port != 0 {
                    IOAllowPowerChange(root_port, message_argument as isize);
                }
            }
            K_IO_MESSAGE_SYSTEM_WILL_NOT_SLEEP => {
                SYSTEM_SLEEPING.store(false, Ordering::Relaxed);
                HAD_SYSTEM_SLEEP.store(false, Ordering::Relaxed);
                sync_from_display();
            }
            K_IO_MESSAGE_SYSTEM_HAS_POWERED_ON => {
                SYSTEM_SLEEPING.store(false, Ordering::Relaxed);
                if HAD_SYSTEM_SLEEP.swap(false, Ordering::Relaxed) {
                    SYSTEM_WAKES.fetch_add(1, Ordering::Relaxed);
                }
                sync_from_display();
            }
            K_IO_MESSAGE_DEVICE_WILL_POWER_OFF | K_IO_MESSAGE_DEVICE_HAS_POWERED_ON
                if !SYSTEM_SLEEPING.load(Ordering::Relaxed) =>
            {
                sync_from_display();
            }
            _ => {}
        }
    }

    unsafe extern "C" fn poll_timer(_timer: CfRunLoopTimerRef, _info: *mut c_void) {
        if !SYSTEM_SLEEPING.load(Ordering::Relaxed) {
            sync_from_display();
        }
    }

    pub fn run() {
        sync_from_display();
        unsafe {
            let rl = CFRunLoopGetCurrent();
            let mut sys_port: IoNotificationPortRef = std::ptr::null_mut();
            let mut sys_notifier: IoObject = 0;
            let root_port =
                IORegisterForSystemPower(std::ptr::null_mut(), &mut sys_port, power_callback, &mut sys_notifier);
            ROOT_PORT.store(root_port, Ordering::Relaxed);
            if root_port != 0 && !sys_port.is_null() {
                CFRunLoopAddSource(rl, IONotificationPortGetRunLoopSource(sys_port), kCFRunLoopDefaultMode);
            }

            let disp_port = IONotificationPortCreate(K_IO_MAIN_PORT_DEFAULT);
            let mut disp_notifier: IoObject = 0;
            if !disp_port.is_null() {
                let matching = IOServiceMatching(DISPLAY_WRANGLER.as_ptr().cast());
                let wrangler =
                    if matching.is_null() { 0 } else { IOServiceGetMatchingService(K_IO_MAIN_PORT_DEFAULT, matching) };
                if wrangler != 0 {
                    let ok = IOServiceAddInterestNotification(
                        disp_port,
                        wrangler,
                        K_IO_GENERAL_INTEREST.as_ptr().cast(),
                        power_callback,
                        std::ptr::null_mut(),
                        &mut disp_notifier,
                    );
                    if ok == 0 {
                        CFRunLoopAddSource(rl, IONotificationPortGetRunLoopSource(disp_port), kCFRunLoopDefaultMode);
                    }
                    IOObjectRelease(wrangler);
                }
            }

            // Safety net on Apple Silicon Macs where display-only sleep may not wake IODisplayWrangler.
            let timer = CFRunLoopTimerCreate(
                kCFAllocatorDefault,
                CFAbsoluteTimeGetCurrent() + 2.0,
                2.0,
                0,
                0,
                poll_timer,
                std::ptr::null_mut(),
            );
            if !timer.is_null() {
                CFRunLoopAddTimer(rl, timer, kCFRunLoopDefaultMode);
            }

            CFRunLoopRun();

            ROOT_PORT.store(0, Ordering::Relaxed);
            if !timer.is_null() {
                CFRelease(timer);
            }
            if disp_notifier != 0 {
                IOObjectRelease(disp_notifier);
            }
            if !disp_port.is_null() {
                IONotificationPortDestroy(disp_port);
            }
            if sys_notifier != 0 {
                IODeregisterForSystemPower(&mut sys_notifier);
            }
            if !sys_port.is_null() {
                IONotificationPortDestroy(sys_port);
            }
            if root_port != 0 {
                IOServiceClose(root_port);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::resolve_display_awake;

    #[test]
    fn resolve_display_awake_handles_empty_and_null_main_display() {
        assert!(!resolve_display_awake(true, &[], 0, |_| false));
        assert!(!resolve_display_awake(true, &[true, true], 1, |_| false));
        assert!(resolve_display_awake(true, &[true, false], 1, |_| true));
        assert!(!resolve_display_awake(false, &[], 0, |_| false));
        assert!(resolve_display_awake(false, &[], 42, |_| false));
        assert!(!resolve_display_awake(false, &[], 42, |_| true));
    }
}
