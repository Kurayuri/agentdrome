//! A revisioned local catalog, plus per-client ownership and one-step undo.
//! The catalog never contains a client document, credentials or arbitrary argv.
use crate::files::{self, Location, Snapshot};
use agentdrome_plugin_sdk::{Call, Phase};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    path::{Path, PathBuf},
};
use url::Url;

const MAX_REVISION: u64 = (1 << 53) - 1;
const MAX_SERVERS: usize = 128;
const INVALID: &str = "MCP 目录数据无效，请核对本机备份";
const STALE: &str = "MCP 目录已变化，请重新读取版本";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    Codex,
    Agy,
}

impl Target {
    pub fn parse(app: &str) -> Result<Self> {
        match app {
            "codex" => Ok(Self::Codex),
            "agy" => Ok(Self::Agy),
            _ => bail!("请明确选择 Codex 或 AGY"),
        }
    }
}

pub fn parse<T: DeserializeOwned>(call: &Call) -> Result<T> {
    ensure!(
        call.input
            .as_object()
            .is_some_and(|o| o.values().all(|v| !v.is_null())),
        "MCP 参数无效"
    );
    serde_json::from_value(call.input.clone())
        .context("请核对 MCP 参数，禁止提交密钥、任意路径和参数")
}

pub fn valid_id(s: &str) -> bool {
    (1..=40).contains(&s.len())
        && s.as_bytes()[0].is_ascii_lowercase()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
        && !["sk-", "ghp_", "github_pat_", "xoxb-"]
            .iter()
            .any(|p| s.starts_with(p))
}

pub fn valid_command(s: &str) -> bool {
    s.strip_prefix("mcp-").is_some_and(valid_id)
}

pub fn is_hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn environment(s: &str) -> bool {
    s.strip_prefix("MCP_").is_some_and(|n| {
        (1..=59).contains(&n.len())
            && n.as_bytes()[0].is_ascii_uppercase()
            && n.bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    })
}

