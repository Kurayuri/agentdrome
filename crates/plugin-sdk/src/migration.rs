//! Portable state transfer for small, ordered plugin datasets. The plugin
//! owns the row schema, enforces feature compatibility and serializes writes.
//! The SDK handles pagination, staging, digests and acknowledgement only.
//! Do not use this plain JSON journal for credentials or other secret material.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::Path,
};
use tempfile::NamedTempFile;

mod fragments;
pub use fragments::{FRAGMENT_FEATURE, fragment, reassemble};

const MAX_ROWS: usize = 100;
const MAX_PAGE: usize = 3 * 1024 * 1024;
const MAX_JOURNAL: u64 = 256 * 1024 * 1024;

fn encoded(value: &Value) -> Result<Vec<u8>> {
    let mut sorted = value.clone();
    sorted.sort_all_objects();
    Ok(serde_json::to_vec(&sorted)?)
}

/// Content identifier independent of process, destination, and page size.
/// Use the same schema and deterministic business-key order on both sides.
pub fn snapshot(schema: u64, rows: &[Value]) -> Result<String> {
    let mut hash = Sha256::new();
    hash.update(schema.to_be_bytes());
    for row in rows {
        let raw = encoded(row)?;
        hash.update((raw.len() as u64).to_be_bytes());
        hash.update(raw);
    }
    Ok(format!("{:x}", hash.finalize()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    cursor: Option<String>,
    limit: Option<usize>,
}

#[derive(Serialize, Deserialize)]
struct Page {
    schema: u64,
    snapshot: String,
    total: usize,
    offset: usize,
    previous: String,
    rows: Vec<Value>,
    digest: String,
    next: Option<String>,
}

fn valid_digest(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Page {
    fn digest(&self) -> Result<String> {
        let payload = json!([
            self.schema,
            self.snapshot,
            self.total,
            self.offset,
            self.previous,
            self.rows
        ]);
        Ok(format!("{:x}", Sha256::digest(encoded(&payload)?)))
    }

    fn received(&self) -> usize {
        self.offset + self.rows.len()
    }

    fn next(&self) -> Option<String> {
        (self.received() < self.total)
            .then(|| format!("{}:{}:{}", self.snapshot, self.received(), self.digest))
    }

    fn check(&self, schema: u64) -> Result<()> {
        ensure!(
            self.schema == schema && valid_digest(&self.snapshot),
            "invalid migration version"
        );
        ensure!(
            self.offset <= self.total
                && self.rows.len() <= self.total - self.offset
                && self.rows.len() <= MAX_ROWS
                && (!self.rows.is_empty() || self.total == 0),
            "invalid migration page range"
        );
        ensure!(
            (self.offset == 0 && self.previous.is_empty())
                || (self.offset != 0 && valid_digest(&self.previous)),
            "invalid migration predecessor"
        );
        ensure!(
            self.next == self.next() && self.digest == self.digest()?,
            "invalid migration digest or cursor"
        );
        Ok(())
    }

    fn receipt(&self) -> Value {
        json!({"total":self.total,"received":self.received(),"digest":self.digest,"complete":self.next.is_none()})
    }
}

/// Produce a host transfer envelope. An owner may append a `migration` object
/// to the first page with non-sensitive compatibility and preview metadata.
pub fn export(schema: u64, rows: &[Value], input: &Value) -> Result<Value> {
    let args: Request = serde_json::from_value(input.clone())?;
    let limit = args.limit.unwrap_or(MAX_ROWS);
    ensure!(
        (1..=MAX_ROWS).contains(&limit),
        "migration page limit must be 1..100"
    );
    let stamp = snapshot(schema, rows)?;
    let (offset, previous) = if let Some(cursor) = args.cursor {
        let mut fields = cursor.split(':');
        ensure!(
            fields.next() == Some(stamp.as_str()),
            "source changed; restart migration"
        );
        let offset = fields.next().context("missing offset")?.parse::<usize>()?;
        let previous = fields.next().context("missing predecessor")?;
        ensure!(
            offset > 0 && offset < rows.len() && valid_digest(previous) && fields.next().is_none(),
            "invalid migration cursor"
        );
        (offset, previous.to_owned())
    } else {
        (0, String::new())
    };
    let mut page = Page {
        schema,
        snapshot: stamp,
        total: rows.len(),
        offset,
        previous,
        rows: vec![],
        digest: String::new(),
        next: None,
    };
    let mut bytes = 0;
    for row in rows[offset..].iter().take(limit) {
        bytes += encoded(row)?.len();
        if bytes > MAX_PAGE {
            break;
        }
        page.rows.push(row.clone());
    }
    ensure!(
        rows.is_empty() || !page.rows.is_empty(),
        "oversized migration row"
    );
    page.digest = page.digest()?;
    page.next = page.next();
    Ok(serde_json::to_value(page)?)
}

#[derive(Deserialize, Serialize)]
struct Head {
    before: String,
    snapshot: String,
    schema: u64,
    total: usize,
    received: usize,
    digest: String,
    bytes: u64,
}

impl Head {
    fn start(before: &str, page: &Page) -> Self {
        Self {
            before: before.to_owned(),
            snapshot: page.snapshot.clone(),
            schema: page.schema,
            total: page.total,
            received: 0,
            digest: String::new(),
            bytes: 0,
        }
    }

    fn advance(&mut self, page: &Page) -> Result<()> {
        ensure!(
            self.schema == page.schema
                && self.snapshot == page.snapshot
                && self.total == page.total
                && page.offset == self.received
                && page.previous == self.digest,
            "migration pages out of order or mixed snapshots"
        );
        self.received = page.received();
        self.digest.clone_from(&page.digest);
        Ok(())
    }

    fn persist(&self, dir: &Path) -> Result<()> {
        let mut file = NamedTempFile::new_in(dir)?;
        serde_json::to_writer(file.as_file_mut(), self)?;
        file.as_file().sync_all()?;
        file.persist(dir.join("head.json"))?;
        #[cfg(unix)]
        File::open(dir)?.sync_all()?;
        Ok(())
    }
}

fn replay(journal: &Path, head: &Head, last: &Page) -> Result<Vec<Value>> {
    let mut cursor = Head::start(&head.before, last);
    let mut rows = Vec::new();
    if head.bytes > 0 {
        ensure!(
            head.bytes <= MAX_JOURNAL,
            "invalid migration journal length"
        );
        let file = File::open(journal)?;
        ensure!(
            file.metadata()?.len() >= head.bytes,
            "truncated migration journal"
        );
        for line in BufReader::new(file.take(head.bytes)).lines() {
            let page: Page = serde_json::from_str(&line?)?;
            page.check(last.schema)?;
            cursor.advance(&page)?;
            rows.extend(page.rows);
        }
    }
    cursor.advance(last)?;
    rows.extend(last.rows.iter().cloned());
    ensure!(
        rows.len() == last.total && snapshot(last.schema, &rows)? == last.snapshot,
        "restored rows differ from source"
    );
    Ok(rows)
}

/// Accept a page under an exclusive plugin write lock. `dir` is a dedicated
/// staging directory. `before` must be the independently computed snapshot
/// of the current destination. The final callback must validate all business
/// data, atomically publish it, then return its independently read-back stamp.
/// Rows never become visible to `publish` until the whole chain is verified.
/// An interrupted transfer can restart at page zero.
pub fn restore(
    dir: &Path,
    schema: u64,
    before: &str,
    page: &Value,
    publish: impl FnOnce(&[Value]) -> Result<String>,
) -> Result<Value> {
    ensure!(valid_digest(before), "invalid destination stamp");
    let page: Page = serde_json::from_value(page.clone())?;
    page.check(schema)?;
    let bytes = serde_json::to_vec(&page)?;
    ensure!(bytes.len() <= MAX_PAGE + 4096, "oversized migration page");
    fs::create_dir_all(dir)?;
    let journal = dir.join("pages.jsonl");
    let mut head = if page.offset == 0 {
        Head::start(before, &page)
    } else {
        serde_json::from_slice(&fs::read(dir.join("head.json"))?)?
    };
    if page.offset != 0 && head.digest == page.digest && head.received == page.received() {
        let expected = if page.next.is_none() {
            &head.snapshot
        } else {
            &head.before
        };
        ensure!(
            expected == before,
            "destination changed after migration page"
        );
        return Ok(page.receipt());
    }
    ensure!(
        head.before == before,
        "destination changed during migration"
    );
    head.advance(&page)?;
    if page.next.is_some() {
        let next = head
            .bytes
            .checked_add(bytes.len() as u64 + 1)
            .context("migration journal overflow")?;
        ensure!(next <= MAX_JOURNAL, "migration exceeds journal limit");
        let mut out = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&journal)?;
        ensure!(
            out.metadata()?.len() >= head.bytes,
            "missing migration pages"
        );
        // Uncommitted writes after the last synced head are discarded on retry.
        out.set_len(head.bytes)?;
        out.seek(SeekFrom::Start(head.bytes))?;
        out.write_all(&bytes)?;
        out.write_all(b"\n")?;
        out.sync_all()?;
        head.bytes = next;
        head.persist(dir)?;
    } else {
        let rows = replay(&journal, &head, &page)?;
        if before != page.snapshot {
            ensure!(
                publish(&rows)? == page.snapshot,
                "destination readback differs from source"
            );
        }
        head.bytes = 0;
        head.persist(dir)?;
        if journal.try_exists()? {
            fs::remove_file(&journal)?;
        }
    }
    Ok(page.receipt())
}

#[cfg(test)]
mod tests;
