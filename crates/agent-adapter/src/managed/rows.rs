//! Only typed selection records can cross the private transfer boundary.
//! In particular, never enumerate arbitrary client files or serialize homes.
use super::Rules;
use crate::{
    instances::{self, Instance},
    profile::Native,
    provider::{Binding, Provider},
    selection::{self, Backup},
    transcripts::{self, Source},
};
use agentdrome_platform::files::{atomic_json, ensure_private_dir};
use agentdrome_plugin_sdk::Context;
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fs, path::Path};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Row {
    Active { binding: Binding },
    Instance { item: Instance },
    Backup { backup: Backup },
    Source { source: Source },
}

pub(super) fn read(dir: &Path, app: &str) -> Result<Vec<Row>> {
    let mut rows = Vec::new();
    if let Some(binding) = Binding::read(dir)? {
        rows.push(Row::Active { binding });
    }
    for item in instances::read(&dir.join(instances::INDEX))? {
        rows.push(Row::Instance { item });
    }
    let history = dir.join(selection::FOLDER);
    ensure!(!history.is_symlink(), "备份目录无效");
    if history.try_exists()? {
        let mut ids = Vec::new();
        for item in fs::read_dir(history)? {
            let path = item?.path();
            if path.extension().is_some_and(|ext| ext == "json") {
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .context("备份文件名无效")?;
                let id = Uuid::parse_str(stem).context("备份标识无效")?;
                ensure!(id.to_string() == stem, "备份标识不规范");
                ids.push(id);
            }
        }
        ids.sort();
        for id in ids {
            rows.push(Row::Backup {
                backup: Backup::read(dir, id, app)?,
            });
        }
    }
    for source in transcripts::sources(dir, app)? {
        rows.push(Row::Source { source });
    }
    Ok(rows)
}

pub(super) fn validate(ctx: &Context, app: &str, rules: &Rules, rows: &[Row]) -> Result<()> {
    for row in rows {
        match row {
            Row::Active { binding } => binding.validate()?,
            Row::Backup { backup } => backup.validate(app, |patch| (rules.patch)(ctx, patch))?,
            Row::Source { source } => source.validate(app)?,
            Row::Instance { .. } => (),
        }
    }
    Ok(())
}

fn selection(ctx: &mut Context, app: &str, rules: &Rules, binding: &Binding) -> Result<()> {
    let provider = Provider::lookup(ctx, app, &binding.provider_id)?;
    ensure!(provider.revision == binding.revision, "供应商修订已改变");
    if provider.protocol == "native" {
        Native::for_provider(ctx, &provider)?;
    } else {
        (rules.provider)(ctx, &provider)?;
    }
    Ok(())
}

/// Keep historical references even after an account has been retired. Only
/// references needed for an active or named launch must still resolve today.
pub(super) fn review(
    ctx: &mut Context,
    app: &str,
    rules: &Rules,
    rows: &[Row],
) -> (Value, Vec<&'static str>) {
    let mut active = false;
    let mut backups = 0;
    let mut sources = 0;
    let mut instances = Vec::new();
    let mut blockers = Vec::new();
    for row in rows {
        match row {
            Row::Active { binding } => {
                active = true;
                if selection(ctx, app, rules, binding).is_err() {
                    blockers.push("recheck-active-provider");
                }
            }
            Row::Instance { item } => instances.push(item),
            Row::Backup { .. } => backups += 1,
            Row::Source { .. } => sources += 1,
        }
    }
    if !instances.is_empty() {
        let items = ctx.call("account.list", json!({})).unwrap_or_default();
        let accounts = items["accounts"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        if instances
            .iter()
            .any(|item| item.validate_reference(ctx, app, accounts).is_err())
        {
            blockers.push("recheck-instances");
        }
    }
    let summary = json!({
        "active": active, "backups": backups, "instances": instances.len(),
        "source_bindings": sources, "references_valid": blockers.is_empty(),
        "credentials_copied": false, "client_files_moved": false
    });
    (summary, blockers)
}

/// Writes only into a new, unpublished generation. Source ordering, duplicate
/// identities and the full on-disk schema are checked by reading it back.
pub(super) fn stage(dir: &Path, rows: &[Row]) -> Result<()> {
    let mut instances = Vec::new();
    for row in rows {
        match row {
            Row::Active { binding } => atomic_json(&dir.join("active.json"), binding)?,
            Row::Instance { item } => instances.push(item),
            Row::Backup { backup } => {
                let folder = dir.join(selection::FOLDER);
                ensure_private_dir(&folder)?;
                atomic_json(&folder.join(format!("{}.json", backup.id)), backup)?;
            }
            Row::Source { source } => {
                let folder = dir.join(transcripts::INDEX);
                ensure_private_dir(&folder)?;
                atomic_json(&folder.join(format!("{}.json", source.revision()?)), source)?;
            }
        }
    }
    // An empty array distinguishes an intentionally empty store from an
    // incomplete copy. Every published generation carries this index.
    atomic_json(&dir.join(instances::INDEX), &instances)
}
