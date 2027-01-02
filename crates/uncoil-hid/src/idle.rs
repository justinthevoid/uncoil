//! Time since the last user input (whole-PC via [`since_last_input`], or mouse-only via [`MouseActivity`]),
//! without hooks, coordinates, deltas, button states, key data, or extra permissions. Used to avoid polling
//! awake wireless receivers while the user is active and to catch a wireless mouse sleeping while typing.

use std::time::Duration;

/// Elapsed time since the last user input event, or `None` when the OS cannot report it.
pub fn since_last_input() -> Option<Duration> {
    #[cfg(windows)]
    {
        win::since_last_input()
    }
    #[cfg(target_os = "macos")]
    {
        mac::since_last_input()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        None
    }
}

/// Mouse-only activity tracker for wireless receivers (`connection = "dongle"` mice).
///
/// On Windows this registers a process-wide, reference-counted `RIM_TYPEMOUSE` Raw Input sink that reads
/// only `RAWINPUTHEADER` (`RID_HEADER`) to update a monotonic timestamp and never fetches motion or button
/// payloads. On macOS it queries `CGEventSourceSecondsSinceLastEventType` for mouse event types only, with
/// no background thread or extra permissions.
pub struct MouseActivity {
    #[cfg(windows)]
    watcher: Option<std::sync::Arc<win::MouseWatcher>>,
}

impl MouseActivity {
    /// Start tracking mouse-only activity. Returns `None` if unavailable on this platform or refused by the OS.
    pub fn start() -> Option<MouseActivity> {
        #[cfg(windows)]
        {
            win::acquire_mouse_watcher().map(|watcher| MouseActivity { watcher: Some(watcher) })
        }
        #[cfg(target_os = "macos")]
        {
            Some(MouseActivity {})
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            None
        }
    }

    /// Elapsed time since the last mouse event (or since tracking started on Windows), or `None` if unavailable.
    pub fn since_last_activity(&self) -> Option<Duration> {
        #[cfg(windows)]
        {
            self.watcher.as_ref().map(|w| w.elapsed())
        }
        #[cfg(target_os = "macos")]
        {
            mac::since_last_mouse_event()
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            None
        }
    }
}

#[cfg(windows)]
impl Drop for MouseActivity {
    fn drop(&mut self) {
        if let Some(w) = self.watcher.take() {
            win::release_mouse_watcher(w);
        }
    }
}

/// Difference between two 32-bit `GetTickCount` values, handling the 49.7-day wraparound and treating
/// slight negative skew as zero.
#[cfg(any(windows, test))]
fn elapsed_tick_ms(now: u32, last: u32) -> u32 {
    let diff = now.wrapping_sub(last);
    if diff > i32::MAX as u32 {
        0
    } else {
        diff
    }
}

/// Monotonic timestamp of the last mouse event, storing only an elapsed millisecond offset from `origin`.
#[cfg(any(windows, test))]
struct MouseStamp {
    origin: std::time::Instant,
    last_ms: std::sync::atomic::AtomicU64,
}

#[cfg(any(windows, test))]
impl MouseStamp {
    fn new(origin: std::time::Instant) -> Self {
        Self { origin, last_ms: std::sync::atomic::AtomicU64::new(0) }
    }

    fn record_at(&self, now: std::time::Instant) {
        let ms = now.saturating_duration_since(self.origin).as_millis().min(u64::MAX as u128) as u64;
        self.last_ms.store(ms, std::sync::atomic::Ordering::Relaxed);
    }

    fn elapsed_at(&self, now: std::time::Instant) -> Duration {
        let now_ms = now.saturating_duration_since(self.origin).as_millis().min(u64::MAX as u128) as u64;
        let last_ms = self.last_ms.load(std::sync::atomic::Ordering::Relaxed);
        Duration::from_millis(now_ms.saturating_sub(last_ms))
    }

    #[cfg(windows)]
    fn record(&self) {
        self.record_at(std::time::Instant::now());
    }

    #[cfg(windows)]
    fn elapsed(&self) -> Duration {
        self.elapsed_at(std::time::Instant::now())
    }
}

#[cfg(windows)]
mod win {
    use super::{elapsed_tick_ms, MouseStamp};
    use std::cell::RefCell;
    use std::sync::mpsc::Sender;
    use std::sync::{Arc, Mutex, Weak};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    use windows_sys::Win32::UI::Input::{
        GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RIDEV_INPUTSINK,
        RIDEV_REMOVE, RID_HEADER, RIM_TYPEMOUSE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, PostThreadMessageW,
        RegisterClassW, HWND_MESSAGE, MSG, WM_INPUT, WM_QUIT, WNDCLASSW,
    };

