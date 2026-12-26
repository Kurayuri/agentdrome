//! The local intent contains identifiers and revisions, never native data.
use agentdrome_plugin_sdk::{Context, valid_id};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use uuid::Uuid;

pub const MAX_ITEMS: usize = 32;
pub const MAX_REV: u64 = (1 << 53) - 1;
pub type Check<T> = Result<T, &'static str>;

pub fn input<T: DeserializeOwned>(v: &Value) -> Result<T> {
    serde_json::from_value(v.clone()).map_err(|_| anyhow::anyhow!("项目输入格式错误，请核对字段"))
}

pub fn digest(v: &impl Serialize) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(v).expect("JSON data"))
    )
}

pub fn hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Provider,
    Instance,
    Mcp,
    Skill,
    Prompt,
}

impl Kind {
    pub fn valid(self, id: &str) -> bool {
        if !valid_id(id)
            || ["sk-", "ghp_", "github_pat_", "xoxb-"]
                .iter()
                .any(|s| id.starts_with(s))
        {
            return false;
        }
        match self {
            Self::Provider | Self::Instance => {
                Uuid::parse_str(id).is_ok_and(|u| u.to_string() == id && !u.is_nil())
            }
            Self::Mcp => {
                id.len() <= 40
                    && id.as_bytes()[0].is_ascii_lowercase()
                    && id
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_-".contains(&c))
            }
            Self::Skill | Self::Prompt => {
                id.len() <= 64
                    && id.split('-').all(|p| {
                        !p.is_empty()
                            && p.bytes()
                                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                    })
            }
        }
    }

    pub fn native(self) -> bool {
        matches!(self, Self::Provider | Self::Instance)
    }

    pub fn scope(self) -> &'static str {
        match self {
            Self::Mcp => "default_client",
            Self::Skill | Self::Prompt => "user",
            Self::Instance => "explicit_instance",
            Self::Provider => "manual",
        }
    }

    pub fn deps(self) -> [&'static str; 4] {
        match self {
            Self::Mcp => ["mcp.list", "mcp.plan", "mcp.sync", "mcp.rollback"],
            Self::Prompt | Self::Skill => [
                "resources.list",
                "resources.plan",
                "resources.set",
                "resources.rollback",
            ],
            _ => unreachable!("native settings require separate user action"),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Key {
    pub kind: Kind,
    pub id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub kind: Kind,
    pub id: String,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

impl Item {
    pub fn matches(&self, key: &Key) -> bool {
        self.kind == key.kind && self.id == key.id
    }

    // One provider, one explicit launch preset, one entry per server.
    // Prompts and skills share their catalog's ID namespace.
    pub fn slot(&self) -> (Kind, &str) {
        match self.kind {
            Kind::Provider | Kind::Instance => (self.kind, ""),
            Kind::Mcp => (Kind::Mcp, &self.id),
            _ => (Kind::Skill, &self.id),
        }
    }

    pub fn valid(&self) -> bool {
        self.kind.valid(&self.id)
            && (1..=MAX_REV).contains(&self.revision)
            && self.enabled.is_some() != self.kind.native()
    }

    pub fn request(&self) -> Value {
        let enabled = self.enabled.expect("configurable item");
        if self.kind == Kind::Mcp {
            json!({"id":self.id,"revision":self.revision,"action":if enabled {"enable"} else {"disable"}})
        } else {
            json!({"id":self.id,"revision":self.revision,"enabled":enabled})
        }
    }
}

pub fn validate(items: &[Item], workspace: bool) -> Result<()> {
    let mut slots = BTreeSet::new();
    ensure!(
        items.len() <= MAX_ITEMS
            && items.iter().all(|i| i.valid()
                && (workspace || i.kind != Kind::Instance)
                && slots.insert(i.slot())),
        "项目条目重复或无效，受管实例只能保存在工作区"
    );
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Owner {
    pub id: String,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
}

impl Owner {
    pub fn resolve(ctx: &Context, capability: &str) -> Check<Self> {
        let row = &ctx.resolutions().ok_or("missing_access")?[capability];
        let owner = Self {
            id: row["id"].as_str().ok_or("missing_access")?.to_owned(),
            version: row["version"].as_str().ok_or("missing_access")?.to_owned(),
            digest: serde_json::from_value(row["digest"].clone()).map_err(|_| "invalid_owner")?,
        };
        owner.valid().then_some(owner).ok_or("invalid_owner")
    }
    pub fn valid(&self) -> bool {
        valid_id(&self.id)
            && (1..=96).contains(&self.version.len())
            && self
                .version
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._+-".contains(&c))
            && self.digest.as_deref().is_none_or(hash)
    }
    pub fn require(&self, ctx: &Context, capabilities: &[&str]) -> Check<()> {
        for name in capabilities {
            if Self::resolve(ctx, name)? != *self {
                return Err("owner_changed");
            }
        }
        Ok(())
    }
}
