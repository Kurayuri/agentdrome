//! Portable, ordered snapshot pages. A source generation change invalidates
//! outstanding cursors. The target remains queryable until the final commit.
use super::ledger::{Entry, Metric, stamp};
use crate::retention;
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn schema(db: &Connection) -> Result<u16> {
    // Inspect the entire snapshot, not just the first page. v1 databases
    // opened read-only do not need a schema migration to export.
    if retention::present(db)? {
        return Ok(3);
    }
    Ok(db.query_row(
        r#"SELECT CASE WHEN EXISTS(SELECT 1 FROM entries WHERE
        instr(body, '"metadata_v2":') OR instr(body, '"quote_v2":') OR instr(body, '"target_v2":')
        ) THEN 2 ELSE 1 END"#,
        [],
        |r| r.get(0),
    )?)
}

#[derive(Deserialize)]
struct Request {
    limit: Option<usize>,
    cursor: Option<String>,
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Page {
    schema: u16,
    snapshot: String,
    total: usize,
    offset: usize,
    previous: String,
    rows: Vec<Entry>,
    digest: String,
    next: Option<String>,
}

// Sort object keys and encode each floating-point value by its exact IEEE-754
// bits. JSON serializers differ on exponent spelling and trailing zeroes.
fn canonicalize(value: &mut Value) {
    match value {
        Value::Array(values) => values.iter_mut().for_each(canonicalize),
        Value::Object(map) => map.values_mut().for_each(canonicalize),
        Value::Number(n) if n.is_f64() => {
            let bits = n.as_f64().expect("finite JSON float").to_bits();
            *value = json!({"$f64":format!("{bits:016x}")});
        }
        _ => {}
    }
}

impl Page {
    fn digest(&self) -> Result<String> {
        let mut body = serde_json::to_value((
            self.schema,
            &self.snapshot,
            self.total,
            self.offset,
            &self.previous,
            &self.rows,
        ))?;
        canonicalize(&mut body);
        body.sort_all_objects();
        Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(&body)?)))
    }
    fn next(&self) -> Option<String> {
        let n = self.offset + self.rows.len();
        (n < self.total).then(|| format!("{}:{}:{}", self.snapshot, n, self.digest))
    }
    fn check(&self) -> Result<()> {
        ensure!(
            matches!(self.schema, 1..=3)
                && self.snapshot.len() == 32
                && self.snapshot.bytes().all(|b| b.is_ascii_hexdigit()),
            "unsupported or invalid snapshot"
        );
        ensure!(
            self.offset <= self.total
                && self.rows.len() <= self.total - self.offset
                && self.rows.len() <= 500,
            "invalid snapshot range"
        );
        ensure!(
            self.total == 0 || !self.rows.is_empty(),
            "empty intermediate page"
        );
        ensure!(
            (self.offset == 0) == self.previous.is_empty(),
            "invalid snapshot start"
        );
        ensure!(
            self.digest == self.digest()? && self.next == self.next(),
            "invalid snapshot digest or cursor"
        );
        ensure!(
            self.rows
                .windows(2)
                .all(|pair| pair[0].key() < pair[1].key()),
            "snapshot keys out of order"
        );
        for row in &self.rows {
            row.validate()?;
            ensure!(
                self.schema == 3 || !row.requires_v3(),
                "retained rows and native history require schema 3"
            );
            if self.schema == 1 {
                let v1 = match &row.metric {
                    Metric::Usage(u) => u.metadata.is_none() && u.quote.is_none(),
                    Metric::Quota(q) => q.target.is_none(),
                    Metric::Retired(_) => false,
                };
                ensure!(v1, "v2 extensions inside v1 snapshot");
            }
        }
        Ok(())
    }
}

