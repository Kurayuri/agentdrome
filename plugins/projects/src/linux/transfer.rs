//! Cross-machine exchange is a selection of public references. Receiving a
//! bundle never grants access or calls a native writer.
use super::{
    catalog::{self, Catalog},
    model::{self, Check, Item, Key, Kind, MAX_ITEMS, MAX_REV, hash},
    native, plan,
    store::{Edit, Store},
};
use agentdrome_plugin_sdk::{Call, Context, Phase};
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::PathBuf};

const FORMAT: &str = "agentdrome-project-v1";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Export {
    workspace: Option<PathBuf>,
    include: Vec<Key>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Bundle {
    format: String,
    app: String,
    items: Vec<Public>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Public {
    kind: Kind,
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    revision: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
}

impl Public {
    fn valid(&self) -> bool {
        self.kind.valid(&self.id)
            && match self.kind {
                Kind::Provider => {
                    self.revision.is_some_and(|r| (1..=MAX_REV).contains(&r))
                        && self.enabled.is_none()
                        && self.digest.is_none()
                        && self.version.is_none()
                        && self.sha256.is_none()
                }
                Kind::Mcp => {
                    self.enabled.is_some()
                        && self.digest.as_deref().is_some_and(hash)
                        && self.revision.is_none()
                        && self.version.is_none()
                        && self.sha256.is_none()
                }
                Kind::Skill | Kind::Prompt => {
                    self.enabled.is_some()
                        && self.version.as_deref().is_some_and(catalog::version)
                        && self.sha256.as_deref().is_some_and(hash)
                        && self.revision.is_none()
                        && self.digest.is_none()
                }
                Kind::Instance => false,
            }
    }
}

pub fn export(store: &Store, ctx: &mut Context, call: &Call) -> Result<Value> {
    let req: Export = model::input(&call.input)?;
    ensure!(
        (1..=MAX_ITEMS).contains(&req.include.len()),
        "请明确选择 1 至 32 个公开条目"
    );
    let selection = store.select(req.workspace.as_deref())?;
    let mut catalog = Catalog::default();
    let mut seen = BTreeSet::new();
    let mut items = vec![];
    for key in &req.include {
        let (_, item) = selection
            .items
            .iter()
            .find(|(_, i)| i.matches(key))
            .context("未选中的条目不能导出")?;
        ensure!(
            key.kind != Kind::Instance && seen.insert(item.slot()),
            "不能导出实例或重复条目"
        );
        let mut public = Public {
            kind: item.kind,
            id: item.id.clone(),
            revision: None,
            enabled: item.enabled,
            digest: None,
            version: None,
            sha256: None,
        };
        if item.kind == Kind::Provider {
            native::provider(ctx, &store.app, item)
                .map_err(|e| anyhow::anyhow!("{}", plan::help(e)))?;
            public.revision = Some(item.revision);
        } else {
            let row = catalog
                .pinned(ctx, &store.app, item)
                .map_err(|e| anyhow::anyhow!("{}", plan::help(e)))?;
            if item.kind == Kind::Mcp {
                public.digest = Some(row.digest);
            } else {
                public.version = row.version;
                public.sha256 = Some(row.digest);
            }
        }
        ensure!(public.valid(), "公开条目字段无效");
        items.push(public);
    }
    Ok(json!(Bundle {
        format: FORMAT.into(),
        app: store.app.clone(),
        items
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    kind: Kind,
    id: String,
    target_id: String,
    revision: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Import {
    workspace: Option<PathBuf>,
    if_revision: u64,
    if_global_revision: Option<u64>,
    bundle: Bundle,
    #[serde(default)]
    bindings: Vec<Binding>,
}

fn resolve(
    ctx: &mut Context,
    catalog: &mut Catalog,
    app: &str,
    public: &Public,
    binding: Option<&Binding>,
) -> Check<Item> {
    let mut item = Item {
        id: public.id.clone(),
        kind: public.kind,
        revision: 0,
        enabled: public.enabled,
    };
    if matches!(public.kind, Kind::Provider | Kind::Mcp) {
        let link = binding.ok_or("binding_required")?;
        item.id.clone_from(&link.target_id);
        item.revision = link.revision;
    }
    if public.kind == Kind::Provider {
        native::provider(ctx, app, &item)?;
    } else {
        let local = catalog.read(ctx, app, item.kind, &item.id)?;
        if item.kind == Kind::Mcp {
            if public.id != item.id || public.digest.as_ref() != Some(&local.digest) {
                return Err("digest_mismatch");
            }
        } else {
            if public.version != local.version || public.sha256.as_ref() != Some(&local.digest) {
                return Err("digest_mismatch");
            }
            item.revision = local.revision;
        }
        plan::check(catalog, ctx, app, &item)?;
    }
    Ok(item)
}

pub fn import(store: &mut Store, ctx: &mut Context, call: &Call) -> Result<Value> {
    let mut req: Import = model::input(&call.input)?;
    ensure!(
        req.bundle.app == store.app
            && req.bundle.format == FORMAT
            && (1..=MAX_ITEMS).contains(&req.bundle.items.len())
            && json!(req.bundle) == call.input["bundle"]
            && req.bundle.items.iter().all(Public::valid),
        "公开包格式或应用不符"
    );
    let mut sources = BTreeSet::new();
    let mut destinations = BTreeSet::new();
    let mut catalog = Catalog::default();
    let previous = store.get(req.workspace.as_deref());
    let mut items = previous.map_or_else(Vec::new, |r| r.items.clone());
    let mut issues = vec![];
    let mut mapped = vec![];
    for reference in &req.bundle.items {
        ensure!(
            sources.insert((reference.kind, &reference.id)),
            "不能重复接收同一条目"
        );
        let binding = req
            .bindings
            .iter()
            .position(|b| b.kind == reference.kind && b.id == reference.id)
            .map(|index| req.bindings.remove(index));
        if let Some(b) = &binding {
            ensure!(
                matches!(b.kind, Kind::Provider | Kind::Mcp)
                    && b.kind.valid(&b.target_id)
                    && (1..=MAX_REV).contains(&b.revision),
                "请检查本机对应项"
            );
        }
        match resolve(ctx, &mut catalog, &store.app, reference, binding.as_ref()) {
            Err(reason) => issues.push(json!({
                "kind":reference.kind, "id":reference.id, "reason":reason, "help":plan::help(reason)
            })),
            Ok(item) => {
                let (domain, key) = item.slot();
                ensure!(
                    destinations.insert((domain, key.to_owned())),
                    "多个条目映射到同一本机位置"
                );
                mapped.push(json!({"source":reference,"local":item}));
                items.retain(|i| i.slot() != item.slot());
                items.push(item);
            }
        }
    }
    ensure!(req.bindings.is_empty(), "存在重复或无对应引用的本机映射");
    if !issues.is_empty() {
        ensure!(
            call.phase == Phase::Preview,
            "请先在本机补齐引用和权限，未保存任何条目"
        );
        return Ok(json!({"safe":false,"issues":issues,"native_changes":false,"mapped":mapped}));
    }
    let edit = Edit {
        workspace: req.workspace,
        if_revision: req.if_revision,
        if_global_revision: req.if_global_revision,
        inherit: previous.filter(|r| r.project.is_some()).map(|r| r.inherit),
        items: Some(items),
    };
    store.change(ctx, call, edit, Some(json!(mapped)))
}
