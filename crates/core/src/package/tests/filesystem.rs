//! All directory checks and writes use a single temporary home. The process
//! fixture would create a marker if any review step performed discovery.
use super::*;
use std::{
    fs::{self, Permissions},
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
};
use tempfile::TempDir;

fn fixture() -> (TempDir, PathBuf) {
    let parent = tempfile::tempdir().unwrap();
    fs::set_permissions(parent.path(), Permissions::from_mode(0o700)).unwrap();
    let root = parent.path().join("package");
    PackageCandidate::from_files(mixed())
        .unwrap()
        .write_to(&root)
        .unwrap();
    (parent, root)
}

#[test]
fn review_owns_the_verified_bytes_and_stages_them_once_with_fixed_permissions() {
    let (parent, root) = fixture();
    let preview = PackageCandidate::read(&root).unwrap();
    let upload = PackageCandidate::from_files(mixed()).unwrap();
    assert_eq!(preview.sha256(), upload.sha256());
    assert_eq!(preview.manifest(), upload.manifest());
    fs::write(root.join(PROCESS), "changed after review").unwrap();
    assert!(PackageCandidate::read(&root).is_err());
    assert_eq!(preview.resource(PROCESS).unwrap(), APP);
    let dest = parent.path().join("staged");
    preview.write_to(&dest).unwrap();
    assert_eq!(fs::read(dest.join(PROCESS)).unwrap(), APP);
    assert_eq!(
        preview.sha256(),
        PackageCandidate::read(&dest).unwrap().sha256()
    );
    for (name, mode) in [
        ("", 0o700),
        ("script", 0o700),
        ("ui/brief", 0o700),
        (ROOT, 0o600),
        (PROCESS, 0o700),
        (ENTRY, 0o600),
        (PAGE, 0o600),
    ] {
        assert_eq!(
            fs::metadata(dest.join(name)).unwrap().permissions().mode() & 0o7777,
            mode
        );
    }
    assert!(!root.join("bin/service.started").exists());
    assert!(!dest.join("bin/service.started").exists());
    assert_eq!(preview.write_to(&root).unwrap_err().code, "conflict");
    assert_eq!(
        fs::read(root.join(PROCESS)).unwrap(),
        b"changed after review"
    );
}

#[test]
fn unlisted_names_and_non_regular_members_fail_without_opening_them() {
    let (parent, root) = fixture();
    let extra = root.join("extra");
    fs::create_dir(&extra).unwrap();
    assert!(PackageCandidate::read(&root).is_err());
    fs::remove_dir(extra).unwrap();
    let entry = root.join(ENTRY);
    let copy = parent.path().join("copy");
    fs::hard_link(&entry, &copy).unwrap();
    assert!(PackageCandidate::read(&root).is_err());
    fs::remove_file(&entry).unwrap();
    symlink(&copy, &entry).unwrap();
    assert!(PackageCandidate::read(&root).is_err());
    fs::remove_file(&entry).unwrap();
    rustix::fs::mkfifoat(rustix::fs::CWD, &entry, rustix::fs::Mode::RUSR).unwrap();
    assert!(PackageCandidate::read(&root).is_err());
    fs::remove_file(&entry).unwrap();
    fs::rename(copy, entry).unwrap();
    assert!(PackageCandidate::read(&root).is_ok());
}

#[test]
fn root_and_intermediate_links_cannot_redirect_reads_or_staging() {
    let (parent, root) = fixture();
    let selected = directory::Source::open(&root).unwrap();
    let moved = parent.path().join("moved");
    fs::rename(&root, &moved).unwrap();
    symlink(&moved, &root).unwrap();
    assert!(PackageCandidate::read(&root).is_err());
    assert_eq!(selected.file(ENTRY, MAX_PACKAGE_BYTES).unwrap(), SDK);
    let package = PackageCandidate::read(&moved).unwrap();
    assert!(package.write_to(&root.join("redirected")).is_err());
    assert!(!moved.join("redirected").exists());
    let scripts = moved.join("script");
    let outside = parent.path().join("scripts");
    fs::rename(&scripts, &outside).unwrap();
    symlink(&outside, &scripts).unwrap();
    assert!(PackageCandidate::read(&moved).is_err());
    assert!(selected.file(ENTRY, MAX_PACKAGE_BYTES).is_err());
    assert_eq!(fs::read(outside.join("plugin.mjs")).unwrap(), SDK);
}

#[test]
fn shared_writers_and_oversized_disk_inputs_are_refused_before_copying() {
    let (_parent, root) = fixture();
    let source = root.join(PROCESS);
    fs::set_permissions(&source, Permissions::from_mode(0o660)).unwrap();
    assert!(PackageCandidate::read(&root).is_err());
    fs::set_permissions(&source, Permissions::from_mode(0o600)).unwrap();
    assert!(PackageCandidate::read(&root).is_ok());
    fs::File::options()
        .write(true)
        .open(source)
        .unwrap()
        .set_len(MAX_PACKAGE_BYTES)
        .unwrap();
    assert_eq!(
        PackageCandidate::read(&root).err().unwrap().code,
        "size_limit"
    );
    fs::File::options()
        .write(true)
        .open(root.join(ROOT))
        .unwrap()
        .set_len(MAX_MANIFEST_BYTES + 1)
        .unwrap();
    assert_eq!(
        PackageCandidate::read(&root).err().unwrap().code,
        "size_limit"
    );
}
