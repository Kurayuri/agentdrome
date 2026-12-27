//! A browser login does not grant access to the local conversation library.
//! The CLI issues a separate, short-lived grant for one console principal.
//! No access code, conversation, search term or path is written to disk by
//! this access layer. A pending import may live in RAM for up to two minutes.
use crate::{
    host::invalid,
    local::{Principal, token},
};
use agentdrome_contracts::{Audit, Effect, Fault, Invoke, Outcome, now};
use agentdrome_core::{Core, Origin};
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tokio::sync::RwLock;
use uuid::Uuid;

// Offline archives can include tool results and hidden context. They are
// CLI-only and are never included in a browser reading grant.
pub(crate) const MIGRATION: &[&str] = &[
    "session_migration.list",
    "session_migration.backup",
    "session_migration.verify",
    "session_migration.restore",
    "session_migration.prepare",
    "session_migration.socket",
];

pub(crate) const OPERATIONS: &[&str] = &[
    "sessions.search",
    "sessions.read",
    "sessions.export",
    "sessions.storage",
    "sessions.archive",
    "sessions.import",
    "sessions.hide",
];

#[derive(Subcommand, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// Show remaining web access time, without reading any conversations
    Status,
    /// Authorize a local browser for up to 60 minutes. Replaces any old code
    Allow {
        #[arg(long, default_value_t = 15, value_parser = clap::value_parser!(u16).range(1..=60))]
        minutes: u16,
        #[arg(long)]
        apply: bool,
    },
    /// End access and discard pending browser confirmations
    Revoke {
        #[arg(long)]
        apply: bool,
    },
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Status {
        access: String,
    },
    Invoke {
        access: String,
        capability: String,
        input: Value,
    },
    Confirm {
        access: String,
        operation_id: String,
    },
}

struct Grant {
    digest: [u8; 32],
    first: Mutex<Option<Principal>>,
    expires_at: i64,
    deadline: Instant,
    generation: u64,
    id: Uuid,
}

fn forbidden() -> Fault {
    Fault::new(
        "forbidden",
        "会话访问码无效或已过期，请在本机终端重新授权。",
    )
}

impl Grant {
    fn active(&self, generation: u64) -> bool {
        self.generation == generation && now() < self.expires_at && Instant::now() < self.deadline
    }

    fn origin(&self) -> Origin {
        Origin::Scoped {
            id: self.id,
            generation: self.generation,
            until: self.deadline,
        }
    }

