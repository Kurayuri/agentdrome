//! Control a single native Electron main process without signalling helpers.
use crate::{
    command,
    process::{self, Process},
};
use anyhow::{Result, bail, ensure};
use std::{
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

pub fn inspect(exe: &Path) -> Result<Option<Process>> {
    let mut found = None;
    for process in process::matching(|path| path == exe)? {
        let args = process.args()?;
        if args
            .iter()
            .any(|arg| arg.starts_with("--type=") || arg == "--type")
        {
            continue;
        }
        ensure!(
            found.is_none(),
            "multiple desktop instances match this executable"
        );
        found = Some(process);
    }
    Ok(found)
}

pub fn start(exe: &Path, cmd: &mut Command) -> Result<Process> {
    let mut child = command::detached(cmd)?;
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        thread::sleep(Duration::from_millis(180));
        if child.try_wait()?.is_some() {
            bail!("desktop exited during startup");
        }
        if let Ok(process) = Process::inspect(child.id())
            && process.exe == exe
        {
            return Ok(process);
        }
        if Instant::now() >= deadline {
            bail!("cannot verify desktop startup");
        }
    }
}
