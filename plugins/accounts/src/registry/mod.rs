mod assignment;
mod manifest;
mod migration;
mod vault;

use agentdrome_native_spec::lookup;
use agentdrome_plugin_sdk::{Call, Context, Phase, Role, serve};
use anyhow::{Context as _, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

pub fn run(reauth: bool) -> Result<()> {
    let mut manifest = manifest::manifest();
    if reauth {
        manifest.id = "accounts-reauth".into();
        manifest.name = "账号管理（重新授权）".into();
    }
    serve(manifest, handle)
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Account {
    id: String,
    name: String,
    app: String,
    kind: String,
    custody: String,
    nodes: Vec<String>,
    revision: u64,
    status: String,
    // Omit empty metadata so existing public rows keep their exact serialized
    // form for the conditional delete used by account.remove.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    group: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tags: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    expiry: BTreeMap<String, i64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    #[serde(default)]
    id: Option<String>,
    if_revision: Option<u64>,
    name: String,
    app: String,
    kind: String,
    custody: String,
    #[serde(default)]
    nodes: Option<Vec<String>>,
    group: Option<String>,
    tags: Option<Vec<String>>,
    #[serde(default)]
    api_key: Option<String>,
}

impl Account {
    fn supported(&self) -> bool {
        lookup(&self.app).is_some_and(|a| a.account(&self.kind, &self.custody))
    }

    fn delegated(&self) -> bool {
        self.custody == "hub" && self.supported()
    }

    fn matches(&self, input: &Value) -> bool {
        input["group"].as_str().is_none_or(|g| self.group == g)
            && input["tag"]
                .as_str()
                .is_none_or(|t| self.tags.iter().any(|tag| tag == t))
            && input["query"].as_str().is_none_or(|q| {
                let q = q.trim().to_lowercase();
                [&self.name, &self.group, &self.id, &self.app]
                    .into_iter()
                    .chain(self.tags.iter())
                    .any(|value| value.to_lowercase().contains(&q))
            })
    }
}

fn label(value: &str) -> Result<String> {
    let value = value.trim();
    ensure!(
        value.chars().count() <= 64 && !value.chars().any(char::is_control),
        "每个分组和标签最多 64 个字符"
    );
    Ok(value.into())
}

fn metadata(edit: &mut Edit, old: Option<&Account>) -> Result<(String, Vec<String>)> {
    let group = label(
        edit.group
            .as_deref()
            .or_else(|| old.map(|a| a.group.as_str()))
            .unwrap_or(""),
    )?;
    let mut tags = Vec::new();
    let input = edit
        .tags
        .take()
        .unwrap_or_else(|| old.map(|a| a.tags.clone()).unwrap_or_default());
    ensure!(input.len() <= 32, "每个账号最多 32 个标签");
    for tag in input {
        let tag = label(&tag)?;
        ensure!(
            !tag.is_empty() && !tag.contains([',', '，']),
            "请填写独立的标签"
        );
        if !tags.contains(&tag) {
            tags.push(tag)
        }
    }
    Ok((group, tags))
}

fn connection(dir: &Path, write: bool) -> Result<Connection> {
    let path = dir.join("accounts.sqlite3");
    let db = if !write && path.try_exists()? {
        return Ok(Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?);
    } else if !write {
        Connection::open_in_memory()?
    } else {
        Connection::open(path)?
    };
    db.execute_batch("PRAGMA secure_delete=ON;")?;
    initialize(&db)?;
    Ok(db)
}

fn initialize(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS accounts(id TEXT PRIMARY KEY,public TEXT NOT NULL,secret BLOB);
      CREATE TABLE IF NOT EXISTS retired(id TEXT PRIMARY KEY);
      CREATE TABLE IF NOT EXISTS assignments(
          id INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL,
          actor TEXT NOT NULL, account_id TEXT NOT NULL, revision INTEGER NOT NULL,
          node TEXT NOT NULL, event TEXT NOT NULL, previous_expiry INTEGER, expires_at INTEGER
      );",
    )?;
    Ok(())
}

fn get(db: &Connection, id: &str) -> Result<Account> {
    let data: String = db
        .query_row("SELECT public FROM accounts WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .optional()?
        .context("未找到该账号")?;
    Ok(serde_json::from_str(&data)?)
}

fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    #[cfg(target_os = "macos")]
    agentdrome_platform::macos::check_private_dir(ctx.data_dir())?;
    if matches!(
        call.capability.as_str(),
        "account.snapshot" | "account.restore"
    ) {
        return migration::handle(ctx.data_dir(), call);
    }
    let mut db = connection(ctx.data_dir(), call.phase == Phase::Apply)?;
    if matches!(
        call.capability.as_str(),
        "account.topology" | "account.assign" | "assignment.history"
    ) {
        return assignment::handle(ctx, &mut db, call);
    }
    if call.capability == "account.list" {
        let mut stmt = db.prepare("SELECT public FROM accounts ORDER BY rowid")?;
        let mut accounts = Vec::new();
        for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
            let a: Account = serde_json::from_str(&row?)?;
            if (call.app.is_empty() || a.app == call.app) && a.supported() && a.matches(&call.input)
            {
                accounts.push(a)
            }
        }
        let mut retired = db.prepare("SELECT id FROM retired ORDER BY id")?;
        let ids = retired
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        return Ok(json!({"accounts":accounts,"retired":ids}));
    }
    if call.capability == "account.import" {
        return import(&mut db, call);
    }
    if call.capability == "account.save" {
        return save(ctx.data_dir(), &mut db, call);
    }
    let id = call.input["id"].as_str().context("缺少账号 ID")?;
    let account = get(&db, id)?;
    ensure!(
        call.app.is_empty() || call.app == account.app,
        "账号所属应用不匹配"
    );
    match call.capability.as_str() {
        "account.get" => {
            ensure!(account.supported(), "不支持该账号类型");
            Ok(json!(account))
        }
        "account.remove" => {
            let usage = ctx.call("provider.references", json!({"account_id":id}))?;
            ensure!(usage["count"] == 0, "请先移除关联的供应商");
            if call.phase == Phase::Preview {
                return Ok(json!({"remove":account}));
            }
            check_revision(call, &account, "remove")?;
            let tx = db.transaction()?;
            let changed = tx.execute(
                "DELETE FROM accounts WHERE id=?1 AND public=?2",
                params![id, serde_json::to_string(&account)?],
            )?;
            ensure!(changed == 1, "账号已变化，请重新预览");
            assignment::record(&tx, call, Some(&account), None)?;
            tx.execute("INSERT OR IGNORE INTO retired VALUES(?1)", [id])?;
            tx.commit()?;
            Ok(json!({"removed":id}))
        }
        "account.resolve" => {
            ensure!(account.kind == "api_key", "原生账号必须在本机登录");
            ensure!(account.supported(), "不支持该账号类型");
            ensure!(account.status == "ready", "账号未就绪，请先在本机补录密钥");
            let gateway = call.input["gateway"] == true;
            if let Some(expected) = call.input.get("local_revision") {
                ensure!(
                    !gateway
                        && !call.node.is_empty()
                        && call.local_node == call.node
                        && call.input["app"] == account.app
                        && call.input["custody"] == account.custody
                        && expected.as_u64() == Some(account.revision)
                        && (account.custody == "local"
                            || (call.role == Role::Hub && account.custody == "hub")),
                    "账号绑定已改变或本机查询未获授权"
                );
            } else if gateway {
                ensure!(
                    call.role == Role::Hub
                        && account.custody == "hub"
                        && assignment::permitted(
                            &account,
                            &call.node,
                            chrono::Utc::now().timestamp()
                        ),
                    "此节点无权使用该账号"
                );
            } else {
                ensure!(account.custody == "local", "中心托管的密钥只能经网关使用")
            }
            let blob: Vec<u8> = db.query_row(
                "SELECT secret FROM accounts WHERE id=?1 AND public=?2",
                params![id, serde_json::to_string(&account)?],
                |r| r.get(0),
            )?;
            let vault = vault::Vault::load(ctx.data_dir(), false)?;
            Ok(json!({"api_key":vault.open(id,&blob)?.as_str()}))
        }
        _ => anyhow::bail!("unknown account capability"),
    }
}

