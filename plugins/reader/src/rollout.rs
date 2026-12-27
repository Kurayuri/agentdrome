//! Read text without interpreting arbitrary tool payloads. response_item is
//! canonical. Older event-only logs use a separate fallback, never both.
use crate::{
    files::Source,
    model::{self, Dialogue, MAX_MESSAGE, MAX_MESSAGES, MAX_TEXT, Message, Speaker},
};
use anyhow::{Context, Result, ensure};
use chrono::DateTime;
use serde::Deserialize;
use serde_json::{Value, value::RawValue};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{BufRead, BufReader, Read},
};

const MAX_LINE: u64 = 8 * 1024 * 1024;
const MAX_FILE: u64 = 256 * 1024 * 1024;

pub struct Parsed {
    pub session: Dialogue,
    pub partial: bool,
    pub sha256: String,
}

// Borrow opaque fields to skip tool outputs, images and non-message records
// without allocating a JSON tree for their contents.
#[derive(Deserialize)]
struct Row<'a> {
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(borrow)]
    timestamp: Option<&'a RawValue>,
    #[serde(borrow)]
    payload: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Meta<'a> {
    id: Option<String>,
    session_id: Option<String>,
    forked_from_id: Option<String>,
    parent_thread_id: Option<String>,
    #[serde(borrow)]
    source: Option<&'a RawValue>,
    #[serde(borrow)]
    timestamp: Option<&'a RawValue>,
}

fn spawned_from(raw: &RawValue) -> Option<String> {
    let text = raw.get();
    if text.len() > 16 * 1024 || !text.starts_with('{') {
        return None;
    }
    let source: Value = serde_json::from_str(text).ok()?;
    source["subagent"]["thread_spawn"]["parent_thread_id"]
        .as_str()
        .map(str::to_owned)
}

#[derive(Deserialize)]
struct Item<'a> {
    #[serde(rename = "type")]
    kind: Option<String>,
    role: Option<String>,
    channel: Option<String>,
    phase: Option<String>,
    #[serde(borrow)]
    content: Option<&'a RawValue>,
    #[serde(borrow)]
    message: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Part {
    #[serde(rename = "type")]
    kind: Option<String>,
    text: Option<String>,
}

fn seconds(raw: &RawValue) -> Option<i64> {
    if raw.get().len() > 128 {
        return None;
    }
    let value: Value = serde_json::from_str(raw.get()).ok()?;
    if let Some(text) = value.as_str()
        && let Ok(t) = DateTime::parse_from_rfc3339(text)
    {
        return model::valid_time(t.timestamp()).then_some(t.timestamp());
    }
    let t = value.as_i64().or_else(|| value.as_str()?.parse().ok())?;
    let t = if t >= 1_000_000_000_000 { t / 1000 } else { t };
    model::valid_time(t).then_some(t)
}

// Codex can attach a context card to either side of a question as a
// separate input part, or prepend it directly to the user's text. Match
// only a leading envelope. An inline mention may be the question itself.
fn user_part(mut part: &str) -> Option<&str> {
    while let Some(card) = part.trim_start().strip_prefix("<environment_context>") {
        // Discard an incomplete card without discarding other input parts.
        let (_, rest) = card.split_once("</environment_context>")?;
        part = rest.strip_prefix('\n').unwrap_or(rest);
        if part.trim().is_empty() {
            return None;
        }
    }
    Some(part)
}

fn text(raw: &RawValue, role: Speaker) -> Result<String> {
    let value = raw.get();
    let mut out = String::new();
    let mut bytes = 0;
    let mut append = |part: String| -> Result<()> {
        // Count the original message, including any discarded context.
        bytes += part.len() + usize::from(bytes != 0);
        ensure!(bytes <= MAX_MESSAGE, "消息过大");
        let mut normalized = part.replace("\r\n", "\n").replace('\r', "\n");
        normalized.retain(model::printable);
        let visible = match role {
            Speaker::User => user_part(&normalized),
            Speaker::Assistant => Some(normalized.as_str()),
        };
        if let Some(part) = visible {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(part);
        }
        Ok(())
    };
    if value.starts_with('"') {
        append(serde_json::from_str(value)?)?;
    } else if value.starts_with('[') {
        let parts: Vec<&RawValue> = serde_json::from_str(value)?;
        ensure!(parts.len() <= 4096, "消息分段过多");
        for raw in parts {
            let text = match raw.get().as_bytes().first() {
                Some(b'"') => serde_json::from_str::<String>(raw.get())?,
                Some(b'{') => {
                    let part: Part = serde_json::from_str(raw.get())?;
                    if !matches!(
                        part.kind.as_deref(),
                        None | Some("text" | "input_text" | "output_text")
                    ) {
                        continue;
                    }
                    let Some(text) = part.text else { continue };
                    text
                }
                _ => continue,
            };
            append(text)?;
        }
    }
    Ok(out)
}

