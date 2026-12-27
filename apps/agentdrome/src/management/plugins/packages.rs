//! Directory packages use the same authenticated chunk transport as v1,
//! with a separate destination and an explicit program execution approval.
//! Peer input can never select a filesystem path or supply trusted metadata.
mod envelope;

use super::{Context, Plan, changed, decode, empty, invalid, storage, uploads::Upload};
use agentdrome_contracts::{Fault, Outcome, valid_id};
use agentdrome_core::{PackageChange, package::PackageCandidate};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Source {
    Upload { id: Uuid, sha256: String },
    Staged { id: String },
}

fn staging(home: &Path) -> PathBuf {
    home.join("staged-packages")
}

fn staged(root: &Path) -> Vec<Value> {
    if !root.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
        return vec![];
    }
    let mut ids = fs::read_dir(root)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|id| valid_id(id))
        .take(256)
        .collect::<Vec<_>>();
    ids.sort_unstable();
    ids.into_iter().map(|id| json!({"id":id})).collect()
}

type Receipt = (Uuid, String);

async fn select(ctx: &Context<'_>, source: Source) -> Outcome<(PackageChange, Option<Receipt>)> {
    // The router checks read/preview authority before and after this static
    // operation. Fresh passkey approval is required at apply, before discovery.
    let (job, receipt) = match source {
        Source::Upload { id, sha256 } => {
            let file = ctx.app.management.uploads.package(ctx, id, &sha256)?;
            (
                tokio::task::spawn_blocking(move || envelope::unpack(file)),
                Some((id, sha256)),
            )
        }
        Source::Staged { id } if valid_id(&id) => {
            let dir = staging(ctx.app.core.store().home()).join(id);
            (
                tokio::task::spawn_blocking(move || PackageCandidate::read(&dir)),
                None,
            )
        }
        _ => return Err(invalid()),
    };
    let candidate = job.await.map_err(storage)??;
    Ok((PackageChange::Install(Arc::new(candidate)), receipt))
}

pub(super) async fn query(ctx: &Context<'_>, input: Value) -> Outcome<Value> {
    let core = &ctx.app.core;
    if ctx.action.id == "plugins.packages" {
        empty(&input)?;
        let root = staging(core.store().home());
        let mut catalog = core.packages().await;
        catalog["staged"] = json!(
            tokio::task::spawn_blocking(move || staged(&root))
                .await
                .map_err(storage)?
        );
        return Ok(catalog);
    }
    let (change, _) = select(ctx, decode(input)?).await?;
    core.preview_package(change).await
}

struct Request {
    change: PackageChange,
    receipt: Option<Receipt>,
}

async fn request(ctx: &Context<'_>, mut input: Value) -> Outcome<Request> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Installed {
        id: String,
    }

    let (change, receipt) = match ctx.action.id {
        "plugins.package_install" | "plugins.package_upgrade" => {
            let digest = input
                .as_object_mut()
                .and_then(|o| o.remove("digest"))
                .ok_or_else(invalid)?;
            let (change, receipt) = select(ctx, decode(input)?).await?;
            if !matches!(&change,PackageChange::Install(candidate) if digest == candidate.sha256())
            {
                return Err(changed());
            }
            (change, receipt)
        }
        "plugins.package_rollback" => (
            PackageChange::Rollback(decode::<Installed>(input)?.id),
            None,
        ),
        "plugins.package_uninstall" => (
            PackageChange::Uninstall(decode::<Installed>(input)?.id),
            None,
        ),
        _ => return Err(invalid()),
    };
    Ok(Request { change, receipt })
}

fn matches_action(ctx: &Context<'_>, report: &Value) -> Outcome<()> {
    if report["action"].as_str() != ctx.action.id.strip_prefix("plugins.package_")
        || report["ready"] != true
    {
        return Err(changed());
    }
    Ok(())
}

pub(super) async fn preview(ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
    let (guard, warning) = if ctx.action.id == "plugins.package_upload" {
        let meta: Upload = decode(input)?;
        meta.validate()?;
        (
            json!({"size":meta.size,"sha256":meta.sha256}),
            "只暂存目录包，十分钟后清除。目标会独立核对路径、声明和摘要。",
        )
    } else {
        let pending = request(ctx, input).await?;
        let report = ctx.app.core.preview_package(pending.change).await?;
        matches_action(ctx, &report)?;
        let warning = if ctx.action.id == "plugins.package_uninstall" {
            "将整包注销。各组件的本机用户数据保留。"
        } else {
            "确认后可执行包内程序读取声明，并试运行更新后仍启用的组件。代码拥有本机服务账户权限，请独立核对来源、权限和摘要。新组件默认停用。"
        };
        (report, warning)
    };
    let mut review = guard.clone();
    review["warning"] = json!(warning);
    Ok(Plan::new(review, guard))
}

pub(super) async fn apply(ctx: &Context<'_>, input: Value, plan: Plan) -> Outcome<Value> {
    let uploads = &ctx.app.management.uploads;
    ctx.check()?;
    if ctx.action.id == "plugins.package_upload" {
        if input != plan.guard {
            return Err(changed());
        }
        let upload: Upload = decode(input)?;
        upload.validate()?;
        return uploads.begin(ctx, upload);
    }
    matches_action(ctx, &plan.guard)?;
    let pending = request(ctx, input).await?;
    let admit = || -> Result<(), Fault> {
        ctx.check()?;
        if let Some((id, sha)) = &pending.receipt {
            uploads.package(ctx, *id, sha)?;
        }
        Ok(())
    };
    let result = ctx
        .app
        .core
        .apply_package(pending.change, &plan.guard, admit)
        .await?;
    if let Some((id, _)) = pending.receipt {
        // The registration was committed. A concurrently expired receipt
        // must never turn this into a second publication attempt.
        let _ = uploads.discard(ctx, id, true);
    }
    Ok(result)
}
