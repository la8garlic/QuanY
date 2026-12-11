//! Create local named pipes accessible to the current Windows user only.

use crate::imp::current_user_sid;
use std::{ffi::c_void, io, mem, ptr, slice};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

#[repr(C)]
struct SecurityAttributes {
    length: u32,
    descriptor: *mut c_void,
    inherit_handle: i32,
}

#[link(name = "advapi32")]
extern "system" {
    fn ConvertSidToStringSidW(sid: *const c_void, text: *mut *mut u16) -> i32;
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        text: *const u16,
        revision: u32,
        descriptor: *mut *mut c_void,
        size: *mut u32,
    ) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn lstrlenW(text: *const u16) -> i32;
    fn LocalFree(allocation: *mut c_void) -> *mut c_void;
}

struct LocalAllocation(*mut c_void);

impl Drop for LocalAllocation {
    fn drop(&mut self) {
        // SAFETY: the conversion API transferred this allocation to the caller.
        unsafe { LocalFree(self.0) };
    }
}

pub fn create_user_named_pipe(name: &str, first: bool) -> io::Result<NamedPipeServer> {
    let (_sid_storage, sid) = current_user_sid()?;
    let mut sid_text = ptr::null_mut();
    // SAFETY: sid points into the live TOKEN_USER storage returned by current_user_sid.
    if unsafe { ConvertSidToStringSidW(sid, &mut sid_text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let _sid_text_allocation = LocalAllocation(sid_text.cast());
    // SAFETY: the conversion returned a NUL-terminated UTF-16 string in live storage.
    let sid_text = unsafe { slice::from_raw_parts(sid_text, lstrlenW(sid_text) as usize) };

    // A protected DACL prevents inheritance and grants access only to the token's user SID.
    let sddl: Vec<u16> = "D:P(A;;GA;;;"
        .encode_utf16()
        .chain(sid_text.iter().copied())
        .chain([')' as u16, 0])
        .collect();
    let mut descriptor = ptr::null_mut();
    // SAFETY: sddl is NUL-terminated and descriptor is a valid writable output pointer.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut descriptor,
            ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let descriptor = LocalAllocation(descriptor);
    let mut attributes = SecurityAttributes {
        length: mem::size_of::<SecurityAttributes>() as u32,
        descriptor: descriptor.0,
        inherit_handle: 0,
    };
    // SAFETY: attributes has the Windows SECURITY_ATTRIBUTES layout and its descriptor stays live
    // until Tokio returns from the synchronous CreateNamedPipeW call.
    unsafe {
        ServerOptions::new()
            .reject_remote_clients(true)
            .first_pipe_instance(first)
            .create_with_security_attributes_raw(name, ptr::from_mut(&mut attributes).cast())
    }
}
