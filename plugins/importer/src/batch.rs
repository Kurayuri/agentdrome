//! Load every public projection before planning any write. Source indexes and
//! row numbers belong to the filtered snapshots, never to account detail IDs.
use crate::{
    identity::Source,
    mapping::Item,
    snapshot::{self, MAX_ROWS},
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{ops::Range, path::PathBuf};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    path: PathBuf,
    source: Option<Source>,
    app: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    path: Option<PathBuf>,
    app: Option<String>,
    source: Option<Source>,
    sources: Option<Vec<Spec>>,
    dry_run: Option<bool>,
}

struct Snapshot {
    range: Range<usize>,
    descriptor: Value,
}

pub struct Batch {
    sources: Vec<Snapshot>,
    pub items: Vec<Item>,
    pub revision: String,
    pub dry_run: bool,
}

pub fn digest(value: &impl serde::Serialize) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(value)?)))
}

fn filter<'a>(global: Option<&'a str>, local: Option<&'a str>) -> Result<Option<&'a str>> {
    ensure!(
        global.is_none() || local.is_none() || global == local,
        "应用筛选条件冲突"
    );
    let app = global.or(local);
    ensure!(matches!(app, None | Some("codex" | "agy")), "不支持的应用");
    Ok(app)
}

impl Batch {
    pub fn load(accounts: bool, app: &str, input: Value) -> Result<Self> {
        let request: Request =
            serde_json::from_value(input).map_err(|_| anyhow::anyhow!("无效导入参数"))?;
        let specs = match (request.path, request.sources) {
            (Some(path), None) => vec![Spec {
                path,
                app: None,
                source: None,
            }],
            (None, Some(sources)) if (1..=32).contains(&sources.len()) => sources,
            _ => anyhow::bail!("请提供一份 path 或在 sources 中指定 1 至 32 份独立快照"),
        };
        let global = filter((!app.is_empty()).then_some(app), request.app.as_deref())?;
        let mut items = Vec::new();
        let mut sources = Vec::new();
        let mut revision = Sha256::new();
        for (i, spec) in specs.into_iter().enumerate() {
            let app = filter(global, spec.app.as_deref())?;
            let source = spec.source.or(request.source);
            let (kind, projected) = if accounts {
                let source = source.unwrap_or_default();
                (json!(source), source.read(&spec.path, app))
            } else {
                ensure!(source.is_none(), "供应商快照仅支持 CC Switch");
                (json!("cc-switch"), snapshot::read(&spec.path, app))
            };
            let rows = projected
                .with_context(|| format!("第 {} 份快照无法导入，请核对来源与应用后重试", i + 1))?;
            ensure!(
                items.len() + rows.len() <= MAX_ROWS,
                "整批超过 1500 行，请按应用或快照拆批"
            );
            let descriptor = json!({"source_index":i+1,"source":kind,"app":app,"rows":rows.len(),"snapshot_revision":digest(&rows)?});
            revision.update(serde_json::to_vec(&descriptor)?);
            let start = items.len();
            items.extend(rows);
            sources.push(Snapshot {
                range: start..items.len(),
                descriptor,
            });
        }
        Ok(Self {
            sources,
            items,
            revision: format!("{:x}", revision.finalize()),
            dry_run: request.dry_run.unwrap_or(true),
        })
    }

    pub fn report(&self) -> Result<Value> {
        let mut result = counts(&self.items);
        let mut sources = Vec::new();
        let mut items = Vec::new();
        for snapshot in &self.sources {
            let rows = &self.items[snapshot.range.clone()];
            let mut source = snapshot.descriptor.clone();
            source["outcomes"] = counts(rows);
            for (i, item) in rows.iter().enumerate() {
                let mut detail = serde_json::to_value(item)?;
                detail["source_index"] = source["source_index"].clone();
                detail["row"] = json!(i + 1);
                items.push(detail);
            }
            sources.push(source);
        }
        result["items"] = json!(items);
        result["sources"] = json!(sources);
        result["snapshot_revision"] = json!(self.revision);
        result["dry_run"] = json!(self.dry_run);
        Ok(result)
    }
}

fn counts(items: &[Item]) -> Value {
    let count = |status: &str| items.iter().filter(|item| item.status == status).count();
    let inserted = count("inserted");
    let matched = count("matched") + inserted;
    json!({"matched":matched,"inserted":inserted,"skipped":count("skipped"),
        "duplicates":count("duplicate"),"rebind_required":matched,
        "resume_placeholders":items.iter().filter(|item|item.decision=="resume_placeholder").count()})
}
