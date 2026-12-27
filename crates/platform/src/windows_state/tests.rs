//! All writes, links and descriptors are confined to per-test temporary homes.
use super::*;
use crate::state::{Inspection, inspect};
use std::process::Command;

#[test]
fn validates_the_entire_path_before_creating_any_directories() -> Result<()> {
    for name in [
        r".\relative",
        r"C:relative",
        r"\\server\share\state",
        r"\\?\C:\state",
        r"\\.\C:\state",
        r"C:\",
        r"C:\base\..\another",
        r"C:\base\name:stream",
        r"C:\base\CoM1.txt",
        "C:\\base\\tail ",
        "C:\\base\\ .",
        "C:\\base\\control\n",
    ] {
        assert!(validate_path(Path::new(name)).is_err(), "{name:?}");
    }
    let root = tempfile::tempdir()?;
    let new = root.path().join("not-created");
    assert!(prepare(&new.join("nul")).is_err());
    assert!(!new.exists());
    Ok(())
}

#[test]
fn protected_parent_inherits_to_files_and_folders_and_stays_pinned() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("节点 数据").join("private");
    let guard = prepare(&home)?;
    assert_eq!(inspect(Some(&home))?.1, Inspection::OwnerMatchDaclLimited);
    let data = home.join("data").join("plugin");
    fs::create_dir_all(&data)?;
    fs::write(data.join("state"), b"test")?;
    let again = prepare(&home)?;
    let moved = temp.path().join("moved");
    assert!(fs::rename(&home, &moved).is_err());
    drop(guard);
    assert!(fs::rename(&home, &moved).is_err());
    drop(again);
    fs::rename(&home, &moved)?;
    drop(prepare(&moved)?);
    Ok(())
}

#[test]
fn owner_rights_apply_only_to_ancestors_with_trusted_owners() -> Result<()> {
    let user = current_user().unwrap();
    let sid = permissions::sid_string(&user)?;
    // A Windows directory created with Python 3.13's mode 0700.
    let sd = Descriptor::from_sddl(&format!(
        "O:{sid}D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;OW)"
    ))?;
    verify(&sd, &user, Kind::Ancestor)?;
    let temp = tempfile::tempdir()?;
    let directory = temp.path().join("parent");
    create(&directory, &sd)?;
    drop(prepare(&directory.join("node"))?);
    assert!(prepare(&directory).is_err());
    for owner in ["WD", "OW"] {
        let other = Descriptor::from_sddl(&format!("O:{owner}D:P(A;OICI;FA;;;OW)"))?;
        assert!(verify(&other, &user, Kind::Ancestor).is_err());
    }
    let shared = Descriptor::from_sddl(&format!("O:{sid}D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;WD)"))?;
    assert!(verify(&shared, &user, Kind::Ancestor).is_err());
    for (kind, flags) in [
        (Kind::Home, "OICI"),
        (Kind::Directory, "OICI"),
        (Kind::File, ""),
    ] {
        let private = Descriptor::from_sddl(&format!(
            "O:{sid}D:P(A;{flags};FA;;;{sid})(A;{flags};FA;;;OW)"
        ))?;
        assert!(verify(&private, &user, kind).is_err());
    }
    Ok(())
}

#[test]
fn refuses_underspecified_or_shared_grants() -> Result<()> {
    let user = current_user().unwrap();
    let sid = permissions::sid_string(&user)?;
    let check = |s: &str, kind: Kind| {
        let sd = Descriptor::from_sddl(&s.replace("USER", &sid)).unwrap();
        verify(&sd, &user, kind)
    };
    assert!(check("O:USERD:P(A;OICI;FA;;;USER)(A;OICI;FA;;;SY)", Kind::Home).is_ok());
    for s in [
        "O:USER",
        "O:USERD:P",
        "O:USERD:P(A;OICI;FA;;;SY)",
        "O:USERD:(A;OICI;FA;;;USER)",
        "O:USERD:P(A;;FA;;;USER)",
        "O:USERD:P(A;OICI;FR;;;USER)",
        "O:USERD:P(A;OICI;FA;;;USER)(A;OICI;FA;;;BA)",
        "O:USERD:P(A;OICI;FA;;;USER)(A;OICIIO;FR;;;WD)",
        "O:USERD:P(A;OICI;FA;;;USER)(A;OICI;FR;;;WD)",
        "O:USERD:P(D;;FR;;;WD)(A;OICI;FA;;;USER)",
        "O:BAD:P(A;OICI;FA;;;USER)",
    ] {
        assert!(check(s, Kind::Home).is_err(), "{s}");
    }
    assert!(check("O:USERD:(A;ID;FA;;;USER)", Kind::File).is_ok());
    assert!(check("O:USERD:(A;ID;FA;;;USER)(A;;FR;;;WD)", Kind::File).is_err());
    assert!(check("O:SYD:(A;;FR;;;WD)(A;OICIIO;FA;;;CO)", Kind::Ancestor).is_ok());
    assert!(check("O:SYD:(A;;WD;;;WD)", Kind::Ancestor).is_err());
    assert!(check("O:SYD:(A;;0x40;;;WD)", Kind::Ancestor).is_err());
    Ok(())
}

#[test]
fn rejects_shared_state_without_mutating_existing_files_or_permissions() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("private");
    drop(prepare(&home)?);
    let data = home.join("state");
    let link = temp.path().join("outside");
    fs::write(&data, b"preserve")?;
    fs::hard_link(&data, &link)?;
    assert!(prepare(&home).is_err());
    assert_eq!(fs::read(&link)?, b"preserve");
    fs::remove_file(&link)?;
    drop(prepare(&home)?);
    let user = current_user().unwrap();
    let sid = permissions::sid_string(&user)?;
    let shared = Descriptor::from_sddl(&format!("O:{sid}D:P(A;OICI;FA;;;{sid})(A;OICI;FR;;;WD)"))?;
    let child = home.join("exposed");
    create(&child, &shared)?;
    assert!(prepare(&home).is_err());
    assert_eq!(
        inspect(Some(&child))?.1,
        Inspection::OwnerMatchDaclOtherGrant
    );
    assert_eq!(fs::read(&data)?, b"preserve");
    Ok(())
}

#[test]
fn junctions_are_not_valid_ancestors_or_plugin_directories() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    drop(prepare(&home)?);
    let other = home.join("target");
    fs::create_dir(&other)?;
    let junction = home.join("junction");
    let powershell = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let status = Command::new(powershell)
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
        .arg("$ErrorActionPreference='Stop'; New-Item -ItemType Junction -Path $env:AD_TEST_LINK -Target $env:AD_TEST_TARGET | Out-Null")
        .env("AD_TEST_LINK", &junction)
        .env("AD_TEST_TARGET", &other)
        .output()?;
    assert!(
        status.status.success(),
        "could not create local test junction ({}): {}",
        status.status,
        String::from_utf8_lossy(&status.stderr)
    );
    assert_eq!(junction.canonicalize()?, other.canonicalize()?);
    assert!(prepare(&home).is_err());
    assert!(prepare(&junction.join("new")).is_err());
    assert!(!other.join("new").exists());
    fs::remove_dir(junction)?;
    drop(prepare(&home)?);
    Ok(())
}
