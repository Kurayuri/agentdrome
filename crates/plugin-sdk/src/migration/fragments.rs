//! Optional framing for a single stored row larger than one transfer page.
//! Opting in reserves the top-level key `_agentdrome_fragment_v1`. Emit the
//! feature as required only when the number of rows increases. The ordinary
//! snapshot/page chain covers every fragment, including its position.
use super::{MAX_PAGE, encoded, valid_digest};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::borrow::Cow;

pub const FRAGMENT_FEATURE: &str = "row-fragments-v1";
const KEY: &str = "_agentdrome_fragment_v1";
const SIZE: usize = 512 * 1024;
// A local 8 MiB frame stored as JSON text may be escaped once more.
const MAX_ROW: usize = 24 * 1024 * 1024;
const MAX_PARTS: usize = 512;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Part<'a> {
    #[serde(rename = "_agentdrome_fragment_v1")]
    index: usize,
    bytes: usize,
    digest: &'a str,
    data: &'a str,
}

/// Run before export and independent readback. Small rows keep their original
/// representation and snapshot. Large rows become a deterministic sequence
/// of base64 slices of their canonical JSON. This encoding is not encryption.
pub fn fragment(rows: Vec<Value>) -> Result<Vec<Value>> {
    let mut output = Vec::with_capacity(rows.len());
    let mut total = 0;
    for row in rows {
        ensure!(row.get(KEY).is_none(), "reserved fragment key in row");
        let raw = encoded(&row)?;
        if raw.len() <= MAX_PAGE {
            output.push(row);
            continue;
        }
        ensure!(raw.len() <= MAX_ROW, "migration row exceeds 24 MiB");
        total += raw.len().div_ceil(SIZE);
        ensure!(total <= MAX_PARTS, "too many migration fragments");
        let digest = format!("{:x}", Sha256::digest(&raw));
        for (index, data) in raw.chunks(SIZE).enumerate() {
            output.push(json!({
                (KEY): index, "bytes": raw.len(), "digest": digest, "data": STANDARD.encode(data)
            }));
        }
    }
    Ok(output)
}

/// Reassemble a fully verified transfer inside the restore callback, before
/// business validation and publication. Each length, offset and digest is
/// checked independently of the outer page/snapshot verification.
pub fn reassemble(rows: &[Value]) -> Result<Cow<'_, [Value]>> {
    let total = rows.iter().filter(|row| row.get(KEY).is_some()).count();
    if total == 0 {
        return Ok(Cow::Borrowed(rows));
    }
    ensure!(total <= MAX_PARTS, "too many migration fragments");
    let mut result = vec![];
    let mut remaining = rows;
    while let Some((row, tail)) = remaining.split_first() {
        if row.get(KEY).is_none() {
            result.push(row.clone());
            remaining = tail;
            continue;
        }
        let first = Part::deserialize(row)?;
        ensure!(
            (MAX_PAGE + 1..=MAX_ROW).contains(&first.bytes) && valid_digest(first.digest),
            "invalid migration fragment metadata"
        );
        let count = first.bytes.div_ceil(SIZE);
        let group = remaining
            .get(..count)
            .context("missing migration fragments")?;
        let mut raw = Vec::with_capacity(first.bytes);
        for (index, value) in group.iter().enumerate() {
            let part = Part::deserialize(value)?;
            let expected = (first.bytes - raw.len()).min(SIZE);
            ensure!(
                part.index == index
                    && part.digest == first.digest
                    && part.bytes == first.bytes
                    && part.data.len() == expected.div_ceil(3) * 4,
                "mixed, missing or out-of-order migration fragments"
            );
            STANDARD.decode_vec(part.data, &mut raw)?;
            ensure!(raw.len() == index * SIZE + expected, "wrong fragment size");
        }
        ensure!(
            format!("{:x}", Sha256::digest(&raw)) == first.digest,
            "migration row digest mismatch"
        );
        let item: Value = serde_json::from_slice(&raw)?;
        ensure!(
            item.get(KEY).is_none() && encoded(&item)? == raw,
            "non-canonical migration fragment payload"
        );
        result.push(item);
        remaining = &remaining[count..];
    }
    Ok(Cow::Owned(result))
}
