//! macOS diagnostics only. POSIX mode bits do not describe extended ACLs.
use super::{Entry, Inspection, Path, UnixDirectory, io, walk, walk_with_ancestors};

pub(super) fn inspect(
    path: &Path,
    explicit: bool,
    read: impl Fn(&Path) -> io::Result<Entry>,
) -> Inspection {
    // Keep automatic placement and the search for historical state independent
    // of these checks. Only diagnose ancestors for a user-selected path.
    let report = if explicit {
        walk_with_ancestors(path, read, check_ancestor)
    } else {
        walk(path, read)
    };
    match report {
        Inspection::OwnerModeMatch => Inspection::OwnerModeMatchAclUnverified,
        other => other,
    }
}

fn check_ancestor(directory: Option<UnixDirectory>) -> Option<Inspection> {
    match directory {
        None => Some(Inspection::PermissionsUnverified),
        Some(dir) if dir.uid != 0 && dir.uid != dir.euid => Some(Inspection::AncestorOwnerMismatch),
        // Even a sticky shared directory is outside this conservative profile.
        Some(dir) if dir.mode & 0o022 != 0 => Some(Inspection::AncestorModeMismatch),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
