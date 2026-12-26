//! One process per pricing policy. A binding selects the entire rate table,
//! quotation policy and owner of local updates. Candidates can be inspected
//! and prepared before the active group changes.
mod catalog;
mod compare;
mod directory;
mod litellm;
mod migration;
mod quote;
mod settings;
mod storage;

use agentdrome_metrics::Usage;
use agentdrome_plugin_sdk::{Call, Capability, Context, Effect, Manifest, Visibility, serve};
use anyhow::{Result, ensure};
use catalog::Catalog;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Policy {
    Manual,
    Strict,
    Rules,
    Fallback,
}

impl Policy {
    fn id(self) -> &'static str {
        match self {
            Self::Manual => "pricing",
            Self::Strict => "litellm",
            Self::Rules => "price-rules",
            Self::Fallback => "price-fallback",
        }
    }

    fn manifest(self) -> Manifest {
        let (title, description) = match self {
            Self::Manual => ("本地计价", "仅使用原有手工费率表，未知模型或档位不估价。"),
            Self::Strict => (
                "LiteLLM 计价",
                "离线目录与手工覆盖，按模型精确匹配。缺少费率时保留未知。",
            ),
            Self::Rules => (
                "模型规则计价",
                "候选插件。在精确匹配之外按配置的前缀和通配符选择计价模型。",
            ),
            Self::Fallback => (
                "基础价回退",
                "候选插件。仅在档位无法计价时使用基础价估算，同时标明回退。",
            ),
        };
        let local = |name: &str, title: &str, effect: Effect| {
            Capability::new(format!("{}.{name}", self.id()), title, effect)
                .visibility(Visibility::Local)
                .resource("rates")
        };
        let request = json!({"type":"object","required":["records"],"additionalProperties":false,"properties":{
            "records":{"type":"array","title":"用量明细（JSON 数组）"},
            "rates":{"type":"object","title":"仅按指定手工表试算（可选）"}}});
        let response = json!({"type":"object","required":["records"]});
        let manifest = Manifest::new(self.id(),title,description)
            .capability(Capability::new("pricing.list", "查看本机费率", Effect::Read)
                .visibility(Visibility::Local)
                .description("使用此计价插件的应用共用本机手工费率表。")
                .output(json!({"type":"object","required":["rates"]})))
            .capability(Capability::new("pricing.save", "设置模型费率", Effect::Write)
                .visibility(Visibility::Local).resource("rates")
                .description("使用此计价插件的应用共用本机费率表。按每百万 Token 的美元单价计算，留空缓存单价表示未知。仅影响后续计价。")
                .input(catalog::schema())
                .output(json!({"type":"object","required":["key","before","after"]})))
            .capability(Capability::new("pricing.quote", "估算费用", Effect::Read)
                .input(request.clone()).output(response.clone()));
        let manifest = migration::capabilities(manifest);
        if self == Self::Manual {
            return manifest;
        }
        let mut comparison = request;
        comparison["properties"]["source"] = directory::Source::schema();
        comparison["properties"]["records"]["minItems"] = json!(1);
        comparison["properties"]["records"]["maxItems"] = json!(256);
        comparison["properties"]["records"]["title"] =
            json!("用量明细（可粘贴历史 records 数组，最多 256 条）");
        manifest.permission("network").requires("pricing.list")
            .capability(local("catalog","查看目录与计价规则",Effect::Read)
                .input(json!({"type":"object","additionalProperties":false,"properties":{
                    "source":directory::Source::schema(),
                    "model":{"type":"string","title":"检查单个模型的基础费率和覆盖项（可选）"}}})))
            .capability(local("compare","按本插件试算",Effect::Read)
                .description("使用本插件指定版本、当前规则和覆盖项试算。历史价格仅在副本中重算，日汇总跳过。")
                .input(comparison).output(response))
            .capability(local("import","从当前计价插件迁入手工费率",Effect::Write)
                .description("显式预览每项差异。合并同名覆盖项后再单独绑定计价组。")
                .input(json!({"type":"object","additionalProperties":false})))
            .capability(local("unoverride","取消单项手工覆盖",Effect::Write)
                .input(json!({"type":"object","required":["model"],"additionalProperties":false,
                    "properties":{"model":{"type":"string"},"tier":{"type":"string"}}})))
            .capability(local("configure","设置别名与倍率",Effect::Write)
                .description("每个填写的 JSON 字段将替换对应规则组，省略则保留。显式档位价优先于档位倍率。")
                .input(settings::schema(self)))
            .capability(local("refresh","下载 LiteLLM 候选目录",Effect::Refresh)
                .description("仅在确认后联网，校验后暂存。暂存成功还须另行启用。")
                .input(json!({"type":"object","additionalProperties":false})))
            .capability(local("update","切换 LiteLLM 目录",Effect::Write)
                .description("staged 为已下载的候选，seed 为内置种子，previous 回退上次目录，inline 使用填写的离线数据。")
                .input(json!({"type":"object","additionalProperties":false,"properties":{
                    "source":{"type":"string","title":"来源","enum":["staged","seed","previous","inline"]},
                    "models":{"type":"object","title":"完整离线目录（仅 inline，LiteLLM 每 Token 美元单价）"}}})))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    records: Vec<Usage>,
    rates: Option<Catalog>,
}

fn estimate(dir: &Path, policy: Policy, data: &Value) -> Result<Value> {
    let mut request: Request = serde_json::from_value(data.clone())?;
    let book = quote::Book::load(dir, policy, request.rates)?;
    for record in &mut request.records {
        book.quote(record)?;
    }
    Ok(json!({"records":request.records,"rate_version":book.version}))
}

fn handle(ctx: &mut Context, call: &Call, policy: Policy) -> Result<Value> {
    let name = call.capability.as_str();
    if name == "pricing.restore" {
        return migration::restore(ctx.data_dir(), policy, call);
    }
    let active = migration::active(ctx.data_dir())?;
    let dir = active.as_path();
    match name {
        "pricing.export" => return migration::export(dir, policy, call),
        "pricing.list" => return Ok(json!({"rates":catalog::load(dir)?})),
        "pricing.save" => return catalog::save(dir, call),
        "pricing.quote" => return estimate(dir, policy, &call.input),
        _ => {}
    }
    ensure!(policy != Policy::Manual, "unsupported pricing capability");
    let (id, operation) = name
        .split_once('.')
        .ok_or_else(|| anyhow::anyhow!("invalid pricing capability"))?;
    ensure!(id == policy.id(), "mismatched pricing implementation");
    match operation {
        "catalog" => {
            let settings = settings::Settings::load(dir, policy)?;
            let rates = catalog::load(dir)?;
            let mut info = directory::inspect(dir, &call.input, &settings, &rates)?;
            info["settings"] = json!(settings);
            info["rates"] = json!(rates);
            Ok(info)
        }
        "import" => {
            let exported = ctx.call("pricing.list", json!({}))?;
            catalog::import(
                dir,
                call,
                serde_json::from_value(exported["rates"].clone())?,
                ctx.resolutions()
                    .and_then(|r| r["pricing.list"]["id"].as_str()),
                policy.id(),
            )
        }
        "unoverride" => catalog::unoverride(dir, call),
        "configure" => settings::configure(dir, call, policy),
        "compare" => compare::run(dir, policy, &call.input),
        "refresh" => directory::refresh(dir, call),
        "update" => directory::update(dir, call),
        _ => anyhow::bail!("unsupported pricing capability"),
    }
}

pub fn run(policy: Policy) -> Result<()> {
    serve(policy.manifest(), |ctx, call| handle(ctx, call, policy))
}
