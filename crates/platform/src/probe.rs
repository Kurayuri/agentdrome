//! Two fixed local jobs. This layer never chooses an account, installs a
//! program or grants permission to run. The host must verify the default
//! account and reserve its approved attempt immediately before spawn.
mod identity;
mod running;
#[cfg(test)]
mod tests;

use crate::command;
use anyhow::{Result, ensure};
use identity::Resolved;
pub use running::{Cancellation, Running};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fs::Permissions, os::unix::fs::PermissionsExt, process::Command, time::Instant};
use tempfile::Builder;

const PROMPT: &str = "Reply only OK. Do not use tools.";
const SEARCH: &str = "/usr/local/bin:/usr/bin:/bin";
const CHANGED: &str = "本机程序或默认目录已变化，请重新核对并授权";

/// Serializable approval inputs contain no paths, raw environment or argv.
/// A deserialized value can only constrain a fresh, local resolution.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Native {
    fingerprint: bool,
    codex_sha256: String,
    lmfpd_sha256: Option<String>,
    environment_sha256: String,
}

impl Native {
    /// No subprocess, credential access, temporary files or account changes.
    pub fn resolve(fingerprint: bool) -> Result<Self> {
        Ok(Resolved::load(fingerprint)?.native)
    }

    fn checked(&self) -> Result<Resolved> {
        let current = Resolved::load(self.fingerprint)?;
        ensure!(&current.native == self, CHANGED);
        Ok(current)
    }

    /// Only for a local approval prompt. Never publish these paths to peers.
    pub fn local_programs(&self) -> Result<Value> {
        let current = self.checked()?;
        Ok(json!({"codex":current.codex.path, "lmfpd":current.lmfpd.map(|p|p.path)}))
    }

    pub fn valid_model(model: &str) -> bool {
        model.len() <= 160
            && model
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            && !model
                .get(..3)
                .is_some_and(|s| s.eq_ignore_ascii_case("sk-"))
            && !model.contains("..")
            && model
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    }

    /// Start exactly one fixed job. Failure after launch may still be billable.
    /// No caller-provided executable, configuration, cwd, prompt or extra flags.
    pub fn spawn(&self, model: &str) -> Result<Running> {
        ensure!(Self::valid_model(model), "请指定单个有效的模型 ID");
        let current = self.checked()?;
        let dir = Builder::new()
            .prefix("agentdrome-probe-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in("/tmp")?;
        let mut cmd = Command::new(&current.lmfpd.as_ref().unwrap_or(&current.codex).path);
        cmd.env_clear()
            .env("PATH", SEARCH)
            .env("LANG", "C.UTF-8")
            .env("HOME", &current.home)
            .env("CODEX_HOME", &current.profile)
            .env("TMPDIR", dir.path())
            .current_dir(dir.path());
        let report = if self.fingerprint {
            let file = Builder::new()
                .prefix("report-")
                .suffix(".json")
                .tempfile_in(dir.path())?;
            cmd.args(["--codex-cli", "--codex-cli-path"])
                .arg(&current.codex.path)
                .args([
                    "-m",
                    model,
                    "--count",
                    "1",
                    "-p",
                    "1",
                    "-n",
                    "1",
                    "-r",
                    "0",
                    "--no-update-check",
                    "--json",
                    "--output",
                ])
                .arg(file.path());
            Some(file)
        } else {
            cmd.args([
                "exec",
                "--ephemeral",
                "--skip-git-repo-check",
                "--sandbox",
                "read-only",
                "--model",
                model,
                PROMPT,
            ]);
            None
        };
        current.check_paths()?;
        // detached creates a dedicated process group and nulls all stdio.
        let started = Instant::now();
        let child = command::detached(&mut cmd)?;
        Ok(Running::new(child, dir, report, started))
    }
}
