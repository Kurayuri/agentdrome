//! Local routing choices are owned by this small controller. It handles
//! public catalog fields only. Request bytes go straight to the selected
//! protocol implementation and leases live only in the running host.
use agentdrome_plugin_sdk::{
    Call, Capability, Context, Effect, Manifest, Phase, Visibility, serve,
};
use anyhow::{Context as _, Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Adapter {
    id: String,
    version: String,
    digest: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Route {
    app: String,
    provider_id: String,
    name: String,
    provider_revision: u64,
    account_id: String,
    account_revision: u64,
    protocol: String,
    model: String,
    base_url: String,
    adapter: Adapter,
    generation: Uuid,
}

fn manifest() -> Manifest {
    let mut m = Manifest::new(
        "proxy",
        "本机代理",
        "显式选择本机代理，不覆盖客户端现有配置。",
    )
    .app("codex")
    .app("agy")
    .instance("default")
    .requires("provider.get")
    .requires("account.get")
    .capability(
        Capability::new("proxy.status", "本机代理状态", Effect::Read)
            .visibility(Visibility::Local)
            .input(json!({"type":"object","additionalProperties":false})),
    )
    .capability(
        Capability::new("proxy.configure", "设置本机代理", Effect::Write)
            .visibility(Visibility::Local)
            .resource("proxy")
            .description("只影响显式代理启动。修改会使旧会话失效。普通启动和中心固定转发不变。")
            .input(
                json!({"type":"object","additionalProperties":false,"required":["enabled"],
                "properties":{"enabled":{"type":"boolean","title":"启用本机代理"},
                  "provider_id":{"type":"string","title":"本机 API 供应商 ID"}}}),
            ),
    )
    .capability(
        Capability::new("proxy.resolve", "校验本次代理授权", Effect::Read)
            .visibility(Visibility::Private)
            .input(json!({"type":"object","additionalProperties":false,
                "properties":{"generation":{"type":"string"}}})),
    );
    // Only inspect resolutions. Never ask a sender to make a test request.
    for protocol in ["responses", "chat", "anthropic", "gemini"] {
        m = m.requires(format!("gateway.local.{protocol}"));
    }
    m
}

fn string(value: &Value, field: &str) -> Result<String> {
    Ok(value[field]
        .as_str()
        .filter(|s| !s.trim().is_empty() && !s.chars().any(char::is_control))
        .context("供应商或协议实现信息不完整")?
        .to_owned())
}

fn plan(ctx: &mut Context, app: &str, id: &str, generation: Uuid) -> Result<Route> {
    let p = ctx.call("provider.get", json!({"id":id}))?;
    let protocol = string(&p, "protocol")?;
    ensure!(
        p["id"] == id
            && p["app"] == app
            && p["assigned"] == false
            && p["custody"] == "local"
            && matches!(
                (app, protocol.as_str()),
                ("codex", "responses" | "chat" | "anthropic") | ("agy", "gemini")
            ),
        "请选择对应应用的本机 API 供应商"
    );
    let model = string(&p, "model")?;
    let resource = model.strip_prefix("models/").unwrap_or(&model);
    ensure!(
        agentdrome_metrics::observed::model(&model).is_some()
            && (protocol != "gemini"
                || (agentdrome_metrics::observed::model(resource).is_some()
                    && !resource.contains(['/', ':']))),
        "请使用供应商支持的完整模型 ID"
    );
    let provider_revision = p["revision"]
        .as_u64()
        .filter(|r| *r > 0)
        .context("缺少供应商版本")?;
    let account_id = string(&p, "account_id")?;
    let a = ctx.call("account.get", json!({"id":account_id}))?;
    ensure!(
        a["id"] == account_id
            && a["app"] == app
            && a["custody"] == "local"
            && a["status"] == "ready"
            && a["kind"] == "api_key",
        "本机账号未就绪"
    );
    let account_revision = a["revision"]
        .as_u64()
        .filter(|r| *r > 0)
        .context("缺少账号版本")?;
    let selected = ctx
        .resolutions()
        .and_then(|v| v.get(format!("gateway.local.{protocol}")))
        .context("未启用对应的代理协议实现")?;
    ensure!(
        selected["bound"] == true || selected["id"] == "gateway",
        "请先明确绑定本机代理协议实现"
    );
    let authorized = |field: &str, required: &[&str]| {
        selected[field].as_array().is_some_and(|values| {
            required
                .iter()
                .all(|key| values.iter().any(|value| value == *key))
        })
    };
    ensure!(
        authorized("permissions", &["model-content", "network"])
            && authorized("grants", &["provider.resolve", "proxy.resolve"]),
        "代理实现缺少转发权限或必要的服务授权"
    );
    let adapter = Adapter {
        id: string(selected, "id")?,
        version: string(selected, "version")?,
        digest: selected["digest"].as_str().map(str::to_owned),
    };
    ensure!(
        adapter.id == "gateway" || adapter.digest.is_some(),
        "未核实的协议实现"
    );
    Ok(Route {
        app: app.into(),
        provider_id: id.into(),
        provider_revision,
        name: string(&p, "name")?,
        account_id,
        account_revision,
        protocol,
        model,
        base_url: string(&p, "base_url")?,
        adapter,
        generation,
    })
}

fn load(db: &Connection, app: &str) -> Result<Option<Route>> {
    let stored: Option<String> = db
        .query_row("SELECT body FROM routes WHERE app=?1", [app], |row| {
            row.get(0)
        })
        .optional()?;
    let route = stored
        .as_deref()
        .map(serde_json::from_str::<Route>)
        .transpose()?;
    ensure!(
        route
            .as_ref()
            .is_none_or(|r| r.app == app && !r.generation.is_nil()),
        "本机代理所属应用不一致"
    );
    Ok(route)
}

fn open(dir: &Path, write: bool) -> Result<Connection> {
    let path = dir.join("routes.sqlite3");
    let db = if write {
        std::fs::create_dir_all(dir)?;
        Connection::open(path)?
    } else if path.try_exists()? {
        return Ok(Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?);
    } else {
        Connection::open_in_memory()?
    };
    db.execute_batch("CREATE TABLE IF NOT EXISTS routes(app TEXT PRIMARY KEY,body TEXT NOT NULL)")?;
    Ok(db)
}

fn configure(
    ctx: &mut Context,
    call: &Call,
    db: &Connection,
    before: Option<Route>,
) -> Result<Value> {
    let enabled = call.input["enabled"]
        .as_bool()
        .context("请明确选择启用或停用")?;
    let mut after = if enabled {
        let id = string(&call.input, "provider_id")?;
        // Preview is run twice before Apply. Only a committed route has an epoch.
        Some(plan(ctx, &call.app, &id, Uuid::nil())?)
    } else {
        ensure!(
            call.input.get("provider_id").is_none(),
            "停用时请勿指定供应商"
        );
        None
    };
    let mut report = json!({"app":call.app,"enabled":enabled,"before":before,"after":after,
    "message":if enabled {
        "只影响显式代理启动。所选协议实现将收到完整请求、响应和本次供应商授权，可能产生上游费用。旧会话失效，不改写客户端配置，不发送测试请求。"
    } else {
        "旧会话不再允许新请求，已提交的请求可能继续计费。普通启动和客户端原配置保持不变。"
    }});
    if let Some(route) = report["after"].as_object_mut() {
        route.remove("generation");
    }
    if call.phase == Phase::Apply {
        ensure!(
            call.preview.as_ref() == Some(&report),
            "代理、协议实现、账号或供应商已改变，请重新预览"
        );
        if let Some(route) = &mut after {
            route.generation = Uuid::new_v4();
            report["after"] = json!(route);
            db.execute("INSERT INTO routes VALUES(?1,?2) ON CONFLICT(app) DO UPDATE SET body=excluded.body",
                (&call.app,serde_json::to_string(route)?))?;
        } else {
            db.execute("DELETE FROM routes WHERE app=?1", [&call.app])?;
        }
        ensure!(load(db, &call.app)? == after, "本机代理回读失败");
    }
    Ok(report)
}

fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    ensure!(
        !call.node.is_empty()
            && call.node == call.local_node
            && call.instance == "default"
            && matches!(call.app.as_str(), "codex" | "agy"),
        "只允许在目标本机设置和使用代理"
    );
    let write = call.phase == Phase::Apply;
    let mut db = open(ctx.data_dir(), write)?;
    db.busy_timeout(Duration::from_secs(5))?;
    if call.capability == "proxy.configure" {
        let tx = db.transaction_with_behavior(if write {
            rusqlite::TransactionBehavior::Immediate
        } else {
            rusqlite::TransactionBehavior::Deferred
        })?;
        let before = load(&tx, &call.app)?;
        let result = configure(ctx, call, &tx, before)?;
        tx.commit()?;
        return Ok(result);
    }
    let route = load(&db, &call.app)?;
    let ready = route.as_ref().is_some_and(|r| {
        plan(ctx, &call.app, &r.provider_id, r.generation).is_ok_and(|live| &live == r)
    });
    if call.capability == "proxy.resolve" {
        let route = route.context("本机代理未启用")?;
        ensure!(
            ready
                && call
                    .input
                    .get("generation")
                    .is_none_or(|g| *g == json!(route.generation)),
            "本机代理授权已失效，请重新核对配置"
        );
        return Ok(json!(route));
    }
    ensure!(call.capability == "proxy.status", "无效代理操作");
    let enabled = route.is_some();
    Ok(
        json!({"app":call.app,"enabled":enabled,"ready":ready,"route":route,
        "message":if ready {"本机路由已核实。仅显式代理启动会使用此路由，未探测上游。"}
            else if enabled {"绑定已变化或依赖不可用，暂停代理。可重新确认或停用。"}
            else {"本机代理未启用。原有直连和中心固定转发不受影响。"}}),
    )
}

fn main() -> Result<()> {
    serve(manifest(), handle)
}
