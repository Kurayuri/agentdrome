//! Local terminal handoff for one verified restored thread. The migration
//! plugin selects neither the executable nor the command or environment.
use super::LaunchPlan;
use crate::{client::Client, host::invalid};
use agentdrome_contracts::{Audit, Fault, Invoke, Outcome, now};
use agentdrome_core::Core;
use anyhow::{Context, Result, ensure};
use clap::Args;
use rustix::process::geteuid;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, File, Metadata},
    io::{self, IsTerminal},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
};
use uuid::Uuid;

#[derive(Args)]
pub struct Selection {
    /// Digest of the restored copy, never a path
    #[arg(long)]
    restore_id: String,
    /// One specific thread in that copy
    #[arg(long)]
    session_id: String,
    /// Bind the terminal handoff to exactly the plan shown in the preview
    #[arg(long, requires = "apply")]
    expect: Option<String>,
    #[arg(long, requires = "expect")]
    apply: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    restore_id: String,
    session_id: String,
    expect: Option<String>,
}

fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
}

impl Target {
    fn valid(&self) -> bool {
        digest(&self.restore_id)
            && Uuid::parse_str(&self.session_id)
                .is_ok_and(|id| !id.is_nil() && id.to_string() == self.session_id)
            && self.expect.as_deref().is_none_or(digest)
    }
    fn home(&self, dir: &Path) -> PathBuf {
        dir.join("data/session-migration/restored")
            .join(&self.restore_id)
            .join("codex")
    }
    fn approved(&self, value: &Value) -> bool {
        value["restore_id"] == self.restore_id
            && value["session_id"] == self.session_id
            && value["revision"].as_str().is_some_and(digest)
            && value["archived"] == false
            && value["ready"] == true
            && value["started"] == false
            && value["turn_sent"] == false
    }
}

// Reopening a terminal may follow a service restart. Bind stable filesystem
// identities, not ephemeral process IDs. Do not read any login content.
fn directory(path: &Path, private: bool) -> Result<(File, Value)> {
    ensure!(
        path.is_absolute() && path.canonicalize()? == path,
        "请使用无链接的真实绝对目录"
    );
    let fd = File::from(rustix::fs::openat2(
        rustix::fs::CWD,
        path,
        rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
        rustix::fs::ResolveFlags::NO_SYMLINKS,
    )?);
    let md = fd.metadata()?;
    ensure!(
        md.uid() == geteuid().as_raw() && (!private || md.mode() & 0o077 == 0),
        "请核对项目归属和恢复目录权限"
    );
    Ok((fd, json!([md.dev(), md.ino(), md.mode()])))
}

fn stamp(md: &Metadata) -> Value {
    json!([
        md.dev(),
        md.ino(),
        md.mode(),
        md.uid(),
        md.len(),
        md.mtime(),
        md.mtime_nsec(),
        md.ctime(),
        md.ctime_nsec()
    ])
}

fn local_file(path: &Path, private: bool) -> Result<Value> {
    match fs::symlink_metadata(path) {
        Ok(md) => {
            ensure!(
                md.is_file()
                    && md.nlink() == 1
                    && md.uid() == geteuid().as_raw()
                    && md.mode() & (if private { 0o7177 } else { 0o7133 }) == 0,
                "请核对隔离目录下的登录与配置文件"
            );
            Ok(stamp(&md))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Value::Null),
        Err(error) => Err(error.into()),
    }
}

struct Handoff {
    description: Value,
    identity: Value,
    project: File,
}

fn handoff(target: &Target, dir: &Path, launch: &LaunchPlan) -> Result<Handoff> {
    let info = &launch.profile;
    ensure!(
        target.valid() && target.approved(info),
        "请核对未归档的会话与恢复副本"
    );
    let home = target.home(dir);
    let path = Path::new(info["project"].as_str().context("会话没有项目目录")?);
    let (project, workspace) =
        directory(path, false).context("目标项目不存在或不受当前用户控制，请先完成路径映射")?;
    let (_, instance) = directory(&home, true)?;
    let binary = &launch.binary;
    let md = fs::symlink_metadata(binary)?;
    ensure!(
        binary.is_absolute()
            && binary.canonicalize()? == *binary
            && md.is_file()
            && (md.uid() == geteuid().as_raw() || md.uid() == 0)
            && md.mode() & 0o7022 == 0
            && md.mode() & 0o111 != 0,
        "请核对宿主配置的 Codex 程序、所有者和写权限"
    );
    rustix::fs::accessat(
        rustix::fs::CWD,
        binary,
        rustix::fs::Access::EXEC_OK,
        rustix::fs::AtFlags::EACCESS,
    )
    .context("当前用户无法执行宿主配置的 Codex 程序")?;
    let auth = local_file(&home.join("auth.json"), true)?;
    let config = local_file(&home.join("config.toml"), false)?;
    let mut description = json!({"session_id":target.session_id,"restore_id":target.restore_id,
        "project":path,"provider":info["provider"],"parent_id":info["parent_id"],"revision":info["revision"],
        "binary":binary,"codex_home":home,"args":["resume",target.session_id],
        "has_login_file":!auth.is_null(),"has_config_file":!config.is_null(),
        "started":false,"turn_sent":false,
        "message":"只在交互终端打开所选恢复副本。请先核对工作区、登录和提供方。映射只更新会话元数据，不会代填凭据或自动发送消息。"});
    let input = serde_json::to_vec(&(
        "session-resume-v1",
        &description,
        workspace,
        &instance,
        stamp(&md),
        auth,
        config,
    ))?;
    description["expect"] = json!(format!("{:x}", Sha256::digest(input)));
    Ok(Handoff {
        description,
        identity: instance,
        project,
    })
}

