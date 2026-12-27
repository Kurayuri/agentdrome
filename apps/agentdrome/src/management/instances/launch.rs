//! Pin the reviewed executable and the exact account and workspace roots.
//! No path, argv, environment map or shell syntax comes from a Web request.
use super::{
    APP, Context, Outcome, Route,
    catalog::{Instance, workspaces},
    changed, invalid, storage,
};
use crate::native::profile::Selection;
use agentdrome_contracts::{Effect, Fault, Invoke};
use agentdrome_native_spec::lookup;
use agentdrome_platform::{command::configured, launch::account_dir};
use rustix::process::geteuid;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    env,
    fs::{self, File},
    io::ErrorKind,
    os::unix::{fs::MetadataExt, io::AsRawFd},
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::process::Command;

pub(super) const DISABLED: &[&str] = &[
    "shell_tool",
    "unified_exec",
    "shell_snapshot",
    "hooks",
    "apps",
    "plugins",
    "remote_plugin",
    "multi_agent",
    "code_mode",
    "code_mode_host",
    "computer_use",
    "browser_use",
    "image_generation",
];

#[derive(Serialize, PartialEq, Eq)]
pub(super) struct Binary {
    pub path: PathBuf,
    stamp: (u64, u64, u64, i64, i64),
}

impl Binary {
    pub fn resolve() -> Outcome<Self> {
        let spec = lookup(APP).ok_or_else(invalid)?;
        let path = configured(spec.program, spec.binary_env)
            .ok_or_else(|| Fault::new("unavailable", "目标未安装 Codex 客户端"))?;
        Self::inspect(path)
    }

    pub fn inspect(path: PathBuf) -> Outcome<Self> {
        let meta = path.symlink_metadata().map_err(|_| changed())?;
        if !path.is_absolute()
            || !meta.is_file()
            || meta.mode() & 0o111 == 0
            || meta.mode() & 0o6022 != 0
            || ![0, geteuid().as_raw()].contains(&meta.uid())
            || fs::canonicalize(&path).as_ref().ok() != Some(&path)
        {
            return Err(changed());
        }
        let stamp = (
            meta.dev(),
            meta.ino(),
            meta.len(),
            meta.ctime(),
            meta.ctime_nsec(),
        );
        Ok(Self { path, stamp })
    }
}

pub(super) fn adapter(record: &Instance) -> (Invoke, &'static str, Effect) {
    let req = Invoke::new(
        "runtime.launch",
        json!({"account_id":record.settings.account_id}),
    )
    .app(APP);
    (req, "codex", Effect::Read)
}

pub(super) fn check_config(home: &Path, project: &Path) -> Outcome<()> {
    // Do not start from an account or project that supplies its own startup
    // commands. The effective config is checked again over stdio.
    for path in [
        home.join("config.toml"),
        home.join("hooks.json"),
        project.join(".codex/config.toml"),
        project.join(".codex/hooks.json"),
    ] {
        if !path
            .symlink_metadata()
            .is_err_and(|e| e.kind() == ErrorKind::NotFound)
        {
            return Err(Fault::new(
                "conflict",
                "请使用无自定义启动脚本和配置的受管账号与工作目录",
            ));
        }
    }
    Ok(())
}

fn profile(ctx: &Context<'_>, record: &Instance) -> Outcome<PathBuf> {
    let spec = lookup(APP).ok_or_else(invalid)?;
    let dir = ctx.app.core.store().home();
    let id = record.settings.account_id.to_string();
    let home = account_dir(&dir.join("data").join(spec.owner), &id);
    let selected = json!({"mode":"account","account_id":id,"home":home});
    Selection::parse(spec, dir, selected, Some(&id), None).map_err(|_| changed())?;
    if !home.is_dir() {
        return Err(changed());
    }
    check_config(&home, &record.project.path)?;
    Ok(home)
}

pub(super) struct Launch {
    pub binary: Binary,
    pub directory: File,
    pub home: PathBuf,
}

impl Launch {
    pub fn inspect(ctx: &Context<'_>, record: &Instance) -> Outcome<Self> {
        let directory = workspaces(ctx)?.open(&record.settings.workspace, &record.project)?;
        let home = profile(ctx, record)?;
        Ok(Self {
            binary: Binary::resolve()?,
            directory,
            home,
        })
    }

    pub fn guard(&self) -> Value {
        json!(self.binary)
    }

    pub fn command(&self, model: Option<&str>, route: Option<&dyn Route>) -> Outcome<Command> {
        if Binary::inspect(self.binary.path.clone())? != self.binary {
            return Err(changed());
        }
        let home = route.map_or(self.home.as_path(), |r| r.home());
        let meta = home.symlink_metadata().map_err(|_| changed())?;
        if !meta.is_dir()
            || meta.mode() & 0o077 != 0
            || meta.uid() != geteuid().as_raw()
            || fs::canonicalize(home).as_deref().ok() != Some(home)
            || !home.is_absolute()
            || route.is_some() && home == self.home
        {
            return Err(changed());
        }
        let path = env::var_os("PATH").unwrap_or_default();
        let path = env::join_paths(env::split_paths(&path).filter(|p| p.is_absolute()))
            .map_err(storage)?;
        let mut cmd = Command::new(&self.binary.path);
        cmd.env_clear()
            .env("HOME", home)
            .env("CODEX_HOME", home)
            .env("PATH", path)
            .env("LANG", "C.UTF-8");
        if let Some(profile) = route {
            profile.check()?;
            profile.configure(&mut cmd)?;
        }
        cmd.args([
            "app-server",
            "--listen",
            "stdio://",
            "-c",
            r#"cli_auth_credentials_store="file""#,
            "-c",
            r#"approval_policy="never""#,
            "-c",
            r#"sandbox_mode="read-only""#,
            "-c",
            r#"web_search="disabled""#,
        ]);
        if let Some(model) = model.filter(|_| route.is_none()) {
            agentdrome_platform::launch::validate_model(model).map_err(|_| invalid())?;
            cmd.arg("-c").arg(format!(r#"model="{model}""#));
        }
        for flag in DISABLED {
            cmd.args(["--disable", flag]);
        }
        cmd.current_dir(format!("/proc/self/fd/{}", self.directory.as_raw_fd()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .kill_on_drop(true);
        Ok(cmd)
    }
}
