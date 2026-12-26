//! One-way catalog import. Never modify a source or transfer credentials.
mod identity;
mod mapping;
mod snapshot;

use agentdrome_plugin_sdk::{
    Call, Capability, Context, Effect, Manifest, Phase, Visibility, serve,
};
use anyhow::{Context as _, Result, ensure};
use identity::Source;
use mapping::{Fields, Item, Record};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, path::PathBuf};

fn main() -> Result<()> {
    let mut manifest = Manifest::new(
        "importer",
        "迁入目录",
        "只读取独立快照中的账号和供应商目录信息。",
    )
    .requires("catalog.import")
    .requires("provider.list")
    .requires("account.import")
    .requires("account.list");
    let mut input = json!({"type":"object","required":["path"],"additionalProperties":false,"properties":{
        "path":{"type":"string","minLength":1,"title":"cc-switch.db 独立快照的绝对路径"},
        "app":{"type":"string","enum":["codex","agy"],"title":"仅导入指定应用"},
        "dry_run":{"type":"boolean","default":true,"title":"仅预演"}
    }});
    let output = json!({"type":"object","required":["status","dry_run","matched","duplicates","skipped","inserted","rebind_required","items","snapshot_revision"]});
    manifest = manifest.capability(
        Capability::new(
            "migration.providers",
            "导入 cc-switch 供应商",
            Effect::Write,
        )
        .description("默认仅预演。写入后需重新登录原生账号或在账号管理中填入 API Key。")
        .visibility(Visibility::Local)
        .resource("catalog")
        .input(input.clone())
        .output(output.clone()),
    );
    input["properties"]["source"] = json!({"type":"string","enum":["auth-hub","cockpit-tools"],"default":"auth-hub","title":"来源"});
    input["properties"]["path"]["title"] = json!("独立数据库快照或账号摘要索引的绝对路径");
    input["properties"]["app"]["title"] = json!("应用（Cockpit Tools 必选）");
    manifest = manifest.capability(
        Capability::new("migration.accounts", "导入账号目录", Effect::Write)
            .description("仅迁入本机待登录的原生账号。请勿选择账号详情或凭据备份。默认仅预演。")
            .visibility(Visibility::Local)
            .resource("accounts")
            .input(input)
            .output(output),
    );
    serve(manifest, handle)
}

fn dry_default() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    path: PathBuf,
    app: Option<String>,
    source: Option<Source>,
    #[serde(default = "dry_default")]
    dry_run: bool,
}

fn report(items: &[Item], revision: &str, dry_run: bool, status: &str) -> Value {
    let count = |state: &str| items.iter().filter(|item| item.status == state).count();
    let inserted = count("inserted");
    let matched = count("matched") + inserted;
    json!({"status":status,"snapshot_revision":revision,"dry_run":dry_run,"matched":matched,
        "skipped":count("skipped"),"duplicates":count("duplicate"),"inserted":inserted,
        "rebind_required":matched,"items":items})
}

fn mark_duplicates(items: &mut [Item], mut seen: HashSet<String>, retired: &HashSet<String>) {
    seen.extend(retired.iter().cloned());
    for item in items.iter_mut().filter(|i| i.status == "matched") {
        if !seen.insert(item.record.id.clone()) {
            item.status = "duplicate";
            item.reason = if retired.contains(&item.record.id) {
                match item.record.fields {
                    Fields::Account { .. } => {
                        "此来源的账号已删除，不自动恢复。若需使用，请手动新建账号"
                    }
                    Fields::Provider { .. } => {
                        "此来源的供应商已删除，不自动恢复。若需使用，请手动新建供应商并选择账号"
                    }
                }
            } else {
                "同一来源标识已存在，保留现有绑定"
            };
        }
    }
}

fn apply(ctx: &mut Context, accounts: bool, records: &[&Record]) -> Result<HashSet<String>> {
    if accounts {
        let confirmed = ctx.call("account.import", json!({"accounts":records}))?;
        ensure!(
            confirmed["inserted"] == records.len(),
            "导入计数不一致，请检查账号目录后重新预览"
        );
        return Ok(HashSet::new());
    }
    let confirmed = ctx.call("catalog.import", json!({"records":records}))?;
    let duplicate_ids: HashSet<String> = serde_json::from_value(confirmed["duplicates_id"].clone())
        .context("导入结果不完整，请检查目标目录")?;
    ensure!(
        duplicate_ids.len() <= records.len()
            && confirmed["duplicates"] == duplicate_ids.len()
            && confirmed["inserted"] == records.len() - duplicate_ids.len()
            && duplicate_ids
                .iter()
                .all(|id| records.iter().any(|row| id == &row.id)),
        "导入计数不一致，请检查目标目录"
    );
    Ok(duplicate_ids)
}

fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    let request: Request = serde_json::from_value(call.input.clone()).context("无效导入参数")?;
    let target = (!call.app.is_empty()).then_some(call.app.as_str());
    let filter = request.app.as_deref().or(target);
    ensure!(
        matches!(filter, None | Some("codex" | "agy")) && (target.is_none() || target == filter),
        "应用筛选条件冲突"
    );
    let (mut items, list, field) = match call.capability.as_str() {
        "migration.providers" if request.source.is_none() => (
            snapshot::read(&request.path, filter)?,
            "provider.list",
            "providers",
        ),
        "migration.accounts" => (
            request
                .source
                .unwrap_or_default()
                .read(&request.path, filter)?,
            "account.list",
            "accounts",
        ),
        _ => anyhow::bail!("unsupported migration"),
    };
    // Hash only the approved public projection. Credential rotation alone must
    // never create new items or derive a persistent fingerprint from secrets.
    let revision = format!("{:x}", Sha256::digest(serde_json::to_vec(&items)?));
    let catalog = ctx.call(list, json!({}))?;
    let current = catalog[field].as_array().context("目标目录无效")?;
    let seen = current
        .iter()
        .map(|p| p["id"].as_str().map(String::from).context("目录标识无效"))
        .collect::<Result<HashSet<_>>>()?;
    // A retired ID can still be referenced by an old CLI profile. Do not
    // restore the associated binding by re-importing its original snapshot.
    let retired: HashSet<String> = catalog
        .get("retired")
        .map(|ids| serde_json::from_value(ids.clone()))
        .transpose()
        .context("已删除条目列表无效")?
        .unwrap_or_default();
    mark_duplicates(&mut items, seen, &retired);
    let preview = report(
        &items,
        &revision,
        request.dry_run,
        if request.dry_run {
            "dry_run"
        } else {
            "preview"
        },
    );
    if call.phase == Phase::Preview {
        return Ok(preview);
    }
    ensure!(
        call.phase == Phase::Apply && call.preview.as_ref() == Some(&preview),
        "快照或目标目录已变化，请重新预览"
    );
    if request.dry_run {
        return Ok(preview);
    }
    let records = items
        .iter()
        .filter(|item| item.status == "matched")
        .map(|item| &item.record)
        .collect::<Vec<_>>();
    if !records.is_empty() {
        let duplicate_ids = apply(ctx, field == "accounts", &records)?;
        mark_duplicates(&mut items, duplicate_ids, &retired);
        for item in items.iter_mut().filter(|i| i.status == "matched") {
            item.status = "inserted";
        }
    }
    Ok(report(&items, &revision, false, "applied"))
}
