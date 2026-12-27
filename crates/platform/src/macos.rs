//! Private node storage for macOS. Walk from the root with openat so that
//! no unverified parent is traversed, even when creating a new directory.
//! The host still controls which features are enabled on this platform.
#[cfg(target_os = "macos")]
mod acl;
#[cfg(test)]
mod tests;

use anyhow::{Result, ensure};
use std::{
    ffi::{CStr, CString},
    fs::{File, Metadata},
    io,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::MetadataExt,
    },
    path::{Component, Path},
};

/// Create missing components with mode 0700. Never chmod existing paths or
/// accept a link, a shared ancestor, or a grant via an extended ACL.
pub fn ensure_private_dir(path: &Path) -> Result<()> {
    directory(path, true)
}

/// Apply the same checks without creating any files or directories.
pub fn check_private_dir(path: &Path) -> Result<()> {
    directory(path, false)
}

/// Verify a file opened by the caller using O_NOFOLLOW, before reading from
/// that same descriptor. The containing directory must already be trusted.
pub fn check_private_file(file: &File) -> Result<()> {
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.nlink() == 1 && owned(&meta, 0o600),
        "expected a private, singly linked macOS state file (0600)"
    );
    no_grants(file)
}

fn user() -> u32 {
    // SAFETY: geteuid does not require any arguments or preconditions.
    unsafe { libc::geteuid() }
}

fn owned(meta: &Metadata, mode: u32) -> bool {
    meta.uid() == user() && meta.mode() & 0o7777 == mode
}

fn no_grants(file: &File) -> Result<()> {
    #[cfg(target_os = "macos")]
    acl::no_grants(file)?;
    // The non-Apple unit tests exercise descriptor traversal and POSIX
    // ownership/mode checks. The ACL API is only available on macOS.
    #[cfg(all(test, target_os = "linux"))]
    let _ = file;
    Ok(())
}

fn directory(path: &Path, create: bool) -> Result<()> {
    ensure!(
        path.is_absolute() && !path.as_os_str().as_encoded_bytes().starts_with(b"//"),
        "select a local absolute macOS state path"
    );
    let rest = path.strip_prefix("/")?;
    walk(File::open("/")?, rest, create)
}

fn walk(mut dir: File, rest: &Path, create: bool) -> Result<()> {
    // Validate the whole requested path *before* creating any directories.
    let mut names = Vec::new();
    for part in rest.components() {
        ensure!(
            matches!(part, Component::Normal(_)) && names.len() < 64,
            "invalid macOS state path"
        );
        names.push(CString::new(part.as_os_str().as_encoded_bytes())?);
    }
    ensure!(!names.is_empty(), "missing macOS state directory");
    for name in &names {
        check_dir(&dir, false)?;
        dir = match child(&dir, name) {
            Err(err) if create && err.kind() == io::ErrorKind::NotFound => {
                // SAFETY: the checked parent fd remains open throughout.
                // The NUL-terminated argument contains exactly one component.
                if unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() != io::ErrorKind::AlreadyExists {
                        return Err(err.into());
                    }
                }
                child(&dir, name)?
            }
            result => result?,
        };
    }
    check_dir(&dir, true)
}

fn child(parent: &File, name: &CStr) -> io::Result<File> {
    let flags = libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_RDONLY;
    // SAFETY: the file descriptor and component stay borrowed during the
    // call and the flags do not request creation.
    let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a new descriptor owned by this function.
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn check_dir(dir: &File, last: bool) -> Result<()> {
    let meta = dir.metadata()?;
    ensure!(meta.is_dir(), "macOS state path is not a directory");
    if last {
        ensure!(
            owned(&meta, 0o700),
            "expected a private macOS directory owned by this user (0700)"
        );
    } else {
        ensure!(
            (meta.uid() == 0 || meta.uid() == user()) && meta.mode() & 0o022 == 0,
            "unsafe parent of macOS state directory"
        );
    }
    no_grants(dir)
}
