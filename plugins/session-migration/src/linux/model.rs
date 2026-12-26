//! A narrow, versioned index. No SQLite schema, approvals, client settings,
//! tools, login records or executable paths are transplanted into the new home.
use agentdrome_plugin_sdk::valid_id;
use anyhow::{Context, Result, ensure};
use chrono::DateTime;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub const MAX_SESSIONS: usize = 64;
pub const MAX_LOG: u64 = 128 * 1024 * 1024;
pub const MAX_TOTAL: u64 = 256 * 1024 * 1024;
pub const MAX_INDEX: u64 = 8 * 1024 * 1024;
pub const FORMAT: &str = "agentdrome.codex-sessions.v1";

pub fn hash(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes.as_ref()))
}

pub fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub fn uuid(s: &str) -> bool {
    Uuid::parse_str(s).is_ok_and(|id| !id.is_nil() && id.to_string() == s)
}

pub fn project(s: &str) -> bool {
    s.len() < 4096
        && s.starts_with('/')
        && !s.contains('\\')
        && !s.chars().any(char::is_control)
        && s[1..]
            .split('/')
            .all(|c| !matches!(c, "" | "." | "..") && c.len() <= 255)
}

pub fn provider(s: &str) -> bool {
    valid_id(s) && !s.contains("..") && !s.starts_with("sk-")
}

pub fn log_path(s: &str, id: &str) -> bool {
    let parts: Vec<_> = s.split('/').collect();
    if !(2..=5).contains(&parts.len()) || !matches!(parts[0], "sessions" | "archived_sessions") {
        return false;
    }
    let name = parts[parts.len() - 1];
    name.len() <= 255
        && !name.contains("..")
        && name.starts_with("rollout-")
        && name.ends_with(&format!("-{id}.jsonl"))
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && parts[1..parts.len() - 1]
            .iter()
            .all(|part| matches!(part.len(), 2 | 4) && part.bytes().all(|b| b.is_ascii_digit()))
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Mapping {
    pub from: String,
    pub to: String,
}

impl Mapping {
    pub fn check(items: &[Self], valid: fn(&str) -> bool) -> Result<()> {
        let mut unique = BTreeSet::new();
        ensure!(
            items.len() <= MAX_SESSIONS
                && items.iter().all(|m| valid(&m.from)
                    && valid(&m.to)
                    && unique.insert(&m.from)
                    && m.from != m.to),
            "映射无效、重复或未改变目标"
        );
        Ok(())
    }
    pub fn resolve<'a>(items: &'a [Self], original: &'a str) -> &'a str {
        items
            .iter()
            .find(|m| m.from == original)
            .map_or(original, |m| &m.to)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Thread {
    pub id: String,
    pub rollout_path: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub model_provider: String,
    pub cwd: String,
    pub archived: bool,
    pub title: String,
    pub index_updated_at: String,
    pub parent_id: Option<String>,
    pub edge_status: Option<String>,
    pub bytes: u64,
    pub sha256: String,
}

impl Thread {
    pub fn summary(&self) -> Value {
        json!({"session_id":self.id, "parent_id":self.parent_id, "edge_status":self.edge_status,
            "project":self.cwd, "provider":self.model_provider,"archived":self.archived,
            "updated_at":self.updated_at,"bytes":self.bytes})
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            uuid(&self.id)
                && log_path(&self.rollout_path, &self.id)
                && self.archived == self.rollout_path.starts_with("archived_sessions/")
                && project(&self.cwd)
                && provider(&self.model_provider)
                && self.created_at >= 0
                && self.updated_at >= self.created_at
                && self.title.len() <= 32768
                && self.index_updated_at.len() <= 64
                && DateTime::parse_from_rfc3339(&self.index_updated_at).is_ok()
                && self.parent_id.as_deref().is_none_or(uuid)
                && self
                    .edge_status
                    .as_deref()
                    .is_none_or(|s| self.parent_id.is_some() && valid_id(s)),
            "索引包含无效的会话、路径、时间或分支"
        );
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Index {
    pub format: String,
    pub copy: u16,
    pub backup_id: Option<String>,
    pub projects: Vec<Mapping>,
    pub providers: Vec<Mapping>,
    pub threads: Vec<Thread>,
}

impl Index {
    pub fn bytes(&self) -> Result<Vec<u8>> {
        let data = serde_json::to_vec(self)?;
        ensure!(data.len() as u64 <= MAX_INDEX, "会话索引过大");
        Ok(data)
    }

    pub fn session_names(&self) -> Result<Vec<u8>> {
        let mut rows = self.threads.iter().collect::<Vec<_>>();
        rows.sort_by_key(|t| (t.updated_at, &t.id));
        let mut out = Vec::new();
        for row in rows {
            serde_json::to_writer(
                &mut out,
                &json!({
                    "id":row.id, "thread_name":row.title, "updated_at":row.index_updated_at
                }),
            )?;
            out.push(b'\n');
        }
        ensure!(out.len() as u64 <= MAX_INDEX, "会话名称索引过大");
        Ok(out)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.format == FORMAT && (1..=MAX_SESSIONS).contains(&self.threads.len()),
            "无效会话快照"
        );
        ensure!(
            match &self.backup_id {
                None => self.projects.is_empty() && self.providers.is_empty(),
                Some(id) => digest(id),
            },
            "无效备份引用"
        );
        Mapping::check(&self.projects, project)?;
        Mapping::check(&self.providers, provider)?;
        ensure!(
            self.threads.windows(2).all(|pair| pair[0].id < pair[1].id),
            "快照会话顺序无效"
        );
        ensure!(
            self.projects
                .iter()
                .all(|m| self.threads.iter().any(|t| t.cwd == m.to))
                && self
                    .providers
                    .iter()
                    .all(|m| self.threads.iter().any(|t| t.model_provider == m.to)),
            "快照映射未生效"
        );
        let mut parents = BTreeMap::new();
        let mut total = 0;
        for thread in &self.threads {
            thread.validate()?;
            ensure!(
                parents
                    .insert(&thread.id, thread.parent_id.as_ref())
                    .is_none(),
                "会话 ID 重复"
            );
            ensure!(
                digest(&thread.sha256) && (1..=MAX_LOG).contains(&thread.bytes),
                "无效日志条目"
            );
            total += thread.bytes;
        }
        ensure!(total <= MAX_TOTAL, "选定会话超出单次迁移上限");
        for thread in &self.threads {
            let mut cursor = &thread.id;
            let mut path = BTreeSet::new();
            while let Some(parent) = *parents
                .get(cursor)
                .context("缺少父会话，请将祖先一同选入")?
            {
                ensure!(path.insert(cursor), "分支关系存在循环");
                cursor = parent;
            }
        }
        Ok(())
    }

    pub fn check_history(&self, thread: &Thread, history: &BTreeSet<String>) -> Result<()> {
        // Run after validate() has checked graph closure and acyclicity.
        let mut ancestors = BTreeSet::new();
        let mut parent = thread.parent_id.as_ref();
        while let Some(id) = parent {
            ensure!(ancestors.insert(id), "无效历史分支");
            parent = self
                .threads
                .iter()
                .find(|row| &row.id == id)
                .context("缺少历史分支")?
                .parent_id
                .as_ref();
        }
        ensure!(
            history.iter().all(|id| ancestors.contains(id)),
            "历史日志包含未选择的分支"
        );
        Ok(())
    }
}
