//! The legacy receipt includes source names. Rebuild the same operation-local
//! names during confirmation; only digest-verified copies are ever opened.
use super::*;
use std::{collections::BTreeSet, fs::Permissions, os::unix::fs::PermissionsExt};
use tempfile::TempDir;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileId {
    id: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    id: Uuid,
    sha256: String,
    central: bool,
    utc_offset_minutes: Option<i16>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    files: Vec<Source>,
}

pub(super) fn handles(id: &str) -> bool {
    matches!(id, "pricing.upload" | "pricing.discard" | "pricing.import")
}

impl Batch {
    fn check(&self, ctx: &Context<'_>) -> Outcome<()> {
        let mut ids = BTreeSet::new();
        if !(1..=4).contains(&self.files.len()) {
            return Err(invalid());
        }
        for item in &self.files {
            if !ids.insert(item.id)
                || item
                    .utc_offset_minutes
                    .is_some_and(|v| !(-840..=840).contains(&v))
            {
                return Err(invalid());
            }
            if item.central
                && (!ctx.actor.local_to(ctx.app)
                    || ctx.app.core.node.role != agentdrome_contracts::Role::Hub)
            {
                return Err(denied());
            }
            ctx.app
                .management
                .pricing_uploads
                .snapshot(ctx, item.id, &item.sha256)?;
        }
        Ok(())
    }

    async fn request(&self, ctx: &Context<'_>, nonce: Uuid) -> Outcome<(Invoke, TempDir)> {
        self.check(ctx)?;
        let dir = tempfile::Builder::new()
            .prefix(&format!("agentdrome-ledger-{nonce}"))
            .rand_bytes(0)
            .permissions(Permissions::from_mode(0o700))
            .tempdir()
            .map_err(storage)?;
        let mut sources = vec![];
        for (i, item) in self.files.iter().enumerate() {
            let file = ctx
                .app
                .management
                .pricing_uploads
                .snapshot(ctx, item.id, &item.sha256)?;
            let expected = item.sha256.clone();
            let tmp =
                tokio::task::spawn_blocking(move || catalog::materialize(file, &expected, false))
                    .await
                    .map_err(storage)??;
            let path = dir.path().join(format!("{i}.sqlite"));
            tmp.persist_noclobber(&path).map_err(storage)?;
            let mut source = json!({"path":path});
            if !item.central {
                source["node"] = json!(ctx.app.core.node.id);
            }
            if let Some(offset) = item.utc_offset_minutes {
                source["utc_offset_minutes"] = json!(offset);
            }
            sources.push(source);
        }
        ctx.check()?;
        let mut req = Invoke::new(
            "telemetry.import",
            json!({"sources":sources,"limit":20,"review":"changes"}),
        );
        req.expected_plugin = Some("telemetry".into());
        Ok((req, dir))
    }

    fn review(&self, output: &Value) -> Outcome<Value> {
        let mut result = fields(
            output,
            &[
                "before",
                "after",
                "receipt",
                "inserted",
                "updated",
                "retired",
                "duplicates",
                "conflicts",
                "excluded",
                "excluded_before",
                "observations",
                "observations_before",
                "verified",
            ],
        );
        let sources = output["sources"]
            .as_array()
            .filter(|v| v.len() == self.files.len())
            .ok_or_else(invalid)?;
        let mut summary = vec![];
        for item in sources {
            let index = item["source_index"]
                .as_u64()
                .and_then(|i| i.checked_sub(1))
                .ok_or_else(invalid)?;
            let source = self.files.get(index as usize).ok_or_else(invalid)?;
            if (item["type"] == "server") != source.central {
                return Err(invalid());
            }
            let mut row = fields(
                item,
                &[
                    "source_index",
                    "type",
                    "rows",
                    "observations",
                    "utc_offset_minutes",
                    "usage",
                    "outcomes",
                ],
            );
            row["sha256"] = json!(source.sha256);
            summary.push(row);
        }
        result["sources"] = json!(summary);
        let rows = output["mappings"]["items"].as_array().ok_or_else(invalid)?;
        result["mappings"] = json!(
            rows.iter()
                .map(|row| fields(
                    row,
                    &[
                        "source_index",
                        "mode",
                        "node",
                        "app",
                        "rows",
                        "days",
                        "observations",
                        "first_at",
                        "last_at"
                    ]
                ))
                .collect::<Vec<_>>()
        );
        result["has_more"] = output["mappings"]["has_more"].clone();
        result["impact"] = json!(
            "确认将合并所有来源的完整历史用量和配额。仅展示前 20 项映射。单机副本归属本机，中心副本保留原节点。相同记录跳过，冲突按来源优先级处理。"
        );
        result["recovery"] =
            json!("中断后使用相同文件重新预演。先核对目标账本和重复计数，再决定是否继续。");
        Ok(result)
    }
}

