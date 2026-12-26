use super::{Inspection::*, *};
use crate::state::tests::root;

#[test]
fn invalid_and_deep_paths_are_rejected_before_any_metadata_request() {
    for bad in [
        "",
        ".",
        "..",
        "relative",
        "//server/share",
        r"\\server\share",
        r"C:relative",
    ] {
        assert_eq!(walk(Path::new(bad), |_| panic!()), UnsupportedPath);
    }
    assert_eq!(walk(&root().join("../test"), |_| panic!()), UnsupportedPath);
    let mut deep = root();
    for _ in 0..MAX_DEPTH {
        deep.push("dir");
    }
    assert_eq!(walk(&deep, |_| panic!()), TooDeep);
}

#[test]
fn windows_paths_never_select_a_device_or_stream() {
    for name in [
        "CoN",
        "con.txt",
        "PRN .txt",
        "NUL",
        "lpt9",
        "COM¹",
        "state:key",
        "state.",
    ] {
        assert!(!ordinary_name(name), "{name}");
    }
    assert!(ordinary_name("Example User"));
    assert!(ordinary_name("Company"));
}

#[test]
fn stop_before_descending_through_an_unsafe_or_missing_parent() {
    for expected in [LinkOrReparsePoint, NotDirectory, Inaccessible, Missing] {
        let result = walk(&root().join("private"), |p| {
            assert!(root().starts_with(p), "followed the parent");
            if p != root() {
                return Ok(Entry::Directory(None));
            }
            match expected {
                LinkOrReparsePoint => Ok(Entry::Link),
                NotDirectory => Ok(Entry::Other),
                Inaccessible => Err(io::ErrorKind::PermissionDenied.into()),
                Missing => Err(io::ErrorKind::NotFound.into()),
                _ => unreachable!(),
            }
        });
        assert_eq!(result, expected);
    }
}

#[test]
fn only_the_final_directory_contributes_the_owner_and_mode_sample() {
    let directory = |uid, mode| {
        Some(UnixDirectory {
            uid,
            euid: 501,
            mode,
        })
    };
    for (metadata, expected) in [
        (None, PermissionsUnverified),
        (directory(502, 0o700), OwnerMismatch),
        (directory(501, 0o750), ModeMismatch),
        (directory(501, 0o600), ModeMismatch),
        (directory(501, 0o40700), OwnerModeMatch),
    ] {
        let result = walk(&root(), |p| {
            Ok(Entry::Directory(if p == root() {
                metadata
            } else {
                directory(0, 0o755)
            }))
        });
        assert_eq!(result, expected);
        assert_eq!(result.blocked(), expected != OwnerModeMatch);
    }
}

#[test]
fn windows_owner_is_never_queried_without_an_explicit_existing_directory() {
    let path = root();
    let absent = with_windows_security(PermissionsUnverified, None, |_| panic!());
    assert_eq!(absent, PermissionsUnverified);
    for result in [
        Missing,
        Inaccessible,
        LinkOrReparsePoint,
        NotDirectory,
        UnsupportedPath,
        TooDeep,
    ] {
        assert_eq!(
            with_windows_security(result, Some(&path), |_| panic!()),
            result
        );
    }
}

#[test]
fn windows_dacl_diagnostics_never_authorize_a_directory() {
    let path = root();
    for (answer, checked) in [
        (None, false),
        (Some(OwnerMismatch), false),
        (Some(OwnerMatchAclUnverified), false),
        (Some(OwnerMatchDaclUnrestricted), true),
        (Some(OwnerMatchDaclEmpty), true),
        (Some(OwnerMatchDaclOtherGrant), true),
        (Some(OwnerMatchDaclLimited), true),
    ] {
        let result =
            with_windows_security(PermissionsUnverified, Some(&path.join("")), |selected| {
                assert_eq!(selected.as_os_str(), path.as_os_str());
                answer
            });
        assert_eq!(result, answer.unwrap_or(PermissionsUnverified));
        assert_eq!(result.acl_checked(), checked);
        assert!(result.blocked());
    }
    assert!(!OwnerModeMatch.acl_checked());
}
