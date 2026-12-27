use super::{Release, sha256};
use anyhow::Result;
use std::{fs, os::unix::fs::PermissionsExt, path::Path};

pub(super) fn write(root: &Path, name: &str, content: &[u8]) -> Result<()> {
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

pub(super) fn release(root: &Path, version: Option<&str>) -> Result<Release> {
    let list = inventory(root, root)?;
    write(root, "SHA256SUMS", list.as_bytes())?;
    Ok(Release {
        dir: root.to_owned(),
        sha256: sha256(&list),
        version: version.map(String::from),
    })
}

pub(super) fn write_runtime(root: &Path) -> Result<String> {
    let runtime = root.join("runtime/cordis");
    write(root, "runtime/cordis/bootstrap.mjs", b"entry")?;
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
    Ok(inner)
}
