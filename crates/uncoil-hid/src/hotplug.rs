//! Windows' own notice that a HID device was plugged in or removed, so the daemon only lists the bus when
//! something changed. Listing it opens every HID device on the PC and reads its strings: about half a second
//! on the maintainer's PC (66 HID collections).

use std::sync::atomic::{AtomicU32, Ordering};

static CHANGES: AtomicU32 = AtomicU32::new(0);

/// Goes up each time a HID device arrives or leaves (several times per device: one per collection).
pub fn changes() -> u32 {
    CHANGES.load(Ordering::Relaxed)
}

/// Ask to be told, for the life of the process. `false`: not available, so the caller has to look by itself.
pub fn watch() -> bool {
    #[cfg(windows)]
    {
        win::watch()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(windows)]
mod win {
    use super::CHANGES;
    use std::sync::atomic::Ordering;
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        CM_Register_Notification, CM_NOTIFY_ACTION, CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER, CM_NOTIFY_FILTER_0,
        CM_NOTIFY_FILTER_0_0, CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE, CR_SUCCESS, HCMNOTIFICATION,
    };
    use windows_sys::Win32::Devices::HumanInterfaceDevice::GUID_DEVINTERFACE_HID;

    /// Runs on a system thread: only count, and never block. Always ERROR_SUCCESS (0).
    unsafe extern "system" fn changed(
        _: HCMNOTIFICATION,
        _: *const core::ffi::c_void,
        _: CM_NOTIFY_ACTION,
        _: *const CM_NOTIFY_EVENT_DATA,
        _: u32,
    ) -> u32 {
        CHANGES.fetch_add(1, Ordering::Relaxed);
        0
    }

    pub fn watch() -> bool {
        let filter = CM_NOTIFY_FILTER {
            cbSize: std::mem::size_of::<CM_NOTIFY_FILTER>() as u32,
            Flags: 0,
            FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
            Reserved: 0,
            u: CM_NOTIFY_FILTER_0 { DeviceInterface: CM_NOTIFY_FILTER_0_0 { ClassGuid: GUID_DEVINTERFACE_HID } },
        };
        // never unregistered: it lasts as long as the process
        let mut handle: HCMNOTIFICATION = Default::default();
        unsafe { CM_Register_Notification(&filter, std::ptr::null(), Some(changed), &mut handle) == CR_SUCCESS }
    }
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn windows_accepts_the_registration() {
        assert!(super::watch());
    }
}
