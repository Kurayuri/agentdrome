//! Derive private CLI profile locations without ever reading or copying OAuth material.
use crate::account;
use crate::provider::Provider;
use agentdrome_native_spec::{Adapter, Identity};
use agentdrome_plugin_sdk::{Call, Context};
use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

pub struct Native {
    spec: &'static Adapter,
    id: String,
    home: PathBuf,
    revision: Option<u64>,
}

impl Native {
    pub fn home(&self) -> &std::path::Path {
        &self.home
    }

    pub fn revision(&self) -> Option<u64> {
        self.revision
    }

    pub fn selected(ctx: &mut Context, call: &Call) -> Result<Option<Self>> {
        let Some(value) = call.input.get("account_id") else {
            return Ok(None);
        };
        ensure!(
            call.instance == "default",
            "selected account is only available in the CLI"
        );
        let id = value.as_str().context("missing account ID")?;
        Ok(Some(Self::lookup(ctx, &call.app, id)?))
    }

    pub(crate) fn lookup(ctx: &mut Context, app: &str, id: &str) -> Result<Self> {
        ensure!(uuid::Uuid::parse_str(id).is_ok(), "invalid account ID");
        let metadata = ctx.call("account.get", json!({"id":id}))?;
        Self::from_metadata(ctx, app, id, &metadata)
    }

    pub(crate) fn from_metadata(
        ctx: &Context,
        app: &str,
        id: &str,
        metadata: &Value,
    ) -> Result<Self> {
        ensure!(
            uuid::Uuid::parse_str(id).is_ok()
                && metadata["app"] == app
                && metadata["id"] == id
                && metadata["kind"] == "native"
                && metadata["custody"] == "local",
            "select a local native account for this application"
        );
        let hash = format!("{:x}", Sha256::digest(id.as_bytes()));
        let home = crate::managed::profiles(ctx, app)?.join(format!("account-{hash}"));
        ensure!(
            home.is_absolute() && !home.is_symlink(),
            "invalid native profile directory"
        );
        Ok(Self {
            spec: crate::spec(app)?,
            id: id.into(),
            home,
            revision: metadata["revision"].as_u64().filter(|v| *v > 0),
        })
    }

    pub fn for_provider(ctx: &mut Context, provider: &Provider) -> Result<Self> {
        ensure!(provider.protocol == "native", "expected native credentials");
        Self::lookup(ctx, &provider.app, &provider.account_id)
    }

    pub fn launch_with(&self, provider: &Provider) -> Value {
        let mut value = self.launch();
        value["model"] = json!(provider.model);
        value
    }

    pub fn launch(&self) -> Value {
        json!({"mode":"account","account_id":self.id,"home":self.home})
    }

    pub fn status(
        &self,
        call: &Call,
        probe: impl FnOnce(&std::path::Path) -> Option<bool>,
    ) -> Value {
        let mut warnings = Vec::new();
        if self.spec.identity == Identity::SharedKeyring {
            warnings.push("system_keyring_may_be_shared");
        }
        let state = if !self.home.is_dir() {
            "unavailable"
        } else {
            match probe(&self.home) {
                Some(true) => "authenticated",
                Some(false) => "signed_out",
                None => {
                    warnings.push("cli_session_unverified");
                    "unknown"
                }
            }
        };
        let mut value = account(
            &call.app,
            &call.instance,
            "managed_cli",
            state,
            "native",
            warnings,
        );
        value["account_id"] = json!(self.id);
        value["command"] = self.login(&call.app)["command"].clone();
        value["message"] = json!(match self.spec.identity {
            Identity::SharedKeyring =>
                "独立目录不能保证隔离系统钥匙串。请在本机运行命令，核对当前登录账号。".to_owned(),
            Identity::Workspace => format!(
                "此账号使用独立 {}。请在本机通过官方 CLI 确认或完成授权。",
                self.spec.home_env
            ),
            Identity::MatchedAccount => format!(
                "此账号使用独立 {}。请在本机核对登录身份。",
                self.spec.home_env
            ),
        });
        value
    }

    pub fn login(&self, app: &str) -> Value {
        if self.spec.app != app {
            return json!({"status":"unavailable"});
        }
        let args = if self.spec.login_args.is_empty() {
            String::new()
        } else {
            format!(" -- {}", self.spec.login_args.join(" "))
        };
        let command = format!("agentdrome launch {app} --account {}{args}", self.id);
        let message = match self.spec.identity {
            Identity::Workspace => format!("在目标节点的终端执行命令，按官方提示登录此账号的独立 {}。完成后在同一节点核实工作区。不会切换默认登录。", self.spec.home_env),
            Identity::SharedKeyring => "在目标节点的终端执行命令，在官方客户端中登录并核对实际账号。此目录可能共享系统钥匙串，登录可能影响其他实例。".to_owned(),
            Identity::MatchedAccount => format!("在目标节点的终端执行命令，登录此账号的独立 {}。完成后在同一节点核对账号。不会切换默认登录。", self.spec.home_env),
        };
        let mut guide = json!({"app":app,"account_id":self.id,"status":"action_required","command":command,
        "scope":"managed_cli","message":message});
        if let Some(revision) = self.revision {
            guide["account_revision"] = json!(revision);
        }
        guide
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentdrome_native_spec::ADAPTERS;
    use uuid::Uuid;

    #[test]
    fn launch_and_login_are_bound_to_a_reviewed_profile() {
        let temp = tempfile::tempdir().unwrap();
        let ctx = Context::for_test(temp.path());
        let id = Uuid::new_v4().to_string();
        for spec in ADAPTERS {
            let metadata =
                json!({"app":spec.app, "id":id, "kind":"native", "custody":"local", "revision":3});
            let profile = Native::from_metadata(&ctx, spec.app, &id, &metadata).unwrap();
            assert_eq!(profile.home().parent(), Some(temp.path()));
            assert!(!profile.home().exists());
            assert_eq!(profile.launch()["account_id"], id);
            assert_eq!(profile.login(spec.app)["account_revision"], 3);
            assert!(profile.login("unregistered").get("command").is_none());
            let login = profile.login(spec.app);
            let command = login["command"].as_str().unwrap();
            assert!(command.starts_with(&format!("agentdrome launch {} --account {id}", spec.app)));
            assert_eq!(command.ends_with(" -- login"), !spec.login_args.is_empty());
            let schema = crate::instances::edit_schema(spec.app);
            let hint = schema["properties"]["args"]["description"]
                .as_str()
                .unwrap();
            for flag in ["--model", "--sandbox", "--no-alt-screen", "--effort"] {
                assert_eq!(hint.contains(flag), spec.option(flag).is_some());
            }
        }
    }
}
