use super::{Inspection::*, *};
use crate::state::{inspection::sample, tests::root};

fn directory(uid: u32, mode: u32) -> Entry {
    Entry::Directory(Some(UnixDirectory {
        uid,
        euid: 501,
        mode,
    }))
}

#[test]
fn system_and_user_parents_are_distinct_from_the_selected_directory() {
    let home = root();
    let target = home.join("Library/Application Support/Agentdrome");
    for (uid, mode, expected) in [
        (501, 0o40700, OwnerModeMatchAclUnverified),
        (501, 0o750, ModeMismatch),
        (501, 0o7700, ModeMismatch),
        (0, 0o700, OwnerMismatch),
        (502, 0o700, OwnerMismatch),
    ] {
        let read = |p: &Path| {
            Ok(if p == target {
                directory(uid, mode)
            } else if p.starts_with(&home) {
                directory(501, 0o750)
            } else {
                directory(0, 0o755)
            })
        };
        for explicit in [true, false] {
            let report = inspect(&target.join(""), explicit, read);
            assert_eq!(report, expected);
            assert!(report.blocked());
        }
    }
}

#[test]
fn unsafe_ancestor_stops_before_the_target_even_if_it_might_be_missing() {
    let parent = root().join("shared");
    let target = parent.join("state");
    for (uid, mode, expected) in [
        (501, 0o770, AncestorModeMismatch),
        (501, 0o702, AncestorModeMismatch),
        (0, 0o1777, AncestorModeMismatch),
        (502, 0o755, AncestorOwnerMismatch),
    ] {
        let report = inspect(&target, true, |p| {
            assert!(parent.starts_with(p), "descended past the shared parent");
            Ok(if p == parent {
                directory(uid, mode)
            } else {
                directory(0, 0o755)
            })
        });
        assert_eq!(report, expected);
        assert!(report.blocked());
    }
    for expected in [PermissionsUnverified, Inaccessible, LinkOrReparsePoint] {
        let report = inspect(&target, true, |p| {
            assert!(parent.starts_with(p));
            match expected {
                _ if p != parent => Ok(directory(501, 0o700)),
                PermissionsUnverified => Ok(Entry::Directory(None)),
                Inaccessible => Err(io::ErrorKind::PermissionDenied.into()),
                LinkOrReparsePoint => Ok(Entry::Link),
                _ => unreachable!(),
            }
        });
        assert_eq!(report, expected);
        assert!(report.blocked());
    }
}

#[test]
fn shared_ancestors_do_not_change_legacy_presence_or_implicit_placement() {
    let target = root().join(".local/state/agentdrome");
    let read = |p: &Path| {
        if p == target {
            Err(io::ErrorKind::NotFound.into())
        } else {
            Ok(directory(0, 0o1777))
        }
    };
    assert_eq!(walk(&target, read), Missing);
    assert_eq!(inspect(&target, false, read), Missing);
    assert_eq!(inspect(&target, true, read), AncestorModeMismatch);
}

#[test]
fn filesystem_samples_stop_at_links_and_shared_directories() -> io::Result<()> {
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    // Map all metadata requests into one private fixture, independently of
    // the actual ownership, permissions or links above the temporary root.
    let fixture = tempfile::tempdir()?;
    fs::set_permissions(fixture.path(), fs::Permissions::from_mode(0o700))?;
    let selected = fixture.path().join("selected");
    fs::create_dir(&selected)?;
    fs::set_permissions(&selected, fs::Permissions::from_mode(0o700))?;
    symlink(&selected, fixture.path().join("linked"))?;
    let read = |p: &Path| sample(&fixture.path().join(p.strip_prefix("/").unwrap()));
    assert_eq!(
        inspect(Path::new("/selected/"), true, read),
        OwnerModeMatchAclUnverified
    );
    assert_eq!(inspect(Path::new("/selected/missing"), true, read), Missing);
    for path in ["/linked/", "/linked/missing"] {
        assert_eq!(inspect(Path::new(path), true, read), LinkOrReparsePoint);
    }
    fs::set_permissions(&selected, fs::Permissions::from_mode(0o770))?;
    assert_eq!(inspect(Path::new("/selected/"), true, read), ModeMismatch);
    assert_eq!(
        inspect(Path::new("/selected/missing"), true, read),
        AncestorModeMismatch
    );
    assert_eq!(fs::metadata(&selected)?.permissions().mode() & 0o777, 0o770);
    assert_eq!(fs::read_dir(&selected)?.count(), 0);
    Ok(())
}
