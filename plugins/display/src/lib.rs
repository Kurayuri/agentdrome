//! Stateless label projection. The wire vocabulary deliberately has no place
//! for pricing models, amounts, account IDs or complete ledger records.
mod rules;
use agentdrome_metrics::text;
use agentdrome_plugin_sdk::{Capability, Effect, Manifest, serve};
use anyhow::{Result, ensure};
use rules::{Rule, View};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    app: String,
    model: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    items: Vec<Item>,
    view: Option<View>,
    #[serde(default)]
    rules: Vec<Rule>,
}

fn capability(id: &str, title: &str, candidate: bool) -> Capability {
    let views = if candidate {
        json!(["exact", "base", "series", "family", "custom"])
    } else {
        json!(["exact"])
    };
    let mut input = json!({"type":"object","additionalProperties":false,"required":["items"],
        "properties":{
            "items":{"type":"array","maxItems":1024,"title":"应用和原始模型列表",
                "items":{"type":"object","required":["app","model"],"additionalProperties":false,
                    "properties":{"app":{"type":"string"},"model":{"type":"string"}}}},
            "view":{"type":"string","enum":views,"title":"展示视图"}}});
    if candidate {
        input["properties"]["rules"] = json!({"type":"array","title":"自定义展示规则","maxItems":64,
            "items":{"type":"object","required":["kind"],"additionalProperties":false,
            "properties":{"kind":{"type":"string","enum":["stripEffort","stripSuffix","keepSegments","exact","prefix","glob"]},
                "appType":{"type":"string"},"pattern":{"type":"string"},"target":{"type":"string"}}}});
    }
    Capability::new(id, title, Effect::Read)
        .description("仅返回模型展示分组。每一行同时保留原模型供比对。")
        .input(input)
        .output(json!({"type":"object","required":["items","changed","group_count","view"]}))
}

fn resolve(input: Value, candidate: bool, compare: bool) -> Result<Value> {
    let req: Request = serde_json::from_value(input)?;
    let view = req
        .view
        .unwrap_or(if compare { View::Base } else { View::Exact });
    ensure!(
        candidate || view == View::Exact,
        "精确实现仅提供 exact 视图，可安装并启用 model-rules 试算"
    );
    ensure!(req.items.len() <= 1024, "模型数量超过 1024");
    let rules = view.pipeline(req.rules)?;
    let mut items = Vec::new();
    let mut names = BTreeSet::new();
    let mut changed = 0;
    for item in req.items {
        text(&item.app)?;
        text(&item.model)?;
        let group = rules::project(&rules, &item.app, &item.model);
        text(&group)?;
        if group != item.model {
            changed += 1;
        }
        items.push(json!({"app":item.app,"model":item.model,"group":group}));
        names.insert(group);
    }
    Ok(json!({"items":items,"changed":changed,"group_count":names.len(),"view":view}))
}

pub fn run(candidate: bool) -> Result<()> {
    let (id, title) = if candidate {
        ("model-rules", "模型展示规则")
    } else {
        ("display", "模型精确展示")
    };
    let mut manifest = Manifest::new(id, title, "按应用和原始模型计算展示名称")
        .capability(capability("display.resolve", "解析模型展示分组", candidate));
    if candidate {
        manifest = manifest.capability(capability("model-rules.compare", "与精确模型名对比", true));
    }
    serve(manifest, move |_, call| {
        resolve(
            call.input.clone(),
            candidate,
            call.capability == "model-rules.compare",
        )
    })
}

#[cfg(test)]
mod tests;
