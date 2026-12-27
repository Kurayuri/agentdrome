use agentdrome_native_spec::{Route, lookup};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use url::Url;

/// Opt in per provider. An unconfigured or legacy endpoint must never receive
/// a balance request, even if its inference protocol looks compatible.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum BalanceMethod {
    #[default]
    None,
    CreditGrants,
    Deepseek,
}

impl BalanceMethod {
    pub fn disabled(&self) -> bool {
        *self == Self::None
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub app: String,
    pub account_id: String,
    pub custody: String,
    pub protocol: String,
    pub model: String,
    pub base_url: String,
    #[serde(default, skip_serializing_if = "BalanceMethod::disabled")]
    pub balance_method: BalanceMethod,
    pub revision: u64,
    #[serde(default)]
    pub assigned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assigned_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_revision: Option<u64>,
}

/// Revalidate persisted or received rows against this build's adapter set.
/// An assigned row always represents a hub route, never a local credential.
impl Provider {
    pub fn route(&self) -> Option<Route> {
        lookup(&self.app)?.route(&self.protocol).filter(|route| {
            route.accepts(&self.custody) && (!self.assigned || self.custody == "hub")
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    pub id: Option<String>,
    pub name: String,
    pub app: String,
    pub account_id: String,
    pub protocol: String,
    pub model: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub balance_method: BalanceMethod,
}
pub fn open(root: &Path, write: bool) -> Result<Connection> {
    let path = root.join("providers.sqlite3");
    if !write && path.try_exists()? {
        let source =
            Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        // File creation precedes the first schema commit. A concurrent
        // reader sees the previous (empty) catalog until that commit.
        // Never modify a live file from a query, or mask a broken schema.
        let pages: u64 = source.query_row("PRAGMA page_count", [], |row| row.get(0))?;
        if pages != 0 {
            return Ok(source);
        }
    }
    let mut db = if write {
        Connection::open(path)?
    } else {
        Connection::open_in_memory()?
    };
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    init(&tx)?;
    tx.commit()?;
    Ok(db)
}

fn init(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS providers(id TEXT PRIMARY KEY,data TEXT NOT NULL,assigned INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS retired(id TEXT PRIMARY KEY);
        CREATE TABLE IF NOT EXISTS history(
          id TEXT NOT NULL, revision INTEGER NOT NULL, saved_at INTEGER NOT NULL,
          reason TEXT NOT NULL, data TEXT NOT NULL, PRIMARY KEY(id,revision)
        );")?;
    Ok(())
}
pub fn retired(db: &Connection) -> Result<Vec<String>> {
    let mut stmt = db.prepare("SELECT id FROM retired ORDER BY id")?;
    Ok(stmt
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn remove(db: &mut Connection, before: &Provider) -> Result<()> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let id = &before.id;
    backup(&tx, before, "remove")?;
    ensure!(
        tx.execute("DELETE FROM providers WHERE id=?1 AND assigned=0", [id])? == 1,
        "供应商已改变"
    );
    // Import IDs are deterministic. Never resurrect a previously authorized
    // provider revision by importing a different endpoint with the same ID.
    tx.execute("INSERT OR IGNORE INTO retired VALUES (?1)", [id])?;
    ensure!(!exists(&tx, id)?, "供应商删除回读失败");
    tx.commit()?;
    Ok(())
}

fn exists(db: &Connection, id: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM providers WHERE id=?1)",
        [id],
        |r| r.get(0),
    )?)
}

fn backup(db: &Connection, before: &Provider, reason: &str) -> Result<()> {
    ensure!(
        !before.assigned && &get(db, &before.id)? == before,
        "供应商已改变，请重新预览"
    );
    db.execute(
        "INSERT INTO history(id,revision,saved_at,reason,data) VALUES(?1,?2,unixepoch(),?3,?4)",
        params![
            before.id,
            before.revision,
            reason,
            serde_json::to_string(before)?
        ],
    )?;
    Ok(())
}

/// Capture and verify one version in the same transaction. Never restore an
/// older revision number: existing CLI credential helpers pin that revision.
pub fn commit(
    db: &mut Connection,
    before: Option<&Provider>,
    next: &Provider,
    reason: &str,
) -> Result<()> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if let Some(previous) = before {
        ensure!(
            next.id == previous.id && next.revision == previous.revision + 1,
            "供应商版本无效"
        );
        backup(&tx, previous, reason)?;
    } else {
        ensure!(!exists(&tx, &next.id)?, "供应商已存在");
        if reason == "revert" {
            let newest: u64 = tx.query_row(
                "SELECT max(revision) FROM history WHERE id=?1",
                [&next.id],
                |row| row.get(0),
            )?;
            ensure!(
                next.revision == newest + 1
                    && tx.execute("DELETE FROM retired WHERE id=?1", [&next.id])? == 1,
                "供应商已改变，请重新预览"
            );
        } else {
            ensure!(!retired(&tx)?.contains(&next.id), "供应商已移除");
        }
    }
    write(&tx, next)?;
    ensure!(&get(&tx, &next.id)? == next, "供应商回读失败");
    tx.commit()?;
    Ok(())
}
pub fn get(db: &Connection, id: &str) -> Result<Provider> {
    let data: String = db
        .query_row("SELECT data FROM providers WHERE id=?1", [id], |r| r.get(0))
        .optional()?
        .context("找不到供应商或节点授权已取消")?;
    Ok(serde_json::from_str(&data)?)
}
pub fn list(db: &Connection, app: &str) -> Result<Vec<Provider>> {
    let mut stmt = db.prepare("SELECT data FROM providers ORDER BY rowid")?;
    let mut out = Vec::new();
    for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
        let p: Provider = serde_json::from_str(&row?)?;
        if app.is_empty() || p.app == app {
            out.push(p)
        }
    }
    Ok(out)
}
pub fn write(db: &Connection, p: &Provider) -> Result<()> {
    ensure!(db.execute("INSERT INTO providers VALUES(?1,?2,?3) ON CONFLICT(id) DO UPDATE SET data=excluded.data
        WHERE assigned=excluded.assigned",params![p.id,serde_json::to_string(p)?,p.assigned])?==1,"供应商标识冲突");
    Ok(())
}

fn text(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 256 && !s.chars().any(char::is_control)
}
pub fn endpoint(protocol: &str, base: &str) -> Result<String> {
    if protocol == "native" {
        ensure!(base.is_empty(), "原生账号不应覆盖官方地址");
        return Ok(String::new());
    }
    let base = match (protocol, base.trim()) {
        ("responses" | "chat", "") => "https://api.openai.com/v1",
        ("anthropic", "") => "https://api.anthropic.com/v1",
        ("gemini", "") => "https://generativelanguage.googleapis.com",
        (_, s) => s,
    };
    let parsed = Url::parse(base).context("无效的供应商地址")?;
    let local = matches!(parsed.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
    ensure!(
        parsed.has_host()
            && (parsed.scheme() == "https" || (local && parsed.scheme() == "http"))
            && parsed.username().is_empty()
            && parsed.password().is_none()
            && parsed.query().is_none()
            && parsed.fragment().is_none()
            && base.len() <= 2048
            && !base.chars().any(char::is_control),
        "供应商地址须使用 HTTPS 或本机 HTTP，禁止携带凭据、查询或片段"
    );
    Ok(parsed.as_str().trim_end_matches('/').to_owned())
}

impl Edit {
    pub fn route(&self) -> Result<Route> {
        lookup(&self.app)
            .and_then(|app| app.route(&self.protocol))
            .context("应用与协议不匹配")
    }

    pub fn prepare(&self, account: &Value, old: Option<&Provider>) -> Result<Provider> {
        ensure!(
            text(&self.name) && text(&self.model),
            "请提供有效名称和模型"
        );
        ensure!(
            account["id"] == self.account_id && account["app"] == self.app,
            "供应商与账号不匹配"
        );
        let route = self.route()?;
        let kind = route.kind();
        ensure!(account["kind"] == kind, "账号认证与供应商协议不匹配");
        ensure!(
            self.balance_method.disabled()
                || (kind == "api_key" && !self.base_url.trim().is_empty()),
            "余额查询必须明确选择 API 账号和供应商地址"
        );
        let custody = account["custody"].as_str().context("缺少托管位置")?;
        ensure!(matches!(custody, "local" | "hub"), "托管位置无效");
        if route == Route::ProxyOnly {
            ensure!(route.accepts(custody), "Chat 和 Anthropic 只支持本机代理");
        } else {
            ensure!(route.accepts(custody), "原生账号必须在本机登录");
        }
        if let Some(old) = old {
            ensure!(
                !old.assigned && old.app == self.app && old.custody == custody,
                "请在来源端管理供应商，不能改变所属应用或托管位置"
            );
        }
        Ok(Provider {
            id: self.id.clone().unwrap_or_default(),
            name: self.name.clone(),
            model: self.model.clone(),
            protocol: self.protocol.clone(),
            account_id: self.account_id.clone(),
            app: self.app.clone(),
            custody: custody.into(),
            base_url: endpoint(&self.protocol, &self.base_url)?,
            balance_method: self.balance_method,
            revision: old.map_or(1, |p| p.revision + 1),
            assigned: false,
            assigned_by: None,
            upstream_revision: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn concurrent_first_reader_only_sees_committed_catalogs() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let path = dir.join("providers.sqlite3");
        let fresh = open(dir, false).unwrap();
        assert!(list(&fresh, "").unwrap().is_empty());
        assert!(!path.exists());

        let mut writer = Connection::open(&path).unwrap();
        let tx = writer
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        init(&tx).unwrap();
        tx.execute("INSERT INTO retired VALUES('first')", [])
            .unwrap();
        let reader = open(dir, false).unwrap();
        assert!(list(&reader, "").unwrap().is_empty());
        assert!(retired(&reader).unwrap().is_empty());
        tx.commit().unwrap();
        let committed = open(dir, false).unwrap();
        assert_eq!(retired(&committed).unwrap(), ["first"]);
        assert!(committed.execute("DELETE FROM retired", []).is_err());
        assert_eq!(retired(&writer).unwrap(), ["first"]);
    }

    #[test]
    fn an_existing_unrecognized_catalog_does_not_look_empty() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let db = Connection::open(dir.join("providers.sqlite3")).unwrap();
        db.execute("CREATE TABLE unrelated(data TEXT)", []).unwrap();
        let reader = open(dir, false).unwrap();
        assert!(list(&reader, "").is_err());
        assert!(db.prepare("SELECT id FROM providers").is_err());
    }

    #[test]
    fn native_never_points_to_a_custom_endpoint() {
        assert!(endpoint("native", "https://example.org").is_err());
        for url in [
            "http://example.com",
            "https://a:b@example.com/",
            "https://example.com/?key=q",
            "https://example.com/#key",
        ] {
            assert!(endpoint("responses", url).is_err());
        }
        assert_eq!(
            endpoint("responses", "http://127.0.0.1:1000/v1/").unwrap(),
            "http://127.0.0.1:1000/v1"
        );
    }
}
