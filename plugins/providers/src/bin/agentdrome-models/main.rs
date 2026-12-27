//! A catalog is not a routing policy. Alias groups retain every vendor ID,
//! endpoint owner and protocol. Discovery never generates a model response.
mod discovery;
mod store;

use agentdrome_native_spec::lookup;
use agentdrome_plugin_sdk::{
    Call, Capability, Context, Effect, Manifest, NavigationEntry, Phase, Role, Visibility, serve,
};
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};

fn main() -> Result<()> {
    let target = json!({"type":"object","required":["provider_id"],"additionalProperties":false,
        "properties":{"provider_id":{"type":"string","minLength":1}}});
    let network = |name: &str, title: &str| {
        Capability::new(name, title, Effect::Refresh)
            .visibility(Visibility::Local)
            .resource("models")
            .description("仅对选定的地址发起已授权的只读模型列表请求，不发起推理。")
            .input(target.clone())
            .output(json!({"type":"object","required":["status","provider_id"]}))
    };
    serve(Manifest::new("models","模型目录","按供应商发现模型，保留上游名称、协议和能力")
        .navigation(NavigationEntry::new("catalog", "模型目录", "identity", "boxes", 20, &["model.list"]))
        .permission("network")
        .requires("provider.list").requires("account.list").requires("provider.discovery")
        .capability(network("provider.probe","检查供应商连通性"))
        .capability(network("model.discover","刷新模型目录"))
        .capability(Capability::new("model.list","模型与别名",Effect::Read)
            .input(json!({"type":"object","additionalProperties":false,"properties":{
                "provider_id":{"type":"string"},"query":{"type":"string","maxLength":256},
                "offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":500}}}))
            .output(json!({"type":"object","required":["models","groups","total","has_more","failover"]})))
        .capability(Capability::new("model.alias","修改模型别名",Effect::Write)
            .resource("models").visibility(Visibility::Local)
            .description("仅更改目录显示与同名分组。留空可删除别名，不改上游 ID、实际调用、报价或路由。")
            .input(json!({"type":"object","required":["provider_id","model_id","alias"],"additionalProperties":false,
                "properties":{"provider_id":{"type":"string"},"model_id":{"type":"string"},
                "alias":{"type":"string","maxLength":96}}}))),
        handle)
}

#[derive(Deserialize)]
struct Provider {
    id: String,
    app: String,
    protocol: String,
    name: String,
    account_id: String,
    base_url: String,
    revision: u64,
    model: String,
    custody: String,
    #[serde(default)]
    assigned: bool,
}

#[derive(Deserialize)]
struct Account {
    id: String,
    app: String,
    kind: String,
    custody: String,
    status: String,
    revision: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Model {
    model_id: String,
    capabilities: BTreeSet<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    input_limit: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_limit: Option<u64>,
}

struct Directory {
    providers: Vec<Provider>,
    accounts: HashMap<String, Account>,
}

impl Directory {
    fn read(ctx: &mut Context) -> Result<Self> {
        let providers =
            serde_json::from_value(ctx.call("provider.list", json!({}))?["providers"].take())?;
        let accounts: Vec<Account> =
            serde_json::from_value(ctx.call("account.list", json!({}))?["accounts"].take())?;
        Ok(Self {
            providers,
            accounts: accounts.into_iter().map(|a| (a.id.clone(), a)).collect(),
        })
    }
    fn get(&self, call: &Call) -> Result<&Provider> {
        let p = self
            .providers
            .iter()
            .find(|p| call.input["provider_id"] == p.id)
            .context("供应商不存在")?;
        ensure!(call.app.is_empty() || call.app == p.app, "应用不匹配");
        Ok(p)
    }
    fn authorized(&self, p: &Provider, call: &Call) -> Option<u64> {
        let a = self.accounts.get(&p.account_id)?;
        let route = lookup(&p.app)?.route(&p.protocol)?;
        (!p.assigned
            && route.accepts(&p.custody)
            && route.kind() == "api_key"
            && a.kind == "api_key"
            && a.status == "ready"
            && a.custody == p.custody
            && a.app == p.app
            && (a.custody == "local" || (call.role == Role::Hub && a.custody == "hub")))
            .then_some(a.revision)
    }
}

impl Provider {
    fn namespace(&self) -> String {
        let key = json!([
            self.id,
            self.app,
            self.account_id,
            self.protocol,
            self.base_url
        ]);
        format!("{:x}", Sha256::digest(key.to_string().as_bytes()))
    }
}

fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    let directory = Directory::read(ctx)?;
    match call.capability.as_str() {
        "provider.probe" | "model.discover" => discovery::run(ctx, call, &directory),
        "model.list" => store::list(ctx.data_dir(), call, &directory),
        "model.alias" => store::alias(ctx.data_dir(), call, &directory),
        _ => anyhow::bail!("unknown model operation"),
    }
}
