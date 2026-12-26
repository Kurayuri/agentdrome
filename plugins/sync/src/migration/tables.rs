//! A fixed, typed list of columns is the portable format. SQL, SQLite file
//! pages, indexes, triggers and process paths never come from the peer.
use super::*;
use rusqlite::{
    params_from_iter,
    types::{Value as SqlValue, ValueRef},
};

struct Table {
    name: &'static str,
    columns: &'static str,
    order: &'static str,
    gateway: bool,
    sequence: bool,
}
impl Table {
    const fn new(name: &'static str, columns: &'static str, order: &'static str) -> Self {
        Self {
            name,
            columns,
            order,
            gateway: false,
            sequence: false,
        }
    }
    const fn gateway(mut self) -> Self {
        self.gateway = true;
        self
    }
    const fn sequence(mut self) -> Self {
        self.sequence = true;
        self
    }
    fn schema(&self) -> &'static str {
        if self.gateway { "observed" } else { "main" }
    }
    fn check(&self, values: &[Value], node: &str) -> Result<()> {
        ensure!(
            values.len() == self.columns.split(',').count(),
            "invalid queue row length"
        );
        for (name, value) in self.columns.split(',').zip(values) {
            if name == "node" && !self.gateway {
                ensure!(
                    value.as_str() == Some(node),
                    "queue belongs to another node"
                );
            }
            if name == "app" {
                ensure!(
                    value.as_str().is_some_and(|s| !s.is_empty()),
                    "missing queue application"
                );
            }
            if matches!(name, "id" | "seq") {
                ensure!(
                    if self.gateway && name == "id" {
                        value.is_string()
                    } else {
                        value.as_i64().is_some_and(|v| v > 0)
                    },
                    "invalid delivery ID"
                );
            }
            if matches!(name, "staged" | "body" | "measurement" | "quoted") && !value.is_null() {
                let text = value.as_str().context("invalid queue payload")?;
                ensure!(
                    serde_json::from_str::<Value>(text)?.is_object(),
                    "invalid queue object"
                );
            }
        }
        Ok(())
    }
}
const TABLES: &[Table] = &[
    Table::new(
        "lanes",
        "node,app,lane,cursor,staged,last_success,last_error,checked",
        "node,app,lane",
    ),
    Table::new(
        "usage_progress",
        "node,app,cursor,has_more,remaining,deferred",
        "node,app",
    ),
    Table::new("checkpoints", "node,app,cursor,body", "node,app"),
    Table::new(
        "scan_progress",
        "node,app,started,coverage,profiles",
        "node,app",
    ),
    Table::new(
        "delivery_issues",
        "node,app,lane,id,code,checked",
        "node,app,lane",
    ),
    Table::new(
        "quota_backoff",
        "node,app,lane,failures,retry_at",
        "node,app,lane",
    ),
    Table::new("outbox", "id,node,app,lane,body,hub_id", "id").sequence(),
    Table::new(
        "quarantine",
        "id,node,app,lane,created,before_cursor,after_cursor,position,source,hub_id,body,digest",
        "id",
    )
    .sequence(),
    Table::new(
        "inbox",
        "seq,node,app,id,measurement,quoted,conflicts",
        "seq",
    )
    .gateway()
    .sequence(),
    Table::new("blocked_v2", "seq", "seq").gateway(),
];

fn from_sql(value: ValueRef<'_>) -> Result<Value> {
    match value {
        ValueRef::Null => Ok(Value::Null),
        ValueRef::Integer(n) => Ok(json!(n)),
        ValueRef::Text(text) => Ok(json!(std::str::from_utf8(text)?)),
        _ => anyhow::bail!("unsupported queue field type"),
    }
}
fn to_sql(value: &Value) -> Result<SqlValue> {
    match value {
        Value::Null => Ok(SqlValue::Null),
        Value::String(s) => Ok(SqlValue::Text(s.clone())),
        Value::Number(n) => Ok(SqlValue::Integer(
            n.as_i64().context("invalid queue integer")?,
        )),
        _ => anyhow::bail!("unsupported queue field type"),
    }
}

