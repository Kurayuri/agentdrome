//! A copy is identified by the digest of its exact canonical index, which in
//! turn binds the branch graph, paths, mappings and the bytes of every rollout.
//! All checks apply to the entire set even when preparing just one child.
use super::{
    catalog::Catalog,
    files::{Held, Root},
    model::{
        self, FORMAT, Index, MAX_INDEX, MAX_LOG, MAX_TOTAL, Mapping, Thread, digest, hash, uuid,
    },
    rollout,
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const BACKUPS: &str = "backups";
pub const RESTORED: &str = "restored";
const NAMES: &str = "session_index.jsonl";
const COPY_NAMES: &str = "codex/session_index.jsonl";

pub struct Image {
    index: Index,
    logs: BTreeMap<String, Vec<u8>>,
    // Only populated when a published/staged image is opened. Bind preview
    // to the exact files without making backup IDs machine-specific.
    file_revision: Option<String>,
}

#[derive(Deserialize)]
struct Name {
    id: String,
    thread_name: String,
    updated_at: String,
}

// session_index.jsonl is append-only. Keep the last rename for selected rows,
// or the canonical threads title when no name was explicitly recorded.
fn names(root: &Root, threads: &mut [Thread]) -> Result<Option<(Held, Vec<u8>)>> {
    if !root.exists(NAMES)? {
        return Ok(None);
    }
    let source = root.hold(NAMES, 32 * 1024 * 1024)?;
    let raw = source.bytes()?;
    for line in raw.split_inclusive(|&b| b == b'\n') {
        ensure!(line.len() <= 256 * 1024, "名称索引单行过长");
        let row: Name = serde_json::from_slice(line)?;
        if let Some(t) = threads.iter_mut().find(|t| t.id == row.id) {
            t.title = row.thread_name;
            t.index_updated_at = row.updated_at;
            t.validate()?;
        }
    }
    Ok(Some((source, raw)))
}

fn log(thread: &Thread) -> String {
    format!("codex/{}", thread.rollout_path)
}

impl Image {
    pub fn collect(root: &Root, ids: Vec<String>, children: bool, copy: u16) -> Result<Self> {
        let source = Catalog::open(root)?;
        let mut threads = source.select(ids, children)?;
        let names = names(root, &mut threads)?;
        let mut logs = BTreeMap::new();
        let mut held = Vec::new();
        let mut histories = Vec::new();
        let mut remaining = MAX_TOTAL;
        for t in &mut threads {
            let file = root.hold(&t.rollout_path, remaining.min(MAX_LOG))?;
            let data = file.bytes()?;
            let parsed = rollout::parse(t, &data, &t.cwd, &t.model_provider)?;
            t.parent_id = parsed.parent;
            t.sha256 = hash(&data);
            t.bytes = data.len() as u64;
            remaining -= t.bytes;
            logs.insert(t.id.clone(), data);
            histories.push(parsed.history);
            held.push(file);
        }
        let index = Index {
            format: FORMAT.to_owned(),
            copy,
            backup_id: None,
            projects: vec![],
            providers: vec![],
            threads,
        };
        index.validate()?;
        for ((thread, history), file) in index.threads.iter().zip(histories).zip(held) {
            index.check_history(thread, &history)?;
            file.compare(root, &logs[&thread.id])?;
        }
        if let Some((file, raw)) = names {
            file.compare(root, &raw)?;
        } else {
            ensure!(!root.exists(NAMES)?, "名称索引已变化");
        }
        source.check()?;
        Ok(Self {
            index,
            logs,
            file_revision: None,
        })
    }

    pub fn restore(
        mut self,
        id: String,
        mut projects: Vec<Mapping>,
        mut providers: Vec<Mapping>,
        copy: u16,
    ) -> Result<Self> {
        Mapping::check(&projects, model::project)?;
        Mapping::check(&providers, model::provider)?;
        projects.sort_by(|a, b| a.from.cmp(&b.from));
        providers.sort_by(|a, b| a.from.cmp(&b.from));
        let rows = &mut self.index.threads;
        ensure!(
            projects
                .iter()
                .all(|m| rows.iter().any(|t| t.cwd == m.from))
                && providers
                    .iter()
                    .all(|m| rows.iter().any(|t| t.model_provider == m.from)),
            "映射源未出现在选定会话中"
        );
        let mut total = 0;
        for t in rows {
            let data = self.logs.get_mut(&t.id).context("缺少日志")?;
            let project = Mapping::resolve(&projects, &t.cwd).to_owned();
            let provider = Mapping::resolve(&providers, &t.model_provider).to_owned();
            if project != t.cwd || provider != t.model_provider {
                let transformed = rollout::parse(t, data, &project, &provider)?;
                *data = transformed.rewritten.context("未应用映射")?;
                t.cwd = project;
                t.model_provider = provider;
                t.bytes = data.len() as u64;
                t.sha256 = hash(&*data);
                rollout::parse(t, data, &t.cwd, &t.model_provider)?;
            }
            total += t.bytes;
            ensure!(total <= MAX_TOTAL, "映射后的数据超出限制");
        }
        self.index.copy = copy;
        self.file_revision = None;
        self.index.backup_id = Some(id);
        self.index.projects = projects;
        self.index.providers = providers;
        self.index.validate()?;
        Ok(self)
    }

    pub fn id(&self) -> Result<String> {
        self.index.session_names()?;
        Ok(hash(self.index.bytes()?))
    }

    pub fn summary(&self, id: &str) -> Value {
        let sessions: Vec<_> = self.index.threads.iter().map(Thread::summary).collect();
        let mut value = json!({"sessions":sessions,"verified":true,"started":false,"turn_sent":false,
            "backup_id":self.index.backup_id.as_deref().unwrap_or(id),"copy":self.index.copy});
        if self.index.backup_id.is_some() {
            value["restore_id"] = json!(id);
            value["projects"] = json!(self.index.projects);
            value["providers"] = json!(self.index.providers);
        }
        value
    }

    pub fn prepare(&self, restore_id: &str, session_id: &str) -> Result<Value> {
        ensure!(
            self.index.backup_id.is_some() && uuid(session_id),
            "无效续跑目标"
        );
        let thread = self
            .index
            .threads
            .iter()
            .find(|t| t.id == session_id)
            .context("恢复副本中没有目标会话")?;
        let mut output = thread.summary();
        output["ready"] = json!(!thread.archived);
        let files = self
            .file_revision
            .as_deref()
            .context("需要重新验证恢复副本")?;
        output["revision"] = json!(hash(format!(
            "prepare.v1/{restore_id}/{session_id}/{files}"
        )));
        output["restore_id"] = json!(restore_id);
        output["started"] = json!(false);
        output["turn_sent"] = json!(false);
        Ok(output)
    }

    pub fn write(self, stage: &Root) -> Result<()> {
        stage.write("index.json", &self.index.bytes()?)?;
        stage.write(COPY_NAMES, &self.index.session_names()?)?;
        for t in &self.index.threads {
            stage.write(&log(t), self.logs.get(&t.id).context("缺少日志")?)?;
        }
        Ok(())
    }

    pub fn open(root: &Root, collection: &str, id: &str, allow_login: bool) -> Result<Self> {
        ensure!(digest(id), "无效副本编号");
        let group = root.child(collection, false)?;
        let dir = group.child(id, false)?;
        let image = Self::read(&dir, id, collection == RESTORED, allow_login)?;
        group.check()?;
        root.check()?;
        Ok(image)
    }

    pub fn read(dir: &Root, id: &str, restored: bool, allow_login: bool) -> Result<Self> {
        let main = dir.hold("index.json", MAX_INDEX)?;
        let body = main.bytes()?;
        ensure!(hash(&body) == id, "索引摘要不匹配");
        let index: Index = serde_json::from_slice(&body)?;
        index.validate()?;
        ensure!(
            index.backup_id.is_some() == restored && body == index.bytes()?,
            "副本类型或格式不符"
        );
        let names = dir.hold(COPY_NAMES, MAX_INDEX)?;
        let expected_names = index.session_names()?;
        ensure!(names.bytes()? == expected_names, "名称索引与快照不一致");
        let mut paths = vec!["index.json".to_owned(), COPY_NAMES.to_owned()];
        let mut identities = vec![
            dir.identity()?,
            dir.child("codex", false)?.identity()?,
            main.identity(),
            names.identity(),
        ];
        let mut held = Vec::new();
        let mut logs = BTreeMap::new();
        for t in &index.threads {
            let path = log(t);
            let file = dir.hold(&path, t.bytes)?;
            let data = file.bytes()?;
            ensure!(
                data.len() as u64 == t.bytes && hash(&data) == t.sha256,
                "日志摘要不一致"
            );
            let parsed = rollout::parse(t, &data, &t.cwd, &t.model_provider)?;
            ensure!(parsed.parent == t.parent_id, "分支索引不一致");
            index.check_history(t, &parsed.history)?;
            logs.insert(t.id.clone(), data);
            paths.push(path);
            identities.push(file.identity());
            held.push(file);
        }
        for (thread, file) in index.threads.iter().zip(held) {
            file.compare(dir, &logs[&thread.id])?;
        }
        main.compare(dir, &body)?;
        names.compare(dir, &expected_names)?;
        dir.verify_tree(&paths, restored && allow_login)?;
        Ok(Self {
            index,
            logs,
            file_revision: Some(hash(serde_json::to_vec(&identities)?)),
        })
    }
}