    fn verify(&self, supplied: &str, principal: Principal, generation: u64) -> Outcome<()> {
        if supplied.len() != 64
            || !self.active(generation)
            || !bool::from(self.digest.ct_eq(&Sha256::digest(supplied.as_bytes())))
        {
            return Err(forbidden());
        }
        let mut tied = self.first.lock().map_err(|_| forbidden())?;
        if tied.get_or_insert_with(|| principal.clone()) != &principal {
            return Err(forbidden());
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct Library(RwLock<Option<Grant>>);

pub(crate) async fn check_plugin(core: &Core, generation: u64) -> Outcome<()> {
    // Authorization is specific to the reviewed reader, including all of its
    // read and write operations. A registry change invalidates the grant.
    let manifest = core
        .snapshot(vec![])
        .await
        .plugins
        .into_iter()
        .find(|p| p.builtin && p.manifest.id == "reader")
        .ok_or_else(forbidden)?
        .manifest;
    if manifest.permissions != ["session-content"] || !manifest.requires.is_empty() {
        return Err(forbidden());
    }
    let required: Vec<_> = OPERATIONS
        .iter()
        .map(|&name| {
            let effect = match name {
                "sessions.archive" | "sessions.import" | "sessions.hide" => Effect::Write,
                _ => Effect::Read,
            };
            (Invoke::new(name, json!({})).app("codex"), "reader", effect)
        })
        .collect();
    core.admit_local(generation, &required, || Ok(()))
        .await
        .map_err(|_| forbidden())
}

fn record(core: &Core, status: &str) -> Outcome<()> {
    core.store()
        .append(&Audit {
            id: Uuid::new_v4().to_string(),
            operation: None,
            at: now(),
            app: "codex".into(),
            instance: "default".into(),
            plugin: "reader".into(),
            capability: "reader.access".into(),
            status: status.into(),
            message: String::new(),
        })
        .map_err(|_| Fault::new("storage_error", "会话授权变更未能写入本机审计。"))
}

impl Library {
    pub async fn manage(&self, core: &Core, input: Value) -> Outcome<Value> {
        let cmd: Command = serde_json::from_value(input).map_err(|_| invalid())?;
        let mut slot = self.0.write().await;
        let generation = core.generation().await;
        let active = slot.as_ref().filter(|g| g.active(generation));
        let mut result =
            json!({"enabled":active.is_some(),"expires_at":active.map(|g|g.expires_at)});
        let (apply, next) = match cmd {
            Command::Status => return Ok(json!({"status":"ok","result":result})),
            Command::Allow { minutes, apply } => {
                if !(1..=60).contains(&minutes) {
                    return Err(invalid());
                }
                check_plugin(core, generation).await?;
                result = json!({"minutes":minutes,"replaces_previous":active.is_some(),
                    "access_to":"本机 Codex 对话检索、正文、导入导出、归档与隐藏，含消息中的私密信息。只在受信浏览器输入。"});
                (apply, Some(minutes))
            }
            Command::Revoke { apply } => (apply, None),
        };
        if !apply {
            return Ok(json!({"status":"preview","result":result}));
        }
        if let Some(old) = slot.take() {
            core.forget_previews(old.origin()).await;
        }
        record(core, if next.is_some() { "allowed" } else { "revoked" })?;
        if let Some(minutes) = next {
            let access = token();
            let seconds = u64::from(minutes) * 60;
            let expires_at = now() + seconds as i64;
            *slot = Some(Grant {
                digest: Sha256::digest(access.as_bytes()).into(),
                first: Mutex::default(),
                expires_at,
                deadline: Instant::now() + Duration::from_secs(seconds),
                generation,
                id: Uuid::new_v4(),
            });
            result = json!({"enabled":true,"access":access,"expires_at":expires_at});
        } else {
            result = json!({"enabled":false});
        }
        Ok(json!({"status":"ok","result":result}))
    }

    pub async fn web(
        self: &Arc<Self>,
        core: &Arc<Core>,
        principal: Principal,
        data: Value,
    ) -> Outcome<Value> {
        let request: Request = serde_json::from_value(data).map_err(|_| invalid())?;
        if let Request::Confirm { .. } = request {
            // Retain the grant lock in the independent task even if the
            // browser disconnects during a confirmed write.
            let core = core.clone();
            let library = self.clone();
            return tokio::spawn(async move { library.dispatch(&core, principal, request).await })
                .await
                .map_err(|_| Fault::new("outcome_unknown", "请核对本机操作记录后再继续。"))?;
        }
        self.dispatch(core, principal, request).await
    }

    async fn dispatch(
        &self,
        core: &Core,
        principal: Principal,
        request: Request,
    ) -> Outcome<Value> {
        let access = match &request {
            Request::Status { access }
            | Request::Invoke { access, .. }
            | Request::Confirm { access, .. } => access,
        };
        // Revocation serializes with admitted operations.
        let slot = self.0.read().await;
        let grant = slot.as_ref().ok_or_else(forbidden)?;
        grant.verify(access, principal, core.generation().await)?;
        let origin = grant.origin();
        let mut result = match request {
            Request::Status { .. } => json!({"status":"ok","result":{"enabled":true}}),
            Request::Invoke {
                capability, input, ..
            } => {
                if !OPERATIONS.contains(&capability.as_str()) {
                    return Err(forbidden());
                }
                let mut req = Invoke::new(capability, input).app("codex");
                req.expected_plugin = Some("reader".into());
                json!(core.invoke(req, origin).await?)
            }
            Request::Confirm { operation_id, .. } => {
                json!(core.confirm(&operation_id, origin).await?)
            }
        };
        if !grant.active(core.generation().await) {
            return Err(forbidden());
        }
        result["expires_at"] = json!(grant.expires_at);
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separate_wall_and_monotonic_deadlines_and_principal_binding() {
        let code = token();
        let mut permit = Grant {
            digest: Sha256::digest(code.as_bytes()).into(),
            first: Mutex::default(),
            expires_at: now() + 300,
            deadline: Instant::now() + Duration::from_secs(300),
            generation: 7,
            id: Uuid::new_v4(),
        };
        let device = Principal::Device("device-a".into());
        assert!(permit.verify(&token(), Principal::Temporary, 7).is_err());
        assert!(permit.verify(&code, Principal::Temporary, 6).is_err());
        assert!(permit.verify(&code, device.clone(), 7).is_ok());
        assert!(
            permit
                .verify(&code, Principal::Device("device-b".into()), 7)
                .is_err()
        );
        permit.expires_at = now();
        assert!(permit.verify(&code, device.clone(), 7).is_err());
        permit.expires_at = now() + 300;
        permit.deadline = Instant::now();
        assert!(permit.verify(&code, device, 7).is_err());
    }
}
