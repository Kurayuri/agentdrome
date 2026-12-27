//! The host owns every source path. Original files are uploaded to the
//! catalog's separate, non-executable staging area. Only public metadata
//! emitted by the bundled importer is eligible for persistence.
use super::*;
use sha2::{Digest, Sha256};
use std::{fs::File, io::Write as _, os::unix::fs::FileExt};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

pub(super) fn actions() -> Vec<Action> {
    vec![
        action(
            "catalog.uploads",
            "查看本人暂存的目录快照",
            "catalog.import",
            Risk::SensitiveRead,
        ),
        action(
            "catalog.upload",
            "暂存目录快照",
            "catalog.import",
            Risk::Privileged,
        ),
        action(
            "catalog.discard",
            "删除暂存快照",
            "catalog.import",
            Risk::Privileged,
        ),
        action(
            "catalog.import",
            "导入公开目录资料",
            "catalog.import",
            Risk::Privileged,
        ),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileId {
    id: Uuid,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Source {
    AuthHub,
    CockpitTools,
    CockpitJson,
    CcSwitch,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    id: Uuid,
    sha256: String,
    source: Source,
}

pub(super) fn query(ctx: &Context<'_>, input: Value) -> Outcome<Value> {
    empty(&input)?;
    if ctx.action.id != "catalog.uploads" {
        return Err(invalid());
    }
    Ok(json!({"files":ctx.app.management.catalog_uploads.list(ctx)?}))
}

// SQLite requires a normal pathname and rejects symlinks. Recreate a
// private, bounded file for just this operation. Positional reads also let
// two previews verify the same upload without sharing their seek offset.
pub(in crate::management) fn materialize(
    file: File,
    expected: &str,
    json: bool,
) -> Outcome<NamedTempFile> {
    let mut target = tempfile::Builder::new()
        .prefix("agentdrome-catalog-")
        .suffix(if json { ".json" } else { ".sqlite" })
        .tempfile()
        .map_err(storage)?;
    let mut buffer = Zeroizing::new(vec![0u8; 65536]);
    let mut offset = 0;
    let mut hash = Sha256::new();
    loop {
        let n = file.read_at(&mut buffer, offset).map_err(storage)?;
        if n == 0 {
            break;
        }
        offset += n as u64;
        if offset > 128 * 1024 * 1024 {
            return Err(invalid());
        }
        hash.update(&buffer[..n]);
        target.write_all(&buffer[..n]).map_err(storage)?;
    }
    target.flush().map_err(storage)?;
    if format!("{:x}", hash.finalize()) != expected {
        return Err(changed());
    }
    Ok(target)
}

async fn request(
    ctx: &Context<'_>,
    selection: &Selection,
    generation: u64,
) -> Outcome<(Write<'static>, NamedTempFile)> {
    target::require(ctx, generation, "accounts", "account.list", Effect::Read).await?;
    target::require(ctx, generation, "accounts", "account.import", Effect::Write).await?;
    if matches!(selection.source, Source::CcSwitch) {
        target::require(ctx, generation, "providers", "provider.list", Effect::Read).await?;
        target::require(
            ctx,
            generation,
            "providers",
            "catalog.import",
            Effect::Write,
        )
        .await?;
    }
    let file = ctx
        .app
        .management
        .catalog_uploads
        .snapshot(ctx, selection.id, &selection.sha256)?;
    let expected = selection.sha256.clone();
    let json = matches!(selection.source, Source::CockpitJson);
    let tmp = tokio::task::spawn_blocking(move || materialize(file, &expected, json))
        .await
        .map_err(storage)??;
    let mut args = json!({"path":tmp.path(),"dry_run":false});
    let op = match selection.source {
        Source::CcSwitch => "migration.providers",
        Source::AuthHub | Source::CockpitTools | Source::CockpitJson => {
            args["source"] = json!(if matches!(selection.source, Source::AuthHub) {
                "auth-hub"
            } else {
                "cockpit-tools"
            });
            "migration.accounts"
        }
    };
    Ok((Write::new(ctx, "importer", op, args, generation), tmp))
}

fn summary(draft: &Value) -> Value {
    let mut report = fields(
        draft,
        &[
            "matched",
            "duplicates",
            "skipped",
            "inserted",
            "rebind_required",
            "resume_placeholders",
            "verified",
            "snapshot_revision",
        ],
    );
    // The v1 retired identifiers and their digest cover *all* applications.
    // Keep them only in the private guard, not in the review or the receipt.
    for key in ["before", "expected_after", "after"] {
        if let Some(counts) = draft.get(key) {
            report[key] = fields(counts, &["accounts", "providers"]);
        }
    }
    report
}

pub(super) async fn preview(ctx: &Context<'_>, input: Value, generation: u64) -> Outcome<Plan> {
    let slots = &ctx.app.management.catalog_uploads;
    match ctx.action.id {
        "catalog.upload" => {
            let data: plugins::Upload = decode(input)?;
            data.validate()?;
            Ok(Plan::new(
                json!({"app":ctx.scope.app,"size":data.size,"sha256":data.sha256,
                "impact":"整份快照将经中心传送到目标的独立暂存区。文件可能含敏感资料，请只提交有权交付此目标的独立副本。",
                "warning":"暂存有效期 10 分钟，导入需另外核准。"}),
                json!(data),
            ))
        }
        "catalog.discard" => {
            let file: FileId = decode(input)?;
            let entry = slots.discard(ctx, file.id, false)?;
            Ok(Plan::new(entry.clone(), entry))
        }
        "catalog.import" => {
            let selected: Selection = decode(input)?;
            let (write, _tmp) = request(ctx, &selected, generation).await?;
            let draft = write.preview(ctx).await?;
            let mut review = summary(&draft);
            review["sha256"] = json!(selected.sha256);
            review["app"] = json!(ctx.scope.app);
            review["source"] = draft["sources"][0]["source"].clone();
            review["impact"] = json!(
                "仅新增公开目录和待授权记录，不迁入密钥、登录令牌或原始账号标识。确认后删除暂存文件。"
            );
            review["recovery"] =
                json!("已有记录保留。中断后重新核实目录，同一快照可重新预演，已存在的条目会跳过。");
            Ok(Plan::new(review, draft))
        }
        _ => Err(invalid()),
    }
}

pub(super) async fn apply(
    ctx: &Context<'_>,
    input: Value,
    generation: u64,
    plan: Plan,
) -> Outcome<Value> {
    let slots = &ctx.app.management.catalog_uploads;
    match ctx.action.id {
        "catalog.upload" => {
            if input != plan.guard {
                return Err(changed());
            }
            slots.begin(ctx, decode(input)?)
        }
        "catalog.discard" => {
            let file: FileId = decode(input)?;
            if slots.discard(ctx, file.id, false)? != plan.guard {
                return Err(changed());
            }
            ctx.check()?;
            slots.discard(ctx, file.id, true)?;
            Ok(json!({"removed":file.id}))
        }
        "catalog.import" => {
            let selected: Selection = decode(input)?;
            let (write, _tmp) = request(ctx, &selected, generation).await?;
            let result = write
                .apply_checked(ctx, &plan.guard, || {
                    slots.snapshot(ctx, selected.id, &selected.sha256).map(drop)
                })
                .await?;
            if result["status"] != "applied"
                || result["snapshot_revision"] != plan.guard["snapshot_revision"]
                || result["after"] != plan.guard["expected_after"]
                || !result["verified"].is_u64()
            {
                return Err(uncertain());
            }
            // Natural expiry can remove the slot after the verified import.
            let _ = slots.discard(ctx, selected.id, true);
            Ok(summary(&result))
        }
        _ => Err(invalid()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_summary_excludes_unscoped_retirements_and_revisions() {
        let counts =
            json!({"accounts":1,"providers":2,"retired_accounts":42,"retired_providers":55});
        let draft = json!({"target_revision":"global","before":counts,"after":counts,"expected_after":counts});
        let summary = summary(&draft);
        assert!(summary.get("target_revision").is_none());
        for key in ["before", "expected_after", "after"] {
            assert_eq!(summary[key], json!({"accounts":1,"providers":2}));
        }
    }

    #[test]
    fn data_slots_are_digest_bound_and_never_supply_an_executable() {
        use std::os::unix::fs::MetadataExt;
        let bytes = b"discarded synthetic file";
        let mut original = tempfile::tempfile().unwrap();
        original.write_all(bytes).unwrap();
        let digest = format!("{:x}", Sha256::digest(bytes));
        assert!(materialize(original.try_clone().unwrap(), "stale", false).is_err());
        let tmp = materialize(original, &digest, true).unwrap();
        assert_eq!(tmp.as_file().metadata().unwrap().mode() & 0o177, 0);
        let path = tmp.path().to_owned();
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        drop(tmp);
        assert!(!path.exists());
    }
}
