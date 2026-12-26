//! Native client homes never move. Only the adapter's selection metadata
//! changes hands. Keep the old flat layout readable until a complete new
//! generation has been staged, read back, and atomically published.
use crate::transcripts;
use agentdrome_platform::files::{atomic_json, ensure_private_dir, read_owned};
use agentdrome_plugin_sdk::Context;
use anyhow::{Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::ErrorKind,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const STORE: &str = "managed-store";
const CURRENT: &str = "current.json";
const MIGRATED: &str = "managed-migrated.json";

fn directory(path: &Path, owner: &Path) -> Result<()> {
    let info = path.symlink_metadata()?;
    ensure!(
        info.is_dir()
            && info.uid() == owner.symlink_metadata()?.uid()
            && info.mode() & 0o077 == 0
            && path.canonicalize()? == path,
        "受管目录已变化，请先核对所有者及路径"
    );
    Ok(())
}

fn exists(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn state(data: &Path) -> Result<PathBuf> {
    let root = data.join(STORE);
    if !exists(&root)? {
        // Never resurrect old flat files if the entire active store has
        // been removed or was omitted from a partial backup.
        ensure!(!exists(&data.join(MIGRATED))?, "受管选择目录缺失");
        return Ok(data.to_owned());
    }
    directory(&root, data)?;
    let id: Uuid = serde_json::from_slice(&read_owned(&root.join(CURRENT), 128)?)?;
    let current = root.join(id.to_string());
    directory(&current, data)?;
    // Legacy flat layouts can have no index yet. A published generation
    // always has one, even after removing its final instance. Never export
    // a partial restore as an intentional deletion of all named instances.
    ensure!(
        current
            .join(crate::instances::INDEX)
            .symlink_metadata()
            .is_ok_and(|m| m.is_file()),
        "受管实例清单缺失或无效，请核对完整备份"
    );
    Ok(current)
}

pub(super) fn staging(data: &Path) -> Result<PathBuf> {
    let path = data.join("managed-transfer");
    ensure_private_dir(&path)?;
    for name in ["head.json", "pages.jsonl"] {
        let file = path.join(name);
        if exists(&file)? {
            let metadata = file.symlink_metadata()?;
            ensure!(
                metadata.is_file()
                    && metadata.nlink() == 1
                    && metadata.uid() == data.symlink_metadata()?.uid(),
                "迁移暂存文件无效"
            );
        }
    }
    Ok(path)
}

pub(super) fn seal(data: &Path) -> Result<()> {
    let marker = data.join(MIGRATED);
    if exists(&data.join(STORE))? && !exists(&marker)? {
        atomic_json(&marker, &true)?;
    }
    Ok(())
}

pub(super) fn publish(data: &Path, stage: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let store = data.join(STORE);
    let new = !exists(&store)?;
    let root = if new {
        let tmp = data.join(format!("managed-new-{}", Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&tmp)?;
        tmp
    } else {
        directory(&store, data)?;
        store.clone()
    };
    let id = Uuid::new_v4();
    let dir = root.join(id.to_string());
    fs::DirBuilder::new().mode(0o700).create(&dir)?;
    stage(&dir)?;
    File::open(&dir)?.sync_all()?;
    atomic_json(&root.join(CURRENT), &id)?;
    if new {
        fs::rename(root, store)?;
        File::open(data)?.sync_all()?;
    }
    Ok(())
}

/// The only permitted roots are the original product directories, relative
/// to this host. A snapshot cannot specify an absolute home or an alternate
/// plugin directory. Test SDKs can run directly in a single private directory.
pub fn profiles(ctx: &Context, app: &str) -> Result<PathBuf> {
    let owner = match app {
        "codex" => "codex",
        "agy" => "antigravity",
        _ => bail!("不支持此受管应用"),
    };
    let data = ctx.data_dir();
    if data == ctx.home_dir() {
        return Ok(data.to_owned());
    }
    let root = ctx.home_dir().join("data").join(owner);
    directory(&root, data)?;
    Ok(root)
}

/// Bind a reviewed plan to the identity of the profile directories, without
/// opening a single client file. New or replaced roots require a fresh review.
pub(super) fn anchor(ctx: &Context, app: &str) -> Result<(String, usize)> {
    let root = profiles(ctx, app)?;
    let data = ctx.data_dir();
    if data != root {
        for entry in fs::read_dir(data)? {
            ensure!(
                !transcripts::profile(&entry?.file_name().to_string_lossy(), app),
                "候选实现下另有受管目录。请先在本机核对目录归属"
            );
        }
    }
    let mut dirs = Vec::new();
    let owner = root.symlink_metadata()?.uid();
    let identity = |path: &Path, profile: bool| -> Result<(PathBuf, u64, u64)> {
        let md = path.symlink_metadata()?;
        ensure!(
            md.is_dir() && md.uid() == owner && path.canonicalize()? == path,
            "请先核对受管目录归属和符号链接"
        );
        // Launch requires a private top-level home. Recheck it on every
        // export, including readback. The client owns its nested directories.
        ensure!(
            !profile || md.mode() & 0o077 == 0,
            "受管客户端目录必须仅允许当前用户访问"
        );
        Ok((path.to_owned(), md.dev(), md.ino()))
    };
    let mut count = 0;
    for item in fs::read_dir(&root)? {
        let item = item?;
        if transcripts::profile(&item.file_name().to_string_lossy(), app) {
            let path = item.path();
            dirs.push(identity(&path, true)?);
            count += 1;
            let nested = path.join(".gemini");
            if app == "agy" && exists(&nested)? {
                dirs.push(identity(&nested, false)?);
            }
        }
    }
    dirs.push(identity(&root, false)?);
    dirs.sort();
    let hash = Sha256::digest(serde_json::to_vec(&dirs)?);
    Ok((format!("roots-{hash:x}"), count))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn generations_keep_the_old_selection_until_publication_and_fail_closed_afterward() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        let old = data.join("active.json");
        fs::write(&old, "initial").unwrap();
        let fail = |dir: &Path| -> Result<()> {
            fs::write(dir.join("active.json"), "incomplete")?;
            bail!("cancel publication")
        };
        assert!(publish(data, fail).is_err());
        assert_eq!(state(data).unwrap(), data);
        publish(data, |dir| {
            fs::write(dir.join("active.json"), "next")?;
            fs::write(dir.join(crate::instances::INDEX), "[]")?;
            Ok(())
        })
        .unwrap();
        seal(data).unwrap();
        let next = state(data).unwrap();
        assert!(publish(data, fail).is_err());
        assert_eq!(state(data).unwrap(), next);
        assert_eq!(
            fs::read_to_string(next.join("active.json")).unwrap(),
            "next"
        );
        assert_eq!(fs::read_to_string(old).unwrap(), "initial");
        fs::rename(data.join(STORE), data.join("partial-backup")).unwrap();
        assert!(state(data).is_err());
        symlink(data.join("partial-backup"), data.join(STORE)).unwrap();
        assert!(state(data).is_err());
    }

    #[test]
    fn proof_changes_on_directory_replacement_but_not_on_client_activity() {
        let temp = tempfile::tempdir().unwrap();
        let ctx = Context::for_test(temp.path());
        let managed = temp.path().join(format!("account-{}", "a".repeat(64)));
        let other = temp.path().join("original");
        fs::DirBuilder::new().mode(0o700).create(&managed).unwrap();
        let original = anchor(&ctx, "codex").unwrap();
        assert_eq!(original.1, 1);
        fs::write(managed.join("client"), "unchanged target").unwrap();
        assert_eq!(anchor(&ctx, "codex").unwrap(), original);
        fs::rename(&managed, &other).unwrap();
        symlink(&other, &managed).unwrap();
        assert!(anchor(&ctx, "codex").is_err());
        fs::remove_file(&managed).unwrap();
        fs::DirBuilder::new().mode(0o700).create(&managed).unwrap();
        assert_ne!(anchor(&ctx, "codex").unwrap(), original);
        let journal = staging(temp.path()).unwrap();
        symlink(other.join("client"), journal.join("pages.jsonl")).unwrap();
        assert!(staging(temp.path()).is_err());
    }
}