    pub fn since_last_input() -> Option<Duration> {
        let mut info = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        if unsafe { GetLastInputInfo(&mut info) } == 0 {
            return None;
        }
        let now = unsafe { GetTickCount() };
        Some(Duration::from_millis(u64::from(elapsed_tick_ms(now, info.dwTime))))
    }

    /// Process-wide singleton behind a mutex so multiple dongle mice share the single per-process
    /// Raw Input registration for `(0x01, 0x02)` and `RIDEV_REMOVE` is serialized against new starts.
    static MOUSE_WATCHER: Mutex<Option<Weak<MouseWatcher>>> = Mutex::new(None);

    thread_local! {
        static STAMP: RefCell<Option<Arc<MouseStamp>>> = const { RefCell::new(None) };
    }

    struct StampGuard;
    impl Drop for StampGuard {
        fn drop(&mut self) {
            STAMP.with(|s| *s.borrow_mut() = None);
        }
    }

    pub struct MouseWatcher {
        thread_id: u32,
        handle: Option<std::thread::JoinHandle<()>>,
        stamp: Arc<MouseStamp>,
    }

    impl MouseWatcher {
        fn start() -> Option<Self> {
            let stamp = Arc::new(MouseStamp::new(Instant::now()));
            let thread_stamp = stamp.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            let handle =
                std::thread::Builder::new().name("mouse-activity".into()).spawn(move || run(thread_stamp, tx)).ok()?;
            match rx.recv() {
                Ok(Some(thread_id)) => Some(Self { thread_id, handle: Some(handle), stamp }),
                _ => {
                    let _ = handle.join();
                    None
                }
            }
        }

        pub fn elapsed(&self) -> Duration {
            self.stamp.elapsed()
        }
    }

    impl Drop for MouseWatcher {
        fn drop(&mut self) {
            unsafe {
                PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0);
            }
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    pub fn acquire_mouse_watcher() -> Option<Arc<MouseWatcher>> {
        let mut slot = match MOUSE_WATCHER.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if let Some(existing) = slot.as_ref().and_then(Weak::upgrade) {
            return Some(existing);
        }
        let created = Arc::new(MouseWatcher::start()?);
        *slot = Some(Arc::downgrade(&created));
        Some(created)
    }