// Use canonical public origins and a short list of endpoint paths. In
// particular, never persist a signed URL, opaque path token or user info.
fn endpoint(raw: &str) -> bool {
    if raw.len() > 320 || !raw.is_ascii() || raw.contains(['@', '?', '#', '%', '\\']) {
        return false;
    }
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let secure = url.scheme() == "https"
        || (url.scheme() == "http" && matches!(host, "127.0.0.1" | "[::1]"));
    secure
        && url.port() != Some(0)
        && (url.as_str() == raw || url.as_str() == format!("{raw}/"))
        && matches!(
            url.path(),
            "/" | "/mcp" | "/mcp/" | "/api/mcp" | "/api/mcp/" | "/v1/mcp" | "/v1/mcp/"
        )
        && (host == "[::1]"
            || host.split('.').all(|s| {
                !s.is_empty()
                    && s.len() <= 63
                    && !s.starts_with('-')
                    && !s.ends_with('-')
                    && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            }))
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    Stdio,
    Http,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Server {
    pub id: String,
    pub revision: u64,
    pub transport: Transport,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bearer_token_env_var: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_vars: Vec<String>,
}

impl Server {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            valid_id(&self.id) && self.revision <= MAX_REVISION,
            "服务器 ID 或版本无效"
        );
        match self.transport {
            Transport::Stdio => ensure!(
                self.command.as_deref().is_some_and(valid_command)
                    && self.url.is_none()
                    && self.bearer_token_env_var.is_none()
                    && self.env_vars.len() <= 8
                    && self.env_vars.iter().all(|s| environment(s))
                    && self.env_vars.iter().collect::<BTreeSet<_>>().len() == self.env_vars.len(),
                "stdio 仅支持 mcp- 开头的本机程序名及 MCP_ 开头的变量名"
            ),
            Transport::Http => ensure!(
                self.url.as_deref().is_some_and(endpoint)
                    && self.command.is_none()
                    && self.env_vars.is_empty()
                    && self.bearer_token_env_var.as_deref().is_none_or(environment),
                "HTTP 仅支持规范 HTTPS 或回环地址、固定 MCP 端点和 MCP_ 开头的令牌变量名"
            ),
        }
        Ok(())
    }

    pub fn references(&self) -> bool {
        !self.env_vars.is_empty() || self.bearer_token_env_var.is_some()
    }

    pub fn supported(&self, target: Target) -> bool {
        !self.references() || target == Target::Codex
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    pub id: String,
    pub revision: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Program {
    pub path: PathBuf,
    pub sha256: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Install {
    pub server: Server,
    pub enabled: bool,
    pub program: Option<Program>,
}

impl Install {
    fn validate(&self, id: &str, target: Target, serial: u64) -> Result<()> {
        let s = &self.server;
        s.validate()?;
        ensure!(
            s.id == id && s.supported(target) && (1..=serial).contains(&s.revision),
            INVALID
        );
        match (&s.command, &self.program) {
            (Some(cmd), Some(p)) => ensure!(
                p.path.is_absolute()
                    && p.path.to_str().is_some()
                    && p.path.file_name() == Some(cmd.as_ref())
                    && is_hash(&p.sha256),
                INVALID
            ),
            (None, None) => (),
            _ => bail!(INVALID),
        }
        Ok(())
    }

    pub fn public(&self) -> Value {
        json!({"server":self.server,"enabled":self.enabled,
            "program_sha256":self.program.as_ref().map(|p| &p.sha256)})
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Slot {
    pub now: Option<Install>,
    pub previous: Option<Install>,
    pub receipt: Option<String>,
    // Remains set after undo. An old activation cannot be replayed later.
    pub generation: String,
}

impl Slot {
    fn validate(&self, id: &str, target: Target, serial: u64) -> Result<()> {
        ensure!(
            is_hash(&self.generation) && self.receipt.as_deref().is_none_or(is_hash),
            INVALID
        );
        for install in self.now.iter().chain(self.previous.iter()) {
            install.validate(id, target, serial)?;
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pending {
    pub id: String,
    pub next: Slot,
    pub before: String,
    pub after: String,
    pub baseline: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tracker {
    pub root: String,
    pub baseline: String,
    pub last: String,
    pub slots: BTreeMap<String, Slot>,
    pub pending: Option<Pending>,
}

impl Tracker {
    pub fn busy(&self, id: &str) -> bool {
        self.pending.as_ref().is_some_and(|p| p.id == id)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    version: u8,
    serial: u64,
    servers: BTreeMap<String, Server>,
    targets: BTreeMap<Target, Tracker>,
}

impl State {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.version == 1 && self.serial <= MAX_REVISION && self.servers.len() <= MAX_SERVERS,
            INVALID
        );
        for (id, server) in &self.servers {
            server.validate()?;
            ensure!(
                id == &server.id && (1..=self.serial).contains(&server.revision),
                INVALID
            );
        }
        for (target, tracker) in &self.targets {
            ensure!(
                is_hash(&tracker.root) && is_hash(&tracker.baseline) && is_hash(&tracker.last),
                INVALID
            );
            for (id, slot) in &tracker.slots {
                ensure!(self.servers.contains_key(id), INVALID);
                slot.validate(id, *target, self.serial)?;
            }
            if let Some(p) = &tracker.pending {
                ensure!(
                    self.servers.contains_key(&p.id)
                        && is_hash(&p.before)
                        && is_hash(&p.after)
                        && is_hash(&p.baseline),
                    INVALID
                );
                p.next.validate(&p.id, *target, self.serial)?;
            }
        }
        Ok(())
    }
}

pub struct Database {
    _lock: File,
    file: Snapshot,
    state: State,
}

impl Database {
    pub fn open(root: &Path, write: bool) -> Result<Self> {
        let (lock, location) = Location::catalog(root, write)?;
        let file = location.read()?;
        let state = match file.text.as_deref() {
            None => State {
                version: 1,
                serial: 0,
                servers: BTreeMap::new(),
                targets: BTreeMap::new(),
            },
            Some(text) => serde_json::from_str(text).context(INVALID)?,
        };
        state.validate().context(INVALID)?;
        Ok(Self {
            _lock: lock,
            file,
            state,
        })
    }

    pub fn servers(&self) -> impl Iterator<Item = &Server> {
        self.state.servers.values()
    }

    pub fn server(&self, id: &str) -> Result<&Server> {
        self.state
            .servers
            .get(id)
            .context("本机 MCP 目录中没有该服务器")
    }

    pub fn pinned(&self, id: &str, revision: u64) -> Result<&Server> {
        let server = self.server(id)?;
        ensure!(server.revision == revision, STALE);
        Ok(server)
    }

    pub fn tracker(&self, target: Target) -> Tracker {
        self.state.targets.get(&target).cloned().unwrap_or_default()
    }

    pub fn persist(&mut self, target: Target, tracker: Tracker) -> Result<()> {
        self.state.targets.insert(target, tracker);
        self.write()
    }

    fn write(&mut self) -> Result<()> {
        self.state.validate().context(INVALID)?;
        let next = serde_json::to_string(&self.state).context(INVALID)?;
        self.file = self.file.replace(&next)?;
        Ok(())
    }

    pub fn change(&mut self, call: &Call, target: Target, location: &Location) -> Result<Value> {
        // A previous sync may have been interrupted before its final catalog
        // write. Recover the selected app in memory, including on previews.
        if let Some(t) = self.state.targets.get_mut(&target)
            && t.pending.is_some()
            && let Ok(file) = location.read()
        {
            t.observe(&file);
        }
        let (id, after) = if call.capability == "mcp.save" {
            let mut input: Server = parse(call)?;
            input.validate()?;
            let before = self.state.servers.get(&input.id);
            ensure!(before.map_or(0, |s| s.revision) == input.revision, STALE);
            ensure!(
                before.is_some() || self.state.servers.len() < MAX_SERVERS,
                "本机 MCP 目录已满"
            );
            if before != Some(&input) {
                input.revision = self.state.serial + 1;
                ensure!(input.revision <= MAX_REVISION, "版本号超出范围");
            }
            (input.id.clone(), Some(input))
        } else {
            let pin: Pin = parse(call)?;
            self.pinned(&pin.id, pin.revision)?;
            (pin.id, None)
        };
        let before = self.state.servers.get(&id);
        let busy = self.state.targets.values().any(|t| t.busy(&id));
        let active = self
            .state
            .targets
            .values()
            .any(|t| t.slots.get(&id).is_some_and(|s| s.now.is_some()));
        let reason = if busy {
            "pending_sync"
        } else if active && after.is_none() {
            "still_managed"
        } else {
            ""
        };
        let changed = before != after.as_ref();
        let mut report = json!({"id":id, "revision":after.as_ref().or(before).map(|s|s.revision),
            "safe":reason.is_empty(),"reason":reason,"changed":changed && reason.is_empty(),
            "before":before,"after":after,"snapshot":files::digest(&self.state),
            "scope":"local_catalog","verified":false});
        if call.phase == Phase::Apply {
            ensure!(call.preview.as_ref() == Some(&report), STALE);
            ensure!(reason.is_empty(), "请先核对并移除各应用中的受管项");
            if changed {
                if let Some(new) = after {
                    self.state.serial = new.revision;
                    self.state.servers.insert(id, new);
                } else {
                    self.state.servers.remove(&id);
                    for t in self.state.targets.values_mut() {
                        t.slots.remove(&id);
                    }
                    self.state
                        .targets
                        .retain(|_, t| !t.slots.is_empty() || t.pending.is_some());
                }
                self.write()?;
            }
            report["verified"] = json!(true);
        }
        Ok(report)
    }
}
