//! Which program is in front, so a look can switch on for a game or an app (`looks[].programs`), and which
//! programs have a window open, to choose one from.
//!
//! Privacy: nothing is looked at unless a look names a program. Then only the front window's executable name
//! is read, four times a second, and only the latest is kept, in memory. Neither it nor a window title is
//! ever logged or written down; titles are read only to answer a `programs` request over the control pipe.

use std::time::{Duration, Instant};
use uncoil_core::ipc::Program;

/// How often to look at the front window. A change counts once two looks in a row agree, so switching through
/// windows with Alt+Tab doesn't run the lights through every look on the way.
const LOOK_EVERY: Duration = Duration::from_millis(250);

/// The program in front, once it has stayed there for two looks.
#[derive(Default)]
pub struct Front {
    program: Option<String>,
    candidate: Option<String>,
    last: Option<Instant>,
}

impl Front {
    pub fn program(&self) -> Option<&str> {
        self.program.as_deref()
    }

    /// Look again if it is time to. `wanted`: some look waits for a program; without one, forget what was in
    /// front. Returns whether the program changed.
    pub fn follow(&mut self, wanted: bool, now: Instant) -> bool {
        if !wanted {
            let had = self.program.is_some();
            *self = Front::default();
            return had;
        }
        if self.last.is_some_and(|t| now.duration_since(t) < LOOK_EVERY) {
            return false;
        }
        self.last = Some(now);
        self.saw(front_program())
    }

    /// One look's answer. `None` (no window in front for a moment, the lock screen, a UAC prompt) keeps what
    /// was there.
    fn saw(&mut self, program: Option<String>) -> bool {
        let Some(p) = program else { return false };
        let settled = self.candidate.as_ref() == Some(&p);
        let changed = settled && self.program.as_ref() != Some(&p);
        if changed {
            self.program = Some(p.clone());
        }
        self.candidate = Some(p);
        changed
    }
}

#[cfg(windows)]
mod win {
    use super::Program;
    use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, FindWindowExW, GetForegroundWindow, GetWindow, GetWindowTextW, GetWindowThreadProcessId,
        IsWindowVisible, GW_OWNER,
    };

    /// Store apps' windows belong to this host; the app itself is a window inside.
    const STORE_HOST: &str = "ApplicationFrameHost.exe";

    fn pid_of(window: HWND) -> u32 {
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(window, &mut pid) };
        pid
    }

    /// A process's executable name. A process that can't be opened (some protected games) is found in a
    /// process snapshot instead.
    fn exe_of(pid: u32) -> Option<String> {
        if pid == 0 {
            return None;
        }
        let mut path = [0u16; 1024];
        let mut len = path.len() as u32;
        let ok = unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                false
            } else {
                let ok = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len) != 0;
                CloseHandle(process);
                ok
            }
        };
        if !ok {
            return crate::conflicts::processes().into_iter().find(|(p, _)| *p == pid).map(|(_, name)| name);
        }
        String::from_utf16_lossy(&path[..len as usize]).rsplit('\\').next().map(String::from)
    }

    /// The program a window belongs to.
    fn program_of(window: HWND) -> Option<String> {
        let exe = exe_of(pid_of(window))?;
        if !exe.eq_ignore_ascii_case(STORE_HOST) {
            return Some(exe);
        }
        let class: Vec<u16> = "Windows.UI.Core.CoreWindow\0".encode_utf16().collect();
        let inner = unsafe { FindWindowExW(window, std::ptr::null_mut(), class.as_ptr(), std::ptr::null()) };
        if inner.is_null() {
            return None;
        }
        exe_of(pid_of(inner))
    }

    pub fn front_program() -> Option<String> {
        let window = unsafe { GetForegroundWindow() };
        if window.is_null() {
            return None;
        }
        program_of(window)
    }

    pub fn open_programs() -> Vec<Program> {
        unsafe extern "system" fn each(window: HWND, list: LPARAM) -> i32 {
            // SAFETY: `list` is the Vec below, which outlives the EnumWindows call that passes it here.
            let list = unsafe { &mut *(list as *mut Vec<HWND>) };
            if unsafe { IsWindowVisible(window) != 0 && GetWindow(window, GW_OWNER).is_null() } {
                list.push(window);
            }
            1
        }
        let mut windows: Vec<HWND> = vec![];
        unsafe { EnumWindows(Some(each), &mut windows as *mut Vec<HWND> as LPARAM) };
        let mut out: Vec<Program> = vec![];
        for w in windows {
            let mut text = [0u16; 256];
            let n = unsafe { GetWindowTextW(w, text.as_mut_ptr(), text.len() as i32) };
            if n <= 0 {
                continue;
            }
            let Some(exe) = program_of(w) else { continue };
            // the first window of each program is its topmost
            if !out.iter().any(|p| p.exe.eq_ignore_ascii_case(&exe)) {
                out.push(Program { exe, title: String::from_utf16_lossy(&text[..n as usize]) });
            }
        }
        out.sort_by_key(|p| p.exe.to_lowercase());
        out
    }
}

/// The executable name of the program in front.
fn front_program() -> Option<String> {
    #[cfg(windows)]
    return win::front_program();
    #[cfg(not(windows))]
    None
}

/// Programs with a window open now, one entry each, by name.
pub fn open_programs() -> Vec<Program> {
    #[cfg(windows)]
    return win::open_programs();
    #[cfg(not(windows))]
    vec![]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_counts_once_it_stays_in_front() {
        let mut f = Front::default();
        let some = |s: &str| Some(s.to_string());
        assert!(!f.saw(some("game.exe")), "first look");
        assert!(f.saw(some("game.exe")), "second look agrees");
        assert!(!f.saw(some("game.exe")), "no news");
        // Alt+Tab past other windows and back
        assert!(!f.saw(some("a.exe")) && !f.saw(some("b.exe")) && !f.saw(None) && !f.saw(some("game.exe")));
        assert_eq!(f.program(), Some("game.exe"));
        assert!(!f.saw(some("a.exe")) && f.saw(some("a.exe")));
        assert_eq!(f.program(), Some("a.exe"));
    }

    #[test]
    fn nothing_is_kept_when_no_look_waits_for_a_program() {
        let mut f = Front::default();
        f.saw(Some("game.exe".into()));
        f.saw(Some("game.exe".into()));
        assert!(f.follow(false, Instant::now()), "forgetting it is a change");
        assert!(f.program().is_none() && f.candidate.is_none());
        assert!(!f.follow(false, Instant::now()));
    }

    /// What Windows says is in front right now. Needs a desktop someone is signed in to:
    /// `cargo test -p uncoild front -- --ignored --nocapture`
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn the_program_in_front_is_one_with_a_window() {
        let front = front_program().expect("a window in front");
        let open = open_programs();
        println!(
            "{} programs with a window; the one in front is listed: {}",
            open.len(),
            open.iter().any(|p| p.exe == front)
        );
        assert!(!front.contains('\\') && !front.is_empty());
        let mut f = Front::default();
        let t = Instant::now();
        assert!(!f.follow(true, t) && !f.follow(true, t + LOOK_EVERY / 2), "too soon to look again");
        assert!(f.follow(true, t + LOOK_EVERY));
        assert!(f.program().is_some());
    }

    /// Windows' own answer: whatever is open has a bare executable name and a title.
    #[cfg(windows)]
    #[test]
    fn open_programs_have_names_and_titles() {
        for p in open_programs() {
            assert!(!p.exe.contains('\\') && !p.exe.is_empty() && !p.title.is_empty());
        }
    }
}