    pub fn release_mouse_watcher(w: Arc<MouseWatcher>) {
        let mut slot = match MOUSE_WATCHER.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        // Only the last handle unregisters Raw Input, and doing it while holding MOUSE_WATCHER prevents a
        // concurrent acquire_mouse_watcher() from registering a new window before RIDEV_REMOVE runs.
        if let Ok(inner) = Arc::try_unwrap(w) {
            *slot = None;
            drop(inner);
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn device(flags: u32, hwnd: HWND) -> RAWINPUTDEVICE {
        // generic desktop page, mouse usage
        RAWINPUTDEVICE { usUsagePage: 0x01, usUsage: 0x02, dwFlags: flags, hwndTarget: hwnd }
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if msg == WM_INPUT {
            let mut header: RAWINPUTHEADER = std::mem::zeroed();
            let mut size = std::mem::size_of::<RAWINPUTHEADER>() as u32;
            let got = GetRawInputData(
                lparam as HRAWINPUT,
                RID_HEADER,
                (&mut header as *mut RAWINPUTHEADER).cast(),
                &mut size,
                std::mem::size_of::<RAWINPUTHEADER>() as u32,
            );
            if got != u32::MAX
                && got as usize >= std::mem::size_of::<RAWINPUTHEADER>()
                && header.dwType == RIM_TYPEMOUSE
            {
                STAMP.with(|s| {
                    if let Some(stamp) = s.borrow().as_ref() {
                        stamp.record();
                    }
                });
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    fn run(stamp: Arc<MouseStamp>, ready: Sender<Option<u32>>) {
        STAMP.with(|s| *s.borrow_mut() = Some(stamp));
        let _guard = StampGuard;
        unsafe {
            let class = wide("UncoilMouseActivity");
            let hinst = GetModuleHandleW(std::ptr::null());
            let mut wc: WNDCLASSW = std::mem::zeroed();
            wc.lpfnWndProc = Some(wndproc);
            wc.hInstance = hinst;
            wc.lpszClassName = class.as_ptr();
            // fails harmlessly when a previous watcher already registered the class
            RegisterClassW(&wc);
            let title = wide("uncoil mouse");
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
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::time::Duration;

    const K_CG_EVENT_SOURCE_STATE_HID_SYSTEM_STATE: i32 = 1;
    const K_CG_ANY_INPUT_EVENT_TYPE: u32 = u32::MAX;
    const MOUSE_EVENT_TYPES: [u32; 11] = [
        1,  // kCGEventLeftMouseDown (NX_LMOUSEDOWN)
        2,  // kCGEventLeftMouseUp (NX_LMOUSEUP)
        3,  // kCGEventRightMouseDown (NX_RMOUSEDOWN)
        4,  // kCGEventRightMouseUp (NX_RMOUSEUP)
        5,  // kCGEventMouseMoved (NX_MOUSEMOVED)
        6,  // kCGEventLeftMouseDragged (NX_LMOUSEDRAGGED)
        7,  // kCGEventRightMouseDragged (NX_RMOUSEDRAGGED)
        22, // kCGEventScrollWheel (NX_SCROLLWHEELMOVED)
        25, // kCGEventOtherMouseDown (NX_OMOUSEDOWN)
        26, // kCGEventOtherMouseUp (NX_OMOUSEUP)
        27, // kCGEventOtherMouseDragged (NX_OMOUSEDRAGGED)
    ];

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventSourceSecondsSinceLastEventType(state_id: i32, event_type: u32) -> f64;
    }

    pub fn since_last_input() -> Option<Duration> {
        let secs = unsafe {
            CGEventSourceSecondsSinceLastEventType(K_CG_EVENT_SOURCE_STATE_HID_SYSTEM_STATE, K_CG_ANY_INPUT_EVENT_TYPE)
        };
        if !secs.is_finite() || secs < 0.0 {
            return None;
        }
        Some(Duration::from_secs_f64(secs.min(f64::from(u32::MAX))))
    }

    pub fn since_last_mouse_event() -> Option<Duration> {
        let mut best: Option<f64> = None;
        for event_type in MOUSE_EVENT_TYPES {
            let secs =
                unsafe { CGEventSourceSecondsSinceLastEventType(K_CG_EVENT_SOURCE_STATE_HID_SYSTEM_STATE, event_type) };
            if secs.is_finite() && secs >= 0.0 {
                best = Some(best.map_or(secs, |cur| cur.min(secs)));
            }
        }
        best.map(|secs| Duration::from_secs_f64(secs.min(f64::from(u32::MAX))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tick_elapsed_handles_normal_wrap_and_skew() {
        assert_eq!(elapsed_tick_ms(1500, 1000), 500);
        assert_eq!(elapsed_tick_ms(100, u32::MAX - 50), 151);
        assert_eq!(elapsed_tick_ms(1000, 1005), 0);
    }

    #[test]
    fn mouse_stamp_tracks_monotonic_elapsed_and_resets_on_record() {
        let t0 = std::time::Instant::now();
        let stamp = MouseStamp::new(t0);
        assert_eq!(stamp.elapsed_at(t0), Duration::ZERO);
        assert_eq!(stamp.elapsed_at(t0 + Duration::from_millis(1250)), Duration::from_millis(1250));
        stamp.record_at(t0 + Duration::from_millis(1000));
        assert_eq!(stamp.elapsed_at(t0 + Duration::from_millis(1250)), Duration::from_millis(250));
        assert_eq!(stamp.elapsed_at(t0 + Duration::from_millis(900)), Duration::ZERO);
    }

    #[test]
    fn since_last_input_and_mouse_activity_do_not_panic() {
        let elapsed = since_last_input();
        let mouse = MouseActivity::start();
        let mouse_elapsed = mouse.as_ref().and_then(MouseActivity::since_last_activity);
        #[cfg(target_os = "macos")]
        {
            assert!(elapsed.is_some());
            assert!(mouse_elapsed.is_some());
        }
        let _ = (elapsed, mouse_elapsed);
    }

    #[cfg(windows)]
    #[test]
    fn mouse_activity_registers_and_stops_cleanly() {
        let first = MouseActivity::start().expect("first mouse activity registration");
        let second = MouseActivity::start().expect("shared mouse activity registration");
        assert!(first.since_last_activity().is_some());
        assert!(second.since_last_activity().is_some());
        drop(first);
        assert!(second.since_last_activity().is_some());
        drop(second);
        let third = MouseActivity::start().expect("re-registered mouse activity");
        assert!(third.since_last_activity().is_some());
        drop(third);
    }
}