fn check_revision(call: &Call, account: &Account, field: &str) -> Result<()> {
    let preview = call.preview.as_ref().context("缺少预览")?;
    ensure!(
        preview[field]["id"] == account.id && preview[field]["revision"] == account.revision,
        "账号已变化，请重新预览"
    );
    Ok(())
}

const SAVE_ACCOUNT: &str = "INSERT INTO accounts(id,public,secret) VALUES(?1,?2,?3)
        ON CONFLICT(id) DO UPDATE SET public=excluded.public,secret=COALESCE(excluded.secret,accounts.secret)";

fn save(dir: &Path, db: &mut Connection, call: &Call) -> Result<Value> {
    let mut edit: Edit =
        serde_json::from_value(call.input.clone()).context("账号参数格式不正确")?;
    ensure!(
        !edit.name.trim().is_empty()
            && edit.name.len() <= 256
            && !edit.name.chars().any(char::is_control),
        "请提供有效账号名称"
    );
    let adapter = lookup(&edit.app).context("应用标识无效")?;
    ensure!(call.app.is_empty() || call.app == edit.app, "应用标识无效");
    ensure!(
        matches!(edit.kind.as_str(), "native" | "api_key"),
        "不支持该账号类型"
    );
    ensure!(
        matches!(edit.custody.as_str(), "hub" | "local"),
        "托管位置无效"
    );
    let tx = if call.phase == Phase::Preview {
        db.transaction()?
    } else {
        db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?
    };
    let previous = edit.id.as_ref().map(|id| get(&tx, id)).transpose()?;
    // Imported placeholders may carry a longer display name. Reauthorizing
    // the existing identity should not require a rename.
    ensure!(
        edit.name.len() <= 128 || previous.as_ref().is_some_and(|a| a.name == edit.name),
        "新账号名称不得超过 128 字节"
    );
    if let Some(expected) = edit.if_revision {
        ensure!(
            previous
                .as_ref()
                .is_some_and(|record| record.revision == expected),
            "账号资料或授权已变化，请刷新后重新核对。"
        );
    }
    let (group, tags) = metadata(&mut edit, previous.as_ref())?;
    let mut nodes = edit.nodes.take().unwrap_or_else(|| {
        previous
            .as_ref()
            .map(|a| a.nodes.clone())
            .unwrap_or_default()
    });
    if edit.custody == "hub" {
        ensure!(call.role == Role::Hub, "请在中心管理托管账号");
        ensure!(
            adapter.account(&edit.kind, &edit.custody),
            "此订阅未提供可用的跨机委托，请在节点上通过官方登录授权"
        );
        ensure!(
            nodes.iter().all(|s| uuid::Uuid::parse_str(s).is_ok()),
            "节点标识无效"
        );
    } else {
        ensure!(
            adapter.account(&edit.kind, &edit.custody),
            "不支持该账号类型"
        );
        ensure!(nodes.is_empty(), "本机账号不可分配至其他节点");
    }
    nodes.sort();
    nodes.dedup();
    let mut expiry = previous
        .as_ref()
        .map(|a| a.expiry.clone())
        .unwrap_or_default();
    expiry.retain(|node, _| nodes.contains(node));
    if let Some(old) = &previous {
        ensure!(
            old.app == edit.app && old.kind == edit.kind && old.custody == edit.custody,
            "不能直接改变账号身份或托管位置，请新建账号"
        );
    }
    let new_key = edit.api_key.as_deref().filter(|v| !v.is_empty());
    if edit.kind == "native" {
        ensure!(new_key.is_none(), "原生账号由客户端完成登录");
    } else {
        ensure!(
            previous.as_ref().is_some_and(|a| a.status == "ready") || new_key.is_some(),
            "新建 API 账号需要填写 API Key"
        );
        if let Some(key) = new_key {
            ensure!(
                key.len() <= 8192 && key.bytes().all(|b| b.is_ascii_graphic()),
                "API Key 格式无效"
            )
        }
    }
    if call.phase == Phase::Preview {
        return Ok(
            json!({"previous":previous,"name":edit.name,"app":edit.app,"kind":edit.kind,
            "custody":edit.custody,"nodes":nodes,"expiry":expiry,"group":group,"tags":tags,"replace_secret":new_key.is_some()}),
        );
    }
    if let Some(old) = &previous {
        check_revision(call, old, "previous")?;
    }
    let account = Account {
        id: edit.id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
        name: edit.name,
        app: edit.app,
        status: if edit.kind == "native" {
            "login_required"
        } else {
            "ready"
        }
        .into(),
        kind: edit.kind,
        custody: edit.custody,
        nodes,
        expiry,
        group,
        tags,
        revision: previous
            .as_ref()
            .map_or(Some(1), |a| a.revision.checked_add(1))
            .context("账号修订号已达上限")?,
    };
    let blob = if let Some(value) = new_key {
        let existing: Option<(String, Vec<u8>)> = tx
            .query_row(
                "SELECT id,secret FROM accounts WHERE secret IS NOT NULL LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let vault = vault::Vault::load(dir, existing.is_none())?;
        if let Some((id, ciphertext)) = existing {
            // Never create a mixed-key database after a failed backup restore
            // or a deployment pointing at a different external key file.
            vault
                .open(&id, &ciphertext)
                .context("请先恢复此账号库原有的密钥文件")?;
        }
        Some(vault.seal(&account.id, value)?)
    } else {
        None
    };
    tx.execute(
        SAVE_ACCOUNT,
        params![&account.id, serde_json::to_string(&account)?, blob],
    )?;
    assignment::record(&tx, call, previous.as_ref(), Some(&account))?;
    tx.commit()?;
    Ok(json!(account))
}

// Import only inactive placeholders. The stable ID makes a retry safe even if
// the catalog process stopped after committing accounts but before providers.
fn import(db: &mut Connection, call: &Call) -> Result<Value> {
    ensure!(
        call.phase == Phase::Apply,
        "private import requires an approved request"
    );
    let rows = call.input["accounts"]
        .as_array()
        .context("invalid account import")?;
    let tx = db.transaction()?;
    let mut inserted = 0;
    for row in rows {
        let id = uuid::Uuid::parse_str(row["id"].as_str().context("missing ID")?)?.to_string();
        let retired: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM retired WHERE id=?1)",
            [&id],
            |r| r.get(0),
        )?;
        ensure!(!retired, "已移除的账号不可通过历史快照恢复，请手动新建");
        let name = row["name"].as_str().context("missing label")?;
        let app = row["app"].as_str().context("missing application")?;
        let kind = row["kind"]
            .as_str()
            .context("missing authentication kind")?;
        ensure!(
            lookup(app).is_some_and(|adapter| adapter.account(kind, "local"))
                && (call.app.is_empty() || call.app == app)
                && row.get("custody").is_none_or(|value| value == "local")
                && row.as_object().is_some_and(|fields| {
                    fields.keys().all(|key| {
                        matches!(key.as_str(), "id" | "name" | "app" | "kind" | "custody")
                    })
                })
                && !name.is_empty()
                && name.len() <= 256,
            "invalid account import"
        );
        let account = Account {
            id: id.clone(),
            name: name.to_owned(),
            app: app.to_owned(),
            kind: kind.to_owned(),
            custody: "local".into(),
            status: if kind == "native" {
                "login_required"
            } else {
                "unavailable"
            }
            .into(),
            nodes: Vec::new(),
            expiry: BTreeMap::new(),
            group: String::new(),
            tags: Vec::new(),
            revision: 1,
        };
        let written = tx.execute(
            "INSERT OR IGNORE INTO accounts (id,public) VALUES(?1,?2)",
            params![&id, serde_json::to_string(&account)?],
        )?;
        if written == 0 {
            let old = get(&tx, &id)?;
            ensure!(
                old.kind == kind
                    && old.app == app
                    && old.custody == "local"
                    && old.revision == 1
                    && old.status != "ready",
                "existing account conflicts with the import"
            );
        }
        inserted += written;
    }
    tx.commit()?;
    Ok(json!({"inserted":inserted}))
}
