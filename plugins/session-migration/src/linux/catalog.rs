//! Only the documented Session Manager projection from a stopped, independent
//! state_5.sqlite file. No database writes, WAL recovery, schema migration,
//! dynamic tool registry, application settings or active jobs are involved.
use super::{
    files::{Held, Root},
    model::{MAX_SESSIONS, Thread, uuid},
    socket::CONTROL,
};
use anyhow::{Context, Result, ensure};
use chrono::DateTime;
use rusqlite::{Connection, OpenFlags, OptionalExtension, config::DbConfig, limits::Limit, params};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path};
use url::Url;

const DATABASE: &str = "state_5.sqlite";
const MANAGER: &str = ".session-manager.lock";

pub struct Catalog<'a> {
    root: &'a Root,
    database: Held,
    header: [u8; 100],
    manager: Option<Held>,
    db: Connection,
    has_edges: bool,
}

fn stopped(root: &Root) -> Result<()> {
    root.check()?;
    ensure!(!root.exists(CONTROL)?, "请先退出本机 Codex 客户端");
    for name in root.names(4096)? {
        if name.starts_with("state_") && name.contains(".sqlite") {
            ensure!(
                name == DATABASE,
                "发现其他版本或活动的状态库，请先正常关闭客户端并检查版本"
            );
        }
    }
    Ok(())
}

fn table(db: &Connection, name: &str, columns: &[(&str, &str)]) -> Result<bool> {
    let kind: Option<String> = db
        .query_row(
            "SELECT type FROM pragma_table_list WHERE schema='main' AND name=?1 COLLATE NOCASE",
            [name],
            |r| r.get(0),
        )
        .optional()?;
    let Some(kind) = kind else { return Ok(false) };
    ensure!(kind == "table", "需要普通索引表");
    let mut info =
        db.prepare("SELECT type,pk,hidden FROM pragma_table_xinfo(?1, 'main') WHERE name=?2")?;
    for (i, (column, kind)) in columns.iter().enumerate() {
        let (actual, pk, hidden) = info.query_row(params![name, column], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i32>(1)?,
                r.get::<_, i32>(2)?,
            ))
        })?;
        ensure!(
            actual.eq_ignore_ascii_case(kind) && pk == i32::from(i == 0) && hidden == 0,
            "索引字段布局不兼容"
        );
    }
    // Competing PK columns would allow multiple records with the same ID.
    let count: i64 = db.query_row(
        "SELECT count(*) FROM pragma_table_xinfo(?1,'main') WHERE pk>0",
        [name],
        |r| r.get(0),
    )?;
    ensure!(count == 1, "索引主键不兼容");
    Ok(true)
}

impl<'a> Catalog<'a> {
    pub fn open(root: &'a Root) -> Result<Self> {
        stopped(root)?;
        let manager = root
            .exists(MANAGER)?
            .then(|| root.hold(MANAGER, 64 * 1024))
            .transpose()?;
        let database = root.hold(DATABASE, 1024 * 1024 * 1024)?;
        // Includes the SQLite change counter and version-valid-for number.
        let header = database.prefix()?;
        let mut uri = Url::from_file_path(root.path.join(DATABASE))
            .map_err(|_| anyhow::anyhow!("无效状态库位置"))?;
        uri.set_query(Some("mode=ro&immutable=1"));
        let db = Connection::open_with_flags(
            uri.as_str(),
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_URI
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        database.check(root)?;
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)?;
        db.set_limit(Limit::SQLITE_LIMIT_LENGTH, 4 * 1024 * 1024);
        db.execute_batch(
            "PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY;",
        )?;
        ensure!(
            table(
                &db,
                "threads",
                &[
                    ("id", "TEXT"),
                    ("rollout_path", "TEXT"),
                    ("created_at", "INTEGER"),
                    ("updated_at", "INTEGER"),
                    ("model_provider", "TEXT"),
                    ("cwd", "TEXT"),
                    ("archived", "INTEGER"),
                    ("title", "TEXT")
                ]
            )?,
            "未找到会话索引"
        );
        let has_edges = table(
            &db,
            "thread_spawn_edges",
            &[
                ("child_thread_id", "TEXT"),
                ("parent_thread_id", "TEXT"),
                ("status", "TEXT"),
            ],
        )?;
        let result = Self {
            root,
            manager,
            database,
            header,
            db,
            has_edges,
        };
        result.check()?;
        Ok(result)
    }

