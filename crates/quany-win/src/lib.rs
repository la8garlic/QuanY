//! Minimal Win32 FFI shims. The named-pipe feature integrates with Tokio.

#[cfg(all(windows, feature = "named-pipe"))]
mod named_pipe;
#[cfg(all(windows, feature = "named-pipe"))]
pub use named_pipe::create_user_named_pipe;

#[cfg(windows)]
mod imp {
    use std::{ffi::c_void, io, os::windows::ffi::OsStrExt, ptr};

    const SHCNE_ASSOCCHANGED: i32 = 0x0800_0000;
    const SHCNF_IDLIST: u32 = 0;
    const SHCNF_FLUSH: u32 = 0x1000;
    const WM_CLOSE: u32 = 0x0010;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: u32 = 9;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
    const THREAD_SUSPEND_RESUME: u32 = 0x0002;
    const THREAD_QUERY_LIMITED_INFORMATION: u32 = 0x0800;
    const TH32CS_SNAPTHREAD: u32 = 0x00000004;

    #[repr(C)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct WindowPlacement {
        length: u32,
        flags: u32,
        show_cmd: u32,
        min_position: Point,
        max_position: Point,
        normal_position: Rect,
    }

    #[repr(C)]
    struct BasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    struct ExtendedLimitInformation {
        basic_limit_information: BasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[repr(C)]
    #[cfg(feature = "named-pipe")]
    struct SidAndAttributes {
        sid: *mut c_void,
        attributes: u32,
    }

    #[repr(C)]
    struct ThreadEntry32 {
        size: u32,
        usage: u32,
        thread_id: u32,
        owner_process_id: u32,
        base_priority: i32,
        delta_priority: i32,
        flags: u32,
    }

    #[link(name = "shell32")]
    extern "system" {
        fn SHChangeNotify(event_id: i32, flags: u32, item1: *const c_void, item2: *const c_void);
    }

    #[link(name = "user32")]
    extern "system" {
        fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
        fn SetWindowPos(
            hwnd: isize,
            insert_after: isize,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
        fn GetWindowPlacement(hwnd: isize, placement: *mut WindowPlacement) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> isize;
        fn SetInformationJobObject(job: isize, class: u32, info: *const c_void, length: u32)
            -> i32;
        fn AssignProcessToJobObject(job: isize, process: isize) -> i32;
        fn CloseHandle(handle: isize) -> i32;
        fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> isize;
        fn Thread32First(snapshot: isize, entry: *mut ThreadEntry32) -> i32;
        fn Thread32Next(snapshot: isize, entry: *mut ThreadEntry32) -> i32;
        fn OpenThread(access: u32, inherit: i32, thread_id: u32) -> isize;
        fn GetProcessId(process: isize) -> u32;
        fn GetProcessIdOfThread(thread: isize) -> u32;
        fn ResumeThread(thread: isize) -> u32;
        #[cfg(feature = "named-pipe")]
        fn GetCurrentProcess() -> isize;
        fn WaitNamedPipeW(name: *const u16, timeout_ms: u32) -> i32;
    }

    #[cfg(feature = "named-pipe")]
    #[link(name = "advapi32")]
    extern "system" {
        fn OpenProcessToken(process: isize, access: u32, token: *mut isize) -> i32;
        fn GetTokenInformation(
            token: isize,
            class: u32,
            info: *mut c_void,
            length: u32,
            needed: *mut u32,
        ) -> i32;
    }

    struct OwnedHandle(isize);

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            // SAFETY: this wrapper owns a valid kernel handle until Drop.
            unsafe { CloseHandle(self.0) };
        }
    }

    pub fn notify_shell_associations_changed() {
        // SAFETY: these flags document that both item pointers are intentionally null.
        unsafe {
            SHChangeNotify(
                SHCNE_ASSOCCHANGED,
                SHCNF_IDLIST | SHCNF_FLUSH,
                ptr::null(),
                ptr::null(),
            )
        };
    }

    pub fn post_wm_close(hwnd: isize) -> bool {
        hwnd != 0 && unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) != 0 }
    }

    pub fn set_window_pos_top_noactivate(hwnd: isize) -> bool {
        hwnd != 0
            && unsafe {
                SetWindowPos(
                    hwnd,
                    0,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                ) != 0
            }
    }

    pub fn get_window_placement_normal_rect(hwnd: isize) -> Option<(i32, i32, i32, i32)> {
        if hwnd == 0 {
            return None;
        }
        let mut placement = WindowPlacement {
            length: std::mem::size_of::<WindowPlacement>() as u32,
            flags: 0,
            show_cmd: 0,
            min_position: Point { x: 0, y: 0 },
            max_position: Point { x: 0, y: 0 },
            normal_position: Rect {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
        };
        // SAFETY: the structure is correctly sized and writable for this call.
        if unsafe { GetWindowPlacement(hwnd, &mut placement) } == 0 {
            None
        } else {
            let r = placement.normal_position;
            Some((r.left, r.top, r.right, r.bottom))
        }
    }

    pub struct ProcessJob {
        handle: OwnedHandle,
    }

    impl ProcessJob {
        pub fn new() -> io::Result<Self> {
            // SAFETY: null attributes and name request an unnamed job with default security.
            let raw = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
            if raw == 0 {
                return Err(io::Error::last_os_error());
            }
            let handle = OwnedHandle(raw);
            let mut info: ExtendedLimitInformation = unsafe { std::mem::zeroed() };
            info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: info is a correctly sized JOB_OBJECT_EXTENDED_LIMIT_INFORMATION structure.
            let ok = unsafe {
                SetInformationJobObject(
                    handle.0,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                    &info as *const _ as *const c_void,
                    std::mem::size_of::<ExtendedLimitInformation>() as u32,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { handle })
        }

        fn assign_raw_handle(&self, process_handle: isize) -> io::Result<()> {
            // SAFETY: the caller supplies a process handle and this object owns a live job handle.
            if unsafe { AssignProcessToJobObject(self.handle.0, process_handle) } == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        }

        pub fn assign_suspended_raw_handle(&self, process_handle: isize) -> io::Result<()> {
            self.assign_raw_handle(process_handle)?;
            resume_primary_thread(process_handle)
        }
    }

    fn resume_primary_thread(process_handle: isize) -> io::Result<()> {
        const INVALID_HANDLE_VALUE: isize = -1;
        const STILL_ACTIVE_SUSPEND_COUNT: u32 = u32::MAX;

        // A CREATE_SUSPENDED process cannot create another thread before its primary thread
        // runs. The snapshot therefore contains its one suspended startup thread.
        let process_id = unsafe { GetProcessId(process_handle) };
        if process_id == 0 {
            return Err(io::Error::last_os_error());
        }
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let snapshot = OwnedHandle(snapshot);
        let mut entry = ThreadEntry32 {
            size: std::mem::size_of::<ThreadEntry32>() as u32,
            usage: 0,
            thread_id: 0,
            owner_process_id: 0,
            base_priority: 0,
            delta_priority: 0,
            flags: 0,
        };
        // SAFETY: entry is initialized with the documented THREADENTRY32 size and remains writable.
        if unsafe { Thread32First(snapshot.0, &mut entry) } == 0 {
            return Err(io::Error::last_os_error());
        }
        loop {
            if entry.owner_process_id == process_id {
                // SAFETY: the thread id came from the system snapshot; this grants only query and
                // resume rights needed to verify and resume the suspended startup thread.
                let thread = unsafe {
                    OpenThread(
                        THREAD_QUERY_LIMITED_INFORMATION | THREAD_SUSPEND_RESUME,
                        0,
                        entry.thread_id,
                    )
                };
                if thread == 0 {
                    return Err(io::Error::last_os_error());
                }
                let thread = OwnedHandle(thread);
                if unsafe { GetProcessIdOfThread(thread.0) } != process_id {
                    return Err(io::Error::other(
                        "The suspended startup thread belongs to a different process",
                    ));
                }
                // Newly created suspended processes have one suspend count. Refuse to leave an
                // unexpectedly multiply-suspended thread half-started; caller terminates it.
                let previous = unsafe { ResumeThread(thread.0) };
                if previous == STILL_ACTIVE_SUSPEND_COUNT {
                    return Err(io::Error::last_os_error());
                }
                if previous != 1 {
                    return Err(io::Error::other(
                        "The startup thread did not have the expected suspend count",
                    ));
                }
                return Ok(());
            }
            entry.size = std::mem::size_of::<ThreadEntry32>() as u32;
            // SAFETY: entry remains valid for enumeration; false indicates the snapshot ended.
            if unsafe { Thread32Next(snapshot.0, &mut entry) } == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "The suspended process startup thread was not found",
                ));
            }
        }
    }

    #[cfg(feature = "named-pipe")]
    fn token_user_sid(token: isize) -> io::Result<(Vec<usize>, *mut c_void)> {
        const TOKEN_USER: u32 = 1;
        const ERROR_INSUFFICIENT_BUFFER: i32 = 122;
        let mut needed = 0;
        // SAFETY: null buffer with zero length requests the required buffer size.
        let ok = unsafe { GetTokenInformation(token, TOKEN_USER, ptr::null_mut(), 0, &mut needed) };
        if ok != 0 || io::Error::last_os_error().raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER) {
            return Err(io::Error::last_os_error());
        }
        let word_size = std::mem::size_of::<usize>();
        let byte_len = needed as usize;
        let words = byte_len.div_ceil(word_size);
        let mut storage = vec![0usize; words];
        // SAFETY: storage is writable, usize-aligned, and at least `needed` bytes long.
        if unsafe {
            GetTokenInformation(
                token,
                TOKEN_USER,
                storage.as_mut_ptr().cast(),
                needed,
                &mut needed,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: TokenUser begins with SID_AND_ATTRIBUTES as documented by Windows.
        let user = unsafe { &*(storage.as_ptr().cast::<SidAndAttributes>()) };
        Ok((storage, user.sid))
    }

    #[cfg(feature = "named-pipe")]
    pub(super) fn current_user_sid() -> io::Result<(Vec<usize>, *mut c_void)> {
        const TOKEN_QUERY: u32 = 0x0008;
        let mut token = 0;
        // SAFETY: the pseudo process handle and token output pointer are valid for OpenProcessToken.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = OwnedHandle(token);
        token_user_sid(token.0)
    }

    pub fn wait_named_pipe(name: &str, timeout_ms: u32) -> bool {
        let mut wide: Vec<u16> = std::ffi::OsStr::new(name).encode_wide().collect();
        if wide.contains(&0) {
            return false;
        }
        wide.push(0);
        // SAFETY: wide is NUL-terminated and remains alive for the duration of the call.
        unsafe { WaitNamedPipeW(wide.as_ptr(), timeout_ms) != 0 }
    }
}

