//! Produce a reproducible fingerprint for one selected step AND require the
//! independent adapter preview. Raw diffs and declarations stay in that UI.
use super::{
    catalog::{Catalog, State, hex},
    model::{self, Check, Item, Kind, Owner},
    native,
    store::{Selection, Store},
};
use agentdrome_plugin_sdk::{Call, Context};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scope {
    workspace: Option<PathBuf>,
}

#[derive(Serialize)]
pub struct Step {
    pub owner: Owner,
    pub definition: String,
    pub before: State,
    pub after: State,
    pub review: String,
}

fn reason(reply: &Value) -> &'static str {
    match reply["reason"].as_str() {
        Some("unsupported_reference") => "unsupported_reference",
        Some("program_unavailable") => "program_unavailable",
        Some("pending_sync") => "pending_sync",
        Some("stale_revision") => "stale_revision",
        Some("unmanaged") => "unmanaged",
        Some("modified") => "modified",
        _ => "configuration_conflict",
    }
}

pub fn help(code: &str) -> &'static str {
    match code {
        "missing_access" | "owner_changed" | "invalid_owner" => {
            "在本机核对能力绑定与插件权限。目录、计划、写入和回退必须由同一受信实现提供，写入及回退各自需要授权。"
        }
        "missing_reference" | "provider_or_access_missing" => {
            "在本机登记对应项，并核对账号、密钥补录或中心分配。不要传输凭据。"
        }
        "instance_project_mismatch" | "instance_unavailable" => {
            "用 instance.list 核对受管实例、账号与项目路径。请在本机完成登录。"
        }
        "stale_revision" | "digest_mismatch" | "wrong_resource_kind" => {
            "在本机检查版本和摘要。确认新定义后更新项目引用。"
        }
        "review_previous" => {
            "上次操作未核实。检查原生配置和回执，再用 projects.review 处理未知结果。"
        }
        "binding_required" => "确认本机对应项的 ID 和修订后，显式提供 bindings。",
        "unsupported_native_provider" => "本机适配器不支持直接启用该协议。请独立核对可用路由。",
        _ => "请在所属插件中核对本机状态、授权、冲突和恢复记录。保留用户修改，解决后重新预演。",
    }
}

pub fn check(
    catalog: &mut Catalog,
    ctx: &mut Context,
    app: &str,
    item: &Item,
) -> Check<Option<Step>> {
    let record = catalog.pinned(ctx, app, item)?;
    let deps = item.kind.deps();
    record.owner.require(ctx, &deps[1..])?;
    let request = item.request();
    let reply = ctx
        .call(deps[1], request.clone())
        .map_err(|_| "configuration_conflict")?;
    let server = item.kind == Kind::Mcp;
    if reply["app"] != app
        || reply["scope"] != item.kind.scope()
        || reply["id"] != item.id
        || reply["revision"] != item.revision
    {
        return Err("invalid_response");
    }
    let enabled = item.enabled.ok_or("invalid_response")?;
    if server {
        if reply["safe"] != true {
            return Err(reason(&reply));
        }
        if reply["action"] != request["action"] || reply["verified"] != false {
            return Err("invalid_response");
        }
    } else if reply["status"] != "preview"
        || reply["kind"] != json!(item.kind)
        || reply["enabled"] != enabled
        || reply["operation"] != "set"
    {
        return Err("invalid_response");
    }
    let review = hex(&reply["expect"])?;
    let before = record.current;
    let mut after = if enabled {
        State {
            enabled: Some(true),
            revision: Some(item.revision),
            sha256: (!server).then(|| record.digest.clone()),
            receipt: None,
        }
    } else if server {
        State {
            enabled: before.enabled.map(|_| false),
            ..before.without_receipt()
        }
    } else {
        State {
            enabled: Some(false),
            revision: None,
            sha256: None,
            receipt: None,
        }
    };
    if !reply["changed"].as_bool().ok_or("invalid_response")? {
        if before.without_receipt() != after {
            return Err("inconsistent_readback");
        }
        return Ok(None);
    }
    after.receipt = Some(hex(if server {
        &reply["receipt"]
    } else {
        &reply["rollback"]["receipt"]
    })?);
    if after.receipt == before.receipt {
        return Err("invalid_response");
    }
    Ok(Some(Step {
        owner: record.owner,
        definition: record.digest,
        before,
        after,
        review,
    }))
}

pub fn token(store: &Store, selection: &Selection, item: &Item, step: &Step) -> String {
    let latest = store
        .history
        .iter()
        .rev()
        .find(|r| r.item.slot() == item.slot());
    model::digest(&(
        "projects.step.v1",
        &store.node,
        &store.app,
        selection,
        item,
        step,
        latest,
    ))
}

pub fn impact(kind: Kind) -> &'static str {
    if kind == Kind::Mcp {
        "会修改本机默认客户端的共享配置。客户端可能启动本机程序、连接服务器或传递环境变量，请先核实声明和信任范围。"
    } else {
        "会修改本机用户级配置并影响其他工作区。请先查看资源插件中的实际文件差异。"
    }
}

pub fn available(store: &Store, item: &Item) -> Check<()> {
    if store
        .history
        .iter()
        .any(|c| c.item.slot() == item.slot() && c.uncertain())
    {
        return Err("review_previous");
    }
    Ok(())
}

pub fn show(store: &Store, ctx: &mut Context, call: &Call) -> Result<Value> {
    let scope: Scope = model::input(&call.input)?;
    let selection = store.select(scope.workspace.as_deref())?;
    let mut catalog = Catalog::default();
    let mut rows = Vec::new();
    for (source, item) in &selection.items {
        let mut row = json!({"source":source,"kind":item.kind,"id":item.id,"revision":item.revision,
            "enabled":item.enabled,"scope":item.kind.scope(),"shared":item.kind!=Kind::Instance});
        let outcome = if item.kind.native() {
            native::inspect(ctx, &store.app, scope.workspace.as_deref(), item)
        } else {
            let deps = item.kind.deps();
            row["review"] = json!({"capability":deps[1],"input":item.request()});
            row["dependencies"] = json!(deps);
            row["message"] = json!(impact(item.kind));
            available(store, item)
                .and_then(|_| check(&mut catalog, ctx, &store.app, item))
                .map(|step| match step {
                    None => json!({"status":"matched","changed":false}),
                    Some(step) => json!({"status":"ready","changed":true,"owner":step.owner,
                    "expect":token(store,&selection,item,&step)}),
                })
        };
        let fields =
            outcome.unwrap_or_else(|err| json!({"status":"blocked","reason":err,"help":help(err)}));
        row.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        rows.push(row);
    }
    Ok(
        json!({"app":store.app,"workspace":scope.workspace,"revision":selection.revision,
        "global_revision":selection.global_revision,"items":rows,"native_changes":false,
        "message":"工作区仅决定采用哪些引用。每项配置分别确认并核实，共享客户端配置会影响其他项目。"}),
    )
}