#[derive(Default)]
struct Transcript {
    identity: Option<(String, Option<String>)>,
    updated: Option<i64>,
    messages: Vec<Message>,
    bytes: usize,
    canonical: bool,
}

impl Transcript {
    fn push(&mut self, row: Row<'_>) -> Result<()> {
        let Some(payload) = row.payload else {
            return Ok(());
        };
        let timestamp = row.timestamp.and_then(seconds);
        self.updated = self.updated.max(timestamp);
        let kind = row.kind.as_deref();
        if kind == Some("session_meta") {
            let meta: Meta<'_> = serde_json::from_str(payload.get())?;
            let id = meta
                .id
                .or(meta.session_id)
                .filter(|s| model::session_id(s))
                .context("无效会话标识")?;
            let parent = meta
                .forked_from_id
                .or(meta.parent_thread_id)
                .or_else(|| meta.source.and_then(spawned_from))
                .filter(|s| *s != id && model::session_id(s));
            self.updated = self.updated.max(meta.timestamp.and_then(seconds));
            // A continuation can include its parent's session_meta first.
            self.identity = Some((id, parent));
            return Ok(());
        }
        if kind != Some("response_item") && (kind != Some("event_msg") || self.canonical) {
            return Ok(());
        }
        let item: Item<'_> = serde_json::from_str(payload.get())?;
        if !matches!(item.channel.as_deref(), None | Some("final" | "commentary"))
            || matches!(item.phase.as_deref(), Some("analysis" | "reasoning"))
        {
            return Ok(());
        }
        let (role, content) = match (kind, item.kind.as_deref(), item.role.as_deref()) {
            (Some("response_item"), Some("message"), Some("user")) => (Speaker::User, item.content),
            (Some("response_item"), Some("message"), Some("assistant")) => {
                (Speaker::Assistant, item.content)
            }
            (Some("event_msg"), Some("user_message"), _) => (Speaker::User, item.message),
            (Some("event_msg"), Some("agent_message"), _) => (Speaker::Assistant, item.message),
            _ => return Ok(()),
        };
        let Some(content) = content else {
            return Ok(());
        };
        let text = text(content, role)?;
        if text.trim().is_empty() {
            return Ok(());
        }
        if kind == Some("response_item") && !self.canonical {
            self.canonical = true;
            self.messages.clear();
            self.bytes = 0;
        }
        self.bytes += text.len();
        ensure!(
            self.messages.len() < MAX_MESSAGES && self.bytes <= MAX_TEXT,
            "会话过大"
        );
        self.messages.push(Message {
            role,
            text,
            timestamp,
        });
        Ok(())
    }
}

pub fn load(file: &File, source: &Source, consumed: &mut u64) -> Result<Parsed> {
    ensure!(source.stamp.size <= MAX_FILE, "文件过大");
    let file = file.take(source.stamp.size);
    let input: Box<dyn Read + '_> = if source.path.extension().is_some_and(|ext| ext == "zst") {
        let mut decoder = zstd::Decoder::new(file)?;
        decoder.window_log_max(25)?;
        Box::new(decoder)
    } else {
        Box::new(file)
    };
    parse(input, source.stamp.modified, consumed)
}

fn parse(input: impl Read, modified: i64, consumed: &mut u64) -> Result<Parsed> {
    let mut reader = BufReader::new(input.take(MAX_FILE + 1));
    let mut transcript = Transcript::default();
    let mut line = Vec::new();
    let mut size = 0;
    let mut hash = Sha256::new();
    let mut partial = false;
    loop {
        line.clear();
        let n = reader
            .by_ref()
            .take(MAX_LINE + 1)
            .read_until(b'\n', &mut line)? as u64;
        if n == 0 {
            break;
        }
        *consumed += n;
        size += n;
        ensure!(size <= MAX_FILE && n <= MAX_LINE, "文件或行过大");
        hash.update(&line);
        let bytes = if size == n {
            line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&line)
        } else {
            &line
        };
        if bytes.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        match serde_json::from_slice(bytes) {
            Ok(row) => transcript.push(row)?,
            Err(e) if e.is_eof() && !bytes.ends_with(b"\n") => {
                partial = true;
                break;
            }
            Err(e) => return Err(e.into()),
        }
    }
    let (session_id, parent_id) = transcript.identity.context("缺少会话标识")?;
    let session = Dialogue {
        session_id,
        parent_id,
        updated_at: transcript.updated.unwrap_or(modified),
        messages: transcript.messages,
    };
    session.validate()?;
    Ok(Parsed {
        session,
        partial,
        sha256: format!("{:x}", hash.finalize()),
    })
}
