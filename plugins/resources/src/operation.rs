//! Local-only commands. Host confirmation pins the complete report. A parent
//! workflow may instead supply a checked plan digest or a one-use receipt.
use crate::{
    catalog::{self, App, Catalog, Import, Item, Save, State, diff},
    deployment::{self, Plan, Root, Set},
    files::fingerprint,
};
use agentdrome_plugin_sdk::{Call, Context, Phase, valid_id};
use anyhow::{Context as _, Result, bail, ensure};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Id {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Check {
    id: String,
    version: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selected {
    id: String,
    revision: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Recover {
    #[serde(default)]
    keep_files: bool,
}

fn input<T: DeserializeOwned>(call: &Call) -> Result<T> {
    serde_json::from_value(call.input.clone()).context("请核对资源操作的输入字段和类型")
}

pub(crate) fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    ensure!(
        call.instance == "default" && valid_id(&call.local_node) && call.local_node == call.node,
        "资源管理仅限本机默认实例"
    );
    ensure!(call.input.is_object(), "输入必须是对象");
    let app = match call.app.as_str() {
        "codex" => App::Codex,
        "agy" => App::Agy,
        _ => bail!("应用不支持技能与提示词管理"),
    };
    let mut catalog = Catalog::open(ctx.data_dir(), &call.node, call.phase == Phase::Apply)?;
    let root = || Root::open(app, ctx.home_dir());
    let method = call.capability.as_str();
    if method == "resources.list" {
        let _: Empty = input(call)?;
        if let Some(pending) = &catalog.state.pending {
            return Ok(
                json!({"status":"recovery_required","scope":"user","app":app,
                "pending":pending.summary(),"items":[]}),
            );
        }
        let root = root().ok();
        let items = Root::inventory(root.as_ref(), app, &catalog.state);
        return Ok(
            json!({"status":"ok","scope":"user","app":app,"items":items,"available":root.is_some()}),
        );
    }
    if method == "resources.recover" {
        return deployment::recover(
            &mut catalog,
            root().ok().as_ref(),
            call,
            app,
            input::<Recover>(call)?.keep_files,
        );
    }
    ensure!(
        catalog.state.pending.is_none(),
        "存在未完成的发布，请先用 resources.recover 核对"
    );
    match method {
        "resources.get" => {
            let Id { id } = input(call)?;
            let item = catalog.state.item(&id)?;
            let mut result = item.summary(&id, app);
            result["status"] = json!("ok");
            result["app"] = json!(app);
            result["scope"] = json!("user");
            result["content"] = json!(item.current.content);
            Ok(result)
        }
        "resources.check" => {
            let Check { id, version } = input(call)?;
            catalog::check(&catalog, &id, version.as_deref())
        }
        "resources.save" | "resources.install" => save(&mut catalog, call, app),
        "resources.detach" | "resources.remove" => remove(&mut catalog, call, app),
        "resources.plan" | "resources.set" | "resources.rollback" => {
            let root = root()?;
            let (plan, pinned) = if method == "resources.rollback" {
                (Plan::rollback(&catalog, &root, input(call)?)?, true)
            } else {
                let set: Set = input(call)?;
                let pinned = set.expect.is_some();
                ensure!(
                    method != "resources.plan" || !pinned,
                    "仅 resources.set 接受计划摘要"
                );
                (Plan::set(&catalog, &root, set)?, pinned)
            };
            if call.phase != Phase::Apply {
                return Ok(plan.report);
            }
            ensure!(
                call.preview.as_ref().map_or(pinned, |p| *p == plan.report),
                "请先核对最新发布计划，再确认操作"
            );
            plan.commit(&mut catalog, &root)
        }
        _ => bail!("不支持该资源操作"),
    }
}

fn save(catalog: &mut Catalog, call: &Call, app: App) -> Result<Value> {
    let (save, source, anchor) = if call.capability == "resources.install" {
        let (template, name, pin) = input::<Import>(call)?.read(&catalog.dir)?;
        (template, name, Some(pin))
    } else {
        (input::<Save>(call)?, "editor".to_owned(), None)
    };
    let (id, kind, record) = save.prepare(catalog, source)?;
    let mut state = catalog.state.clone();
    let previous = state.items.get(&id);
    let changed = previous.is_none_or(|item| item.current != record);
    let old = previous.map_or("", |item| &item.current.content);
    let mut report = record.summary();
    let details = json!({"status":"preview","app":app,"scope":"user","id":id,"kind":kind,
        "operation":call.capability,"changed":changed,"before":previous.map(|i|i.current.summary()),
        "enabled_apps":previous.map(Item::enabled_apps).unwrap_or_default(),"updates_native_files":false,
        "diff":diff(old,&record.content),"expect":fingerprint(&(&state.node,state.serial,&id,kind,&record,anchor))?});
    report
        .as_object_mut()
        .unwrap()
        .extend(details.as_object().unwrap().clone());
    if changed {
        state.serial += 1;
        let apps = state.items.remove(&id).map(|i| i.apps).unwrap_or_default();
        state.items.insert(
            id,
            Item {
                kind,
                current: record,
                apps,
            },
        );
    }
    finish(catalog, call, state, report)
}

fn remove(catalog: &mut Catalog, call: &Call, app: App) -> Result<Value> {
    let Selected { id, revision } = input(call)?;
    let item = catalog.state.selected(&id, revision)?;
    let mut state = catalog.state.clone();
    let detach = call.capability == "resources.detach";
    if detach {
        ensure!(
            item.apps.contains_key(&app),
            "当前应用没有此项托管或回退记录"
        );
        state.change_slot(&id, app, None)?;
    } else {
        ensure!(
            item.enabled_apps().is_empty(),
            "请先在所有应用中停用或解除托管"
        );
        state.items.remove(&id);
        state.serial += 1;
    }
    let report = json!({"status":"preview","id":id,"app":app,"scope":"user","operation":call.capability,
        "revision":revision,"kind":item.kind,"removed":item.summary(&id,app),"changed":true,
        "updates_native_files":false,"may_remain_active":detach && item.active(app).is_some(),
        "drops_rollback_for":if detach { vec![app] } else {item.apps.keys().copied().collect()},
        "expect":fingerprint(&(&state.node,catalog.state.serial,app,&id,item))?});
    finish(catalog, call, state, report)
}

fn finish(catalog: &mut Catalog, call: &Call, state: State, mut report: Value) -> Result<Value> {
    if call.phase == Phase::Preview {
        state.encode()?;
        return Ok(report);
    }
    ensure!(
        call.phase == Phase::Apply && call.preview.as_ref() == Some(&report),
        "目录或暂存文件已改变，请重新预览并确认"
    );
    if report["changed"] == true {
        catalog.persist(state)?;
    }
    report["status"] = json!("applied");
    Ok(report)
}
