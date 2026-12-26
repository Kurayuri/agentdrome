//! Host-only registry handover. Only the public, inactive representation is
//! portable. Neither the SDK journal nor either RPC ever receives vault data.
mod store;
mod validate;

use super::{Account, connection};
use agentdrome_plugin_sdk::{Call, Phase, migration};
use anyhow::{Context as _, Result, ensure};
use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;
use store::State;

const SCHEMA: u64 = 1;
const FEATURE: &str = "account-reauth-v1";

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Row {
    Current { account: Account },
    Retired { id: String },
    Assignment { entry: Assignment },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Assignment {
    id: u64,
    at: i64,
    actor: String,
    account_id: String,
    revision: u64,
    node: String,
    event: String,
    previous_expiry: Option<i64>,
    expires_at: Option<i64>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Summary {
    accounts: usize,
    native: usize,
    api_keys: usize,
    ready: usize,
    reauthorize: usize,
    retired: usize,
    assignments: usize,
    grants: usize,
}

impl Summary {
    fn metadata(&self) -> Value {
        json!({"required":[FEATURE],"supports":[FEATURE],"summary":self})
    }
}

pub(super) fn handle(dir: &Path, call: &Call) -> Result<Value> {
    ensure!(
        !call.node.is_empty()
            && call.local_node == call.node
            && call.app.is_empty()
            && call.instance == "default",
        "账号交接仅限本机全局默认实例"
    );
    ensure!(
        std::env::var_os("AGENTDROME_VAULT_KEY_FILE").is_none(),
        "外部密钥模式不支持账号交接"
    );
    match (call.capability.as_str(), &call.phase) {
        ("account.snapshot", Phase::Query) => {
            store::check_files(dir)?;
            let mut db = connection(dir, false)?;
            let tx = db.transaction()?;
            let state = State::read(&tx, dir, call.role)?;
            let mut page = migration::export(SCHEMA, &state.rows, &call.input)?;
            if page["offset"] == 0 {
                page["migration"] = state.summary.metadata();
            }
            Ok(page)
        }
        ("account.restore", Phase::Apply) => restore(dir, call),
        _ => anyhow::bail!("账号交接需要本机确认"),
    }
}

fn restore(dir: &Path, call: &Call) -> Result<Value> {
    // Even partial pages go to a plain SDK journal. Reject extra fields, active
    // credentials and unrecognised formats *before* allowing a page to be staged.
    let page = validate::page(&call.input, call.role)?;
    let staging = dir.join("transfer");
    store::check_staging(&staging)?;
    let mut db = if store::check_files(dir)? {
        // Inspect existing stores without implicitly recreating missing tables.
        // A legacy audit table is initialized only inside the publish transaction.
        let db = Connection::open_with_flags(
            dir.join("accounts.sqlite3"),
            OpenFlags::SQLITE_OPEN_READ_WRITE,
        )?;
        db.execute_batch("PRAGMA secure_delete=ON;")?;
        db
    } else {
        connection(dir, true)?
    };
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let state = State::read(&tx, dir, call.role)?;
    let before = state.destination_stamp()?;
    let mut pending = Some(tx);
    let receipt = migration::restore(&staging, SCHEMA, &before, page, |rows| {
        let tx = pending.take().context("账号交接事务不可用")?;
        let records = validate::parse(rows, call.role)?;
        validate::records(&records)?;
        store::write(&tx, &records)?;
        // Verify the physical destination before committing. Re-export alone
        // normalizes ready accounts and cannot prove that all keys were removed.
        store::verify_inactive(&tx)?;
        let readback = State::read(&tx, dir, call.role)?;
        ensure!(
            readback.rows == rows && readback.summary.ready == 0,
            "账号目录回读与源不一致"
        );
        let after = migration::snapshot(SCHEMA, &readback.rows)?;
        ensure!(page["snapshot"] == after, "账号交接摘要不一致");
        store::probe_vault(dir)?;
        tx.commit()?;
        Ok(after)
    })?;
    // The SDK skips publication for identical content and repeated receipts.
    // In this case the destination stamp already proves that the checked actual
    // state has no ready accounts, but a new empty owner still needs a vault.
    if receipt["complete"] == true
        && let Some(tx) = pending
    {
        ensure!(
            before == page["snapshot"] && state.summary.ready == 0,
            "账号交接状态不一致"
        );
        store::verify_inactive(&tx)?;
        store::probe_vault(dir)?;
    }
    Ok(receipt)
}

#[cfg(test)]
mod tests;
