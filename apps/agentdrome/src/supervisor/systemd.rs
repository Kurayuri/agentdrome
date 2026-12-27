//! Restrict every operation to this deployment's generated user unit. Read
//! the loaded fragment and drop-ins, not just the on-disk marker. The normal
//! service CLI and this module share the unit name and rollout exclusion lock.
use super::{
    Deployment,
    model::{Intent, Unit, UnitState},
};
use crate::cli::{
    guard_user_unit,
    service::{Unit as FileUnit, quoted, render_for},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::BTreeMap,
    env, fs,
    io::Write,
    os::unix::fs::MetadataExt,
    path::Path,
    process::{Stdio, id},
    time::Duration,
};
use tokio::{process::Command, time::timeout};

async fn run(tool: &str, args: &[&str]) -> Result<String> {
    let mut command = Command::new(tool);
    if tool == "systemctl" {
        command.args(["--user", "--no-pager", "--no-ask-password"]);
    }
    let result = timeout(
        Duration::from_secs(4),
        command
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await??;
    ensure!(
        result.status.success() && result.stdout.len() <= 65_536,
        "user manager unavailable"
    );
    Ok(String::from_utf8(result.stdout)?)
}

async fn linger() -> Option<bool> {
    let uid = rustix::process::geteuid().as_raw().to_string();
    match run(
        "loginctl",
        &["show-user", &uid, "--property=Linger", "--value"],
    )
    .await
    .ok()?
    .trim()
    {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    }
}

fn generated(launch: &Deployment, unit: &FileUnit) -> Result<String> {
    let exe = env::current_exe()?;
    let actual = fs::metadata("/proc/self/exe")?;
    let installed = exe.symlink_metadata()?;
    ensure!(
        installed.is_file() && installed.dev() == actual.dev() && installed.ino() == actual.ino(),
        "installation changed"
    );
    let mut command = format!(
        ":{} --home {} serve --supervise --under-systemd --port {}",
        quoted(&exe)?,
        quoted(&launch.home)?,
        launch.port
    );
    if let Some(addr) = launch.peers {
        command.push_str(&format!(" --peer-listen {addr}"));
    }
    if let Some(web) = launch.web.as_ref() {
        command.push_str(&format!(" --web-dir {}", quoted(web)?));
    }
    // Only deployment configuration may survive the handoff. Never serialize
    // session tokens, a signing key, or arbitrary environment variables.
    let mut settings = String::new();
    for variable in [
        "AGENTDROME_CONSOLE_ORIGIN",
        "AGENTDROME_RELEASES",
        "AGENTDROME_RELEASE_KEY",
    ] {
        let Some(value) = env::var_os(variable) else {
            continue;
        };
        let value = value.to_str().context("invalid deployment setting")?;
        ensure!(
            !value.chars().any(char::is_control),
            "invalid deployment setting"
        );
        if variable == "AGENTDROME_CONSOLE_ORIGIN" {
            ensure!(value.starts_with("https://"), "invalid console origin");
        }
        if variable == "AGENTDROME_RELEASE_KEY" {
            use base64::{Engine, engine::general_purpose::STANDARD};
            ensure!(
                STANDARD.decode(value)?.len() == 32,
                "invalid release public key"
            );
        }
        let escaped = value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%");
        settings.push_str(&format!("Environment=\"{variable}={escaped}\"\n"));
    }
    Ok(unit.marked(&format!("[Unit]\nDescription=Agentdrome local supervisor\n\n[Service]\nType=exec\nUMask=0077\n{settings}ExecStart={command}\nRestart=on-failure\nRestartSec=5s\n\n[Install]\nWantedBy=default.target\n")))
}

fn matches_file(unit: &FileUnit, expected: &str) -> bool {
    unit.path.symlink_metadata().is_ok_and(|meta| {
        meta.is_file()
            && meta.nlink() == 1
            && meta.uid() == rustix::process::geteuid().as_raw()
            && meta.mode() & 0o022 == 0
    }) && unit
        .existing()
        .is_ok_and(|file| file.as_deref() == Some(expected))
}

fn legacy(launch: &Deployment, unit: &FileUnit) -> Result<String> {
    Ok(unit.marked(&render_for(
        &env::current_exe()?,
        &launch.home,
        launch.port,
        launch.peers,
        launch.web.clone(),
    )?))
}

async fn properties(unit: &FileUnit) -> Result<String> {
    run("systemctl", &["show", &unit.name, "--all",
        "--property=LoadState,FragmentPath,DropInPaths,NeedDaemonReload,ActiveState,SubState,MainPID,UnitFileState"]).await
}

fn check(launch: &Deployment, unit: &FileUnit, raw: &str, owner: u32) -> Result<UnitState> {
    let values: BTreeMap<_, _> = raw
        .lines()
        .filter_map(|line| line.split_once('='))
        .collect();
    let field = |key| {
        values
            .get(key)
            .copied()
            .context("incomplete user service state")
    };
    ensure!(
        field("DropInPaths")?.is_empty() && field("NeedDaemonReload")? == "no",
        "unit overridden or stale"
    );
    let active = match (
        field("ActiveState")?,
        field("SubState")?,
        field("MainPID")?.parse::<u32>()?,
    ) {
        ("active", "running", pid) if pid > 0 && pid == owner => true,
        ("inactive", "dead", 0) | ("failed", "failed", 0) => false,
        _ => bail!("service in transition or owned by a different process"),
    };
    ensure!(active == launch.background, "service ownership mismatch");
    if unit.existing()?.is_none() {
        ensure!(
            field("LoadState")? == "not-found" && field("FragmentPath")?.is_empty(),
            "foreign unit"
        );
        return Ok(UnitState::Missing);
    }
    ensure!(
        field("LoadState")? == "loaded" && Path::new(field("FragmentPath")?) == unit.path,
        "unexpected service fragment"
    );
    if !matches_file(unit, &generated(launch, unit)?) {
        ensure!(
            !active
                && field("UnitFileState")? == "disabled"
                && matches_file(unit, &legacy(launch, unit)?),
            "different service configuration"
        );
        return Ok(UnitState::Legacy);
    }
    match field("UnitFileState")? {
        "enabled" => Ok(UnitState::Enabled),
        "disabled" => Ok(UnitState::Disabled),
        _ => bail!("unexpected enablement state"),
    }
}

pub(super) async fn inspect(launch: &Deployment) -> Unit {
    let mut result = Unit {
        background: launch.background,
        ..Unit::default()
    };
    if let Ok(file) = FileUnit::for_home(&launch.home) {
        let (raw, linger) = tokio::join!(properties(&file), linger());
        result.linger = linger;
        result.state = match raw {
            Ok(value) => check(launch, &file, &value, id()).unwrap_or(UnitState::Conflict),
            Err(_) => UnitState::Unavailable,
        };
        result.name = Some(file.name);
    }
    result
}

fn new_file(unit: &FileUnit, data: &str) -> Result<()> {
    let folder = unit.path.parent().context("missing service directory")?;
    fs::create_dir_all(folder)?;
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    temp.write_all(data.as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(&unit.path)?;
    fs::File::open(folder)?.sync_all()?;
    Ok(())
}

async fn publish(unit: &FileUnit, old: Option<&str>, next: Option<&str>) -> Result<()> {
    if let Some(data) = old {
        ensure!(matches_file(unit, data), "unit changed");
        fs::remove_file(&unit.path)?;
    }
    if let Some(data) = next
        && let Err(error) = new_file(unit, data)
    {
        if let Some(previous) = old {
            // A concurrently created file belongs to neither this write nor
            // this rollback. Both publications are create-only.
            new_file(unit, previous)?;
        }
        return Err(error);
    }
    if let Err(error) = run("systemctl", &["daemon-reload"]).await {
        if let Some(data) = next
            && matches_file(unit, data)
        {
            fs::remove_file(&unit.path)?;
        }
        if let Some(data) = old {
            new_file(unit, data)?;
        }
        return Err(error);
    }
    Ok(())
}

/// Every mutator revalidates after acquiring the CLI rollout lock. A handoff
/// is special. The new executable must be running but cannot acquire the
/// supervisor lock until the original owner has drained its service.
pub(super) async fn apply(launch: &Deployment, intent: Intent, expected: UnitState) -> Result<()> {
    let file = FileUnit::for_home(&launch.home)?;
    let _guard = guard_user_unit(
        &file,
        &launch.home,
        if intent == Intent::Disable {
            "disable"
        } else {
            "manage"
        },
    )?;
    let before = check(launch, &file, &properties(&file).await?, id())?;
    ensure!(before == expected, "unit state changed");
    let after = match (intent, before) {
        (Intent::Install, UnitState::Missing | UnitState::Legacy) => {
            let previous = (before == UnitState::Legacy)
                .then(|| legacy(launch, &file))
                .transpose()?;
            publish(&file, previous.as_deref(), Some(&generated(launch, &file)?)).await?;
            UnitState::Disabled
        }
        (Intent::Uninstall, UnitState::Disabled) => {
            publish(&file, Some(&generated(launch, &file)?), None).await?;
            UnitState::Missing
        }
        (Intent::Disable, UnitState::Enabled) => {
            run("systemctl", &["disable", &file.name]).await?;
            UnitState::Disabled
        }
        (Intent::Enable, UnitState::Disabled) => {
            run("systemctl", &["enable", &file.name]).await?;
            UnitState::Enabled
        }
        (Intent::Background, UnitState::Enabled | UnitState::Disabled) if !launch.background => {
            run("systemctl", &["start", &file.name]).await?;
            let state = properties(&file).await?;
            let next: u32 = state
                .lines()
                .find_map(|line| line.strip_prefix("MainPID="))
                .context("missing systemd pid")?
                .parse()?;
            let mut background = launch.clone();
            background.background = true;
            ensure!(
                next != id() && check(&background, &file, &state, next)? == before,
                "handoff failed"
            );
            let meta = fs::metadata(format!("/proc/{next}/exe"))?;
            let this = fs::metadata("/proc/self/exe")?;
            ensure!(
                meta.dev() == this.dev() && meta.ino() == this.ino(),
                "unexpected supervisor"
            );
            return Ok(());
        }
        _ => bail!("not a supported unit transition"),
    };
    ensure!(
        check(launch, &file, &properties(&file).await?, id())? == after,
        "service readback failed"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_stale_overridden_or_foreign_units_without_running_systemctl() -> Result<()> {
        let home = tempfile::tempdir()?;
        let launch = Deployment {
            home: home.path().to_owned(),
            web: None,
            peers: None,
            port: 7840,
            background: false,
        };
        let file = FileUnit {
            name: "agentdrome-test.service".into(),
            path: home.path().join("agentdrome-test.service"),
        };
        let raw = format!(
            "LoadState=loaded\nFragmentPath={}\nDropInPaths=\nNeedDaemonReload=no\nActiveState=inactive\nSubState=dead\nMainPID=0\nUnitFileState=disabled",
            file.path.display()
        );
        let expected = generated(&launch, &file)?;
        new_file(&file, &expected)?;
        assert_eq!(check(&launch, &file, &raw, id())?, UnitState::Disabled);
        for (key, value) in [
            ("NeedDaemonReload=no", "NeedDaemonReload=yes"),
            ("DropInPaths=", "DropInPaths=override.conf"),
            ("FragmentPath=", "FragmentPath=other"),
            ("MainPID=0", "MainPID=42"),
            ("UnitFileState=disabled", "UnitFileState=masked"),
        ] {
            assert!(check(&launch, &file, &raw.replace(key, value), id()).is_err());
        }
        assert!(new_file(&file, "replacement").is_err());
        assert_eq!(fs::read_to_string(&file.path)?, expected);
        fs::write(&file.path, file.marked("foreign settings"))?;
        assert!(check(&launch, &file, &raw, id()).is_err());
        fs::write(&file.path, legacy(&launch, &file)?)?;
        assert_eq!(check(&launch, &file, &raw, id())?, UnitState::Legacy);
        assert!(check(&launch, &file, &raw.replace("disabled", "enabled"), id()).is_err());
        Ok(())
    }
}