pub(super) fn collect(
    db: &Connection,
    schema: &str,
    gateway: bool,
    node: &str,
) -> Result<Vec<Value>> {
    let mut rows = vec![];
    let catalog = format!(
        "SELECT name FROM {schema}.sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'"
    );
    let names = db
        .prepare(&catalog)?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let has_sequences: bool = db.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM {schema}.sqlite_schema WHERE name='sqlite_sequence')"
        ),
        [],
        |r| r.get(0),
    )?;
    ensure!(
        names
            .iter()
            .all(|n| TABLES.iter().any(|t| t.gateway == gateway && t.name == n)),
        "queue contains unknown data tables"
    );
    for t in TABLES
        .iter()
        .filter(|t| t.gateway == gateway && names.iter().any(|n| n == t.name))
    {
        let name = t.name;
        let fields = db
            .prepare(&format!("PRAGMA {schema}.table_info({name})"))?
            .query_map([], |r| r.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let columns = t.columns.split(',').collect::<Vec<_>>();
        let legacy = name == "outbox" && !fields.iter().any(|f| f == "hub_id");
        ensure!(
            fields.len() + usize::from(legacy) == columns.len()
                && fields.iter().all(|f| columns.contains(&f.as_str())),
            "unsupported queue schema"
        );
        let list = if legacy {
            t.columns.replace(",hub_id", ",NULL")
        } else {
            t.columns.to_owned()
        };
        let mut stmt = db.prepare(&format!(
            "SELECT {list} FROM {schema}.{name} ORDER BY {}",
            t.order
        ))?;
        let mut cursor = stmt.query([])?;
        let mut last = None;
        while let Some(row) = cursor.next()? {
            let data = (0..columns.len())
                .map(|i| from_sql(row.get_ref(i)?))
                .collect::<Result<Vec<_>>>()?;
            t.check(&data, node)?;
            if t.sequence {
                last = data[0].as_i64();
            }
            rows.push(json!({"table":name,"data":data}));
        }
        if t.sequence {
            // Pre-pairing outboxes used INTEGER PRIMARY KEY without
            // AUTOINCREMENT. Such stores may have no sqlite_sequence table
            // or only a sequence for a different table. Export without
            // mutating the source and retain its highest surviving ID.
            let saved: Option<i64> = if has_sequences {
                db.query_row(
                    &format!("SELECT max(seq) FROM {schema}.sqlite_sequence WHERE name=?1"),
                    [name],
                    |r| r.get(0),
                )?
            } else {
                None
            };
            // A reverse migration may have written a sequence marker into
            // an old table that does not maintain one after later inserts.
            let seq = saved.max(last).unwrap_or(0);
            if seq > 0 {
                rows.push(json!({"table":name,"sequence":seq}));
            }
        }
    }
    Ok(rows)
}

pub(super) fn replace(db: &Connection, rows: &[Value], node: &str) -> Result<()> {
    for t in TABLES {
        let schema = t.schema();
        db.execute(&format!("DELETE FROM {schema}.{}", t.name), [])?;
        if t.sequence {
            db.execute(
                &format!("DELETE FROM {schema}.sqlite_sequence WHERE name=?1"),
                [t.name],
            )?;
        }
    }
    for row in rows {
        let t = TABLES
            .iter()
            .find(|t| row["table"] == t.name)
            .context("unknown queue table")?;
        let schema = t.schema();
        if let Some(seq) = row.get("sequence") {
            let seq = seq.as_i64().context("invalid sequence")?;
            ensure!(t.sequence && seq > 0, "invalid sequence");
            let max: i64 = db.query_row(
                &format!(
                    "SELECT coalesce(max({}),0) FROM {schema}.{}",
                    t.order, t.name
                ),
                [],
                |r| r.get(0),
            )?;
            ensure!(seq >= max, "queue sequence may not regress");
            db.execute(
                &format!("DELETE FROM {schema}.sqlite_sequence WHERE name=?1"),
                [t.name],
            )?;
            db.execute(
                &format!("INSERT INTO {schema}.sqlite_sequence(name,seq) VALUES(?1,?2)"),
                (t.name, seq),
            )?;
        } else {
            let data = row["data"].as_array().context("missing queue row")?;
            t.check(data, node)?;
            let values = data.iter().map(to_sql).collect::<Result<Vec<_>>>()?;
            let placeholders = vec!["?"; values.len()].join(",");
            let sql = format!(
                "INSERT INTO {schema}.{}({}) VALUES({placeholders})",
                t.name, t.columns
            );
            db.prepare_cached(&sql)?.execute(params_from_iter(values))?;
        }
    }
    Ok(())
}