    pub fn check(&self) -> Result<()> {
        stopped(self.root)?;
        if let Some(lock) = &self.manager {
            lock.check(self.root)?;
        } else {
            ensure!(!self.root.exists(MANAGER)?, "会话管理器已启动");
        }
        ensure!(
            self.database.prefix::<100>()? == self.header,
            "索引在读取时发生变化"
        );
        self.database.check(self.root)
    }

    pub fn list(&self, offset: usize, limit: usize) -> Result<Value> {
        ensure!(
            offset <= 100_000 && (1..=50).contains(&limit),
            "分页参数无效"
        );
        let mut stmt = self.db.prepare(
            "SELECT id FROM main.threads ORDER BY updated_at DESC,id LIMIT ?1 OFFSET ?2",
        )?;
        let ids = stmt
            .query_map(params![limit + 1, offset], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut items = Vec::new();
        for id in ids.iter().take(limit) {
            let t = self.thread(id, false)?;
            items.push(json!({"session_id":id,"parent_id":t.parent_id,"edge_status":t.edge_status,
                "project":t.cwd,"provider":t.model_provider,"archived":t.archived,"updated_at":t.updated_at}));
        }
        self.check()?;
        let next = offset + limit;
        Ok(json!({"items":items,"next_offset":(ids.len()>limit && next<=100_000).then_some(next)}))
    }

    pub fn select(&self, mut ids: Vec<String>, include_children: bool) -> Result<Vec<Thread>> {
        let mut selected = ids.iter().cloned().collect::<BTreeSet<_>>();
        ensure!(
            (1..=MAX_SESSIONS).contains(&ids.len())
                && selected.len() == ids.len()
                && ids.iter().all(|s| uuid(s)),
            "请选择 1 到 64 个不同的会话"
        );
        if include_children && self.has_edges {
            let mut stmt=self.db.prepare(
                "SELECT child_thread_id FROM main.thread_spawn_edges WHERE parent_thread_id=?1 COLLATE BINARY LIMIT ?2")?;
            let mut i = 0;
            while i < ids.len() {
                let children =
                    stmt.query_map(params![ids[i], MAX_SESSIONS + 1], |r| r.get::<_, String>(0))?;
                for child in children {
                    let child = child?;
                    ensure!(uuid(&child), "无效的子会话索引");
                    if selected.insert(child.clone()) {
                        ensure!(
                            selected.len() <= MAX_SESSIONS,
                            "包含子会话后超出单次迁移限制"
                        );
                        ids.push(child);
                    }
                }
                i += 1;
            }
        }
        selected
            .into_iter()
            .map(|id| self.thread(&id, true))
            .collect()
    }

    fn thread(&self, id: &str, with_title: bool) -> Result<Thread> {
        ensure!(uuid(id), "无效会话 ID");
        let sql = "SELECT id, rollout_path,created_at,updated_at,model_provider,cwd,archived,
            CASE WHEN ?2 THEN title ELSE '' END FROM main.threads WHERE id=?1 COLLATE BINARY";
        let mut t = self.db.query_row(sql, params![id, with_title], |r| {
            let archived: i64 = r.get(6)?;
            if !(0..=1).contains(&archived) {
                return Err(rusqlite::Error::InvalidQuery);
            }
            Ok(Thread {
                id: r.get(0)?,
                rollout_path: r.get(1)?,
                created_at: r.get(2)?,
                updated_at: r.get(3)?,
                model_provider: r.get(4)?,
                cwd: r.get(5)?,
                archived: archived == 1,
                title: r.get(7)?,
                index_updated_at: String::new(),
                parent_id: None,
                edge_status: None,
                bytes: 0,
                sha256: String::new(),
            })
        })?;
        t.index_updated_at = DateTime::from_timestamp(t.updated_at, 0)
            .context("无效会话时间")?
            .to_rfc3339();
        let relative = Path::new(&t.rollout_path)
            .strip_prefix(&self.root.path)?
            .to_str()
            .context("无效日志路径")?;
        ensure!(
            self.root.path.join(relative).as_os_str() == t.rollout_path.as_str(),
            "日志路径未规范化"
        );
        t.rollout_path = relative.to_owned();
        if self.has_edges &&
            let Some((parent,status))=self.db.query_row(
                "SELECT parent_thread_id,status FROM main.thread_spawn_edges WHERE child_thread_id=?1 COLLATE BINARY",
                [id],|r|Ok((r.get(0)?,r.get(1)?))).optional()? {
            t.parent_id=Some(parent);
            t.edge_status=Some(status);
        }
        t.validate()?;
        Ok(t)
    }
}
