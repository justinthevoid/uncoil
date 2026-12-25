//! The daemon measures its own footprint so the GUI can show it as data (lightness is the pitch).

use std::time::Instant;

pub struct SelfStat {
    last_cpu_s: f64,
    last_at: Instant,
    pub exe_bytes: u64,
}

impl SelfStat {
    pub fn new() -> Self {
        let exe_bytes = std::env::current_exe().and_then(std::fs::metadata).map(|m| m.len()).unwrap_or(0);
        SelfStat { last_cpu_s: cpu_seconds(), last_at: Instant::now(), exe_bytes }
    }

    /// (private memory in bytes, CPU % of one core since the previous call)
    pub fn sample(&mut self) -> (u64, f32) {
        let cpu = cpu_seconds();
        let wall = self.last_at.elapsed().as_secs_f64().max(1e-3);
        let pct = ((cpu - self.last_cpu_s) / wall * 100.0) as f32;
        self.last_cpu_s = cpu;
        self.last_at = Instant::now();
        (private_bytes(), pct.max(0.0))
    }
}

#[cfg(windows)]
fn private_bytes() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    unsafe {
        let mut c: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut c as *mut _ as *mut _, c.cb) != 0 {
            c.PrivateUsage as u64
        } else {
            0
        }
    }
}

#[cfg(windows)]
fn cpu_seconds() -> f64 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    unsafe {
        let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut c, mut e, mut k, mut u) = (z, z, z, z);
        if GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) == 0 {
            return 0.0;
        }
        let t = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 1e7;
        t(k) + t(u)
    }
}

#[cfg(target_os = "macos")]
fn private_bytes() -> u64 {
    extern "C" {
        fn proc_pid_rusage(pid: libc::c_int, flavor: libc::c_int, buffer: *mut libc::rusage_info_t) -> libc::c_int;
    }
    let mut info: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
    let rc = unsafe {
        proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V4, (&mut info as *mut libc::rusage_info_v4).cast())
    };
    if rc == 0 {
        info.ri_phys_footprint
    } else {
        0
    }
}

#[cfg(target_os = "macos")]
fn cpu_seconds() -> f64 {
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) } != 0 {
        return 0.0;
    }
    let tv = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
    tv(ru.ru_utime) + tv(ru.ru_stime)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn private_bytes() -> u64 {
    0
}

#[cfg(not(any(windows, target_os = "macos")))]
fn cpu_seconds() -> f64 {
    0.0
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn reports_nonzero_footprint() {
        assert!(private_bytes() > 0);
        let mut s = SelfStat::new();
        let (mem, cpu) = s.sample();
        assert!(mem > 0);
        assert!(cpu >= 0.0);
    }
}
