use anyhow::{Result, ensure};
use chrono::DateTime;
use serde_json::Value;
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

pub fn files(app: &str, base: &Path, managed: bool) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut roots = Vec::new();
    match app {
        "codex" => roots.extend([base.join("sessions"), base.join("archived_sessions")]),
        "agy" => roots.extend([
            base.join("antigravity-cli/brain"),
            base.join("antigravity/brain"),
            base.join("brain"),
        ]),
        _ => anyhow::bail!("unsupported usage application"),
    }
    for root in roots {
        // The application may have created links inside a managed home.
        // Discovery should not follow these into unrelated account data.
        if managed && root.try_exists()? {
            ensure!(
                root.is_absolute() && root.canonicalize()? == root,
                "unexpected log root"
            );
        }
        walk(&root, app, 0, &mut found)?;
    }
    Ok(found)
}

fn walk(path: &Path, app: &str, depth: usize, found: &mut Vec<PathBuf>) -> Result<()> {
    if depth > 7 {
        return Ok(());
    }
    let dir = match fs::symlink_metadata(path) {
        Ok(v) => v,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    if !dir.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            // Do not descend into AGY work products.
            if app == "agy"
                && ((depth == 1 && entry.file_name() != ".system_generated")
                    || (depth == 2 && entry.file_name() != "logs")
                    || depth >= 3)
            {
                continue;
            }
            walk(&entry.path(), app, depth + 1, found)?;
        } else if kind.is_file() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if (app == "agy"
                && depth == 3
                && matches!(
                    name.as_ref(),
                    "transcript_full.jsonl" | "transcript_full.jsonl.zst"
                ))
                || (app == "codex"
                    && name.starts_with("rollout-")
                    && (name.ends_with(".jsonl") || name.ends_with(".jsonl.zst")))
            {
                found.push(entry.path());
            }
        }
    }
    Ok(())
}

pub fn seconds(value: &Value) -> Option<i64> {
    if let Some(text) = value.as_str()
        && let Ok(t) = DateTime::parse_from_rfc3339(text)
    {
        return Some(t.timestamp());
    }
    let n = value
        .as_i64()
        .or_else(|| value.as_str()?.parse::<i64>().ok())?;
    Some(if n >= 1_000_000_000_000 { n / 1000 } else { n })
}

pub fn label(value: &Value) -> Option<String> {
    identity(value.as_str()?.trim()).map(str::to_owned)
}

/// Legacy row IDs embed thread, page and step identifiers. Never insert free
/// text or a filesystem path into those IDs even if a malformed file provides it.
pub fn identity(s: &str) -> Option<&str> {
    agentdrome_metrics::text(s).ok()?;
    (!s.starts_with("sk-")
        && !s.contains("..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.:".contains(&b)))
    .then_some(s)
}

/// Bound individual lines even when reading compressed files. Ignore unrelated
/// conversation payloads without building a JSON value tree for their contents.
pub fn records(
    path: &Path,
    needles: &[&str],
    mut accept: impl FnMut(usize, Value) -> Result<()>,
) -> Result<()> {
    let file = File::open(path)?;
    let reader: Box<dyn Read> = if path.extension().is_some_and(|s| s == "zst") {
        Box::new(zstd::Decoder::new(file)?)
    } else {
        Box::new(file)
    };
    let mut reader = BufReader::new(reader);
    let mut line = Vec::new();
    const MAX: u64 = 32 * 1024 * 1024;
    for number in 1.. {
        line.clear();
        let n = reader.by_ref().take(MAX + 1).read_until(b'\n', &mut line)?;
        if n == 0 {
            break;
        }
        ensure!(n as u64 <= MAX, "oversized transcript line");
        let text = std::str::from_utf8(&line)?;
        if !needles.iter().any(|needle| text.contains(needle)) {
            continue;
        }
        match serde_json::from_slice(&line) {
            Ok(value) => accept(number, value)?,
            Err(e) if !text.ends_with('\n') && e.is_eof() => break,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}