pub async fn prepare(core: &Core, params: Value) -> Outcome<Value> {
    let target: Target = serde_json::from_value(params).map_err(|_| invalid())?;
    if !target.valid() {
        return Err(invalid());
    }
    let request = Invoke::new(
        "session_migration.prepare",
        json!({"restore_id":target.restore_id,"session_id":target.session_id}),
    )
    .app("codex");
    let generation = core.generation().await;
    let info = core
        .builtin_query(&request, "session-migration", generation)
        .await?;
    if !target.approved(&info) {
        return Err(Fault::new(
            "not_ready",
            "仅可在本机明确选择已核实、未归档的恢复会话。",
        ));
    }
    let value = super::launch_plan("codex", info)?;
    if let Some(expect) = &target.expect {
        let launch = serde_json::from_value(value.clone()).map_err(|_| invalid())?;
        let approval = handoff(&target, core.store().home(), &launch)
            .map_err(|_| Fault::new("invalid_target", "请核对本机程序、目标目录和恢复副本。"))?;
        if approval.description["expect"] != *expect {
            return Err(Fault::new("conflict", "启动计划已经变化，请重新预演。"));
        }
        core.admit_local(
            generation,
            &[(
                request,
                "session-migration",
                agentdrome_contracts::Effect::Read,
            )],
            || {
                core.store()
                    .append(&Audit {
                        id: Uuid::new_v4().to_string(),
                        operation: None,
                        at: now(),
                        app: "codex".into(),
                        instance: "default".into(),
                        plugin: "session-migration".into(),
                        capability: "session_migration.resume".into(),
                        status: "approved".into(),
                        message: String::new(),
                    })
                    .map_err(|_| Fault::new("storage_error", "无法记录本机续跑授权。"))
            },
        )
        .await?;
    }
    Ok(value)
}

impl Selection {
    pub async fn run(self, client: Client, dir: &Path) -> Result<Option<Value>> {
        let target = Target {
            restore_id: self.restore_id,
            session_id: self.session_id,
            expect: self.expect,
        };
        ensure!(
            target.valid() && self.apply == target.expect.is_some(),
            "请指定恢复摘要、会话 ID 及匹配的预演标识"
        );
        // Serialize before the host inspects the archive or audits approval.
        // A previous client might still be writing its final checkpoint.
        let lock = if self.apply {
            ensure!(
                io::stdin().is_terminal() && io::stdout().is_terminal(),
                "请在本机交互终端中确认，不能通过管道续跑"
            );
            let (file, identity) = directory(&target.home(dir), true)?;
            file.try_lock().context("此恢复副本已在使用中")?;
            Some((file, identity))
        } else {
            None
        };
        let launch: LaunchPlan =
            serde_json::from_value(client.rpc("session-resume", json!(target)).await?)?;
        let plan = handoff(&target, dir, &launch)?;
        let Some(expect) = target.expect.as_ref() else {
            return Ok(Some(json!({"status":"preview","result":plan.description})));
        };
        ensure!(
            plan.description["expect"] == *expect,
            "配置或目录已变化，请重新预演"
        );
        let (guard, identity) = lock.context("未锁定隔离目录")?;
        ensure!(identity == plan.identity, "隔离目录已被更换，请重新预演");
        drop(client);
        // Pin cwd to the inspected directory, even if its pathname changes.
        // Only ordinary terminal settings cross into this isolated profile.
        use std::os::fd::AsRawFd;
        let mut cmd = Command::new(launch.binary);
        cmd.env_clear()
            .current_dir(format!("/proc/self/fd/{}", plan.project.as_raw_fd()))
            .arg("resume")
            .arg(&target.session_id)
            .env("CODEX_HOME", target.home(dir));
        for key in [
            "HOME",
            "PATH",
            "USER",
            "SHELL",
            "LANG",
            "LC_ALL",
            "LC_CTYPE",
            "TERM",
            "COLORTERM",
            "TERM_PROGRAM",
            "TZ",
        ] {
            if let Some(value) = env::var_os(key) {
                cmd.env(key, value);
            }
        }
        let status = cmd.status().context("未能启动本机 Codex")?;
        drop(guard);
        ensure!(status.success(), "Codex 已退出，请在本机检查登录和会话状态");
        Ok(None)
    }
}
