mod catalog;
mod files;
mod model;
mod rollout;
mod snapshot;
mod socket;
#[cfg(test)]
mod tests;

use agentdrome_plugin_sdk::{Call, Context, Phase};
use anyhow::{Context as _, Result, bail, ensure};
use catalog::Catalog;
use files::Root;
use model::Mapping;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use snapshot::{BACKUPS, Image, RESTORED};
use std::{env, path::PathBuf};

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct List {
    offset: usize,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Backup {
    session_ids: Vec<String>,
    expect: Option<String>,
    #[serde(default)]
    include_children: bool,
    #[serde(default)]
    copy: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Verify {
    backup_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Restore {
    backup_id: String,
    expect: Option<String>,
    #[serde(default)]
    projects: Vec<Mapping>,
    #[serde(default)]
    providers: Vec<Mapping>,
    #[serde(default)]
    copy: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Prepare {
    restore_id: String,
    session_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Socket {
    session_id: String,
}

fn input<T: DeserializeOwned>(call: &Call) -> Result<T> {
    serde_json::from_value(call.input.clone()).context("无效迁移参数")
}

fn native(private: &Root) -> Result<Root> {
    let path = env::var_os("AGENTDROME_CODEX_HOME")
        .or_else(|| env::var_os("CODEX_HOME"))
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".codex")))
        .context("未配置 Codex 目录")?;
    ensure!(
        !private.path.starts_with(&path) && !path.starts_with(&private.path),
        "源目录与迁移目录应相互隔离"
    );
    Root::open(&path, false).context("请检查本机 Codex 目录和权限")
}

// Rebuilt on every phase. No directories are created during preview, and
// identical copies are reusable only after a full integrity check.
fn publish(
    root: &Root,
    call: &Call,
    collection: &str,
    image: Image,
    expect: Option<String>,
) -> Result<Value> {
    let id = image.id()?;
    // CLI --apply may take place in a second invocation. Pin a previously
    // reviewed set of children, source contents and mappings across both.
    ensure!(
        expect.as_ref().is_none_or(|expected| expected == &id),
        "副本内容与上次预演不符，请重新确认"
    );
    let mut summary = image.summary(&id);
    let present = root.exists(collection)? && root.child(collection, false)?.exists(&id)?;
    summary["changed"] = json!(!present);
    if present {
        drop(image);
        Image::open(root, collection, &id, false).context("目标已有变化，请改用其他 copy 编号")?;
        return confirm(call, summary);
    }
    let receipt = confirm(call, summary)?;
    if call.phase == Phase::Apply {
        root.check()?;
        let group = root.child(collection, true)?;
        group
            .publish(&id, |stage| {
                image.write(stage)?;
                Image::read(stage, &id, collection == RESTORED, false)?;
                Ok(())
            })
            .context("无法写入或验证隔离副本，未覆盖已有目录")?;
        root.check()?;
    }
    Ok(receipt)
}

fn confirm(call: &Call, summary: Value) -> Result<Value> {
    ensure!(
        call.phase == Phase::Preview
            || (call.phase == Phase::Apply && call.preview.as_ref() == Some(&summary)),
        "会话或目标副本发生变化，请重新预演"
    );
    Ok(summary)
}

fn backup(root: &Root, id: &str) -> Result<Image> {
    Image::open(root, BACKUPS, id, false).context("无法验证备份，请检查编号、权限、索引和日志")
}

pub fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    ensure!(
        matches!(call.app.as_str(), "" | "codex") && call.instance == "default",
        "仅支持本机默认 Codex 实例"
    );
    let root = Root::open(ctx.data_dir(), true).context("私有迁移目录不可用")?;
    root.lock(call.phase == Phase::Apply)
        .context("迁移目录正忙")?;
    match call.capability.as_str() {
        "session_migration.list" => {
            let req: List = input(call)?;
            let source = native(&root)?;
            Catalog::open(&source)
                .and_then(|db| db.list(req.offset, req.limit.unwrap_or(20)))
                .context("无法读取索引，请先退出客户端并检查 state_5.sqlite 是否完整、独立")
        }
        "session_migration.backup" => {
            let req: Backup = input(call)?;
            let image = Image::collect(
                &native(&root)?,
                req.session_ids,
                req.include_children,
                req.copy,
            )
            .context("无法备份，请先退出客户端，检查索引、日志、文件权限和选定分支的祖先")?;
            publish(&root, call, BACKUPS, image, req.expect)
        }
        "session_migration.verify" => {
            let req: Verify = input(call)?;
            Ok(backup(&root, &req.backup_id)?.summary(&req.backup_id))
        }
        "session_migration.restore" => {
            let req: Restore = input(call)?;
            let image = backup(&root, &req.backup_id)?
                .restore(req.backup_id, req.projects, req.providers, req.copy)
                .context("无法应用映射，请检查原始项目路径、供应商和目标值")?;
            publish(&root, call, RESTORED, image, req.expect)
        }
        "session_migration.prepare" => {
            let req: Prepare = input(call)?;
            Image::open(&root, RESTORED, &req.restore_id, true)
                .context(
                    "恢复副本无法验证，请检查编号、权限和完整性，或使用其他 copy 编号重新恢复",
                )?
                .prepare(&req.restore_id, &req.session_id)
        }
        "session_migration.socket" => {
            let req: Socket = input(call)?;
            socket::diagnose(&native(&root)?, &req.session_id).context("无法完成本机只读套接字诊断")
        }
        _ => bail!("不支持的会话迁移能力"),
    }
}
