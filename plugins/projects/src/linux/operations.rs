//! Every operation is a separate local approval. Child writes have no host
//! preview of their own, so the adapter must validate its plan or receipt.
use super::{
    catalog::{Catalog, State},
    history::{Change, Status},
    model::{self, Item, Key, Kind},
    plan,
    store::Store,
};
use agentdrome_plugin_sdk::{Call, Context, Phase, now};
use anyhow::{Context as _, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Apply {
    workspace: Option<PathBuf>,
    kind: Kind,
    id: String,
    expect: String,
    review: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    receipt: Uuid,
    reviewed: Option<bool>,
}

fn selected(store: &Store, call: &Call, review: bool) -> Result<usize> {
    let request: Receipt = model::input(&call.input)?;
    ensure!(
        request.reviewed == review.then_some(true),
        "请先独立检查实际配置和回执"
    );
    store
        .history
        .iter()
        .position(|r| r.receipt == request.receipt)
        .context("找不到本应用的项目回执")
}

fn approved(call: &Call, preview: &Value) -> Result<bool> {
    if call.phase == Phase::Preview {
        return Ok(false);
    }
    ensure!(
        call.phase == Phase::Apply && call.preview.as_ref() == Some(preview),
        "计划或客户端状态已改变，请重新核对"
    );
    Ok(true)
}

pub fn history(store: &Store, _: &Call) -> Result<Value> {
    let records: Vec<_> = store.history.iter().rev().map(Change::public).collect();
    Ok(json!({"app":store.app,"records":records}))
}

pub fn apply(store: &mut Store, ctx: &mut Context, call: &Call) -> Result<Value> {
    let input: Apply = model::input(&call.input)?;
    ensure!(
        !input.kind.native(),
        "供应商和实例须独立核对，不能由项目应用"
    );
    let selection = store.select(input.workspace.as_deref())?;
    let key = Key {
        kind: input.kind,
        id: input.id,
    };
    let (source, item) = selection
        .items
        .iter()
        .find(|(_, i)| i.matches(&key))
        .context("项目已改变，请重新核对")?;
    let step = plan::available(store, item)
        .and_then(|_| plan::check(&mut Catalog::default(), ctx, &store.app, item))
        .map_err(|e| anyhow::anyhow!("{}", plan::help(e)))?
        .context("无需更改，请重新核对")?;
    ensure!(
        input.expect == plan::token(store, &selection, item, &step) && input.review == step.review,
        "请重新检查项目组合与原生预演中的差异和标识"
    );
    let preview = json!({"app":store.app,"workspace":input.workspace,"source":source,"item":item,
        "owner":step.owner,"scope":item.kind.scope(),"shared":true,"expect":input.expect,
        "review":input.review,"before":step.before.without_receipt(),"after":step.after.without_receipt(),
        "message":plan::impact(item.kind)});
    if !approved(call, &preview)? {
        return Ok(preview);
    }
    let mut request = item.request();
    request["expect"] = json!(step.review);
    let index = store.reserve(
        ctx,
        Change {
            receipt: Uuid::new_v4(),
            at: now(),
            workspace: input.workspace,
            owner: step.owner,
            definition: step.definition,
            item: item.clone(),
            before: step.before,
            after: step.after,
            status: Status::Applying,
        },
    )?;
    execute(store, ctx, index, request, false)
}

pub fn rollback(store: &mut Store, ctx: &mut Context, call: &Call) -> Result<Value> {
    let index = selected(store, call, false)?;
    let row = &store.history[index];
    ensure!(
        row.status == Status::Applied,
        "操作尚未核实、已被覆盖或已回退"
    );
    plan::available(store, &row.item).map_err(|e| anyhow::anyhow!("{}", plan::help(e)))?;
    let deps = row.item.kind.deps();
    row.owner
        .require(ctx, &[deps[0], deps[3]])
        .map_err(|e| anyhow::anyhow!("{}", plan::help(e)))?;
    ensure!(
        row.observed(ctx, &store.app).as_ref() == Ok(&row.after),
        "原生目录、配置或上次回执已变化，不能覆盖后续修改"
    );
    let preview = json!({"app":store.app,"record":row.public(),"scope":row.item.kind.scope(),
        "restore":row.before.without_receipt(),"shared":true,"message":plan::impact(row.item.kind)});
    if !approved(call, &preview)? {
        return Ok(preview);
    }
    let request = json!({"id":row.item.id,"receipt":row.after.receipt});
    store.history[index].status = Status::RollingBack;
    store.persist(ctx)?;
    execute(store, ctx, index, request, true)
}

fn acknowledged(
    reply: &Value,
    app: &str,
    item: &Item,
    receipt: &Option<String>,
    undo: bool,
) -> bool {
    if reply["id"] != item.id
        || reply["app"] != app
        || reply["scope"] != item.kind.scope()
        || reply["changed"] != true
        || reply["revision"] != item.revision
    {
        return false;
    }
    if item.kind == Kind::Mcp {
        reply["verified"] == true
            && reply["safe"] == true
            && reply["receipt"] == json!(receipt)
            && reply["action"]
                == if undo {
                    json!("rollback")
                } else {
                    item.request()["action"].clone()
                }
    } else {
        reply["status"] == "applied"
            && reply["kind"] == json!(item.kind)
            && if undo {
                reply["operation"] == "rollback" && reply.get("rollback") == Some(&Value::Null)
            } else {
                reply["operation"] == "set" && reply["rollback"]["receipt"] == json!(receipt)
            }
    }
}

fn execute(
    store: &mut Store,
    ctx: &mut Context,
    index: usize,
    request: Value,
    undo: bool,
) -> Result<Value> {
    let change = &store.history[index];
    let name = change.item.kind.deps()[if undo { 3 } else { 2 }];
    let unknown =
        "变更结果未核实，已保留操作记录。请检查 projects.history 和所属插件，核实前不要重试";
    let reply = ctx
        .call(name, request)
        .map_err(|_| anyhow::anyhow!(unknown))?;
    ensure!(
        acknowledged(
            &reply,
            &store.app,
            &change.item,
            &change.after.receipt,
            undo
        ),
        unknown
    );
    let expected = if undo {
        change.before.without_receipt()
    } else {
        change.after.clone()
    };
    ensure!(change.observed(ctx, &store.app) == Ok(expected), unknown);
    store.finish(
        ctx,
        index,
        if undo {
            Status::RolledBack
        } else {
            Status::Applied
        },
    )
}

fn reconcile(change: &Change, current: Option<&State>) -> Status {
    if current == Some(&change.after) {
        return Status::Applied;
    }
    if change.status == Status::RollingBack && current == Some(&change.before.without_receipt()) {
        return Status::RolledBack;
    }
    // Closing an uncertain record must never manufacture evidence of success.
    Status::Reviewed
}

pub fn review(store: &mut Store, ctx: &mut Context, call: &Call) -> Result<Value> {
    let index = selected(store, call, true)?;
    let row = &store.history[index];
    ensure!(row.uncertain(), "只可复核结果未知的操作");
    let current = row.observed(ctx, &store.app).ok();
    let status = reconcile(row, current.as_ref());
    let preview = json!({"app":store.app,"record":row.public(),"observed":current.as_ref().map(State::without_receipt),
        "evidence":model::digest(&current),"result":status,"native_changes":false,
        "message":"请先独立核实原生状态与最后一次回执。只有回读完全匹配时才登记结果，无法证实时仅关闭未知记录，不执行任何原生写入。"});
    if !approved(call, &preview)? {
        return Ok(preview);
    }
    store.finish(ctx, index, status)
}
