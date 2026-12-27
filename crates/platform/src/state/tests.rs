use super::*;
#[cfg(target_os = "linux")]
use std::fs;

pub(super) fn root() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(r"C:\Users\Example User")
    } else {
        PathBuf::from("/Users/Example User")
    }
}

fn defaults(name: &str) -> Option<OsString> {
    match name {
        "HOME" | "USERPROFILE" => Some(root().into_os_string()),
        "LOCALAPPDATA" => Some(root().join("Local").into_os_string()),
        _ => None,
    }
}

#[test]
fn diagnostics_do_not_enable_a_host_without_a_private_state_backend() {
    let linux = cfg!(target_os = "linux") && !cfg!(feature = "diagnostics-only");
    let host = cfg!(any(target_os = "linux", target_os = "macos", windows))
        && !cfg!(feature = "diagnostics-only");
    assert_eq!(require_host().is_ok(), host);
    assert_eq!(
        SUPPORT,
        Support {
            private_state: host,
            process_ownership: linux,
            native_ipc: linux,
            private_credential_file: linux,
            os_credential_store: false,
            user_service: linux,
            node_upgrade: linux,
        }
    );
}

#[test]
fn explicit_path_ignores_all_ambient_locations() {
    for os in ["windows", "macos", "linux", "other"] {
        let home = resolve_for(os, Some(&root()), |_| panic!(), |_| panic!()).unwrap();
        assert_eq!(home.path, root());
        assert_eq!(home.source, Source::Explicit);
    }
}

#[test]
fn linux_keeps_its_existing_xdg_precedence() {
    let xdg = |key: &str| (key == "XDG_STATE_HOME").then(|| root().into_os_string());
    let home = resolve_for("linux", None, xdg, |_| panic!()).unwrap();
    assert_eq!(home.path, root().join("agentdrome"));
    assert_eq!(home.source, Source::XdgState);
    let relative = |key: &str| match key {
        "XDG_STATE_HOME" => Some("relative".into()),
        _ => defaults(key),
    };
    let home = resolve_for("linux", None, relative, |_| panic!()).unwrap();
    assert_eq!(home.path, user_state(root()));
    assert_eq!(home.source, Source::UserState);
}

#[test]
fn platform_defaults_do_not_need_roaming_data_or_a_current_directory() {
    let windows = resolve_for("windows", None, defaults, |_| Ok(false)).unwrap();
    assert_eq!(windows.path, root().join("Local").join("Agentdrome"));
    assert_eq!(windows.source, Source::LocalAppData);
    let mac = resolve_for("macos", None, defaults, |_| Ok(false)).unwrap();
    assert_eq!(
        mac.path,
        root()
            .join("Library")
            .join("Application Support")
            .join("Agentdrome")
    );
    assert_eq!(mac.source, Source::ApplicationSupport);
    for os in ["windows", "macos", "linux", "unknown"] {
        assert!(resolve_for(os, None, |_| None, |_| panic!()).is_err());
    }
    for os in ["windows", "macos"] {
        assert!(resolve_for(os, None, |_| Some("relative".into()), |_| panic!()).is_err());
    }
}

#[test]
fn old_state_or_uncertain_access_blocks_implicit_selection() {
    let xdg = root().join("Previous State");
    let with_xdg = |key: &str| match key {
        "XDG_STATE_HOME" => Some(xdg.clone().into_os_string()),
        _ => defaults(key),
    };
    for os in ["windows", "macos"] {
        for old in [xdg.join("agentdrome"), user_state(root())] {
            let error = resolve_for(os, None, with_xdg, |path| Ok(path == old)).unwrap_err();
            assert!(error.to_string().contains("--home"));
        }
        assert!(
            resolve_for(os, None, defaults, |_| Err(
                io::ErrorKind::PermissionDenied.into()
            ))
            .is_err()
        );
    }
    let profile_only = |key: &str| if key == "HOME" { None } else { defaults(key) };
    assert!(
        resolve_for("windows", None, profile_only, |p| Ok(
            p == user_state(root())
        ))
        .is_err()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn dangling_legacy_home_is_not_mistaken_for_an_empty_node() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let old = user_state(dir.path().to_owned());
    fs::create_dir_all(old.parent().unwrap())?;
    std::os::unix::fs::symlink(dir.path().join("unmounted"), &old)?;
    let var = |key: &str| (key == "HOME").then(|| dir.path().as_os_str().to_owned());
    let error = resolve_for("macos", None, var, occupied).unwrap_err();
    assert!(error.to_string().contains("--home"));
    assert!(old.is_symlink());
    assert!(!dir.path().join("Library").exists());
    Ok(())
}

#[cfg(windows)]
#[test]
fn network_device_and_drive_relative_paths_are_never_probed() {
    for bad in [
        r"\\server\share",
        r"\\?\C:\Local",
        r"\folder",
        r"C:relative",
    ] {
        assert!(!local_absolute(Path::new(bad)));
        let env = |key: &str| match key {
            "HOME" => Some(bad.into()),
            _ => defaults(key),
        };
        assert!(resolve_for("windows", None, env, |_| panic!()).is_err());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn never_follow_an_ancestor_of_a_legacy_location() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let link = dir.path().join(".local");
    let target = dir.path().join("unmounted");
    std::os::unix::fs::symlink(&target, &link)?;
    let env = |key: &str| match key {
        "HOME" | "LOCALAPPDATA" => Some(dir.path().as_os_str().to_owned()),
        _ => None,
    };
    for os in ["macos", "windows"] {
        let error = resolve_for(os, None, env, occupied).unwrap_err();
        assert!(error.to_string().contains("--home"));
    }
    assert!(link.is_symlink() && !target.exists());
    fs::create_dir(&target)?;
    assert!(resolve_for("macos", None, env, occupied).is_err());
    assert_eq!(fs::read_dir(target)?.count(), 0);
    Ok(())
}
