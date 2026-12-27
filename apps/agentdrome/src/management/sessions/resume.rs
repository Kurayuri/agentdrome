//! A restored thread lives in an isolated archive, not the selected account's
//! normal CODEX_HOME. The request never accepts a rollout path. Resolve it
//! from the approved v1 index and then verify the complete native bundle.
use super::{
    Context, Outcome, Plan,
    catalog::{Catalog, digest, hash},
    changed, decode, denied, instances, invalid, native,
};
use agentdrome_platform::files::read_owned;
use instances::{RolloutStamp, rollout_stamp};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Component, Path, PathBuf};
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    restore_id: String,
    session_id: Uuid,
    account_id: Uuid,
}

#[derive(Deserialize)]
struct Index {
    format: String,
    backup_id: String,
    threads: Vec<Thread>,
}

#[derive(Deserialize)]
struct Thread {
    id: Uuid,
    rollout_path: PathBuf,
    archived: bool,
    bytes: u64,
}

// The native verifier computes a digest over the entire bundle. Pin the
// selected file on both sides of that check, then hand it to W07, which
// verifies the same metadata across account checks and client startup.
struct Rollout {
    path: PathBuf,
    observed: RolloutStamp,
}

impl Rollout {
    fn verify(&self) -> Outcome<()> {
        if rollout_stamp(&self.path)? != self.observed {
            return Err(changed());
        }
        Ok(())
    }
}

fn rollout(root: &Path, selected: &Request, backup_id: &str) -> Outcome<Rollout> {
    if !digest(&selected.restore_id) || selected.session_id.is_nil() {
        return Err(invalid());
    }
    let dir = root.join(&selected.restore_id);
    let index = dir.join("index.json");
    rollout_stamp(&index)?;
    let raw = Zeroizing::new(read_owned(&index, 8 * 1024 * 1024).map_err(|_| changed())?);
    if hash(raw.as_slice()) != selected.restore_id {
        return Err(changed());
    }
    let image: Index = serde_json::from_slice(&raw).map_err(|_| changed())?;
    if image.format != "agentdrome.codex-sessions.v1" || image.backup_id != backup_id {
        return Err(changed());
    }
    let selected = image
        .threads
        .into_iter()
        .find(|row| row.id == selected.session_id && !row.archived)
        .ok_or_else(changed)?;
    if !selected.rollout_path.starts_with("sessions")
        || !selected
            .rollout_path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(changed());
    }
    let path = dir.join("codex").join(&selected.rollout_path);
    let observed = rollout_stamp(&path)?;
    if observed.2 != selected.bytes {
        return Err(changed());
    }
    Ok(Rollout { path, observed })
}

struct Prepared {
    instance: Uuid,
    project: PathBuf,
    rollout: Rollout,
    plan: Plan,
}

async fn prepare(ctx: &Context<'_>, selected: &Request) -> Outcome<Prepared> {
    ctx.check()?;
    let instance = Uuid::parse_str(&ctx.scope.instance).map_err(|_| invalid())?;
    let catalog = Catalog::load(ctx)?;
    let mapping = catalog.mapping(&selected.restore_id)?;
    if !mapping.restored {
        return Err(denied());
    }
    let project = mapping.project(ctx)?;
    let mut launch =
        instances::resume_preview(ctx, instance, selected.account_id, &project).await?;
    let core = &ctx.app.core;
    let generation = core.generation().await;
    let root = core.store().home().join("data/session-migration/restored");
    let rollout = rollout(&root, selected, &mapping.backup_id)?;
    let thread = native::query(
        ctx,
        generation,
        "prepare",
        json!({
            "restore_id":selected.restore_id, "session_id":selected.session_id
        }),
    )
    .await?;
    if thread["ready"] != true
        || thread["archived"] != false
        || thread["started"] != false
        || thread["turn_sent"] != false
        || thread["restore_id"] != selected.restore_id
        || thread["session_id"] != selected.session_id.to_string()
        || thread["project"].as_str() != project.to_str()
        || thread["provider"] != "openai"
    {
        return Err(changed());
    }
    let revision = native::id(&thread, "revision")?;
    rollout.verify()?;
    launch.review["digest"] = json!(selected.restore_id);
    launch.review["session_id"] = json!(selected.session_id);
    launch.review["parent_id"] = json!(native::parent(&thread)?);
    launch.review["warning"] =
        json!("仅从此分支创建临时分支。历史消息不会显示到操作记录，也不会重发最后一轮。");
    let guard = json!({"generation":generation,"catalog":catalog.revision,
        "revision":revision,"stamp":rollout.observed,"launch":launch.guard});
    Ok(Prepared {
        instance,
        project,
        rollout,
        plan: Plan::new(launch.review, guard),
    })
}

