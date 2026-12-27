use super::super::{
    fixture::{release, write, write_runtime},
    sha256,
};
use anyhow::Result;
use std::{fs, os::unix::fs::PermissionsExt};

#[test]
fn only_legacy_layouts_may_omit_runtime_and_no_partial_tree_is_legacy() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    write(root, "agentdrome", b"\x7fELF")?;
    write(root, "web/index.html", b"html")?;
    for version in [None, Some("0.2.1")] {
        release(root, version)?.verify()?;
    }
    assert!(release(root, Some("0.2.2"))?.verify().is_err());
    let runtime = root.join("runtime/cordis");
    write(root, "runtime/cordis/bootstrap.mjs", b"entry")?;
    assert!(release(root, Some("0.2.1"))?.verify().is_err());
    let inner = write_runtime(root)?;
    for version in ["0.2.1", "0.2.2"] {
        release(root, Some(version))?.verify()?;
    }
    // A complete runtime alone does not qualify a 0.3 distribution. Include
    // the linked inventory so the failures below still test Cordis itself.
    assert!(release(root, Some("0.3.0"))?.verify().is_err());
    let linked = root.join("agentdrome-builtins.json");
    let marker = serde_json::json!({
        "format": 1, "host_sha256": sha256(b"\x7fELF"),
        "plugins": ["kicker", "lmfpd", "routing-fixed"],
    });
    fs::write(&linked, serde_json::to_vec(&marker)?)?;
    fs::set_permissions(linked, fs::Permissions::from_mode(0o600))?;
    for version in ["0.2.1", "0.2.2", "0.3.0", "0.3.1-pre", "1.0.0"] {
        release(root, Some(version))?.verify()?;
    }

    // Recompute the outer checksum for every damaged package. An otherwise
    // trusted catalog cannot turn a broken runtime into a complete one.
    let damaged = || -> Result<()> {
        assert!(release(root, Some("0.2.1"))?.verify().is_err());
        assert!(release(root, Some("0.3.0"))?.verify().is_err());
        Ok(())
    };
    write(&runtime, "bootstrap.mjs", b"other")?;
    damaged()?;
    fs::remove_file(runtime.join("bootstrap.mjs"))?;
    damaged()?;
    write(&runtime, "bootstrap.mjs", b"entry")?;
    write(&runtime, "injected.js", b"extra")?;
    damaged()?;
    fs::remove_file(runtime.join("injected.js"))?;
    fs::create_dir(runtime.join("unexpected"))?;
    damaged()?;
    fs::remove_dir(runtime.join("unexpected"))?;
    write(&runtime, "SHA256SUMS", inner.repeat(2).as_bytes())?;
    damaged()?;
    fs::remove_file(runtime.join("SHA256SUMS"))?;
    damaged()?;
    Ok(())
}