pub fn export(db: &Connection, input: Value) -> Result<Value> {
    let Request { cursor, limit } = serde_json::from_value(input)?;
    let limit = limit.unwrap_or(50);
    ensure!((1..=500).contains(&limit), "limit must be 1..500");
    if cursor.is_none() {
        retention::check_ledger(db)?;
    }
    let snapshot = stamp(db)?;
    let total: usize = db.query_row("SELECT count(*) FROM entries", [], |r| r.get(0))?;
    let (offset, previous) = if let Some(cursor) = cursor {
        let mut parts = cursor.split(':');
        ensure!(
            parts.next() == Some(snapshot.as_str()),
            "snapshot changed; restart export"
        );
        let offset = parts
            .next()
            .context("missing snapshot offset")?
            .parse::<usize>()?;
        let hash = parts.next().context("missing snapshot hash")?.to_owned();
        ensure!(
            parts.next().is_none() && hash.len() == 64 && offset > 0 && offset < total,
            "invalid snapshot cursor"
        );
        (offset, hash)
    } else {
        (0, String::new())
    };
    let mut query =
        db.prepare("SELECT body FROM entries ORDER BY node,kind,app,id LIMIT ?1 OFFSET ?2")?;
    let mut result = query.query(params![limit, offset])?;
    let mut rows = Vec::new();
    let mut size = 0;
    while let Some(row) = result.next()? {
        let body: String = row.get(0)?;
        let mut measured: Value = serde_json::from_str(&body)?;
        canonicalize(&mut measured);
        size += serde_json::to_vec(&measured)?.len();
        if size > 3 * 1024 * 1024 {
            break;
        }
        rows.push(serde_json::from_str(&body)?);
    }
    let mut page = Page {
        schema: schema(db)?,
        snapshot,
        total,
        offset,
        previous,
        rows,
        digest: String::new(),
        next: None,
    };
    page.digest = page.digest()?;
    page.next = page.next();
    page.check()?;
    Ok(json!(page))
}

pub fn restore(db: &Connection, input: Value) -> Result<Value> {
    let page: Page = serde_json::from_value(input.get("page").cloned().context("missing page")?)?;
    page.check()?;
    let target = stamp(db)?;
    let received = page.offset + page.rows.len();
    let reply = json!({"complete":page.next.is_none(),"received":received,"total":page.total,"digest":page.digest});
    let active = db
        .query_row(
            "SELECT snapshot,total,received,digest,target FROM transfer WHERE id=1",
            [],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, usize>(1)?,
                    r.get::<_, usize>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            },
        )
        .optional()?;
    if let Some((ref snapshot, total, n, ref digest, ref original)) = active
        && snapshot == &page.snapshot
        && total == page.total
        && n == received
        && digest == &page.digest
        && original == &target
    {
        return Ok(reply);
    }
    db.execute_batch("CREATE TABLE IF NOT EXISTS restore_format(id INTEGER PRIMARY KEY,version INTEGER NOT NULL)")?;
    if page.offset == 0 {
        db.execute(
            "INSERT OR REPLACE INTO restore_format VALUES(1,?1)",
            [page.schema],
        )?;
        db.execute("DELETE FROM staged", [])?;
    } else {
        let version = db
            .query_row("SELECT version FROM restore_format WHERE id=1", [], |r| {
                r.get::<_, u16>(0)
            })
            .optional()?
            .unwrap_or(1);
        ensure!(
            version == page.schema,
            "restore schema changed between pages"
        );
        let (snapshot, total, n, digest, original) =
            active.context("restore must start at page zero")?;
        ensure!(
            target == original
                && n == page.offset
                && snapshot == page.snapshot
                && total == page.total
                && digest == page.previous,
            "restore target changed or page out of order"
        );
    }
    if page.offset > 0 {
        let last: String = db.query_row(
            "SELECT body FROM staged ORDER BY node DESC,kind DESC,app DESC,id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )?;
        let previous: Entry = serde_json::from_str(&last)?;
        ensure!(
            previous.key() < page.rows[0].key(),
            "snapshot page keys out of order"
        );
    }
    for row in &page.rows {
        let (node, kind, app, id) = row.key();
        db.prepare_cached("INSERT INTO staged(node,kind,app,id,body) VALUES (?1,?2,?3,?4,?5)")?
            .execute(params![node, kind, app, id, serde_json::to_string(row)?])
            .context("duplicate snapshot key")?;
    }
    if page.next.is_none() {
        let count: usize = db.query_row("SELECT count(*) FROM staged", [], |r| r.get(0))?;
        ensure!(count == page.total, "incomplete snapshot");
        retention::verify_replacement(db)?;
        db.execute("DELETE FROM entries", [])?;
        {
            let mut read = db.prepare("SELECT body FROM staged")?;
            let mut staged = read.query([])?;
            while let Some(row) = staged.next()? {
                let entry: Entry = serde_json::from_str(&row.get::<_, String>(0)?)?;
                entry.write(db)?;
            }
        }
        ensure!(
            schema(db)? == page.schema,
            "snapshot schema does not match records"
        );
        retention::verify(db)?;
        db.execute("UPDATE metadata SET stamp=?1", [&page.snapshot])?;
        db.execute("DELETE FROM staged", [])?;
    }
    db.execute(
        "INSERT OR REPLACE INTO transfer VALUES(1,?1,?2,?3,?4,?5)",
        params![page.snapshot, page.total, received, page.digest, stamp(db)?],
    )?;
    Ok(reply)
}
