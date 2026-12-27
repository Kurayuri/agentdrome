//! Resolve public references without obtaining credentials. Each query runs
//! this resolution twice and probes only its own native profile, if any.
use agentdrome_metrics::TargetRef;
use agentdrome_plugin_sdk::{Call, Context, Role};
use agentdrome_quota::{BalanceRequest, billing_url};
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    time::{Duration, Instant},
};

#[derive(Deserialize)]
struct Account {
    id: String,
    app: String,
    name: String,
    kind: String,
    custody: String,
    revision: u64,
    status: String,
}

#[derive(Deserialize)]
struct Provider {
    id: String,
    app: String,
    name: String,
    account_id: String,
    protocol: String,
    custody: String,
    revision: u64,
    base_url: String,
    #[serde(default)]
    assigned: bool,
    #[serde(default)]
    balance_method: String,
}

#[derive(Serialize)]
pub struct Entry {
    #[serde(flatten)]
    pub target: TargetRef,
    app: String,
    node: String,
    pub kind: &'static str,
    pub capability: &'static str,
    pub available: bool,
    pub status: String,
    custody: String,
    login_status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    account_name: Option<String>,
    // The public revision of the target host's local account (account.list).
    // A remote directory is not authority to call the local account.verify.
    // Keep the historical TargetRef and its revision digest unchanged.
    #[serde(skip_serializing_if = "Option::is_none")]
    account_revision: Option<u64>,
    // Internal parameters stay private. Even here a billing adapter receives
    // only the exact public binding and must resolve it again at the source.
    #[serde(skip)]
    pub request: Value,
}

fn digest(value: Value) -> String {
    format!("{:x}", Sha256::digest(value.to_string().as_bytes()))
}

fn enabled(ctx: &Context, capability: &str) -> bool {
    ctx.resolutions()
        .is_none_or(|resolved| resolved.get(capability).is_some())
}

struct Directory<'a> {
    call: &'a Call,
    ctx: &'a mut Context,
    native: HashMap<Option<String>, Value>,
    started: Instant,
}

struct Route {
    status: &'static str,
    login_status: &'static str,
    request: Value,
}

impl Route {
    fn blocked(status: &'static str) -> Self {
        Self {
            status,
            login_status: "unknown",
            request: Value::Null,
        }
    }

    fn balance(call: &Call, target: &mut TargetRef, p: &Provider, a: &Account) -> Self {
        if a.status != "ready" {
            return Self::blocked("auth_expired");
        }
        let Ok(url) = billing_url(&p.balance_method, &p.base_url) else {
            return Self::blocked("unsupported");
        };
        // Multiple model aliases can genuinely share one billing endpoint.
        // Neither a display name nor an account ID alone proves a common pool.
        target.pool_ref = Some(format!(
            "balance:{}",
            digest(json!([
                call.node,
                call.app,
                a.id,
                p.balance_method,
                url.as_str()
            ]))
        ));
        Self {
            status: "ready",
            login_status: "unknown",
            request: json!(BalanceRequest {
                provider_id: p.id.clone(),
                provider_revision: p.revision,
                account_id: a.id.clone(),
                account_revision: a.revision,
                balance_method: p.balance_method.clone(),
            }),
        }
    }
}