pub(super) async fn preview(ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
    Ok(prepare(ctx, &decode(input)?).await?.plan)
}

pub(super) async fn apply(ctx: &Context<'_>, input: Value, plan: Plan) -> Outcome<Value> {
    let selected: Request = decode(input)?;
    let prepared = prepare(ctx, &selected).await?;
    if prepared.plan.guard != plan.guard {
        return Err(changed());
    }
    ctx.check()?;
    prepared.rollout.verify()?;
    let result = instances::resume_start(
        ctx,
        prepared.instance,
        selected.account_id,
        &prepared.project,
        plan.guard["launch"].clone(),
        selected.session_id,
        (&prepared.rollout.path, prepared.rollout.observed),
    )
    .await?;
    Ok(
        json!({"instance":prepared.instance,"run":result["run"]["id"],
        "started":result["run"]["running"]==true,"turn_sent":false}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    fn file(path: &Path, bytes: &[u8]) {
        fs::write(path, bytes).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn fixture(root: &Path, archived: bool, path: &str) -> (Request, String) {
        let backup_id = hash("fixture");
        let id = Uuid::new_v4();
        let raw = serde_json::to_vec(&json!({
            "format":"agentdrome.codex-sessions.v1","backup_id":backup_id,
            "threads":[{"id":id,"archived":archived,"rollout_path":path,"bytes":4}]
        }))
        .unwrap();
        let restore_id = hash(&raw);
        let dir = root.join(&restore_id);
        fs::create_dir_all(dir.join("codex/sessions")).unwrap();
        file(&dir.join("index.json"), &raw);
        file(&dir.join("codex/sessions/example"), b"data");
        (
            Request {
                restore_id,
                session_id: id,
                account_id: Uuid::new_v4(),
            },
            backup_id,
        )
    }

    #[test]
    fn only_an_active_branch_of_the_bound_backup_can_be_selected() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        for (archived, path) in [
            (true, "sessions/example"),
            (false, "/sessions/example"),
            (false, "sessions/../sessions/example"),
            (false, "archived_sessions/example"),
        ] {
            let (request, backup) = fixture(root, archived, path);
            assert!(rollout(root, &request, &backup).is_err());
        }
        let (request, backup) = fixture(root, false, "sessions/example");
        assert!(rollout(root, &request, &hash("another")).is_err());
        file(
            &root.join(&request.restore_id).join("index.json"),
            b"changed",
        );
        assert!(rollout(root, &request, &backup).is_err());
    }

    #[test]
    fn replaced_or_linked_rollouts_are_not_admitted_after_verification() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let (request, backup) = fixture(root, false, "sessions/example");
        let selected = rollout(root, &request, &backup).unwrap();
        selected.verify().unwrap();
        let new = root.join("replacement");
        file(&new, b"data");
        fs::rename(&new, &selected.path).unwrap();
        assert!(selected.verify().is_err());
        fs::hard_link(&selected.path, &new).unwrap();
        assert!(rollout(root, &request, &backup).is_err());
    }
}
