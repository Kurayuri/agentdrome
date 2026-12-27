//! Prepare temporary executables without making the test runner a writer.
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
};

pub(crate) fn executable(path: &Path, contents: impl AsRef<[u8]>) -> io::Result<()> {
    // A concurrent fork can inherit even a CLOEXEC writer until its exec,
    // leaving the next test's launch vulnerable to ETXTBSY. Only the setup
    // child opens this inode, and it exits before we make it executable.
    let mut child = Command::new("/bin/sh")
        .env_clear()
        .args(["-c", r#"exec /bin/cat > "$1""#, "fixture"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()?;
    let written = child.stdin.take().unwrap().write_all(contents.as_ref());
    let status = child.wait()?;
    written?;
    if !status.success() {
        return Err(io::Error::other("cannot write test executable"));
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}
