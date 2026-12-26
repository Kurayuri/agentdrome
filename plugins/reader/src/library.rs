//! Capability boundary. Always map parse and I/O failures to local, bounded
//! diagnostics without forwarding source names, query strings or JSON values.
use crate::{
    files::{self, Inventory, Native, Private},
    model::{Bundle, Entry},
    store::{self, Change, Document},
};
use agentdrome_plugin_sdk::{Call, Context, Phase};
use anyhow::{Context as _, Result, bail, ensure};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{cmp::Reverse, env, path::PathBuf};

const SCAN_FILES: usize = 2048;
const SCAN_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Scope {
    #[default]
    All,
    Active,
    Archived,
    Imported,
    Hidden,
}

impl Scope {
    fn includes(&self, entry: &Entry) -> bool {
        if entry.flags.hidden {
            return matches!(self, Self::Hidden);
        }
        match self {
            Self::All => true,
            Self::Active => !entry.flags.archived,
            Self::Archived => entry.flags.archived,
            Self::Imported => entry.imported(),
            Self::Hidden => false,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Search {
    query: String,
    scope: Scope,
    offset: usize,
    limit: Option<usize>,
    scan_offset: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    id: String,
    revision: Option<String>,
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Export {
    id: String,
    revision: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Import {
    bundle: Bundle,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Archive {
    id: String,
    revision: String,
    archived: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Hide {
    id: String,
    revision: String,
    hidden: bool,
}

fn input<T: DeserializeOwned>(call: &Call) -> Result<T> {
    serde_json::from_value(call.input.clone()).context("会话参数或文本包格式无效")
}

fn limit(offset: usize, limit: Option<usize>) -> Result<usize> {
    let n = limit.unwrap_or(20);
    ensure!(offset <= 100_000 && (1..=50).contains(&n), "无效分页参数");
    Ok(n)
}

fn native() -> Result<Option<Native>> {
    let home = env::var_os("AGENTDROME_CODEX_HOME")
        .or_else(|| env::var_os("CODEX_HOME"))
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".codex")))
        .context("未设置本机目录")?;
    Native::at(home)
}

fn inventory(private: &Private, include_live: bool) -> Result<(Option<Native>, Inventory)> {
    let mut files = Inventory::default();
    let mut logs = None;
    if include_live {
        match native() {
            Ok(Some(root)) => {
                root.list(&mut files)
                    .context("无法枚举本机日志，请检查会话目录")?;
                logs = Some(root);
            }
            Ok(None) => {}
            Err(_) => files.skipped += 1,
        }
    }
    private.list(&mut files).context("无法枚举阅读器副本")?;
    files.sources.sort_unstable_by(|a, b| {
        (Reverse(a.stamp.modified), &a.id).cmp(&(Reverse(b.stamp.modified), &b.id))
    });
    Ok((logs, files))
}

fn lookup(private: &Private, id: &str, revision: Option<&str>) -> Result<Document> {
    ensure!(files::valid_id(id), "无效阅读器条目 ID");
    let doc = if id.starts_with("i-") {
        store::existing(private, id)?
    } else {
        let logs = native().ok().flatten().context("本机日志目录不可用")?;
        let mut files = Inventory::default();
        logs.list(&mut files).context("无法枚举会话")?;
        let source = files
            .sources
            .iter()
            .find(|file| file.id == id)
            .context("未找到本机会话")?;
        store::live(private, &logs, source, &mut 0)
            .context("会话不可读、超出限制或正在变化，请重新搜索")?
    };
    ensure!(
        revision.is_none_or(|r| r == doc.entry.revision),
        "会话已变化，请重新搜索"
    );
    Ok(doc)
}

fn search(private: &Private, req: Search) -> Result<Value> {
    let limit = limit(req.offset, req.limit)?;
    ensure!(
        req.query.chars().count() <= 256 && req.scan_offset <= 100_000,
        "检索参数超出范围"
    );
    let query = req.query.trim().to_lowercase();
    let include_live = !matches!(req.scope, Scope::Imported | Scope::Hidden);
    let (logs, files) = inventory(private, include_live)?;
    let mut skipped = files.skipped;
    let mut bytes = 0;
    let mut rows = Vec::new();
    let mut next_scan = None;
    for (index, source) in files.sources.iter().enumerate().skip(req.scan_offset) {
        if index - req.scan_offset >= SCAN_FILES || bytes >= SCAN_BYTES {
            next_scan = Some(index);
            break;
        }
        let loaded = if source.id.starts_with("i-") {
            bytes += source.stamp.size;
            store::existing(private, &source.id)
        } else {
            store::live(
                private,
                logs.as_ref().context("本机目录不可用")?,
                source,
                &mut bytes,
            )
        };
        let Ok(doc) = loaded else {
            skipped += 1;
            continue;
        };
        let entry = doc.entry;
        if req.scope.includes(&entry)
            && let Some((matched, snippet)) = entry.session.find(&query)
        {
            let mut row = entry.summary();
            row["match_index"] = json!(matched);
            row["snippet"] = json!(snippet);
            rows.push((Reverse(entry.session.updated_at), entry.id, row));
        }
    }
    rows.sort_unstable_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    let total = rows.len();
    let items = rows
        .into_iter()
        .skip(req.offset)
        .take(limit)
        .map(|(_, _, row)| row)
        .collect::<Vec<_>>();
    let next = req.offset + items.len();
    Ok(json!({"items":items, "total":total, "skipped":skipped,
        "next_offset":(next < total).then_some(next), "next_scan_offset":next_scan}))
}

fn storage(private: &Private) -> Result<Value> {
    let (_, files) = inventory(private, true)?;
    let mut skipped = files.skipped;
    let mut live = (0u64, 0u64);
    let mut imported = (0u64, 0u64);
    let mut candidates = (0u64, 0u64);
    for source in files.sources {
        let bytes = source.stamp.size;
        if source.id.starts_with("n-") {
            live.0 += 1;
            live.1 = live.1.saturating_add(bytes);
            continue;
        }
        imported.0 += 1;
        imported.1 += bytes;
        if imported.1 > SCAN_BYTES {
            skipped += 1;
            continue;
        }
        match store::existing(private, &source.id) {
            Ok(doc) if doc.entry.flags.hidden => {
                candidates.0 += 1;
                candidates.1 += bytes;
            }
            Ok(_) => {}
            Err(_) => skipped += 1,
        }
    }
    let counts = |(files, bytes): (u64, u64)| json!({"files":files,"bytes":bytes});
    Ok(
        json!({"live":counts(live),"imported":counts(imported),"candidates":counts(candidates),
        "skipped":skipped,"preview_only":true}),
    )
}

pub fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    ensure!(
        matches!(call.app.as_str(), "" | "codex") && call.instance == "default",
        "仅支持本机默认 Codex 实例"
    );
    let private = Private::at(ctx.data_dir(), call.phase == Phase::Apply)
        .context("阅读器忙或私有目录不可用，请稍后重试")?;
    match call.capability.as_str() {
        "sessions.search" => search(&private, input(call)?),
        "sessions.read" => {
            let req: Read = input(call)?;
            let limit = limit(req.offset, req.limit)?;
            lookup(&private, &req.id, req.revision.as_deref())?
                .entry
                .page(req.offset, limit)
        }
        "sessions.export" => {
            let req: Export = input(call)?;
            let entry = lookup(&private, &req.id, req.revision.as_deref())?.entry;
            ensure!(!entry.partial, "会话末行尚未写完，暂不能导出");
            Ok(json!({"bundle":Bundle::export(entry.session)?}))
        }
        "sessions.import" => {
            ensure!(
                serde_json::to_vec(&call.input)?.len() <= crate::model::MAX_BUNDLE + 11,
                "文本包超过大小限制"
            );
            store::import(&private, call, input::<Import>(call)?.bundle)
        }
        "sessions.archive" => {
            let req: Archive = input(call)?;
            lookup(&private, &req.id, Some(&req.revision))?.change(
                &private,
                call,
                Change::Archive(req.archived),
            )
        }
        "sessions.hide" => {
            let req: Hide = input(call)?;
            lookup(&private, &req.id, Some(&req.revision))?.change(
                &private,
                call,
                Change::Hide(req.hidden),
            )
        }
        "sessions.storage" => {
            ensure!(call.input == json!({}), "存储预览不接受路径或删除参数");
            storage(&private)
        }
        _ => bail!("不支持的会话能力"),
    }
}
