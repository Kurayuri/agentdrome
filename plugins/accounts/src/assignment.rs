//! The hub owns assignments. Changing an assignment never queues a command
//! on a device. Both catalog publication and each new gateway authorization
//! check the deadline independently of any UI or scheduled cleanup.
mod audit;
mod topology;
pub(super) use audit::record;

use super::{Account, get};
use agentdrome_plugin_sdk::{Call, Context, Phase, Role};
use anyhow::{Context as _, Result, ensure};
use chrono::Utc;
use rusqlite::{Connection, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

pub fn schema() -> Value {
    let ids = json!({"type":"array","uniqueItems":true,"minItems":1,"maxItems":32,
        "items":{"type":"string","minLength":1}});
    json!({"type":"object","x-host-roles":["hub"],"additionalProperties":false,"required":["action","ids","nodes"],"properties":{
        "action":{"type":"string","enum":["grant","revoke"]},
        "ids":ids,"nodes":ids,
        "expires_at":{"type":"integer","minimum":1,"maximum":253402300799_i64,
            "description":"到期时间，Unix 秒。授权时留空表示长期授权。"}
    }})
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Action {
    Grant,
    Revoke,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    action: Action,
    ids: Vec<String>,
    nodes: Vec<String>,
    expires_at: Option<i64>,
}

fn valid_keys(keys: &[String]) -> bool {
    (1..=32).contains(&keys.len())
        && keys.iter().collect::<BTreeSet<_>>().len() == keys.len()
        && keys
            .iter()
            .all(|key| Uuid::parse_str(key).is_ok_and(|i| i.to_string() == *key))
}

pub(super) fn permitted(account: &Account, node: &str, now: i64) -> bool {
    account.nodes.iter().any(|v| v == node) && account.expiry.get(node).is_none_or(|at| *at > now)
}

fn apply(old: &Account, batch: &Batch) -> Result<Account> {
    ensure!(
        old.custody == "hub" && old.kind == "api_key",
        "只能调整中心托管 API 账号的授权"
    );
    let mut next = old.clone();
    for node in &batch.nodes {
        match batch.action {
            Action::Grant => {
                ensure!(old.status == "ready", "账号未就绪");
                if !next.nodes.contains(node) {
                    next.nodes.push(node.clone());
                }
                if let Some(at) = batch.expires_at {
                    next.expiry.insert(node.clone(), at);
                } else {
                    next.expiry.remove(node);
                }
            }
            Action::Revoke => {
                next.nodes.retain(|id| id != node);
                next.expiry.remove(node);
            }
        }
    }
    next.nodes.sort();
    ensure!(next.nodes.len() <= 128, "单账号授权节点数超出限制");
    if next.nodes != old.nodes || next.expiry != old.expiry {
        next.revision = old.revision.checked_add(1).context("账号版本超过限制")?;
    }
    Ok(next)
}

pub(super) fn handle(ctx: &mut Context, db: &mut Connection, call: &Call) -> Result<Value> {
    ensure!(
        call.role == Role::Hub
            && !call.local_node.is_empty()
            && call.local_node == call.node
            && call.instance == "default",
        "请在中心本机管理节点授权"
    );
    match call.capability.as_str() {
        "account.topology" => return topology::read(ctx, db, call),
        "assignment.history" => return audit::read(db, call),
        "account.assign" => (),
        _ => anyhow::bail!("不支持的授权操作"),
    }
    let batch: Batch = serde_json::from_value(call.input.clone()).context("批量授权参数无效")?;
    ensure!(
        valid_keys(&batch.ids) && valid_keys(&batch.nodes),
        "请选择 1 至 32 个账号和节点"
    );
    if let Some(at) = batch.expires_at {
        ensure!(
            batch.action == Action::Grant && at > Utc::now().timestamp() && at <= 253402300799,
            "到期时间必须在将来，撤权时请省略时间"
        );
    }
    // An unavailable provider directory must never block revocation.
    let providers = topology::providers(ctx);
    let providers_available = providers.is_ok();
    ensure!(
        providers_available || batch.action == Action::Revoke,
        "无法核对关联供应商，暂时只能撤销授权"
    );
    let providers = providers.unwrap_or_default();
    let tx = db.transaction_with_behavior(if call.phase == Phase::Apply {
        TransactionBehavior::Immediate
    } else {
        TransactionBehavior::Deferred
    })?;
    let mut edits = Vec::new();
    let mut changes = Vec::new();
    for id in &batch.ids {
        let old = get(&tx, id)?;
        ensure!(
            call.app.is_empty() || old.app == call.app,
            "账号所属应用不匹配"
        );
        let next = apply(&old, &batch)?;
        let matching = providers.get(id).map(Vec::as_slice).unwrap_or_default();
        let impacts: Vec<_> = batch
            .nodes
            .iter()
            .map(|node| {
                json!({"node":node,
            "before":{"assigned":old.nodes.contains(node),"expires_at":old.expiry.get(node)},
            "after":{"assigned":next.nodes.contains(node),"expires_at":next.expiry.get(node)}})
            })
            .collect();
        changes.push(json!({"account_id":id,"account_name":old.name,"app":old.app,"account_revision":old.revision,
            "changed":old.revision!=next.revision,"providers":matching,"nodes":impacts}));
        if next.revision != old.revision {
            edits.push((old, next))
        }
    }
    let message = match (batch.action, batch.expires_at) {
        (Action::Grant, Some(_)) => {
            "选定节点可在到期前使用这些账号关联的全部供应商。修改仅保存在中心。"
        }
        (Action::Grant, None) => {
            "所选组合将长期有效，包括原来设置了到期时间的授权。授权覆盖这些账号关联的全部供应商。"
        }
        (Action::Revoke, _) => "撤回所选组合，新请求立即失效。离线设备不会收到延后执行的控制命令。",
    };
    let plan = json!({"action":call.input["action"],"changes":changes,"changed":edits.len(),
        "providers_available":providers_available,
        "message":message,"network":false,"interrupts_tasks":false});
    if call.phase == Phase::Preview {
        return Ok(plan);
    }
    ensure!(
        call.phase == Phase::Apply && call.preview.as_ref() == Some(&plan),
        "账号或供应商已改变，请重新核对授权"
    );
    for (old, next) in &edits {
        let affected = tx.execute(
            "UPDATE accounts SET public=?1 WHERE id=?2 AND public=?3",
            params![
                serde_json::to_string(next)?,
                old.id,
                serde_json::to_string(old)?
            ],
        )?;
        ensure!(affected == 1, "账号版本已变化，请重新预览");
        record(&tx, call, Some(old), Some(next))?;
        let saved = get(&tx, &old.id)?;
        ensure!(
            saved.revision == next.revision
                && saved.nodes == next.nodes
                && saved.expiry == next.expiry,
            "授权回读失败"
        );
    }
    if let Some(at) = batch.expires_at {
        ensure!(at > Utc::now().timestamp(), "授权已过期，请重新预览")
    }
    tx.commit()?;
    Ok(plan)
}
