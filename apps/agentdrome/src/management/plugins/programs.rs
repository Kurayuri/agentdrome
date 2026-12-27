//! Selection by receipt or a server-configured catalog identity. Neither a
//! path nor a manifest is accepted from a management client.
use super::{Context, Plan, changed, decode, invalid, uploads::Upload};
use crate::cli::catalog::Index;
use agentdrome_contracts::{Manifest, Outcome};
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs::File;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Selection {
    Upload {
        id: Uuid,
        sha256: String,
    },
    Catalog {
        source: String,
        index_sha256: String,
        id: String,
        version: String,
        sha256: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reference {
    id: Uuid,
    sha256: String,
}

struct Discovery {
    summary: Value,
    declaration: Option<Manifest>,
    file: Option<File>,
    upload_id: Option<Uuid>,
}

fn index(ctx: &Context<'_>) -> Outcome<Index> {
    // The service owner's private catalog is the only configured source.
    let path = ctx
        .app
        .core
        .store()
        .home()
        .join("catalog")
        .join("index.json");
    Index::read(&path).map_err(|_| invalid())
}

pub(super) fn catalog(ctx: &Context<'_>) -> Value {
    let Ok(index) = index(ctx) else {
        return json!({"source":null,"plugins":[]});
    };
    let rows = index.list();
    let plugins: Vec<_> = rows["plugins"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|e| {
            json!({"id":e["id"],"version":e["version"],"sha256":e["sha256"],
            "protocol":e["protocol"],"compatible":e["contract_valid"],
            "permissions":e["permissions"],"requires":e["requires"],
            "capabilities":e["capabilities"],"apps":e["apps"],"instances":e["instances"]})
        })
        .collect();
    json!({"source":rows["source"],"index_sha256":rows["index_sha256"],"plugins":plugins})
}

async fn select(ctx: &Context<'_>, input: Value, take: bool) -> Outcome<Discovery> {
    match decode(input)? {
        Selection::Upload { id, sha256 } => {
            let (summary, file) = ctx
                .app
                .management
                .uploads
                .verified(ctx, id, &sha256, take)?;
            Ok(Discovery {
                summary,
                file,
                declaration: None,
                upload_id: Some(id),
            })
        }
        Selection::Catalog {
            source,
            index_sha256,
            id,
            version,
            sha256,
        } => {
            let (entry, file) = index(ctx)?.select(&id, &version).map_err(|_| changed())?;
            if entry.source != source
                || entry.index_sha256 != index_sha256
                || entry.sha256 != sha256
                || entry.actual_sha256 != sha256
            {
                return Err(changed());
            }
            agentdrome_core::check_manifest(&entry.manifest)?;
            let plan = ctx.app.core.catalog_plan(&entry).await;
            if plan["compatible"] != true
                || (plan["safe"] != true && plan["reason"] != "already_registered")
            {
                return Err(invalid());
            }
            let summary = json!({"source":{"kind":"catalog","source":source,"index_sha256":index_sha256},
                "size":entry.size,"sha256":sha256,"id":id,"version":version,"protocol":entry.manifest.protocol,
                "capabilities":entry.manifest.capabilities.iter().map(|c|&c.id).collect::<Vec<_>>(),
                "permissions":plan["permissions"],"requires":plan["requires"],"dependencies":plan["dependencies"],
                "apps":entry.manifest.apps,"instances":entry.manifest.instances,
                "current_version":plan["current_version"],"current_sha256":plan["current_sha256"]});
            Ok(Discovery {
                summary,
                file: Some(file),
                declaration: Some(entry.manifest),
                upload_id: None,
            })
        }
    }
}

pub(super) async fn preview(ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
    let uploads = &ctx.app.management.uploads;
    let (guard, warning) = match ctx.action.id {
        "plugins.upload" => {
            let upload: Upload = decode(input)?;
            upload.validate()?;
            (
                json!({"source":"浏览器上传","size":upload.size,"sha256":upload.sha256}),
                "只暂存并核对摘要。文件不会运行，十分钟后自动清除。",
            )
        }
        "plugins.discover" => {
            let selection = select(ctx, input, false).await?;
            (
                selection.summary,
                "确认会立即执行这份程序以读取 v1 声明。它拥有本机服务账户的文件与网络权限，不受插件授权隔离。请先独立核对来源和摘要。此次不会注册或授权插件。",
            )
        }
        "plugins.discard" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Discard {
                id: Uuid,
            }
            let Discard { id } = decode(input)?;
            (
                uploads.discard(ctx, id, false)?,
                "只删除本次暂存，不影响已登记插件。",
            )
        }
        "plugins.install" | "plugins.upgrade" => {
            let Reference { id, sha256 } = decode(input)?;
            let (summary, program) = uploads.inspected(ctx, id, &sha256)?;
            let details = ctx.app.core.web_program_plan(&program).await?;
            let update = ctx.action.id == "plugins.upgrade";
            if details["ready"] != true
                || details["action"] != if update { "upgrade" } else { "install" }
            {
                return Err(changed());
            }
            let warning = if update {
                "仅替换本插件的只读程序。启用状态、绑定和数据保留，新摘要不继承旧程序的私有能力授权。可回退到当前版本。"
            } else {
                "登记后默认停用，不授予任何私有能力。启用和绑定需要另行确认。"
            };
            (json!({"file":summary,"program":details}), warning)
        }
        _ => return Err(invalid()),
    };
    let mut review = guard.clone();
    review["warning"] = json!(warning);
    Ok(Plan::new(review, guard))
}

pub(super) async fn apply(ctx: &Context<'_>, input: Value, plan: Plan) -> Outcome<Value> {
    let uploads = &ctx.app.management.uploads;
    ctx.check()?;
    match ctx.action.id {
        "plugins.upload" => uploads.begin(ctx, decode(input)?),
        "plugins.discard" => {
            let id = decode(input["id"].clone())?;
            if uploads.discard(ctx, id, false)? != plan.guard {
                return Err(changed());
            }
            uploads.discard(ctx, id, true)
        }
        "plugins.discover" => {
            let selection = select(ctx, input, true).await?;
            let id = selection.upload_id.unwrap_or(ctx.operation);
            let result = async {
                if selection.summary != plan.guard {
                    return Err(changed());
                }
                let size = plan.guard["size"].as_u64().ok_or_else(invalid)?;
                let sha256 = plan.guard["sha256"].as_str().ok_or_else(invalid)?;
                if selection.upload_id.is_none() {
                    uploads.catalog(
                        ctx,
                        Upload {
                            size,
                            sha256: sha256.to_owned(),
                        },
                        plan.guard["source"].clone(),
                    )?;
                }
                let program = ctx
                    .app
                    .core
                    .web_discover(
                        selection.file.ok_or_else(changed)?,
                        size,
                        sha256,
                        selection.declaration.as_ref(),
                        || ctx.check(),
                    )
                    .await?;
                ctx.check()?;
                let report = ctx.app.core.web_program_plan(&program).await?;
                let mut receipt = uploads.store(ctx, id, program)?;
                receipt["program"] = report;
                Ok(receipt)
            }
            .await;
            if result.is_err() {
                let _ = uploads.discard(ctx, id, true);
            }
            result
        }
        "plugins.install" | "plugins.upgrade" => {
            let Reference { id, sha256 } = decode(input)?;
            let candidate = uploads.take(ctx, id, &sha256)?;
            ctx.app
                .core
                .web_publish(candidate, &plan.guard["program"], || ctx.check())
                .await
        }
        _ => Err(invalid()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_does_not_accept_paths_urls_or_injected_declarations() {
        let upload = json!({"kind":"upload","id":Uuid::new_v4(),"sha256":"e".repeat(64)});
        let catalog = json!({"kind":"catalog","source":"private","index_sha256":"a".repeat(64),
            "id":"reader","version":"2","sha256":"b".repeat(64)});
        for valid in [upload, catalog] {
            assert!(decode::<Selection>(valid.clone()).is_ok());
            for key in ["path", "file", "url", "manifest", "index", "trust", "apply"] {
                let mut invalid = valid.clone();
                invalid[key] = json!("untrusted");
                assert!(decode::<Selection>(invalid).is_err());
            }
        }
    }
}
