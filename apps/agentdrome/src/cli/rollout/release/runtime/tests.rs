use super::super::{Release, sha256};
use anyhow::Result;
use std::{fs, os::unix::fs::PermissionsExt, path::Path};

fn write(root: &Path, name: &str, content: &[u8]) -> Result<()> {
    let file = root.join(name);
    for ancestor in file.ancestors().skip(1).take_while(|p| p.starts_with(root)) {
        fs::create_dir_all(ancestor)?;
        fs::set_permissions(ancestor, fs::Permissions::from_mode(0o700))?;
    }
    fs::write(&file, content)?;
    fs::set_permissions(file, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

fn inventory(root: &Path, dir: &Path) -> Result<String> {
    let mut rows = String::new();
    for item in fs::read_dir(dir)? {
        let path = item?.path();
        let name = path.strip_prefix(root)?.to_str().unwrap();
        if path.is_dir() {
            rows.push_str(&inventory(root, &path)?);
        } else if name != "SHA256SUMS" {
            rows.push_str(&format!("{}  {name}\n", sha256(fs::read(&path)?)));
        }
    }
    Ok(rows)
}

fn release(root: &Path, version: Option<&str>) -> Result<Release> {
    let list = inventory(root, root)?;
    write(root, "SHA256SUMS", list.as_bytes())?;
    Ok(Release {
        dir: root.to_owned(),
        sha256: sha256(&list),
        version: version.map(String::from),
    })
}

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
    for name in [
        "package.json",
        "package-lock.json",
        "NOTICES.md",
        "node_modules/@deepseek-ai/cordis/package.json",
        "node_modules/@deepseek-ai/cordis/LICENSE",
    ] {
        write(&runtime, name, name.as_bytes())?;
    }
    let inner = inventory(&runtime, &runtime)?;
    write(&runtime, "SHA256SUMS", inner.as_bytes())?;
    for version in ["0.2.1", "0.2.2", "0.3.0"] {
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
