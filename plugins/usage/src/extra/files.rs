//! Enumerate only the known layouts, a component at a time. Missing defaults
//! are normal. Report unreadable inputs without losing independent files.
use anyhow::{Result, ensure};
use serde_json::Value;
use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, ErrorKind, Read},
    path::Path,
    time::UNIX_EPOCH,
};

pub enum Visit<'a> {
    File(&'a Path),
    Replaced(&'a Path, &'a Path),
    Unavailable(&'a Path),
}

pub fn visit(app: &str, home: &Path, mut load: impl FnMut(Visit<'_>) -> Result<()>) -> Result<()> {
    let patterns: &[&str] = match app {
        "claude" => &[
            ".claude/projects/*/*.jsonl",
            ".claude/projects/*/*/subagents/*.jsonl",
            ".claude/projects/*/*/subagents/workflows/*/*.jsonl",
        ],
        "gemini" => &[
            ".gemini/tmp/*/chats/session-*.json",
            ".gemini/tmp/*/chats/session-*.jsonl",
        ],
        "pi" => &[".pi/agent/sessions/*/*.jsonl"],
        "grokbuild" => &[
            ".grok/sessions/*/*/updates.jsonl",
            ".grok/archived_sessions/*/*/updates.jsonl",
        ],
        "opencode" => &[".local/share/opencode/opencode.db"],
        _ => anyhow::bail!("unsupported source"),
    };
    for pattern in patterns {
        visit_path(home, pattern, &mut load)?;
    }
    Ok(())
}

fn visit_path(
    dir: &Path,
    pattern: &str,
    load: &mut impl FnMut(Visit<'_>) -> Result<()>,
) -> Result<()> {
    let (component, rest) = pattern.split_once('/').unwrap_or((pattern, ""));
    let Some((prefix, suffix)) = component.split_once('*') else {
        return visit_entry(&dir.join(component), component, rest, load);
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return load(Visit::Unavailable(dir));
    };
    for entry in entries {
        let Ok(entry) = entry else {
            load(Visit::Unavailable(dir))?;
            continue;
        };
        let name = entry.file_name();
        let bytes = name.as_encoded_bytes();
        if bytes.starts_with(prefix.as_bytes()) && bytes.ends_with(suffix.as_bytes()) {
            visit_entry(&entry.path(), component, rest, load)?;
        }
    }
    Ok(())
}

fn visit_entry(
    path: &Path,
    component: &str,
    rest: &str,
    load: &mut impl FnMut(Visit<'_>) -> Result<()>,
) -> Result<()> {
    let m = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(_) => return load(Visit::Unavailable(path)),
    };
    if m.is_symlink() {
        return load(Visit::Unavailable(path));
    }
    if rest.is_empty() {
        if !m.is_file() {
            return load(Visit::Unavailable(path));
        }
        // A Gemini resume can leave a frozen JSON document beside its
        // JSONL successor. Respect rewinds in the latter, including when
        // deciding whether to import a historical message for the first time.
        if component == "session-*.json" {
            let successor = path.with_extension("jsonl");
            match fs::symlink_metadata(&successor) {
                Ok(_) => return load(Visit::Replaced(path, &successor)),
                Err(e) if e.kind() == ErrorKind::NotFound => (),
                Err(_) => return load(Visit::Unavailable(path)),
            }
        }
        load(Visit::File(path))?;
    } else if m.is_dir() {
        return visit_path(path, rest, load);
    }
    Ok(())
}

pub fn stamp(path: &Path) -> Result<String> {
    Ok(state(path)?.0)
}

pub fn state(path: &Path) -> Result<(String, bool)> {
    let m = fs::symlink_metadata(path)?;
    ensure!(m.is_file(), "not a regular file");
    let modified = m.modified()?.duration_since(UNIX_EPOCH)?.as_nanos();
    let stamp = format!("1:{}:{modified}", m.len());
    #[cfg(unix)]
    let stamp = {
        use std::os::unix::fs::MetadataExt;
        format!(
            "{stamp}:{}:{}:{}:{}",
            m.dev(),
            m.ino(),
            m.ctime(),
            m.ctime_nsec()
        )
    };
    Ok((stamp, m.len() == 0))
}

fn open(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    }
    let file = options.open(path)?;
    ensure!(file.metadata()?.is_file(), "invalid transcript");
    Ok(file)
}

pub const MAX_LINE: usize = 2 * 1024 * 1024;

/// Gemini's old format is one document, not newline-delimited.
pub fn document(path: &Path) -> Result<Value> {
    const MAX: u64 = 8 * 1024 * 1024;
    let mut bytes = Vec::new();
    open(path)?.take(MAX + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX as usize, "oversized session document");
    Ok(serde_json::from_slice(&bytes)?)
}

/// A torn tail or huge tool result cannot hide later complete observations.
/// Stateful formats (Gemini replay, Pi headers) use the boolean to reject
/// uncertain state. Other lines can still be accounted for independently.
pub fn lines(path: &Path, mut visit: impl FnMut(Value) -> Result<()>) -> Result<bool> {
    let mut input = BufReader::new(open(path)?);
    let mut raw = Vec::new();
    let mut complete = true;
    loop {
        raw.clear();
        let n = input
            .by_ref()
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut raw)?;
        if n == 0 {
            break;
        }
        if n > MAX_LINE {
            if !raw.ends_with(b"\n") {
                input.skip_until(b'\n')?;
            }
            complete = false;
            continue;
        }
        if raw.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        match serde_json::from_slice(&raw) {
            Ok(Value::Object(object)) => visit(Value::Object(object))?,
            _ => complete = false,
        }
    }
    Ok(complete)
}
