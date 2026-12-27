//! Standalone metering sink. The host supplies the authenticated source node.
//! Reads, ingest, import and replacement all use the same reporting contract.
#[cfg(unix)]
mod backup;
mod compare;
mod ledger;
mod legacy;
mod query;
mod reprice;
mod retention;
mod snapshot;
mod sources;

use agentdrome_plugin_sdk::{
    Call, Capability, Context, Effect, Manifest, Phase, Role, Visibility, serve,
};
use anyhow::{Context as _, Result, ensure};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, backup::Backup};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

fn manifest() -> Manifest {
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
        (
            "quota_status",
            "按目标查看最近配额",
            vec!["items", "has_more", "pools"],
        ),
        (
            "reconcile",
            "会话与网关核账",
            vec!["pairs", "has_more", "counts"],
        ),
    ] {
        let input = query::schema(op);
        manifest = manifest.capability(
            Capability::new(format!("telemetry.{op}"), name, Effect::Read)
                .input(input)
                .output(json!({"type":"object","required":keys})),
        );
    }
    #[cfg(unix)]
    {
        manifest = backup::capabilities(manifest);
    }
    manifest.requires("pricing.quote").capability(reprice::capability())
        .capability(Capability::new("telemetry.compare","核对候选用量",Effect::Read).visibility(Visibility::Private))
        .capability(Capability::new("telemetry.ingest","写入用量与配额",Effect::Write)
        .resource("ledger").visibility(Visibility::Private)
        .input(json!({"type":"object","x-data-versions":[1,2],"properties":{"records":{"type":"array"},"observations":{"type":"array"}}})))
        .capability(legacy::capability())
        .capability(legacy::exclusions_capability())
        .capability(sources::capability())
        .capability(retention::capability())
        .capability(Capability::new("telemetry.export","导出账本快照",Effect::Read)
            .resource("ledger").visibility(Visibility::Local)
            .input(json!({"type":"object","properties":{"cursor":{"type":["string","null"]},"limit":{"type":"integer"}}})))
        .capability(Capability::new("telemetry.restore","替换账本快照",Effect::Write)
            .resource("ledger").visibility(Visibility::Private)
            .input(json!({"type":"object","x-data-versions":[1,2,3],"required":["page"],"properties":{"page":{"type":"object"}}})))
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
        let source = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        source.busy_timeout(Duration::from_secs(10))?;
        // A concurrent first writer may have created the file without yet
        // committing its schema. The last committed ledger is then empty.
        // Old interrupted initializations are repaired only in a private copy.
        let complete: bool = source.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='view' AND name='reported')",
            [],
            |r| r.get(0),
        )?;
        if read && complete {
            retention::register(&source)?;
            return Ok(source);
        }
        // A dry run exercises the actual merge code without a target file write.
        let mut scratch = Connection::open_in_memory()?;
        Backup::new(&source, &mut scratch)?.run_to_completion(
            256,
            Duration::from_millis(1),
            None,
        )?;
        if !complete {
            let recognizable:bool=scratch.query_row("SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema) OR EXISTS(SELECT 1 FROM sqlite_schema WHERE name='metadata' AND type='table')",[],|r|r.get(0))?;
            ensure!(recognizable, "unrecognized ledger schema");
        }
        // Register the writer even when the scratch database already has
        // retention triggers. Only this disposable copy may be upgraded.
        ledger::init(&scratch)?;
        return Ok(scratch);
    }
    std::fs::create_dir_all(path.parent().context("missing data directory")?)?;
    let db =
        Connection::open_with_flags(path, OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
    ledger::init(&db)?;
    Ok(db)
}

fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    #[cfg(unix)]
    if call.capability == "telemetry.backups" {
        return backup::list(ctx.data_dir(), call);
    }
    let read = call.phase == Phase::Query
        || call.capability == "telemetry.backup"
        || matches!(
            call.capability.as_str(),
            "telemetry.reprice" | "telemetry.recover" | "telemetry.maintain"
        ) && call.phase == Phase::Preview;
    let simulate = call.phase == Phase::Preview
        || (call.capability == "telemetry.import" && call.input["dry_run"] == true);
    let mut db = open(&ctx.data_dir().join("ledger.db"), simulate && !read, read)?;
    db.busy_timeout(Duration::from_secs(10))?;
    let tx = db.transaction_with_behavior(if read {
        TransactionBehavior::Deferred
    } else {
        TransactionBehavior::Immediate
    })?;
    let result = match call.capability.as_str() {
        "telemetry.compare" => compare::compare(&tx, &call.node, &call.app, call.input.clone())?,
        "telemetry.ingest" => ledger::ingest(
            &tx,
            &call.node,
            &call.app,
            call.role == Role::Hub
                || (!call.node.is_empty()
                    && call.node == call.local_node
                    && call.input["records"].as_array().is_some_and(|rows| {
                        rows.iter().all(|row| {
                            row["source"] != "gateway"
                                || row["metadata_v2"]["source_ref"] == "proxy:local"
                        })
                    })),
            call.input.clone(),
        )?,
        "telemetry.summary"
        | "telemetry.history"
        | "telemetry.quota"
        | "telemetry.quota_status"
        | "telemetry.reconcile" => {
            let mut input = call.input.clone();
            if input["app"].is_null() && !call.app.is_empty() {
                input["app"] = json!(call.app);
            }
            let filter = serde_json::from_value(input)?;
            match call.capability.as_str() {
                "telemetry.summary" => query::summary(&tx, &filter, true)?,
                "telemetry.quota_status" => query::quota_status(&tx, &filter)?,
                "telemetry.reconcile" => query::reconcile(&tx, &filter)?,
                _ => query::history(&tx, &filter, call.capability == "telemetry.quota")?,
            }
        }
        "telemetry.reprice" => reprice::run(&tx, call, |input| ctx.call("pricing.quote", input))?,
        "telemetry.maintain" => retention::run(&tx, call)?,
        "telemetry.export" => snapshot::export(&tx, call.input.clone())?,
        "telemetry.restore" => snapshot::restore(&tx, call.input.clone())?,
        #[cfg(unix)]
        "telemetry.backup" | "telemetry.recover" => backup::run(ctx.data_dir(), &tx, call)?,
        "telemetry.exclusions" => legacy::exclusions(&tx, call.input.clone())?,
        "telemetry.sources" => sources::read(&tx, call.input.clone())?,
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
