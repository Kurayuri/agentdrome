//! Provider activation belongs to the adapter's own top-level preview.
//! An explicit instance bypasses default selection and does not prove login.
use super::model::{Check, Item, Kind, Owner};
use agentdrome_plugin_sdk::Context;
use serde_json::{Value, json};
use std::path::Path;

pub fn provider(ctx: &mut Context, app: &str, item: &Item) -> Check<Value> {
    let owner = Owner::resolve(ctx, "provider.get")?;
    let record = ctx
        .call("provider.get", json!({"id":item.id}))
        .map_err(|_| "provider_or_access_missing")?;
    if record["id"] != item.id || record["app"] != app || record["revision"] != item.revision {
        return Err("stale_revision");
    }
    let protocol = record["protocol"].as_str().ok_or("invalid_response")?;
    let scope = match (app, protocol) {
        ("codex", "responses") => "new_threads",
        ("codex" | "agy", "native") | ("agy", "gemini") => "managed_cli",
        _ => return Err("unsupported_native_provider"),
    };
    let adapter = Owner::resolve(ctx, "provider.selection")?;
    let selection = ctx
        .call("provider.selection", json!({}))
        .map_err(|_| "selection_unavailable")?;
    if selection["app"] != app || selection.get("active").is_none() {
        return Err("invalid_response");
    }
    let active = &selection["active"];
    let selected = (scope == "managed_cli")
        .then(|| active["provider_id"] == item.id && active["revision"] == item.revision);
    Ok(
        json!({"status":"manual","scope":scope,"owner":owner,"adapter":adapter,
        "selected":selected,"protocol":protocol,"login_verified":false,
        "activation":{"capability":"provider.activate","input":{"provider_id":item.id},"require_revision":item.revision},
        "message":if scope=="new_threads" {
            "仅在本机独立核对供应商、修订和账号后确认。会更改新线程的默认路由并清除受管 CLI 选择，不能用受管选择证明已生效。"
        } else {
            "仅受管 CLI 的下一次默认启动使用此选择。请独立核对账号、登录和供应商修订，显式指定实例时不会继承此选择。"
        },
        "rollback":"保存独立启用结果中的 backup_id。请通过 provider.selection 核实，再以该 ID 预演 provider.rollback。"}),
    )
}

pub fn inspect(
    ctx: &mut Context,
    app: &str,
    workspace: Option<&Path>,
    item: &Item,
) -> Check<Value> {
    if item.kind == Kind::Provider {
        return provider(ctx, app, item);
    }
    let owner = Owner::resolve(ctx, "instance.list")?;
    let list = ctx
        .call("instance.list", json!({}))
        .map_err(|_| "instance_unavailable")?;
    if list["app"] != app || list["scope"] != "managed_cli" {
        return Err("invalid_response");
    }
    let mut rows = list["instances"]
        .as_array()
        .ok_or("invalid_response")?
        .iter()
        .filter(|r| r["id"] == item.id);
    let row = rows.next().ok_or("missing_reference")?;
    if rows.next().is_some() {
        return Err("ambiguous_reference");
    }
    if row["revision"] != item.revision {
        return Err("stale_revision");
    }
    if row["status"] != "configured" {
        return Err("instance_unavailable");
    }
    if workspace.is_none() || row["project"] != json!(workspace) {
        return Err("instance_project_mismatch");
    }
    Ok(
        json!({"status":"manual","scope":"explicit_instance","owner":owner,"login_verified":false,
        "system_keyring_may_be_shared":app=="agy","inherits_default_provider":false,
        "message":"仅核对指定实例的项目目录。需在本机确认登录并显式选择该实例启动；实例不会继承默认供应商或默认客户端配置。"}),
    )
}
