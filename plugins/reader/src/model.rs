//! The portable format carries dialogue only. Do not include raw events,
//! environment metadata, tool calls, image URLs or reasoning records.
use agentdrome_plugin_sdk::valid_id;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const MAX_BUNDLE: usize = 2 * 1024 * 1024;
pub const MAX_MESSAGE: usize = 256 * 1024;
pub const MAX_MESSAGES: usize = 100_000;
pub const MAX_TEXT: usize = 16 * 1024 * 1024;
const FORMAT: &str = "agentdrome.reader";
const MAX_PAGE: usize = 1024 * 1024;

pub fn digest(input: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(input.as_ref()))
}

pub fn session_id(s: &str) -> bool {
    valid_id(s) && !s.contains("..") && !s.starts_with("sk-")
}

pub fn valid_time(at: i64) -> bool {
    (0..=253_402_300_799).contains(&at)
}

pub fn printable(c: char) -> bool {
    (matches!(c, '\n' | '\t') || !c.is_control())
        && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Speaker {
    User,
    Assistant,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Message {
    pub role: Speaker,
    pub timestamp: Option<i64>,
    pub text: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dialogue {
    pub session_id: String,
    pub parent_id: Option<String>,
    pub updated_at: i64,
    pub messages: Vec<Message>,
}

impl Dialogue {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            session_id(&self.session_id)
                && self
                    .parent_id
                    .as_deref()
                    .is_none_or(|p| p != self.session_id && session_id(p))
                && valid_time(self.updated_at)
                && (1..=MAX_MESSAGES).contains(&self.messages.len()),
            "无有效会话标识或对话"
        );
        let mut bytes = 0;
        for row in &self.messages {
            bytes += row.text.len();
            ensure!(
                bytes <= MAX_TEXT
                    && row.text.len() <= MAX_MESSAGE
                    && row.timestamp.is_none_or(valid_time)
                    && !row.text.trim().is_empty()
                    && row.text.chars().all(printable),
                "消息格式或大小不受支持"
            );
        }
        Ok(())
    }

    fn title(&self) -> String {
        self.messages
            .iter()
            .find(|m| m.role == Speaker::User)
            .unwrap_or(&self.messages[0])
            .text
            .trim()
            .lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(96)
            .collect()
    }

    // Search in Unicode lower case, but return a bounded excerpt of the
    // original text. Never use offsets in a folded string to slice UTF-8.
    pub fn find(&self, query: &str) -> Option<(Option<usize>, String)> {
        let excerpt =
            |s: &str, start: usize| s.chars().skip(start.saturating_sub(48)).take(192).collect();
        if query.is_empty() || self.session_id.to_ascii_lowercase().contains(query) {
            return Some((None, excerpt(&self.messages[0].text, 0)));
        }
        self.messages.iter().enumerate().find_map(|(index, m)| {
            let folded = m.text.to_lowercase();
            let start = folded.find(query)?;
            // A single source character may produce several lowercase
            // characters. Map the match back before taking its context.
            let mut position = 0;
            let original = m.text.chars().position(|c| {
                position += c.to_lowercase().map(char::len_utf8).sum::<usize>();
                position > start
            })?;
            Some((Some(index), excerpt(&m.text, original)))
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bundle {
    format: String,
    version: u8,
    pub sha256: String,
    pub session: Dialogue,
}

impl Bundle {
    pub fn export(session: Dialogue) -> Result<Self> {
        let bytes = serde_json::to_vec(&session)?;
        ensure!(bytes.len() <= MAX_BUNDLE, "对话超过导出限制，请分页阅读");
        let bundle = Self {
            format: FORMAT.to_owned(),
            version: 1,
            sha256: digest(&bytes),
            session,
        };
        ensure!(
            serde_json::to_vec(&bundle)?.len() <= MAX_BUNDLE,
            "对话超过导出限制，请分页阅读"
        );
        Ok(bundle)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.version == 1
                && self.format == FORMAT
                && self.sha256.len() == 64
                && serde_json::to_vec(self)?.len() <= MAX_BUNDLE,
            "文本包版本或大小不受支持"
        );
        self.session.validate()?;
        ensure!(
            digest(serde_json::to_vec(&self.session)?) == self.sha256,
            "文本包摘要不匹配"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Flags {
    pub generation: u64,
    pub archived: bool,
    pub hidden: bool,
}

impl Flags {
    pub fn initial(archived: bool) -> Self {
        Self {
            generation: 0,
            archived,
            hidden: false,
        }
    }
}

pub struct Entry {
    pub id: String,
    pub session: Dialogue,
    pub flags: Flags,
    pub native_archived: bool,
    pub bytes: u64,
    pub partial: bool,
    pub revision: String,
}

impl Entry {
    pub fn imported(&self) -> bool {
        self.id.starts_with("i-")
    }

    pub fn summary(&self) -> Value {
        json!({
            "id":self.id, "session_id":self.session.session_id, "parent_id":self.session.parent_id,
            "origin":if self.imported() { "imported" } else { "live" },
            "native_archived":self.native_archived, "partial":self.partial,
            "title":self.session.title(), "updated_at":self.session.updated_at,
            "archived":self.flags.archived, "hidden":self.flags.hidden,
            "messages":self.session.messages.len(), "bytes":self.bytes, "revision":self.revision
        })
    }

    pub fn page(&self, offset: usize, limit: usize) -> Result<Value> {
        let mut messages = Vec::new();
        let mut bytes = 2; // JSON array brackets
        for (index, msg) in self
            .session
            .messages
            .iter()
            .enumerate()
            .skip(offset)
            .take(limit)
        {
            let mut row = serde_json::to_value(msg)?;
            row["index"] = json!(index);
            bytes += serde_json::to_vec(&row)?.len() + usize::from(!messages.is_empty());
            if bytes > MAX_PAGE {
                break;
            }
            messages.push(row);
        }
        let next = offset + messages.len();
        Ok(json!({"session":self.summary(), "messages":messages,
            "next_offset":(next < self.session.messages.len()).then_some(next)}))
    }
}
