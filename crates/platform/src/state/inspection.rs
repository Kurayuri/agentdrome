//! Read-only metadata checks. Never use this diagnostic for
//! authorization; a path may change between samples or after the report.
#[cfg(any(windows, test))]
mod dacl;
#[cfg(any(target_os = "macos", all(test, target_os = "linux")))]
mod macos;
#[cfg(windows)]
mod windows;
use super::{
    Component, Home, Path, PathBuf, Result, Serialize, Source, io, local_absolute, resolve,
};
use std::fs;

const MAX_DEPTH: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Inspection {
    Missing,
    OwnerModeMatch,
    OwnerModeMatchAclUnverified,
    AncestorOwnerMismatch,
    AncestorModeMismatch,
    OwnerMatchAclUnverified,
    OwnerMatchDaclUnrestricted,
    OwnerMatchDaclEmpty,
    OwnerMatchDaclOtherGrant,
    OwnerMatchDaclLimited,
    OwnerMismatch,
    ModeMismatch,
    PermissionsUnverified,
    LinkOrReparsePoint,
    NotDirectory,
    Inaccessible,
    UnsupportedPath,
    TooDeep,
}

impl Inspection {
    pub fn blocked(self) -> bool {
        !matches!(self, Self::Missing | Self::OwnerModeMatch)
    }

    /// Only the selected Windows directory's DACL was classified. This
    /// does not test effective access, inheritance on children or ancestors.
    pub fn acl_checked(self) -> bool {
        matches!(
            self,
            Self::OwnerMatchDaclUnrestricted
                | Self::OwnerMatchDaclEmpty
                | Self::OwnerMatchDaclOtherGrant
                | Self::OwnerMatchDaclLimited
        )
    }
}

pub fn inspect(explicit: Option<&Path>) -> Result<(Home, Inspection)> {
    // Inspect only absolute paths, before any resolution against the current
    // directory could turn a drive-relative or device path into a candidate.
    let home = match explicit {
        Some(path) => Home {
            path: path.to_owned(),
            source: Source::Explicit,
        },
        None => resolve(None)?,
    };
    #[cfg(target_os = "macos")]
    let report = macos::inspect(&home.path, explicit.is_some(), sample);
    #[cfg(not(target_os = "macos"))]
    let report = walk(&home.path, sample);
    #[cfg(windows)]
    let report = with_windows_security(report, explicit, windows::permissions);
    Ok((home, report))
}

// Only an explicitly selected, existing directory gets a read-control
// request. No token or owner queries for implicit or historical locations.
#[cfg(any(windows, test))]
fn with_windows_security(
    report: Inspection,
    explicit: Option<&Path>,
    query: impl FnOnce(&Path) -> Option<Inspection>,
) -> Inspection {
    let Some(path) = explicit.filter(|_| report == Inspection::PermissionsUnverified) else {
        return report;
    };
    // Keep the exact component sequence checked in walk(), without a trailing slash.
    query(&path.components().collect::<PathBuf>()).unwrap_or(Inspection::PermissionsUnverified)
}

pub(super) fn occupied(path: &Path) -> io::Result<bool> {
    // Only a missing component proves absence. In particular, do not follow
    // a dangling link in an ancestor and then report the old tree as absent.
    match walk(path, sample) {
        Inspection::Missing => Ok(false),
        Inspection::Inaccessible
        | Inspection::TooDeep
        | Inspection::UnsupportedPath
        | Inspection::LinkOrReparsePoint
        | Inspection::NotDirectory => Err(io::Error::other("cannot verify legacy directory")),
        _ => Ok(true),
    }
}

fn walk(path: &Path, read: impl Fn(&Path) -> io::Result<Entry>) -> Inspection {
    walk_with_ancestors(path, read, |_| None)
}

fn walk_with_ancestors(
    path: &Path,
    read: impl Fn(&Path) -> io::Result<Entry>,
    check_ancestor: impl Fn(Option<UnixDirectory>) -> Option<Inspection>,
) -> Inspection {
    use Inspection::*;
    let normal = || {
        path.components()
            .filter(|c| matches!(c, Component::Normal(_)))
    };
    if !local_absolute(path)
        || path.as_os_str().as_encoded_bytes().starts_with(b"//")
        || normal().next().is_none()
    {
        return UnsupportedPath;
    }
    if normal().nth(MAX_DEPTH).is_some() {
        return TooDeep;
    }
    #[cfg(windows)]
    if !normal().all(|c| c.as_os_str().to_str().is_some_and(ordinary_name)) || !local_drive(path) {
        return UnsupportedPath;
    }
    // Rebuild each prefix. Even a trailing '/' on a link can otherwise
    // make a metadata query follow the link to its target.
    let mut prefix = PathBuf::new();
    let mut last = None;
    for component in path.components() {
        prefix.push(component);
        if !matches!(component, Component::Normal(_)) {
            continue;
        }
        match read(&prefix) {
            Ok(Entry::Link) => return LinkOrReparsePoint,
            Ok(Entry::Other) => return NotDirectory,
            Ok(Entry::Directory(metadata)) => {
                if prefix != path
                    && let Some(reason) = check_ancestor(metadata)
                {
                    return reason;
                }
                last = metadata;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Missing,
            Err(_) => return Inaccessible,
        }
    }
    match last {
        Some(dir) if dir.uid != dir.euid => OwnerMismatch,
        Some(dir) if dir.mode & 0o7777 == 0o700 => OwnerModeMatch,
        Some(_) => ModeMismatch,
        None => PermissionsUnverified,
    }
}

#[derive(Clone, Copy)]
struct UnixDirectory {
    uid: u32,
    euid: u32,
    mode: u32,
}

enum Entry {
    Link,
    Other,
    Directory(Option<UnixDirectory>),
}

fn sample(path: &Path) -> io::Result<Entry> {
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Ok(Entry::Link);
        }
    }
    if meta.is_symlink() {
        return Ok(Entry::Link);
    }
    if !meta.is_dir() {
        return Ok(Entry::Other);
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let directory = {
        use std::os::unix::fs::MetadataExt;
        #[cfg(target_os = "linux")]
        let euid = rustix::process::geteuid().as_raw();
        #[cfg(target_os = "macos")]
        // SAFETY: geteuid takes no arguments and has no preconditions.
        let euid = unsafe { libc::geteuid() };
        Some(UnixDirectory {
            uid: meta.uid(),
            euid,
            mode: meta.mode(),
        })
    };
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let directory = None;
    Ok(Entry::Directory(directory))
}

#[cfg(windows)]
pub(crate) fn local_drive(path: &Path) -> bool {
    use std::path::Prefix;
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    let Some(Component::Prefix(drive)) = path.components().next() else {
        return false;
    };
    let Prefix::Disk(letter) = drive.kind() else {
        return false;
    };
    let root = [letter as u16, b':' as u16, b'\\' as u16, 0];
    // SAFETY: the NUL-terminated UTF-16 drive root lives for the whole call.
    // Only fixed, removable and RAM disks. Reject mapped and unknown drives.
    matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3 | 6)
}

#[cfg(any(windows, test))]
pub(crate) fn ordinary_name(name: &str) -> bool {
    if name.ends_with([' ', '.']) || name.contains([':', '*', '?', '"', '|', '<', '>']) {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|n| {
            matches!(n, "¹" | "²" | "³") || (n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
        })
    })
}

#[cfg(test)]
mod tests;