pub fn notify_shell_associations_changed() {
    #[cfg(windows)]
    imp::notify_shell_associations_changed();
}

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

pub fn set_window_pos_top_noactivate(hwnd: isize) -> bool {
    #[cfg(windows)]
    {
        imp::set_window_pos_top_noactivate(hwnd)
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
        false
    }
}

pub fn get_window_placement_normal_rect(hwnd: isize) -> Option<(i32, i32, i32, i32)> {
    #[cfg(windows)]
    {
        imp::get_window_placement_normal_rect(hwnd)
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
        None
    }
}

pub struct ProcessJob {
    #[cfg(windows)]
    inner: imp::ProcessJob,
}

impl ProcessJob {
    pub fn new() -> std::io::Result<Self> {
        #[cfg(windows)]
        {
            Ok(Self {
                inner: imp::ProcessJob::new()?,
            })
        }
        #[cfg(not(windows))]
        {
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "Win32 job objects are only available on Windows",
            ))
        }
    }

    pub fn assign_suspended_raw_handle(&self, process_handle: isize) -> std::io::Result<()> {
        #[cfg(windows)]
        {
            self.inner.assign_suspended_raw_handle(process_handle)
        }
        #[cfg(not(windows))]
        {
            let _ = process_handle;
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "Win32 job objects are only available on Windows",
            ))
        }
    }
}

pub fn wait_named_pipe(name: &str, timeout_ms: u32) -> bool {
    #[cfg(windows)]
    {
        imp::wait_named_pipe(name, timeout_ms)
    }
    #[cfg(not(windows))]
    {
        let _ = (name, timeout_ms);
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
