//! Standalone metering sink. The host supplies the authenticated source node.
//! Reads, ingest, import and replacement all use the same reporting contract.
mod ledger;
mod legacy;
mod query;
mod snapshot;

use agentdrome_plugin_sdk::{
    Call, Capability, Context, Effect, Manifest, Phase, Role, Visibility, serve,
};
use anyhow::{Context as _, Result, ensure};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, backup::Backup};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

fn manifest() -> Manifest {
    let filter = json!({"type":"object","properties":{
        "node":{"type":"string"},"app":{"type":"string"},"model":{"type":"string"},
        "provider":{"type":"string"},"from":{"type":"integer"},"to":{"type":"integer"},
        "limit":{"type":"integer","minimum":1,"maximum":500},"offset":{"type":"integer","minimum":0}}});
    let mut manifest = Manifest::new(
        "telemetry",
        "用量账本",
        "本机与中心节点共用的用量和配额账本",
    );
    for (op, name, keys) in [
        (
            "summary",
            "用量汇总",
            vec!["requests", "input", "output", "cost_usd", "groups"],
        ),
        ("history", "请求历史", vec!["records", "has_more"]),
        ("quota", "配额历史", vec!["observations", "has_more"]),
    ] {
        let mut input = filter.clone();
        if op != "quota" {
            input["properties"]["channel"] =
                json!({"enum":["sessions","gateway"],"default":"sessions"});
        }
        manifest = manifest.capability(
            Capability::new(format!("telemetry.{op}"), name, Effect::Read)
                .input(input)
                .output(json!({"type":"object","required":keys})),
        );
    }
    manifest.capability(Capability::new("telemetry.ingest","写入用量与配额",Effect::Write)
        .resource("ledger").visibility(Visibility::Private)
        .input(json!({"type":"object","properties":{"records":{"type":"array"},"observations":{"type":"array"}}})))
        .capability(Capability::new("telemetry.import","导入旧账本",Effect::Write)
            .resource("ledger").visibility(Visibility::Local)
            .description("读取一致的 SQLite 快照。先预览核账结果，再确认写入。")
            .input(json!({"type":"object","required":["sources"],"properties":{"sources":{"type":"array","minItems":1,
             "items":{"type":"object","required":["path"],"properties":{"path":{"type":"string"},"node":{"type":"string"},
             "node_map":{"type":"object"},"utc_offset_minutes":{"type":"integer"}}}},"dry_run":{"type":"boolean"}}})))
        .capability(Capability::new("telemetry.export","导出账本快照",Effect::Read)
            .resource("ledger").visibility(Visibility::Local)
            .input(json!({"type":"object","properties":{"cursor":{"type":["string","null"]},"limit":{"type":"integer"}}})))
        .capability(Capability::new("telemetry.restore","替换账本快照",Effect::Write)
            .resource("ledger").visibility(Visibility::Private)
            .input(json!({"type":"object","required":["page"],"properties":{"page":{"type":"object"}}})))
}

fn main() -> Result<()> {
    serve(manifest(), handle)
}

fn open(path: &Path, simulate: bool, read: bool) -> Result<Connection> {
    if simulate || read {
        if !path.try_exists()? {
            let db = Connection::open_in_memory()?;
            ledger::init(&db)?;
            return Ok(db);
        }
        let source = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        if read {
            return Ok(source);
        }
        // A dry run exercises the actual merge code without a target file write.
        let mut scratch = Connection::open_in_memory()?;
        Backup::new(&source, &mut scratch)?.run_to_completion(
            256,
            Duration::from_millis(1),
            None,
        )?;
        return Ok(scratch);
    }
    std::fs::create_dir_all(path.parent().context("missing data directory")?)?;
    let db = Connection::open(path)?;
    ledger::init(&db)?;
    Ok(db)
}

fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    let read = call.phase == Phase::Query;
    let simulate = call.phase == Phase::Preview
        || (call.capability == "telemetry.import" && call.input["dry_run"] == true);
    let mut db = open(&ctx.data_dir().join("ledger.db"), simulate, read)?;
    db.busy_timeout(Duration::from_secs(10))?;
    let tx = db.transaction_with_behavior(if read {
        TransactionBehavior::Deferred
    } else {
        TransactionBehavior::Immediate
    })?;
    let result = match call.capability.as_str() {
        "telemetry.ingest" => ledger::ingest(
            &tx,
            &call.node,
            &call.app,
            call.role == Role::Hub,
            call.input.clone(),
        )?,
        "telemetry.summary" | "telemetry.history" | "telemetry.quota" => {
            let mut input = call.input.clone();
            if input["app"].is_null() && !call.app.is_empty() {
                input["app"] = json!(call.app);
            }
            let filter = serde_json::from_value(input)?;
            if call.capability == "telemetry.summary" {
                query::summary(&tx, &filter, true)?
            } else {
                query::history(&tx, &filter, call.capability == "telemetry.quota")?
            }
        }
        "telemetry.export" => snapshot::export(&tx, call.input.clone())?,
        "telemetry.restore" => snapshot::restore(&tx, call.input.clone())?,
        "telemetry.import" => {
            let report = legacy::import(&tx, &call.node, call.input.clone(), simulate)?;
            if !simulate {
                ensure!(
                    call.preview
                        .as_ref()
                        .is_some_and(|v| v["receipt"] == report["receipt"]),
                    "source or destination changed; preview import again"
                );
            }
            report
        }
        _ => anyhow::bail!("unsupported telemetry capability"),
    };
    tx.commit()?;
    Ok(result)
}

#[cfg(test)]
mod tests;
