//! Local state placement is separate from inspecting directory metadata.
//! Resolution never creates, migrates or opens the contents of a node home.
mod inspection;
use anyhow::{Context, Result, bail, ensure};
use inspection::occupied;
pub use inspection::{Inspection, inspect};
#[cfg(windows)]
pub(crate) use inspection::{local_drive, ordinary_name};
use serde::Serialize;
use std::{
    env,
    ffi::OsString,
    io,
    path::{Component, Path, PathBuf},
};

/// Compiled backends only. This does not verify that a service manager, an
/// agent, a login, or a particular credential is present on this machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Support {
    pub private_state: bool,
    pub process_ownership: bool,
    pub native_ipc: bool,
    pub private_credential_file: bool,
    pub os_credential_store: bool,
    pub user_service: bool,
    pub node_upgrade: bool,
}

const LINUX_HOST: bool = cfg!(all(target_os = "linux", not(feature = "diagnostics-only")));
const DESKTOP_HOST: bool = cfg!(all(
    any(windows, target_os = "macos"),
    not(feature = "diagnostics-only")
));

pub const SUPPORT: Support = Support {
    private_state: LINUX_HOST || DESKTOP_HOST,
    // Application lifecycle support is separate from the node's own RPCs.
    // The account plugin decides whether it has a usable OS-backed vault.
    process_ownership: LINUX_HOST,
    native_ipc: LINUX_HOST,
    private_credential_file: LINUX_HOST,
    os_credential_store: false,
    user_service: LINUX_HOST,
    node_upgrade: LINUX_HOST,
};

/// Call before even opening an existing endpoint or creating a state directory.
pub fn require_host() -> Result<()> {
    ensure!(
        SUPPORT.private_state,
        "unsupported_platform: private node storage is not enabled on this platform. \
         Run 'agentdrome platform' for local diagnostics."
    );
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Explicit,
    XdgState,
    UserState,
    ApplicationSupport,
    LocalAppData,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Home {
    pub path: PathBuf,
    pub source: Source,
}

/// The caller supplies its explicit --home or AGENTDROME_HOME, if present.
/// The returned path is a candidate only. No claim of ownership is made.
pub fn resolve(explicit: Option<&Path>) -> Result<Home> {
    resolve_for(
        env::consts::OS,
        explicit,
        |name| env::var_os(name),
        occupied,
    )
}

fn local_absolute(path: &Path) -> bool {
    #[cfg(windows)]
    if !matches!(
        path.components().next(),
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), std::path::Prefix::Disk(_))
    ) {
        // In particular do not probe UNC or device paths during diagnostics.
        return false;
    }
    path.is_absolute() && !path.components().any(|item| item == Component::ParentDir)
}

fn user_state(base: PathBuf) -> PathBuf {
    base.join(".local").join("state").join("agentdrome")
}

fn resolve_for(
    os: &str,
    explicit: Option<&Path>,
    var: impl Fn(&str) -> Option<OsString>,
    exists: impl Fn(&Path) -> io::Result<bool>,
) -> Result<Home> {
    if let Some(path) = explicit {
        return Ok(Home {
            path: std::path::absolute(path)?,
            source: Source::Explicit,
        });
    }
    let get = |name: &str| var(name).map(PathBuf::from);
    let xdg = get("XDG_STATE_HOME")
        .filter(|path| path.is_absolute())
        .map(|path| path.join("agentdrome"));
    if os == "linux" {
        // Keep existing Linux state and precedence exactly as they were.
        return Ok(match xdg {
            Some(path) => Home {
                path,
                source: Source::XdgState,
            },
            None => Home {
                path: user_state(get("HOME").context("provide --home")?),
                source: Source::UserState,
            },
        });
    }
    let (key, source) = match os {
        "macos" => ("HOME", Source::ApplicationSupport),
        "windows" => ("LOCALAPPDATA", Source::LocalAppData),
        _ => bail!("No default state directory for this system. Provide --home."),
    };
    let root = get(key)
        .filter(|value| local_absolute(value))
        .with_context(|| format!("Set {key} to a local absolute directory or provide --home."))?;
    let path = match source {
        Source::ApplicationSupport => root.join("Library").join("Application Support"),
        _ => root,
    }
    .join("Agentdrome");

    // Older builds used XDG_STATE_HOME or HOME/.local/state even off Linux.
    // A dangling link, unreadable path or either old location must not cause
    // a different, apparently empty node to be selected silently.
    let profile = (os == "windows").then(|| get("USERPROFILE")).flatten();
    for old in [xdg, get("HOME").map(user_state), profile.map(user_state)]
        .into_iter()
        .flatten()
    {
        if old == path {
            continue;
        }
        ensure!(
            local_absolute(&old),
            "Cannot verify the previous state path. Review XDG_STATE_HOME and HOME or provide --home."
        );
        if exists(&old)
            .context("Cannot check for previous node state. Review it and provide --home.")?
        {
            bail!(
                "Previous node state found at {}. Preserve it and select the intended directory \
                 explicitly with --home or AGENTDROME_HOME. No files were moved.",
                old.display()
            );
        }
    }
    Ok(Home { path, source })
}

#[cfg(test)]
mod tests;
