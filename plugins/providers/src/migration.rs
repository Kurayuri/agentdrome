//! In-place owner replacement on a single host. This is separate from the
//! portable user-facing configuration list, which creates new placeholders.
//! Only typed provider records and account references travel through the SDK.
mod validate;

use crate::{
    catalog::{self, Provider},
    lifecycle,
};
use agentdrome_plugin_sdk::{
    Call, Capability, Context, Effect, Manifest, Phase, Visibility, migration,
};
use anyhow::{Context as _, Result, ensure};
use rusqlite::{Connection, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const SCHEMA: u64 = 1;

pub(super) fn capabilities(manifest: Manifest) -> Manifest {
    manifest
        .capability(Capability::new("provider.snapshot","迁出本机供应商目录",Effect::Read)
            .visibility(Visibility::Private)
            .input(json!({"type":"object","properties":{"limit":{"type":"integer"},"cursor":{"type":["string","null"]}}})))
        .capability(Capability::new("provider.restore","恢复本机供应商目录",Effect::Write)
            .visibility(Visibility::Private)
            .input(json!({"type":"object","required":["page"],"properties":{"page":{"type":"object"}}})))
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Row {
    Current {
        provider: Provider,
    },
    Retired {
        id: String,
    },
    History {
        provider: Provider,
        saved_at: i64,
        reason: String,
    },
}

struct State {
    rows: Vec<Value>,
    summary: Value,
}

impl State {
    fn read(db: &Connection) -> Result<Self> {
        let mut records = vec![];
        let mut live = db.prepare("SELECT id,data,assigned FROM providers ORDER BY rowid")?;
        let mut rows = live.query([])?;
        while let Some(row) = rows.next()? {
            let p: Provider =
                serde_json::from_str(&row.get::<_, String>(1)?).context("供应商字段无效")?;
            ensure!(
                row.get::<_, String>(0)? == p.id && row.get::<_, i64>(2)? == i64::from(p.assigned),
                "供应商索引和归属不一致"
            );
            records.push(Row::Current { provider: p });
        }
        for id in catalog::retired(db)? {
            records.push(Row::Retired { id });
        }
        if lifecycle::has_history(db)? {
            let mut query =
                db.prepare("SELECT id,revision,data,saved_at,reason FROM history ORDER BY rowid")?;
            let mut rows = query.query([])?;
            while let Some(row) = rows.next()? {
                let p: Provider = serde_json::from_str(&row.get::<_, String>(2)?)
                    .context("历史供应商字段无效")?;
                ensure!(
                    row.get::<_, String>(0)? == p.id && row.get::<_, u64>(1)? == p.revision,
                    "历史版本索引不一致"
                );
                records.push(Row::History {
                    provider: p,
                    saved_at: row.get(3)?,
                    reason: row.get(4)?,
                });
            }
        }
        let summary = validate::records(&records)?;
        let rows = records
            .into_iter()
            .map(serde_json::to_value)
            .collect::<Result<_, _>>()?;
        Ok(Self { rows, summary })
    }
}

pub(super) fn snapshot(db: &mut Connection, call: &Call) -> Result<Value> {
    ensure!(
        call.phase == Phase::Query
            && call.app.is_empty()
            && !call.node.is_empty()
            && call.node == call.local_node,
        "目录快照必须是全局读取"
    );
    let tx = db.transaction()?;
    let state = State::read(&tx)?;
    let mut page = migration::export(SCHEMA, &state.rows, &call.input)?;
    if page["offset"] == 0 {
        page["migration"] =
            json!({"required":["registry-v1"],"supports":["registry-v1"],"summary":state.summary});
    }
    Ok(page)
}

fn write(db: &Connection, records: &[Row]) -> Result<()> {
    db.execute_batch("DELETE FROM providers; DELETE FROM retired; DELETE FROM history;")?;
    for row in records {
        match row {
            Row::Current { provider } => catalog::write(db, provider)?,
            Row::Retired { id } => {
                db.execute("INSERT INTO retired(id) VALUES(?1)", [id])?;
            }
            Row::History {
                provider,
                saved_at,
                reason,
            } => {
                db.execute(
                    "INSERT INTO history(id,revision,saved_at,reason,data) VALUES(?1,?2,?3,?4,?5)",
                    params![
                        provider.id,
                        provider.revision,
                        saved_at,
                        reason,
                        serde_json::to_string(provider)?
                    ],
                )?;
            }
        }
    }
    Ok(())
}

fn check_references(ctx: &mut Context, records: &[Row]) -> Result<()> {
    if records
        .iter()
        .any(|r| matches!(r,Row::Current{provider} if !provider.assigned))
    {
        let accounts = ctx.call("account.list", json!({}))?;
        validate::references(records, &accounts)?;
    }
    Ok(())
}

fn parse(rows: &[Value]) -> Result<Vec<Row>> {
    rows.iter()
        .cloned()
        .map(serde_json::from_value)
        .collect::<Result<_, _>>()
        .context("无效的供应商快照")
}

pub(super) fn restore(ctx: &mut Context, db: &mut Connection, call: &Call) -> Result<Value> {
    ensure!(
        call.phase == Phase::Apply
            && call.app.is_empty()
            && !call.node.is_empty()
            && call.node == call.local_node,
        "供应商迁移需本机全局确认"
    );
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let state = State::read(&tx)?;
    let before = migration::snapshot(SCHEMA, &state.rows)?;
    let page = &call.input["page"];
    if page["snapshot"] == before && page["next"].is_null() {
        // The SDK skips publishing identical content. The account owner may
        // still have changed while a disabled destination was offline.
        check_references(ctx, &parse(&state.rows)?)?;
    }
    let staging = ctx.data_dir().join("transfer");
    migration::restore(&staging, SCHEMA, &before, page, |rows| {
        let records = parse(rows)?;
        validate::records(&records)?;
        check_references(ctx, &records)?;
        write(&tx, &records)?;
        let readback = State::read(&tx)?;
        ensure!(readback.rows == rows, "供应商目录回读与源不一致");
        let after = migration::snapshot(SCHEMA, &readback.rows)?;
        tx.commit()?;
        Ok(after)
    })
}

#[cfg(test)]
mod tests;
