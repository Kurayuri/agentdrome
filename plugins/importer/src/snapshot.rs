//! Read one self-contained SQLite snapshot. Never attach it to a writable DB.
use crate::mapping::{Item, map_row};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags};
use std::{fs, path::Path};
use url::Url;

pub const MAX_ROWS: usize = 1500;

pub fn file(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute() && fs::symlink_metadata(path).is_ok_and(|m| m.is_file()),
        "请提供独立快照的普通文件绝对路径"
    );
    Ok(())
}

pub fn open(path: &Path) -> Result<Connection> {
    file(path)?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut other = path.as_os_str().to_owned();
        other.push(suffix);
        ensure!(
            !Path::new(&other).try_exists()?,
            "发现活动数据库文件，请先用 SQLite backup 生成独立快照"
        );
    }
    let mut uri = Url::from_file_path(path).map_err(|_| anyhow::anyhow!("无效快照路径"))?;
    uri.set_query(Some("mode=ro&immutable=1"));
    let db = Connection::open_with_flags(
        uri.as_str(),
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .context("无法以只读方式打开快照")?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY;")?;
    Ok(db)
}

// Only ordinary tables are accepted. Selecting a view or generated column
// would allow the source to redirect a public projection to other fields.
pub fn table(db: &Connection, name: &str, columns: &[&str]) -> Result<()> {
    let table: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_list
        WHERE schema='main' AND name=?1 AND type='table')",
        [name],
        |row| row.get(0),
    )?;
    ensure!(table, "快照缺少数据表 {name}");
    let mut fields = db.prepare("SELECT name FROM pragma_table_info(?1,'main')")?;
    let actual = fields
        .query_map([name], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    ensure!(
        columns
            .iter()
            .all(|expected| actual.iter().any(|found| found == expected)),
        "快照缺少 {name} 的必要字段"
    );
    Ok(())
}

pub fn read(path: &Path, app: Option<&str>) -> Result<Vec<Item>> {
    let db = open(path)?;
    table(
        &db,
        "providers",
        &["id", "app_type", "name", "settings_config"],
    )?;
    let meta: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('providers') WHERE name='meta')",
        [],
        |row| row.get(0),
    )?;
    let metadata = if meta { "COALESCE(meta,'{}')" } else { "'{}'" };
    // Fetch only settings relevant for translation. Credential presence, never
    // credential values, is needed to distinguish native and key-based routes.
    let sql = format!(
        r#"
        SELECT app_type,id,name,
          CASE WHEN length(CAST(settings_config AS BLOB))<=1048576 AND json_valid(settings_config)
               AND json_valid({metadata}) THEN json_object(
               'config', json_extract(settings_config,'$.config'),
               'provider_type', json_extract({metadata},'$.providerType'),
               'api_format', json_extract({metadata},'$.apiFormat'),
               'auth_mode', json_extract(settings_config,'$.auth.auth_mode'),
               'tokens', json_type(settings_config,'$.auth.tokens')='object',
               'api_key', length(json_extract(settings_config,'$.auth.OPENAI_API_KEY'))>0,
               'catalog', json_type(settings_config,'$.modelCatalog')='object',
               'gemini_key', length(json_extract(settings_config,'$.env.GEMINI_API_KEY'))>0,
               'gemini_model', json_extract(settings_config,'$.env.GEMINI_MODEL'),
               'gemini_url', json_extract(settings_config,'$.env.GOOGLE_GEMINI_BASE_URL')
          ) END
        FROM main.providers WHERE (?1 IS NULL OR app_type=?1)
        ORDER BY app_type,id,name LIMIT ?2"#
    );
    let mut query = db.prepare(&sql).context("快照缺少 providers 的必要字段")?;
    let mut rows = query.query(rusqlite::params![app, MAX_ROWS + 1])?;
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        ensure!(items.len() < MAX_ROWS, "快照过大，请按应用分别导入");
        let app: String = row.get(0)?;
        let id: String = row.get(1)?;
        let name: String = row.get(2)?;
        let selected: Option<String> = row.get(3)?;
        items.push(map_row(&app, &id, &name, selected.as_deref()));
    }
    Ok(items)
}
