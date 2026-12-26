//! Local, append-only recovery, independent of the destructive, private
//! replacement protocol. Both operations run in the ledger owner's transaction.
mod format;
mod merge;
mod store;

use crate::ledger;
use agentdrome_plugin_sdk::{Call, Capability, Effect, Manifest, Phase, Visibility};
use anyhow::{Result, ensure};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{self, BufWriter},
    path::Path,
};
use store::Location;

pub fn capabilities(mut manifest: Manifest) -> Manifest {
    for (id, title, description) in [
        (
            "telemetry.backup",
            "备份本机账本",
            "保存本机账本全部明细、日汇总和配额，包含被汇总遮盖的记录。文件仅保存在本机，名称不可重复。",
        ),
        (
            "telemetry.recover",
            "恢复本机账本",
            "校验备份并保留原节点归属。仅新增缺失记录，已有金额、配额或修订不一致时整批停止。",
        ),
    ] {
        manifest = manifest.capability(Capability::new(id, title, Effect::Write)
            .visibility(Visibility::Local).resource("ledger").description(description)
            .input(json!({"type":"object","required":["name"],"additionalProperties":false,
                "properties":{"name":{"type":"string","title":"备份名","minLength":1,"maxLength":64,
                    "pattern":"^[a-zA-Z0-9_-]+$","description":"仅用字母、数字、下划线和连字符，不含扩展名。"}}}))
            .output(json!({"type":"object","required":["name","snapshot","records","counts","sha256","receipt","safe","verified"]})));
    }
    manifest.capability(Capability::new("telemetry.backups","列出本机账本备份",Effect::Read)
        .visibility(Visibility::Local)
        .description("仅列出本机私有目录中符合命名规则的备份文件名、字节数和修改时间。恢复预演时再校验文件内容。")
        .input(json!({"type":"object","additionalProperties":false,
            "properties":{"limit":{"type":"integer","minimum":1,"maximum":100,"default":50},
            "offset":{"type":"integer","minimum":0}}}))
        .output(json!({"type":"object","required":["items","has_more"]})))
}

pub fn list(root: &Path, call: &Call) -> Result<Value> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct List {
        limit: Option<usize>,
        #[serde(default)]
        offset: usize,
    }
    ensure!(
        call.phase == Phase::Query
            && !call.node.is_empty()
            && call.node == call.local_node
            && call.app.is_empty(),
        "expected a local query"
    );
    let List { limit, offset } = serde_json::from_value(call.input.clone())?;
    let limit = limit.unwrap_or(50);
    ensure!((1..=100).contains(&limit), "limit must be 1..100");
    store::list(root, limit, offset)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    name: String,
}

fn review(
    call: &Call,
    name: &str,
    db: &Connection,
    archive: &format::Archive,
    plan: Option<&merge::Plan>,
) -> Result<Value> {
    let mut out = json!({"name":name, "operation":call.capability, "source_node":archive.header.node,
        "snapshot":archive.header.snapshot, "ledger_snapshot":ledger::stamp(db)?,
        "records":archive.header.records, "counts":archive.summary.counts,
        "sha256":archive.summary.sha256, "safe":true, "verified":false});
    if let Some(plan) = plan {
        out["inserted"] = json!(plan.inserted);
        out["duplicates"] = json!(plan.duplicates);
        out["conflicts"] = json!(plan.conflicts);
        out["safe"] = json!(plan.conflicts == 0);
        out["merged_sha256"] = json!(plan.merged_sha256);
    }
    out["receipt"] = json!(format!("{:x}", Sha256::digest(serde_json::to_vec(&out)?)));
    if call.phase == Phase::Apply {
        ensure!(
            call.preview.as_ref() == Some(&out),
            "backup or ledger changed, preview again"
        );
    }
    Ok(out)
}

pub fn run(root: &Path, db: &Connection, call: &Call) -> Result<Value> {
    ensure!(
        matches!(call.phase, Phase::Preview | Phase::Apply)
            && !call.node.is_empty()
            && call.local_node == call.node
            && call.app.is_empty(),
        "expected a local ledger operation"
    );
    let Request { name } = serde_json::from_value(call.input.clone())?;
    let location = Location::open(root, &name, false)?;
    let apply = call.phase == Phase::Apply;
    let mut out = match call.capability.as_str() {
        "telemetry.backup" => {
            location.require_absent()?;
            let expected = format::write(db, &call.node, io::sink())?;
            let response = review(call, &name, db, &expected, None)?;
            if apply {
                Location::open(root, &name, true)?.publish(|file| {
                    let written = format::write(db, &call.node, BufWriter::new(&mut *file))?;
                    file.sync_all()?;
                    ensure!(
                        written == expected && format::read(file, |_| Ok(()))? == expected,
                        "backup readback differs from preview"
                    );
                    Ok(())
                })?;
            }
            response
        }
        "telemetry.recover" => {
            let mut file = location.read()?;
            let (archive, plan) = merge::preview(db, &mut file)?;
            let response = review(call, &name, db, &archive, Some(&plan))?;
            if apply {
                merge::apply(db, &mut file, archive, plan)?;
            }
            response
        }
        _ => anyhow::bail!("unsupported backup operation"),
    };
    out["verified"] = json!(apply);
    Ok(out)
}
