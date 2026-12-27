//! One-way catalog import. Never modify a source or transfer credentials.
mod batch;
mod identity;
mod mapping;
mod snapshot;
mod target;

use agentdrome_plugin_sdk::{
    Call, Capability, Context, Effect, Manifest, Phase, Visibility, serve,
};
use anyhow::{Context as _, Result, ensure};
use batch::Batch;
use mapping::Record;
use serde_json::{Value, json};
use std::collections::HashSet;
use target::Target;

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
    let mut input = json!({"type":"object","oneOf":[{"required":["path"]},{"required":["sources"]}],"additionalProperties":false,"properties":{
        "path":{"type":"string","minLength":1,"title":"cc-switch.db 独立快照的绝对路径"},
        "app":{"type":"string","enum":["codex","agy"],"title":"仅导入指定应用"},
        "sources":{"type":"array","title":"多份快照（与单份路径二选一）","minItems":1,"maxItems":32,
            "items":{"type":"object","required":["path"],"additionalProperties":false,"properties":{
                "path":{"type":"string","minLength":1},"app":{"type":"string","enum":["codex","agy"]}}}},
        "dry_run":{"type":"boolean","default":true,"title":"仅预演"}
    }});
    let output = json!({"type":"object","required":["status","dry_run","matched","duplicates","skipped","inserted","rebind_required","items","snapshot_revision","sources","before","expected_after","after","verified"]});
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
    input["properties"]["sources"]["items"]["properties"]["source"] =
        input["properties"]["source"].clone();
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
    let accounts = match call.capability.as_str() {
        "migration.accounts" => true,
        "migration.providers" => false,
        _ => anyhow::bail!("unsupported migration"),
    };
    let mut batch = Batch::load(accounts, &call.app, call.input.clone())?;
    let before = Target::read(ctx, accounts)?;
    before.plan(&mut batch.items)?;
    let mut preview = batch.report()?;
    preview["before"] = before.counts();
    preview["expected_after"] = before.expected(&batch.items);
    preview["target_revision"] = json!(before.revision()?);
    preview["verified"] = json!(0);
    preview["after"] = Value::Null;
    preview["status"] = json!(if batch.dry_run { "dry_run" } else { "preview" });
    preview["retry"] = json!(
        "中断后可用相同快照和筛选条件重新预演。已有目录条目将跳过，待授权账号可继续完成供应商导入。"
    );
    if call.phase == Phase::Preview {
        return Ok(preview);
    }
    ensure!(
        call.phase == Phase::Apply && call.preview.as_ref() == Some(&preview),
        "快照或目标目录已变化，请重新预览"
    );
    if batch.dry_run {
        return Ok(preview);
    }

    let records = batch
        .items
        .iter()
        .filter(|item| item.status == "matched")
        .map(|item| &item.record)
        .collect::<Vec<_>>();
    let after = if records.is_empty() {
        before
    } else {
        let duplicates = apply(ctx, accounts, &records)
            .context("导入未完成，请用相同来源重新预览并核对待授权账号")?;
        for item in batch
            .items
            .iter_mut()
            .filter(|item| item.status == "matched")
        {
            if duplicates.contains(&item.record.id) {
                item.status = "duplicate";
                item.decision = "concurrent_duplicate";
                item.reason = "确认后该标识已存在，保留现有条目";
            } else {
                item.status = "inserted";
            }
        }
        Target::read(ctx, accounts).context("已请求写入，回读失败，请用相同来源重新预览核对")?
    };
    let mut result = batch.report()?;
    for key in ["before", "expected_after", "target_revision", "retry"] {
        result[key] = preview[key].take();
    }
    result["after"] = after.counts();
    result["verified"] = json!(after.verify(&batch.items)?);
    result["status"] = json!("applied");
    Ok(result)
}
