//! A typed stream over all canonical entries, including rows hidden by
//! reporting rules. No SQLite pages, triggers, cursors or staged imports.
use crate::ledger::{self, Entry, Metric};
use agentdrome_metrics::{CostKind, text};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, Rows, Statement};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::File,
    io::{BufRead, BufReader, Read, Seek, Write},
};

const FORMAT: &str = "agentdrome-ledger-v1";
const MAX_LINE: usize = 3 * 1024 * 1024;

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Header {
    format: String,
    pub node: String,
    pub snapshot: String,
    pub records: u64,
}

#[derive(Serialize, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct Counts {
    nodes: u64,
    details: u64,
    gateway: u64,
    days: u64,
    observations: u64,
    recorded: u64,
    estimated: u64,
    unknown: u64,
    v2: u64,
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Summary {
    pub counts: Counts,
    pub sha256: String,
}

#[derive(PartialEq)]
pub(super) struct Archive {
    pub header: Header,
    pub summary: Summary,
}

#[derive(Default)]
struct Order {
    previous: Option<(String, String, String, String)>,
    supplements: HashSet<String>,
    counts: Counts,
}

impl Order {
    fn accept(&mut self, row: &Entry) -> Result<()> {
        row.validate()?;
        let (node, kind, app, id) = row.key();
        let key = (
            node.to_owned(),
            kind.to_owned(),
            app.to_owned(),
            id.to_owned(),
        );
        if let Some(old) = &self.previous {
            ensure!(old < &key, "duplicate or out-of-order backup record");
            if old.0 != node || old.1 != kind || old.2 != app {
                self.supplements.clear();
            }
        }
        let counts = &mut self.counts;
        counts.nodes += u64::from(self.previous.as_ref().is_none_or(|old| old.0 != node));
        self.previous = Some(key);
        match &row.metric {
            Metric::Usage(u) => {
                let public = ledger::public_id(id);
                if public.starts_with("codex_session:supplement-v2:") {
                    ensure!(
                        self.supplements.insert(public),
                        "ambiguous supplement history"
                    );
                }
                if u.end.is_some() {
                    counts.days += 1;
                } else if row.rank == 0 && u.source == "gateway" {
                    counts.gateway += 1;
                } else {
                    counts.details += 1;
                }
                match u.cost_kind {
                    CostKind::Recorded => counts.recorded += 1,
                    CostKind::Estimate => counts.estimated += 1,
                    CostKind::Unknown => counts.unknown += 1,
                }
                counts.v2 += u64::from(u.metadata.is_some() || u.quote.is_some());
            }
            Metric::Quota(q) => {
                counts.observations += 1;
                counts.v2 += u64::from(q.target.is_some());
            }
        }
        Ok(())
    }
}

pub(super) fn query(db: &Connection) -> Result<Statement<'_>> {
    // A future durable table (e.g. explicit deletion markers) must extend
    // the format before this version can claim a complete recovery.
    let supported: bool = db.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table'
         AND name NOT GLOB 'sqlite_*' AND name NOT IN
         ('metadata','entries','transfer','staged','restore_format'))",
        [],
        |r| r.get(0),
    )?;
    ensure!(
        supported,
        "unsupported ledger tables, upgrade backup tooling"
    );
    Ok(db.prepare("SELECT * FROM entries ORDER BY node,kind,app,id")?)
}

pub(super) fn next(rows: &mut Rows<'_>) -> Result<Option<Entry>> {
    rows.next()?.map(Entry::readback).transpose()
}

pub(super) fn encoded(body: &impl Serialize) -> Result<Vec<u8>> {
    let mut line = serde_json::to_vec(body)?;
    line.push(b'\n');
    ensure!(line.len() <= MAX_LINE, "backup record exceeds 3 MiB");
    Ok(line)
}

pub(super) fn write(db: &Connection, node: &str, mut out: impl Write) -> Result<Archive> {
    let header = Header {
        format: FORMAT.into(),
        node: node.to_owned(),
        snapshot: ledger::stamp(db)?,
        records: db.query_row("SELECT count(*) FROM entries", [], |r| r.get(0))?,
    };
    let mut hash = Sha256::new();
    let line = encoded(&header)?;
    hash.update(&line);
    out.write_all(&line)?;
    let mut order = Order::default();
    let mut stmt = query(db)?;
    let mut rows = stmt.query([])?;
    while let Some(row) = next(&mut rows)? {
        order.accept(&row)?;
        let line = encoded(&row)?;
        hash.update(&line);
        out.write_all(&line)?;
    }
    let summary = Summary {
        counts: order.counts,
        sha256: format!("{:x}", hash.finalize()),
    };
    out.write_all(&encoded(&summary)?)?;
    out.flush()?;
    Ok(Archive { header, summary })
}

fn read_line(reader: &mut impl BufRead) -> Result<Vec<u8>> {
    let mut line = Vec::new();
    reader
        .take(MAX_LINE as u64 + 1)
        .read_until(b'\n', &mut line)?;
    ensure!(
        line.last() == Some(&b'\n') && line.len() <= MAX_LINE,
        "oversized or truncated backup line"
    );
    Ok(line)
}

pub(super) fn read(file: &mut File, mut visit: impl FnMut(Entry) -> Result<()>) -> Result<Archive> {
    file.rewind()?;
    let mut reader = BufReader::new(file);
    let line = read_line(&mut reader)?;
    let header: Header = serde_json::from_slice(&line).context("invalid backup header")?;
    ensure!(
        header.format == FORMAT
            && header.snapshot.len() == 32
            && header.snapshot.bytes().all(|b| b.is_ascii_hexdigit()),
        "unsupported backup header"
    );
    text(&header.node)?;
    let mut hash = Sha256::new();
    hash.update(&line);
    let mut order = Order::default();
    for _ in 0..header.records {
        let line = read_line(&mut reader)?;
        hash.update(&line);
        let row: Entry = serde_json::from_slice(&line).context("invalid backup record")?;
        order.accept(&row)?;
        visit(row)?;
    }
    let summary: Summary =
        serde_json::from_slice(&read_line(&mut reader)?).context("invalid backup footer")?;
    ensure!(
        summary.counts == order.counts
            && summary.sha256 == format!("{:x}", hash.finalize())
            && reader.fill_buf()?.is_empty(),
        "backup verification failed"
    );
    Ok(Archive { header, summary })
}
