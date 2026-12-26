use super::{super::vault::Vault, Account, Assignment, Row, SCHEMA, Summary, validate};
use agentdrome_plugin_sdk::{Role, migration};
use anyhow::{Context, Result, anyhow, ensure};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs, io::ErrorKind, path::Path};
use uuid::Uuid;

fn info(path: &Path) -> Result<Option<fs::Metadata>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        // Also reject reparse points on the registry and staging directories
        // before considering files inside them.
        ensure!(
            metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "账号交接不支持重解析点"
        );
    }
    Ok(Some(metadata))
}

#[cfg(windows)]
fn check_unshared(file: &Path) -> Result<()> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_TYPE_DISK,
        GetFileInformationByHandle, GetFileType,
    };
    // Check the type and link count on the same handle without following a
    // new link. This is a preflight check. SQLite and the SDK reopen paths.
    let handle = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(file)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: handle remains open for both queries and info is writable.
    let valid = unsafe {
        GetFileType(handle.as_raw_handle()) == FILE_TYPE_DISK
            && GetFileInformationByHandle(handle.as_raw_handle(), &mut info) != 0
    };
    ensure!(
        valid
            && info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
                == 0,
        "账号库或文件无效"
    );
    ensure!(info.nNumberOfLinks == 1, "账号交接不支持共享文件");
    Ok(())
}

fn present(file: &Path, allow_empty: bool) -> Result<bool> {
    let Some(metadata) = info(file)? else {
        return Ok(false);
    };
    ensure!(
        metadata.is_file() && (allow_empty || metadata.len() != 0),
        "账号库或文件无效"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(metadata.nlink() == 1, "账号交接不支持共享文件");
    }
    #[cfg(windows)]
    check_unshared(file)?;
    Ok(true)
}

pub(super) fn check_files(dir: &Path) -> Result<bool> {
    ensure!(info(dir)?.is_none_or(|m| m.is_dir()), "账号目录无效");
    let exists = present(&dir.join("accounts.sqlite3"), false)?;
    ensure!(
        exists || !present(&dir.join("vault.key"), false)?,
        "账号数据库缺失"
    );
    for suffix in ["-journal", "-wal", "-shm"] {
        let sidecar = dir.join(format!("accounts.sqlite3{suffix}"));
        ensure!(!present(&sidecar, true)? || exists, "账号数据库缺失");
    }
    Ok(exists)
}

pub(super) fn check_staging(dir: &Path) -> Result<()> {
    if let Some(metadata) = info(dir)? {
        ensure!(metadata.is_dir(), "账号暂存目录无效");
        for name in ["head.json", "pages.jsonl"] {
            present(&dir.join(name), true)?;
        }
    }
    Ok(())
}

fn check_schema(db: &Connection) -> Result<bool> {
    for (table, expected) in [
        ("accounts", "id:TEXT:1:0,public:TEXT:0:1,secret:BLOB:0:0"),
        ("retired", "id:TEXT:1:0"),
        (
            "assignments",
            "id:INTEGER:1:0,at:INTEGER:0:1,actor:TEXT:0:1,account_id:TEXT:0:1,revision:INTEGER:0:1,node:TEXT:0:1,event:TEXT:0:1,previous_expiry:INTEGER:0:0,expires_at:INTEGER:0:0",
        ),
    ] {
        let columns: Option<String> = db.query_row(
            "SELECT group_concat(col,',') FROM (
                SELECT name || ':' || upper(type) || ':' || pk || ':' || [notnull] AS col FROM pragma_table_xinfo(?1) ORDER BY cid
            )",
            [table],
            |row| row.get(0),
        )?;
        if table == "assignments" && columns.is_none() {
            return Ok(false); // Pre-audit registries have no assignments table.
        }
        ensure!(
            columns.as_deref() == Some(expected)
                && db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name=?1 AND type='table')
                     AND NOT EXISTS(SELECT 1 FROM pragma_table_xinfo(?1) WHERE hidden <> 0)",
                    [table],
                    |row| row.get::<_, bool>(0)
                )?,
            "账号数据库结构不兼容"
        );
        if table == "accounts" {
            // Transfer inserts are not upserts. A malformed destination
            // must also support the ordinary post-cutover save path.
            db.prepare(super::super::SAVE_ACCOUNT)
                .context("账号库不支持重新授权")?;
        }
    }
    Ok(true)
}

pub(super) struct State {
    pub rows: Vec<Value>,
    pub summary: Summary,
    ready_ids: Vec<String>,
}

