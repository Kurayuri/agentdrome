//! Darwin sys/acl.h. A default home directory can have a deny-delete
//! entry. Such a restriction is safe, while any grant (including an
//! inheritable one) falls outside the private-storage policy.
use anyhow::{Result, ensure};
use std::{ffi::c_void, fs::File, io, os::fd::AsRawFd, ptr};

const ACL_TYPE_EXTENDED: i32 = 0x100;
const ACL_FIRST_ENTRY: i32 = 0;
const ACL_NEXT_ENTRY: i32 = -1;
const ACL_EXTENDED_DENY: i32 = 2;
const ACL_MAX_ENTRIES: usize = 128;

unsafe extern "C" {
    fn acl_get_fd_np(fd: i32, kind: i32) -> *mut c_void;
    fn acl_get_entry(acl: *mut c_void, index: i32, entry: *mut *mut c_void) -> i32;
    fn acl_get_tag_type(entry: *mut c_void, tag: *mut i32) -> i32;
    fn acl_free(acl: *mut c_void) -> i32;
}

struct Acl(*mut c_void);

impl Drop for Acl {
    fn drop(&mut self) {
        // SAFETY: this is our unique non-null copy from acl_get_fd_np.
        unsafe { acl_free(self.0) };
    }
}

pub(super) fn no_grants(file: &File) -> Result<()> {
    // SAFETY: the borrowed descriptor is valid throughout the call.
    let raw = unsafe { acl_get_fd_np(file.as_raw_fd(), ACL_TYPE_EXTENDED) };
    if raw.is_null() {
        let err = io::Error::last_os_error();
        // A live open descriptor has no path lookup. Darwin's
        // filesec_get_property(FILESEC_ACL) reports ENOENT for no ACL.
        if err.raw_os_error() == Some(libc::ENOENT) {
            return Ok(());
        }
        return Err(err.into());
    }
    let acl = Acl(raw);
    for n in 0..=ACL_MAX_ENTRIES {
        let index = if n == 0 {
            ACL_FIRST_ENTRY
        } else {
            ACL_NEXT_ENTRY
        };
        let mut entry = ptr::null_mut();
        // SAFETY: acl owns the entry storage. The output pointer is live
        // and no iteration modifies or frees the returned ACL.
        if unsafe { acl_get_entry(acl.0, index, &mut entry) } != 0 {
            let err = io::Error::last_os_error();
            // Darwin reports end of a valid ACL via EINVAL, unlike Linux.
            if err.raw_os_error() == Some(libc::EINVAL) {
                return Ok(());
            }
            return Err(err.into());
        }
        ensure!(!entry.is_null(), "invalid macOS ACL entry");
        let mut tag = 0;
        // SAFETY: the entry is borrowed from the still-live acl, and tag
        // is writable storage of the size of Darwin's acl_tag_t.
        let rc = unsafe { acl_get_tag_type(entry, &mut tag) };
        ensure!(
            rc == 0 && tag == ACL_EXTENDED_DENY,
            "macOS private storage does not allow extended ACL grants"
        );
    }
    anyhow::bail!("oversized macOS extended ACL")
}