impl Directory<'_> {
    fn native_route(&mut self, target: &mut TargetRef) -> Route {
        let key = &target.account_ref;
        if !self.native.contains_key(key) {
            // A large directory can exceed the host's call or time budget.
            // Leave the other targets visible and never probe another profile.
            if self.native.len() >= 240 || self.started.elapsed() >= Duration::from_secs(30) {
                return Route::blocked("timeout");
            }
            if !enabled(self.ctx, "account.status") {
                return Route::blocked("unavailable");
            }
            let mut input = json!({"quota":true});
            if let Some(account_id) = key {
                input["account_id"] = json!(account_id);
            }
            let info = self
                .ctx
                .call("account.status", input)
                .unwrap_or(Value::Null);
            self.native.insert(key.clone(), info);
        }
        let info = &self.native[key];
        if info["app"] != self.call.app || info["instance"] != self.call.instance {
            return Route::blocked("unavailable");
        }
        if info["account_id"].as_str() != key.as_deref() {
            return Route::blocked("unverified");
        }
        let proof = &info["quota"];
        let scope = if key.is_some() { "managed" } else { "current" };
        let mut request = json!({"scope":scope});
        if let Some(account_id) = key {
            request["account_id"] = json!(account_id);
        }
        if let Some(pool) = proof["pool_ref"].as_str() {
            request["pool_ref"] = json!(pool);
            target.pool_ref = Some(pool.into());
        }
        target.plan = proof["plan"].as_str().map(str::to_owned);
        let login_status = match info["status"].as_str() {
            Some("authenticated") => "authenticated",
            Some("signed_out") => "signed_out",
            Some("unavailable") => "unavailable",
            _ => "unknown",
        };
        let status = match proof["status"].as_str() {
            Some("ready")
                if key.is_some()
                    && (target.pool_ref.is_none() || login_status != "authenticated") =>
            {
                "unverified"
            }
            Some("ready") => "ready",
            Some("auth_expired") => "auth_expired",
            Some("unsupported") => "unsupported",
            Some("unverified") => "unverified",
            Some("rate_limited") => "rate_limited",
            Some("timeout") => "timeout",
            _ => "unavailable",
        };
        Route {
            status,
            login_status,
            request,
        }
    }

    fn entry(&mut self, id: String, p: Option<&Provider>, a: Option<&Account>) -> Result<Entry> {
        let call = self.call;
        let native = match (p, a) {
            (Some(p), _) => p.protocol == "native",
            (None, Some(a)) => a.kind == "native",
            (None, None) => true,
        };
        let capability = if native {
            "quota.native"
        } else {
            "quota.balance"
        };
        let custody = p
            .map(|p| &p.custody)
            .or_else(|| a.map(|a| &a.custody))
            .cloned()
            .unwrap_or_else(|| "local".into());
        let account_ref = p
            .map(|p| &p.account_id)
            .or_else(|| a.map(|a| &a.id))
            .cloned();
        let mut target = TargetRef {
            id,
            revision: String::new(),
            account_ref,
            provider_ref: p.map(|p| p.id.clone()),
            pool_ref: None,
            plan: None,
        };
        let mut route =
            if p.is_some_and(|p| p.assigned) || (custody == "hub" && call.role != Role::Hub) {
                Route::blocked("hub_only")
            } else if target.account_ref.is_some() && a.is_none()
                || a.is_some_and(|a| a.custody != custody || (a.kind == "native") != native)
            {
                Route::blocked("binding_missing")
            } else if native {
                self.native_route(&mut target)
            } else if let (Some(p), Some(a)) = (p, a) {
                Route::balance(call, &mut target, p, a)
            } else {
                Route::blocked("binding_missing")
            };
        if route.status == "ready" && !enabled(self.ctx, capability) {
            route.status = "unavailable";
        }
        target.revision = target.revision_for(
            &call.node,
            &call.app,
            &call.instance,
            p.map(|p| p.revision),
            a.map(|a| a.revision),
            capability,
        );
        target.validate()?;
        Ok(Entry {
            target,
            app: call.app.clone(),
            node: call.node.clone(),
            account_revision: a
                .filter(|a| {
                    native
                        && a.kind == "native"
                        && a.custody == "local"
                        && custody == "local"
                        && !call.local_node.is_empty()
                        && call.node == call.local_node
                })
                .map(|a| a.revision),
            custody,
            kind: if native { "native" } else { "balance" },
            login_status: route.login_status.to_owned(),
            capability,
            status: route.status.to_owned(),
            available: route.status == "ready",
            request: route.request,
            provider_name: p.map(|p| p.name.clone()),
            account_name: a.map(|a| a.name.clone()),
        })
    }
}

pub fn list(ctx: &mut Context, call: &Call, filter: Option<&str>) -> Result<Vec<Entry>> {
    let accepts = |id: &str| filter.is_none_or(|f| f == id);
    let mut directory = Directory {
        ctx,
        call,
        native: HashMap::new(),
        started: Instant::now(),
    };
    let mut entries = Vec::new();
    if accepts("native:current") {
        entries.push(directory.entry("native:current".into(), None, None)?);
        if filter.is_some() {
            return Ok(entries);
        }
    }
    let mut accounts = BTreeMap::new();
    if enabled(directory.ctx, "account.list") {
        let result = directory.ctx.call("account.list", json!({}))?;
        for a in serde_json::from_value::<Vec<Account>>(result["accounts"].clone())? {
            ensure!(
                a.app == call.app
                    && uuid::Uuid::parse_str(&a.id).is_ok()
                    && accounts.insert(a.id.clone(), a).is_none(),
                "invalid account directory"
            );
        }
    }
    let mut bound = HashSet::new();
    if enabled(directory.ctx, "provider.list") {
        let result = directory.ctx.call("provider.list", json!({}))?;
        let mut present = HashSet::new();
        for p in serde_json::from_value::<Vec<Provider>>(result["providers"].clone())? {
            ensure!(
                p.app == call.app
                    && uuid::Uuid::parse_str(&p.id).is_ok()
                    && present.insert(p.id.clone()),
                "invalid provider directory"
            );
            let id = format!("provider:{}", p.id);
            // Assigned providers refer to the hub's account namespace, even
            // when the node has independently imported the same public UUID.
            let account = if p.assigned {
                None
            } else {
                bound.insert(p.account_id.clone());
                accounts.get(&p.account_id)
            };
            if accepts(&id) {
                entries.push(directory.entry(id, Some(&p), account)?);
            }
        }
    }
    for a in accounts.values().filter(|a| !bound.contains(&a.id)) {
        let id = format!("account:{}", a.id);
        if accepts(&id) {
            entries.push(directory.entry(id, None, Some(a))?);
        }
    }
    Ok(entries)
}

pub fn select(ctx: &mut Context, call: &Call) -> Result<Entry> {
    let id = call.input["id"].as_str().context("缺少配额目标")?;
    let entry = list(ctx, call, Some(id))?.pop().context("配额目标已移除")?;
    ensure!(
        call.input["revision"] == entry.target.revision,
        "配额目标绑定已改变，请重新选择"
    );
    Ok(entry)
}
