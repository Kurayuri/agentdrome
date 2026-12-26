//! Derive private CLI profile locations without ever reading or copying OAuth material.
use crate::account;
use crate::provider::Provider;
use agentdrome_plugin_sdk::{Call, Context};
use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

pub struct Native {
    id: String,
    home: PathBuf,
}

impl Native {
    pub fn home(&self) -> &std::path::Path {
        &self.home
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
        let home = ctx.data_dir().join(format!("account-{hash}"));
        ensure!(
            home.is_absolute() && !home.is_symlink(),
            "invalid native profile directory"
        );
        Ok(Self {
            id: id.into(),
            home,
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
        if call.app == "agy" {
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
        value["message"] = json!(if call.app == "agy" {
            "独立目录不能保证隔离系统钥匙串。请在本机运行命令，核对当前登录账号。"
        } else {
            "此账号使用独立 CODEX_HOME。请在本机通过官方 CLI 确认或完成授权。"
        });
        value
    }

    pub fn login(&self, app: &str) -> Value {
        let args = if app == "codex" { " -- login" } else { "" };
        let command = format!("agentdrome launch {app} --account {}{args}", self.id);
        json!({"app":app,"account_id":self.id,"status":"action_required","command":command,
        "scope":"managed_cli","message":if app=="codex" {
            "请在本机终端执行，按官方提示完成登录。仅使用此账号的独立 CODEX_HOME。"
        } else {
            "请在本机终端启动 agy，核对实际登录账号。此目录可能共享系统钥匙串。"
        }})
    }
}
