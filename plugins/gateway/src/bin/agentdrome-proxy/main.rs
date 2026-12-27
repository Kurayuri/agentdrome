//! Local routing choices are owned by this small controller. It handles
//! public catalog fields only. Request bytes go straight to the selected
//! protocol implementation and leases live only in the running host.
mod attempts;
mod config;
mod dispatch;
mod filters;
mod manifest;
mod quota;

use agentdrome_plugin_sdk::{Call, Context, Phase, serve};
use anyhow::{Context as _, Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Adapter {
    id: String,
    version: String,
    digest: Option<String>,
}

impl Adapter {
    /// Validate the existing v1 pin format. Only the host knows a plugin's
    /// verified source and can admit a stream or authorize a retry.
    fn from_resolution(selected: &Value, bundled_id: &str) -> Result<Self> {
        let id = string(selected, "id")?;
        let digest = match selected.get("digest") {
            None | Some(Value::Null) if id == bundled_id => None,
            // Preserve an explicit external pin even if the name overlaps
            // a bundled program. Name conflicts are isolated by the host.
            Some(Value::String(hash))
                if selected["bound"] == true
                    && hash.len() == 64
                    && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) =>
            {
                Some(hash.clone())
            }
            _ => anyhow::bail!("实现未明确绑定或摘要不符合已登记的格式"),
        };
        Ok(Self {
            id,
            version: string(selected, "version")?,
            digest,
        })
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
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
    #[serde(default, skip_serializing_if = "Uuid::is_nil")]
    generation: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    routing: Option<config::Routing>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    filters: Vec<filters::Pin>,
}

// Catalog and selector reads share the registry captured by the host.
// This interface also lets tests exercise dispatch without a real account.
trait Host {
    fn call(&mut self, capability: &str, input: Value) -> Result<Value>;
    fn resolutions(&self) -> Option<&Value>;
}

impl Host for Context {
    fn call(&mut self, capability: &str, input: Value) -> Result<Value> {
        self.call(capability, input)
    }
    fn resolutions(&self) -> Option<&Value> {
        self.resolutions()
    }
}

fn string(value: &Value, field: &str) -> Result<String> {
    Ok(value[field]
        .as_str()
        .filter(|s| !s.trim().is_empty() && !s.chars().any(char::is_control))
        .context("供应商或协议实现信息不完整")?
        .to_owned())
}

fn plan(ctx: &mut impl Host, app: &str, id: &str, generation: Uuid) -> Result<Route> {
    let key = Uuid::parse_str(id).context("供应商 ID 无效")?;
    ensure!(!key.is_nil() && key.to_string() == id, "供应商 ID 无效");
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
    let adapter = Adapter::from_resolution(selected, "gateway")?;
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
        routing: None,
        filters: vec![],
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
    ctx: &mut impl Host,
    call: &Call,
    db: &Connection,
    before: Option<Route>,
) -> Result<Value> {
    let enabled = call.input["enabled"]
        .as_bool()
        .context("请明确选择启用或停用")?;
    let mut after = if enabled {
        // Preview is run twice before Apply. Only a committed route has an epoch.
        Some(config::prepare(ctx, &call.app, &call.input)?)
    } else {
        ensure!(
            call.input
                .as_object()
                .is_some_and(|fields| fields.len() == 1),
            "停用时请勿指定路由参数"
        );
        None
    };
    let mut report = json!({"app":call.app,"enabled":enabled,"before":before,"after":after,
    "message":if after.as_ref().is_some_and(|r|!r.filters.is_empty()) {
        "请逐项确认原文授权。请求转换和隐私处理器可能读取请求原文，事件处理器可能读取响应原文。所选阶段按列出顺序执行，每步限时 2000 毫秒，出错或超时即中止。任一候选都可能接收请求，已提交的请求仍可能计费。确认后旧会话失效，不发送测试请求。"
    } else if enabled {
        "只影响显式代理启动。所选协议实现将收到完整请求、响应和本次供应商授权，任一候选都可能接收请求，可能产生上游费用。旧会话失效，不改写客户端配置，不发送测试请求。"
    } else {
        "旧会话不再允许新请求，已提交的请求可能继续计费。普通启动和客户端原配置保持不变。"
    }});
    if call.phase == Phase::Apply {
        ensure!(
            call.preview.as_ref() == Some(&report),
            "代理、协议实现、处理器、账号或供应商已改变，请重新预览"
        );
        if let Some(route) = &mut after {
            route.assign_generation(Uuid::new_v4());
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
    let tx = db.transaction_with_behavior(if write {
        rusqlite::TransactionBehavior::Immediate
    } else {
        rusqlite::TransactionBehavior::Deferred
    })?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_secs()
        .try_into()?;
    let result = invoke(ctx, call, &tx, now)?;
    tx.commit()?;
    Ok(result)
}

fn invoke(ctx: &mut impl Host, call: &Call, db: &Connection, now: i64) -> Result<Value> {
    match (call.capability.as_str(), &call.phase) {
        ("proxy.configure", Phase::Preview | Phase::Apply) => {
            configure(ctx, call, db, load(db, &call.app)?)
        }
        ("proxy.filters", Phase::Query) => {
            let route = load(db, &call.app)?;
            Ok(json!({"app":call.app,"enabled":route.is_some(),
                "protocol":route.as_ref().map(|r|&r.protocol),
                "filters":route.as_ref().map(|r|r.filters.as_slice()).unwrap_or_default(),
                "available_filters":filters::available(ctx,&call.app)}))
        }
        ("proxy.filter", Phase::Preview | Phase::Apply) => {
            let route = load(db, &call.app)?.context("请先设置本机代理")?;
            filters::change(ctx, call, db, route)
        }
        ("proxy.dispatch", Phase::Apply) => dispatch::dispatch(ctx, call, db, now),
        ("proxy.finish", Phase::Apply) => attempts::finish(db, call, now),
        ("proxy.history", Phase::Query) => attempts::history(db, call),
        ("proxy.resolve", Phase::Query) => {
            let route = load(db, &call.app)?.context("本机代理未启用")?;
            route.resolve(ctx, &call.input)
        }
        ("proxy.status", Phase::Query) => {
            let route = load(db, &call.app)?;
            let enabled = route.is_some();
            let ready = route.as_ref().is_some_and(|r| r.verify(ctx).is_ok());
            let candidates = match &route {
                Some(r) if ready => dispatch::status(ctx, call, db, now, r)?,
                _ => vec![],
            };
            Ok(
                json!({"app":call.app,"enabled":enabled,"ready":ready,"route":route,"candidates":candidates,
                "available_filters":filters::available(ctx,&call.app),
                "message":if ready {"本机路由已核实。仅显式代理启动会使用此路由，未探测上游。"}
                else if enabled {"绑定已变化或依赖不可用，暂停代理。可重新确认或停用。"}
                else {"本机代理未启用。原有直连和中心固定转发不受影响。"}}),
            )
        }
        _ => anyhow::bail!("无效代理操作"),
    }
}

fn main() -> Result<()> {
    serve(manifest::manifest(), handle)
}

#[cfg(test)]
mod tests;