impl State {
    pub fn read(db: &Connection, dir: &Path, role: Role) -> Result<Self> {
        let audit = check_schema(db)?;
        let vault = present(&dir.join("vault.key"), false)?
            .then(|| Vault::load(dir, false))
            .transpose()?;
        let mut records = Vec::new();
        let mut ready_ids = Vec::new();
        let mut query =
            db.prepare("SELECT id,public,secret IS NOT NULL FROM accounts ORDER BY rowid")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let public: String = row.get(1)?;
            let mut account: Account =
                serde_json::from_str(&public).map_err(|_| anyhow!("账号公开字段无法识别"))?;
            ensure!(
                row.get::<_, String>(0)? == account.id
                    && serde_json::to_string(&account)? == public
                    && row.get::<_, bool>(2)? == (account.status == "ready"),
                "账号状态与本机存储不一致"
            );
            if account.status == "ready" {
                ready_ids.push(account.id.clone());
                account.status = "unavailable".into();
            }
            records.push(Row::Current { account });
        }
        if !ready_ids.is_empty() {
            check_keys(
                db,
                vault.context("账号密钥文件缺失，请先恢复原有密钥")?,
                &records,
            )?;
        }
        let mut retired = db.prepare("SELECT id FROM retired ORDER BY id")?;
        for id in retired.query_map([], |r| r.get(0))? {
            records.push(Row::Retired { id: id? });
        }
        if audit {
            let mut audit = db.prepare(
                "SELECT id,at,actor,account_id,revision,node,event,previous_expiry,expires_at
                FROM assignments ORDER BY id",
            )?;
            let mut entries = audit.query([])?;
            while let Some(row) = entries.next()? {
                records.push(Row::Assignment {
                    entry: Assignment {
                        id: row.get(0)?,
                        at: row.get(1)?,
                        actor: row.get(2)?,
                        account_id: row.get(3)?,
                        revision: row.get(4)?,
                        node: row.get(5)?,
                        event: row.get(6)?,
                        previous_expiry: row.get(7)?,
                        expires_at: row.get(8)?,
                    },
                });
            }
        }
        for row in &records {
            validate::check(row, role)?;
        }
        let mut summary = validate::records(&records)?;
        summary.ready = ready_ids.len();
        let rows = records
            .into_iter()
            .map(serde_json::to_value)
            .collect::<Result<_, _>>()?;
        Ok(Self {
            rows,
            summary,
            ready_ids,
        })
    }

    pub fn destination_stamp(&self) -> Result<String> {
        let public = migration::snapshot(SCHEMA, &self.rows)?;
        if self.ready_ids.is_empty() {
            return Ok(public);
        }
        // The SDK skips matching snapshots. Include local authorization in
        // this private stamp, so equal public data cannot preserve old keys.
        migration::snapshot(
            SCHEMA,
            &[json!({"public":public,"local_ready":self.ready_ids})],
        )
    }
}

fn check_keys(db: &Connection, vault: Vault, records: &[Row]) -> Result<()> {
    let labels: BTreeSet<_> = records
        .iter()
        .filter_map(|row| match row {
            Row::Current { account } => Some(account),
            _ => None,
        })
        .flat_map(validate::labels)
        .collect();
    let mut query = db.prepare("SELECT id,secret FROM accounts WHERE secret IS NOT NULL")?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let key = vault.open(&row.get::<_, String>(0)?, &row.get::<_, Vec<u8>>(1)?)?;
        ensure!(
            !key.is_empty() && key.len() <= 8192 && key.bytes().all(|b| b.is_ascii_graphic()),
            "账号凭据无效"
        );
        ensure!(
            !labels.contains(key.as_str())
                && !(key.len() >= 8 && labels.iter().any(|s| s.contains(key.as_str()))),
            "账号公开字段含有凭据，请先更正"
        );
    }
    Ok(())
}

pub(super) fn probe_vault(dir: &Path) -> Result<()> {
    let id = Uuid::new_v4().to_string();
    let probe = Uuid::new_v4().to_string();
    let sealed = Vault::load(dir, true)?.seal(&id, &probe)?;
    ensure!(
        *Vault::load(dir, false)?.open(&id, &sealed)? == probe,
        "账号密钥库无法回读"
    );
    Ok(())
}

pub(super) fn verify_inactive(db: &Connection) -> Result<()> {
    let invalid: bool = db.query_row(
        "SELECT EXISTS(
        SELECT 1 FROM accounts WHERE secret IS NOT NULL OR
        json_extract(public,'$.status') IS NOT CASE json_extract(public,'$.kind')
            WHEN 'api_key' THEN 'unavailable' WHEN 'native' THEN 'login_required' END
    )",
        [],
        |row| row.get(0),
    )?;
    ensure!(!invalid, "迁入账号仍有旧凭据或已授权");
    Ok(())
}

pub(super) fn write(db: &Connection, records: &[Row]) -> Result<()> {
    super::super::initialize(db)?;
    db.execute_batch(
        "DELETE FROM accounts; DELETE FROM retired; DELETE FROM assignments;
        DELETE FROM sqlite_sequence WHERE name='assignments';",
    )?;
    for row in records {
        match row {
            Row::Current { account } => {
                db.execute(
                    "INSERT INTO accounts(id,public,secret) VALUES(?1,?2,NULL)",
                    params![account.id, serde_json::to_string(account)?],
                )?;
            }
            Row::Retired { id } => {
                db.execute("INSERT INTO retired(id) VALUES(?1)", [id])?;
            }
            Row::Assignment { entry: e } => {
                db.execute("INSERT INTO assignments(id,at,actor,account_id,revision,node,event,previous_expiry,expires_at)
                    VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                    params![e.id,e.at,e.actor,e.account_id,e.revision,e.node,e.event,e.previous_expiry,e.expires_at])?;
            }
        }
    }
    Ok(())
}
