//! Open a per-user Windows node home before using the store or endpoint.
//! Diagnostics are advisory. This separate operation checks live handles,
//! pins the home path, and never adopts or "repairs" a shared directory.
mod permissions;
use crate::{
    state::{local_drive, ordinary_name},
    windows_acl::Descriptor,
    windows_identity::current_user,
};
use anyhow::{Context, Result, ensure};
use permissions::{Kind, verify};
use std::{
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io,
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Component, Path, PathBuf, Prefix},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Security::SECURITY_ATTRIBUTES,
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateDirectoryW, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
        GetFileInformationByHandle, GetVolumeInformationByHandleW, READ_CONTROL,
    },
    System::SystemServices::FILE_PERSISTENT_ACLS,
};

const MAX_DEPTH: usize = 64;
const MAX_ENTRIES: usize = 100_000;

/// Keep all ancestor handles open without delete sharing for the life of the
/// command. Access by another process already running as this user is trusted.
#[must_use = "hold the Windows directory handles until the node command exits"]
pub struct Guard {
    _directories: Vec<File>,
}

fn valid_name(name: &OsStr) -> bool {
    name.to_str()
        .is_some_and(|s| ordinary_name(s) && !s.chars().any(char::is_control))
}

fn validate_path(path: &Path) -> Result<()> {
    let mut parts = path.components();
    ensure!(
        matches!(parts.next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
            && parts.next() == Some(Component::RootDir),
        "Windows node home requires an absolute drive path"
    );
    let count = parts.clone().count();
    ensure!(
        (1..=MAX_DEPTH).contains(&count)
            && parts.all(|part| matches!(part, Component::Normal(name) if valid_name(name))),
        "unsupported Windows node home path"
    );
    ensure!(
        local_drive(path),
        "use a local drive for Windows node state"
    );
    Ok(())
}

fn open(path: &Path, pin: bool) -> io::Result<File> {
    // A read of file metadata alone does not hold a sharing reservation.
    // Request directory traversal on pinned components too.
    let (extra, share) = if pin {
        (FILE_TRAVERSE, 0)
    } else {
        (0, FILE_SHARE_DELETE)
    };
    OpenOptions::new()
        .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES | extra)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | share)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

fn directory(file: &File) -> Result<bool> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file handle is open and info is writable.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    ensure!(
        info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        "reparse points are not allowed in Windows node state"
    );
    let dir = info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    ensure!(dir || info.nNumberOfLinks == 1, "shared Windows node file");
    Ok(dir)
}

fn require_acl_volume(file: &File) -> Result<()> {
    let mut flags = 0;
    // SAFETY: file is a live directory handle and flags is writable.
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            file.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            null_mut(),
            0,
        )
    };
    ensure!(
        ok != 0 && flags & FILE_PERSISTENT_ACLS != 0,
        "Windows node storage requires a volume with persistent ACLs"
    );
    Ok(())
}

fn create(path: &Path, descriptor: &Descriptor) -> Result<()> {
    // Only validated disk paths reach here. A verbatim prefix makes creation
    // agree with Rust's handle-opening code even for long paths.
    let path: Vec<_> = r"\\?\"
        .encode_utf16()
        .chain(path.as_os_str().encode_wide())
        .chain([0])
        .collect();
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.as_raw(),
        bInheritHandle: 0,
    };
    // SAFETY: all pointers are live until CreateDirectoryW returns. We never
    // create a directory with a permissive ACL and narrow it afterwards.
    if unsafe { CreateDirectoryW(path.as_ptr(), &attributes) } == 0 {
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::AlreadyExists {
            return Err(e.into());
        }
    }
    Ok(())
}

/// Inspect old state without reading contents. Only a verified private
/// directory can be descended into. A live service can retire temporary files
/// or SQLite journals during the walk, so disappearance alone is harmless.
fn descendants(
    home: &Path,
    user: &crate::windows_identity::UserToken,
    depth: usize,
    left: &mut usize,
) -> Result<()> {
    ensure!(depth <= MAX_DEPTH, "Windows node state is too deep");
    for entry in fs::read_dir(home)? {
        *left = left.checked_sub(1).context("too many Windows node files")?;
        let entry = entry?;
        ensure!(
            valid_name(&entry.file_name()),
            "unsupported Windows node file name"
        );
        let path = entry.path();
        let file = match open(&path, false) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            result => result?,
        };
        let dir = directory(&file)?;
        let kind = if dir { Kind::Directory } else { Kind::File };
        verify(&Descriptor::read(&file)?, user, kind)?;
        if dir {
            descendants(&path, user, depth + 1, left)?;
        }
    }
    Ok(())
}

/// The caller passes an absolute local path and keeps the returned guard alive.
/// All newly created components receive the private, inheritable DACL at birth.
pub fn prepare(home: &Path) -> Result<Guard> {
    validate_path(home)?;
    let user = current_user().context("cannot determine the Windows user")?;
    let descriptor = permissions::private_descriptor(&user)?;
    let mut handles = Vec::new();
    let mut path = PathBuf::new();
    for component in home.components() {
        path.push(component);
        if !matches!(component, Component::Normal(_)) {
            continue;
        }
        let file = match open(&path, true) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                create(&path, &descriptor)?;
                open(&path, true)?
            }
            other => other?,
        };
        ensure!(directory(&file)?, "Windows node state must be a directory");
        if handles.is_empty() {
            require_acl_volume(&file)?;
        }
        let kind = if path == home {
            Kind::Home
        } else {
            Kind::Ancestor
        };
        verify(&Descriptor::read(&file)?, &user, kind)?;
        handles.push(file);
    }
    let mut left = MAX_ENTRIES;
    descendants(&path, &user, 0, &mut left)?;
    Ok(Guard {
        _directories: handles,
    })
}

#[cfg(test)]
mod tests;
