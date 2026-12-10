//! Minimal, auditable Win32 FFI shims that `winsafe` either omits or marks `unsafe`.
//!
//! Keeping these two trivial calls isolated in a zero-dependency crate lets `quany`, `quany-cli`,
//! and `quany-protocol` remain `#![forbid(unsafe_code)]` without spawning `powershell.exe` at
//! runtime (which triggers antivirus behavioral heuristics such as Kaspersky PDM).

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;

    const SHCNE_ASSOCCHANGED: i32 = 0x0800_0000;
    const SHCNF_IDLIST: u32 = 0x0000;
    const SHCNF_FLUSH: u32 = 0x1000;
    const WM_CLOSE: u32 = 0x0010;

    #[link(name = "shell32")]
    extern "system" {
        fn SHChangeNotify(
            w_event_id: i32,
            u_flags: u32,
            dw_item1: *const c_void,
            dw_item2: *const c_void,
        );
    }

    #[link(name = "user32")]
    extern "system" {
        fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
    }

    pub fn notify_shell_associations_changed() {
        // SAFETY: `SHCNE_ASSOCCHANGED` with `SHCNF_IDLIST | SHCNF_FLUSH` explicitly takes null
        // item pointers per Microsoft documentation and performs no pointer dereference.
        unsafe {
            SHChangeNotify(
                SHCNE_ASSOCCHANGED,
                SHCNF_IDLIST | SHCNF_FLUSH,
                std::ptr::null(),
                std::ptr::null(),
            );
        }
    }

    pub fn post_wm_close(hwnd: isize) -> bool {
        if hwnd == 0 {
            return false;
        }
        // SAFETY: `PostMessageW` validates the window handle inside the Win32 kernel and `WM_CLOSE`
        // takes zeroed wParam/lParam with no memory pointers.
        unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) != 0 }
    }
}

/// Ask Windows Explorer to refresh its file-association cache.
pub fn notify_shell_associations_changed() {
    #[cfg(windows)]
    imp::notify_shell_associations_changed();
}

/// Post a graceful `WM_CLOSE` to a top-level window handle. Returns `true` if queued.
pub fn post_wm_close(hwnd: isize) -> bool {
    #[cfg(windows)]
    {
        imp::post_wm_close(hwnd)
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_hwnd_is_rejected_without_calling_post_message() {
        assert!(!post_wm_close(0));
    }

    #[test]
    fn shell_association_notify_completes_cleanly() {
        notify_shell_associations_changed();
    }
}