pub(super) async fn preview(ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
    ctx.check()?;
    let slots = &ctx.app.management.pricing_uploads;
    match ctx.action.id {
        "pricing.upload" => {
            let upload: plugins::Upload = decode(input)?;
            upload.validate()?;
            Ok(Plan::new(
                json!({"size":upload.size,"sha256":upload.sha256,
                "impact":"整份 SQLite 副本将传送至目标，可能含密钥等敏感数据。请仅选择有权交付的离线副本。暂存十分钟，合并另行确认。"}),
                json!(upload),
            ))
        }
        "pricing.discard" => {
            let entry = slots.discard(ctx, decode::<FileId>(input)?.id, false)?;
            Ok(Plan::new(entry.clone(), entry))
        }
        "pricing.import" => {
            let batch: Batch = decode(input)?;
            let nonce = Uuid::new_v4();
            let (request, _dir) = batch.request(ctx, nonce).await?;
            let core = &ctx.app.core;
            let generation = core.generation().await;
            let draft = core
                .builtin_preview(&request, "telemetry", generation, Effect::Write)
                .await
                .map_err(safe)?;
            ctx.check()?;
            Ok(Plan::new(
                batch.review(&draft)?,
                json!({"nonce":nonce,"generation":generation,"draft":draft}),
            ))
        }
        _ => Err(invalid()),
    }
}

pub(super) async fn apply(ctx: &Context<'_>, input: Value, plan: Plan) -> Outcome<Value> {
    ctx.check()?;
    let slots = &ctx.app.management.pricing_uploads;
    match ctx.action.id {
        "pricing.upload" if input == plan.guard => slots.begin(ctx, decode(input)?),
        "pricing.discard" => {
            let file: FileId = decode(input)?;
            if slots.discard(ctx, file.id, false)? != plan.guard {
                return Err(changed());
            }
            slots.discard(ctx, file.id, true)?;
            Ok(json!({"removed":file.id}))
        }
        "pricing.import" => {
            let batch: Batch = decode(input)?;
            let generation = plan.guard["generation"].as_u64().ok_or_else(changed)?;
            let (request, _dir) = batch
                .request(ctx, decode(plan.guard["nonce"].clone())?)
                .await?;
            let draft = &plan.guard["draft"];
            if batch.review(draft)? != plan.review {
                return Err(changed());
            }
            let output = ctx
                .app
                .core
                .builtin_apply(
                    &request,
                    "telemetry",
                    generation,
                    Effect::Write,
                    draft,
                    || {
                        ctx.check()?;
                        batch.check(ctx)
                    },
                )
                .await
                .map_err(safe)?;
            if output["dry_run"] != false
                || batch.review(&output).ok().as_ref() != Some(&plan.review)
            {
                return Err(Fault::new(
                    "outcome_unknown",
                    "请核对合并后的账本，再决定是否重试。",
                ));
            }
            for item in batch.files {
                let _ = slots.discard(ctx, item.id, true);
            }
            Ok(plan.review)
        }
        _ => Err(changed()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_external_source_or_arbitrary_mapping() {
        let mut item = json!({"id":Uuid::new_v4(),"sha256":"0".repeat(64),"central":false});
        for key in ["url", "path", "node", "node_map"] {
            item[key] = json!("destination");
            assert!(decode::<Batch>(json!({"files":[item]})).is_err());
            item.as_object_mut().unwrap().remove(key);
        }
    }
}
