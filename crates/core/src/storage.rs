//! The host owns only identity, registry and audit metadata.
mod recovery;
use agentdrome_contracts::{Audit, Node, Role, now};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::NamedTempFile;
use uuid::Uuid;

pub fn private_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)?;
        let md = fs::symlink_metadata(path)?;
        ensure!(
            md.is_dir() && md.uid() == unsafe { libc::geteuid() },
            "expected a directory owned by this user"
        );
        ensure!(
            md.permissions().mode() & 0o077 == 0,
            "Agentdrome data directory must be private (mode 0700): {}",
            path.display()
        );
    }
    #[cfg(not(unix))]
    fs::create_dir_all(path)?;
    Ok(())
}

pub fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("missing parent directory"))?;
    let mut tmp = NamedTempFile::new_in(parent)?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}

pub struct Store {
    base: PathBuf,
    owner: File,
}
#[derive(Debug, thiserror::Error)]
#[error("an Agentdrome host already owns this directory")]
pub struct HostBusy;

impl Drop for Store {
    fn drop(&mut self) {
        // On Linux a brief fork/exec window can leave another descriptor
        // referencing the same open file description. Release our advisory
        // ownership now, independently of when that descriptor closes.
        let _ = self.owner.unlock();
    }
}

impl Store {
    pub fn open(home: &Path) -> Result<Self> {
        private_dir(home)?;
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(home.join("host.lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => return Err(HostBusy.into()),
            Err(fs::TryLockError::Error(error)) => return Err(error.into()),
        }
        let s = Self {
            base: home.canonicalize()?,
            owner: lock,
        };
        let db = s.db()?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
          CREATE TABLE IF NOT EXISTS kv(k TEXT PRIMARY KEY,v TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS audit(seq INTEGER PRIMARY KEY,entry TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS running(operation TEXT PRIMARY KEY,entry TEXT NOT NULL);
",
        )?;
        // The exclusive home lock excludes all live owners. An interrupted
        // side effect cannot be inferred or retried from the intent alone.
        let mut stmt = db.prepare("SELECT entry FROM running")?;
        for row in stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
        {
            let mut event: Audit = serde_json::from_str(&row)?;
            event.id = Uuid::new_v4().to_string();
            event.at = now();
            event.status = "unknown".into();
            event.message = "host_interrupted".into();
            s.append(&event)?;
        }
        Ok(s)
    }
    fn db(&self) -> Result<Connection> {
        let db = Connection::open(self.base.join("host.sqlite3"))?;
        db.busy_timeout(Duration::from_secs(5))?;
        Ok(db)
    }
    pub fn home(&self) -> &Path {
        &self.base
    }
    /// Stage changes in memory until the caller has checked peer compatibility.
    pub fn identity(&self, role: Option<Role>, name: Option<&str>) -> Result<Node> {
        let mut node: Node = self.get("identity")?.unwrap_or_else(|| {
            let id = Uuid::new_v4().to_string();
            Node {
                name: format!("node-{}", &id[..8]),
                id,
                role: role.unwrap_or_default(),
                online: true,
                last_seen: now(),
            }
        });
        if let Some(v) = name {
            ensure!(
                !v.trim().is_empty() && v.len() <= 96 && !v.chars().any(char::is_control),
                "invalid node name"
            );
            node.name = v.to_owned();
        }
        node.role = role.unwrap_or(node.role);
        node.last_seen = now();
        Ok(node)
    }
    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let row: Option<String> = self
            .db()?
            .query_row("SELECT v FROM kv WHERE k=?1", [key], |r| r.get(0))
            .optional()?;
        Ok(row.map(|s| serde_json::from_str(&s)).transpose()?)
    }
    pub fn set<T: Serialize>(&self, key: &str, value: &T) -> Result<()> {
        self.db()?.execute(
            "INSERT OR REPLACE INTO kv VALUES(?1,?2)",
            params![key, serde_json::to_string(value)?],
        )?;
        Ok(())
    }
    pub fn append(&self, value: &Audit) -> Result<()> {
        self.record(&[], Some(value))
    }
    /// Persist a local setting and its audit event in the same transaction.
    /// Callers must serialize changes to each key.
    pub fn set_with_audit<T: Serialize>(&self, key: &str, state: &T, event: &Audit) -> Result<()> {
        self.record(&[(key, serde_json::to_string(state)?)], Some(event))
    }
    /// Atomically publish a set of related local settings with one audit row.
    pub fn set_many_with_audit(
        &self,
        updates: &[(&str, serde_json::Value)],
        event: &Audit,
    ) -> Result<()> {
        let entries = updates
            .iter()
            .map(|(key, data)| (*key, data.to_string()))
            .collect::<Vec<_>>();
        self.record(&entries, Some(event))
    }
    /// Publish related settings atomically when a caller owns a separate
    /// durable operation journal and its own audit lifecycle.
    pub fn set_many(&self, updates: &[(&str, serde_json::Value)]) -> Result<()> {
        let entries = updates
            .iter()
            .map(|(key, data)| (*key, data.to_string()))
            .collect::<Vec<_>>();
        self.record(&entries, None)
    }
    fn record(&self, updates: &[(&str, String)], value: Option<&Audit>) -> Result<()> {
        let mut db = self.db()?;
        let tx = db.transaction()?;
        for (key, payload) in updates {
            tx.execute(
                "INSERT OR REPLACE INTO kv VALUES(?1,?2)",
                params![key, payload],
            )?;
        }
        let Some(value) = value else {
            tx.commit()?;
            return Ok(());
        };
        let entry = serde_json::to_string(value)?;
        if let Some(operation) = value.operation.as_deref() {
            if value.status == "started" {
                tx.execute(
                    "INSERT INTO running VALUES(?1,?2)",
                    params![operation, &entry],
                )?;
            } else if value.status != "preview" {
                tx.execute("DELETE FROM running WHERE operation=?1", [operation])?;
            }
        }
        tx.execute("INSERT INTO audit(entry) VALUES(?1)", [&entry])?;
        tx.execute(
            "DELETE FROM audit WHERE seq <= ?1",
            [tx.last_insert_rowid() - 10_000],
        )?;
        tx.commit()?;
        Ok(())
    }
    pub fn audit(&self) -> Result<Vec<Audit>> {
        self.recent_audit(None)
    }
    pub(crate) fn recent_audit(&self, exclude_status: Option<&str>) -> Result<Vec<Audit>> {
        let db = self.db()?;
        // Apply visibility before the window so a burst of private traces
        // cannot displace every public row from the management UI.
        let mut stmt = db.prepare(
            "SELECT entry FROM audit
             WHERE ?1 IS NULL OR json_extract(entry, '$.status') IS NOT ?1
             ORDER BY seq DESC LIMIT 150",
        )?;
        let mut out = Vec::new();
        for row in stmt.query_map([exclude_status], |r| r.get::<_, String>(0))? {
            out.push(serde_json::from_str(&row?)?)
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hidden_events_do_not_consume_the_visible_audit_window() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = Store::open(&tmp.path().join("owner"))?;
        let mut entry = Audit {
            id: "first".into(),
            operation: None,
            at: now(),
            capability: "sample.write".into(),
            app: "sample".into(),
            instance: "default".into(),
            plugin: "p".into(),
            status: "ok".into(),
            message: String::new(),
        };
        store.append(&entry)?;
        entry.status = "private".into();
        for n in 0..151 {
            entry.id = n.to_string();
            store.append(&entry)?;
        }
        let private = store.audit()?;
        assert_eq!(private.len(), 150);
        assert_eq!(private.first().unwrap().id, "150");
        let public = store.recent_audit(Some("private"))?;
        assert_eq!(public.len(), 1);
        assert_eq!(public[0].id, "first");
        Ok(())
    }

    #[test]
    fn interrupted_action_is_recorded_once_without_replay() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("owner");
        let store = Store::open(&root)?;
        store.append(&Audit {
            id: "a".into(),
            operation: Some("trace".into()),
            at: now(),
            capability: "sample.write".into(),
            app: "sample".into(),
            instance: "default".into(),
            plugin: "p".into(),
            status: "started".into(),
            message: String::new(),
        })?;
        drop(store);
        let audit = Store::open(&root)?.audit()?;
        assert_eq!(audit.len(), 2);
        assert_eq!(audit[0].status, "unknown");
        assert_eq!(audit[0].operation, audit[1].operation);
        assert_eq!(Store::open(&root)?.audit()?.len(), 2);
        Ok(())
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn a_transient_duplicate_does_not_extend_a_closed_hosts_lock() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("duplicate");
        let first = Store::open(&root)?;
        // fork duplicates the open file description before CLOEXEC can close
        // it. Reproduce that exact lifetime without spawning a real child.
        let transient = first.owner.try_clone()?;
        assert!(Store::open(&root).is_err());
        drop(first);
        let second = Store::open(&root)?;
        drop(transient);
        assert!(Store::open(&root).is_err());
        drop(second);
        Store::open(&root)?;
        Ok(())
    }

    #[test]
    fn one_authority_per_home() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("host");
        let first = Store::open(&root)?;
        let node = first.identity(Some(Role::Standalone), Some("alpha"))?;
        first.set("identity", &node)?;
        assert!(Store::open(&root).is_err());
        drop(first);
        let second = Store::open(&root)?;
        let reloaded = second.identity(Some(Role::Hub), None)?;
        assert_eq!(node.id, reloaded.id);
        assert_eq!(reloaded.name, "alpha");
        Ok(())
    }
}
