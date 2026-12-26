//! Only public account summaries enter the plan. Neither source account IDs
//! nor authentication data are part of the import protocol.
use crate::{
    mapping::{Fields, Item, Record, stable_id, text},
    snapshot::{self, MAX_ROWS},
};
use anyhow::{Context as _, Result, ensure};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::{fs::File, io::BufReader, path::Path};

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    #[default]
    AuthHub,
    CockpitTools,
}

impl Source {
    pub fn read(self, path: &Path, filter: Option<&str>) -> Result<Vec<Item>> {
        match self {
            Self::AuthHub => auth_hub(path, filter),
            Self::CockpitTools => {
                let app = filter.context("请为 Cockpit Tools 摘要索引选择应用")?;
                let version = if app == "codex" { "1.0" } else { "2.0" };
                if path.extension().is_some_and(|ext| ext == "json") {
                    legacy(path, app, version)
                } else {
                    cockpit(path, app, version)
                }
            }
        }
    }

    fn map(self, app: &str, raw: &str, label: Option<&str>, enabled: bool) -> Result<Item> {
        ensure!(
            !raw.trim().is_empty() && raw.len() <= 512 && !raw.chars().any(char::is_control),
            "快照含无效账号标识"
        );
        let prefix: &[u8] = match self {
            Self::AuthHub => b"agentdrome/auth-hub/accounts/v1\0",
            Self::CockpitTools => b"agentdrome/cockpit-tools/accounts/v1\0",
        };
        let id = stable_id(prefix, app, raw);
        let (app, display) = match app {
            "codex" => ("codex", "Codex"),
            "agy" => ("agy", "Antigravity"),
            _ => ("other", "未知应用"),
        };
        let (status, reason) = if app == "other" {
            ("skipped", "应用暂未支持")
        } else if !enabled {
            ("skipped", "来源账号已停用")
        } else {
            ("matched", "仅创建本机账号，需通过官方客户端重新登录")
        };
        // Auth Hub can derive a label from email automatically. Prefer a
        // deterministic alias for missing, personal or unsuitable labels.
        let name = label
            .map(str::trim)
            .filter(|s| {
                status == "matched"
                    && s.len() <= 128
                    && text(s)
                    && !s.contains('@')
                    && !s.contains("://")
                    && *s != raw
            })
            .map(String::from)
            .unwrap_or_else(|| format!("{display} · {}", &id[..8]));
        Ok(Item {
            record: Record {
                id,
                app: app.into(),
                name,
                fields: Fields::Account { kind: "native" },
            },
            status,
            decision: if status == "matched" {
                "create"
            } else {
                "incompatible"
            },
            reason,
        })
    }
}

fn auth_hub(path: &Path, filter: Option<&str>) -> Result<Vec<Item>> {
    let db = snapshot::open(path)?;
    snapshot::table(&db, "accounts", &["id", "provider", "enabled"])?;
    let has_label: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('accounts','main') WHERE name='label')",
        [],
        |row| row.get(0),
    )?;
    let label = if has_label {
        "CASE WHEN enabled=1 AND length(CAST(label AS BLOB))<=128 THEN label END"
    } else {
        "NULL"
    };
    let sql = format!(
        "SELECT id,provider,{label},enabled FROM main.accounts
         WHERE (?1 IS NULL OR provider=?1) ORDER BY provider,id LIMIT ?2"
    );
    let mut stmt = db.prepare(&sql)?;
    let mut rows = stmt.query(params![filter, MAX_ROWS + 1])?;
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        ensure!(items.len() < MAX_ROWS, "快照过大，请按应用分别导入");
        items.push(Source::AuthHub.map(
            &row.get::<_, String>(1)?,
            &row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(2)?.as_deref(),
            row.get::<_, i64>(3)? == 1,
        )?);
    }
    Ok(items)
}

// The index can hold rows for several source generations. Only the complete,
// active generation is authoritative. Never fetch payloads or detail files.
fn cockpit(path: &Path, app: &str, version: &str) -> Result<Vec<Item>> {
    let db = snapshot::open(path)?;
    snapshot::table(&db, "account_index_state", &["singleton", "state"])?;
    snapshot::table(
        &db,
        "summaries",
        &["source", "position", "account_id", "name"],
    )?;
    let source: u8 = db
        .query_row(
            "SELECT json_extract(state,'$.source') FROM main.account_index_state
         WHERE singleton=1 AND json_type(state,'$.complete')='true'
           AND json_extract(state,'$.version')=?1",
            [version],
            |row| row.get(0),
        )
        .context("Cockpit Tools 索引未完成、版本不支持或应用不匹配")?;
    let mut stmt = db.prepare(
        "SELECT account_id,CASE WHEN ?1='agy' AND length(CAST(name AS BLOB))<=128 THEN name END
         FROM main.summaries WHERE source=?2 ORDER BY position LIMIT ?3",
    )?;
    let mut rows = stmt.query(params![app, source, MAX_ROWS + 1])?;
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        ensure!(items.len() < MAX_ROWS, "账号摘要索引超过行数限制");
        items.push(Source::CockpitTools.map(
            app,
            &row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?.as_deref(),
            true,
        )?);
    }
    Ok(items)
}

// The two legacy summary formats contain a few required timestamps and
// optional metadata. Reject any unknown field, including detail exports,
// without returning the offending input or the deserializer's raw error.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    version: String,
    accounts: Vec<Summary>,
    #[serde(rename = "current_account_id")]
    _current: Option<String>,
    #[serde(rename = "detail_schema_version")]
    _schema: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Summary {
    id: String,
    name: Option<String>,
    #[serde(rename = "email")]
    _email: Option<String>,
    #[serde(rename = "created_at")]
    _created: i64,
    #[serde(rename = "last_used")]
    _last_used: i64,
    #[serde(rename = "plan_type")]
    _plan: Option<String>,
    #[serde(rename = "subscription_active_until")]
    _until: Option<String>,
}

fn legacy(path: &Path, app: &str, version: &str) -> Result<Vec<Item>> {
    snapshot::file(path)?;
    let file = File::open(path)?;
    ensure!(
        file.metadata()?.len() <= 2 * 1024 * 1024,
        "账号摘要文件超过大小限制"
    );
    let index: Index = serde_json::from_reader(BufReader::new(file))
        .map_err(|_| anyhow::anyhow!("仅支持不含凭据的 Cockpit Tools 摘要索引 JSON"))?;
    ensure!(
        index.version == version,
        "Cockpit Tools 索引版本不支持或应用不匹配"
    );
    ensure!(index.accounts.len() <= MAX_ROWS, "账号摘要索引超过行数限制");
    index
        .accounts
        .into_iter()
        .map(|row| {
            let label = if app == "agy" {
                row.name.as_deref()
            } else {
                None
            };
            Source::CockpitTools.map(app, &row.id, label, true)
        })
        .collect()
}
