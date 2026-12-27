//! Manage only the unit generated for this home. The service may be stopped,
//! so this CLI never opens the host database or relies on its HTTP endpoint.
use agentdrome_core::write_private;
use anyhow::{Context, Result, bail, ensure};
use clap::Subcommand;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::ErrorKind,
    net::SocketAddr,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Subcommand)]
pub(super) enum Service {
    /// Create or update the unit without starting it. Keep the installation directory in place
    Install {
        #[arg(long, default_value_t = 7840, value_parser = clap::value_parser!(u16).range(1..))]
        port: u16,
        #[arg(long)]
        peer_listen: Option<SocketAddr>,
        #[arg(long)]
        web_dir: Option<PathBuf>,
        #[arg(long)]
        apply: bool,
    },
    /// Show service, user-manager and boot status without starting the host
    Status,
    Start {
        #[arg(long)]
        apply: bool,
    },
    Stop {
        #[arg(long)]
        apply: bool,
    },
    Restart {
        #[arg(long)]
        apply: bool,
    },
    /// Start automatically when the systemd user manager starts
    Enable {
        /// Also start the user manager at boot. This affects all of this user's services
        #[arg(long)]
        linger: bool,
        #[arg(long)]
        apply: bool,
    },
    /// Disable automatic startup, preserving the user-wide linger setting
    Disable {
        #[arg(long)]
        apply: bool,
    },
    /// Disable, stop and remove the managed unit. Preserves state and user-wide linger
    Uninstall {
        #[arg(long)]
        apply: bool,
    },
}

pub(crate) struct Unit {
    pub path: PathBuf,
    pub name: String,
}

impl Unit {
    pub fn for_home(home: &Path) -> Result<Self> {
        let config = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
            .context("set XDG_CONFIG_HOME or HOME")?;
        ensure!(
            config.is_absolute(),
            "expected an absolute configuration directory"
        );
        let id = format!("{:x}", Sha256::digest(home.as_os_str().as_encoded_bytes()));
        let name = format!("agentdrome-{}.service", &id[..16]);
        Ok(Self {
            path: config.join("systemd/user").join(&name),
            name,
        })
    }

    pub fn existing(&self) -> Result<Option<String>> {
        match fs::symlink_metadata(&self.path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
            Ok(meta) => ensure!(
                meta.is_file() && meta.len() < 64 * 1024,
                "expected a regular managed unit file"
            ),
        }
        let unit = fs::read_to_string(&self.path)?;
        let Some((_, body)) = unit.split_once('\n') else {
            bail!("refusing to modify a foreign unit")
        };
        ensure!(
            self.marked(body) == unit,
            "unit was edited or belongs to another installation: {}",
            self.path.display()
        );
        Ok(Some(unit))
    }

    pub fn marked(&self, body: &str) -> String {
        format!(
            "# Agentdrome {} v1 {:x}\n{body}",
            self.name,
            Sha256::digest(body)
        )
    }

    pub fn reload(&self, previous: Option<&str>, next: Option<&str>) -> Result<()> {
        fs::create_dir_all(self.path.parent().context("missing unit directory")?)?;
        // Changes to this home's unit are independent of the host process lock.
        ensure!(
            self.existing()?.as_deref() == previous,
            "unit changed during operation"
        );
        if let Some(body) = next {
            write_private(&self.path, body.as_bytes())?;
        } else {
            fs::remove_file(&self.path)?;
        }
        if let Err(error) = systemctl(&["daemon-reload"]) {
            if self.existing()?.as_deref() == next {
                if let Some(old) = previous {
                    write_private(&self.path, old.as_bytes())?;
                } else {
                    fs::remove_file(&self.path)?;
                }
            }
            return Err(
                error.context("Could not reload the user manager. Check the unit and retry")
            );
        }
        Ok(())
    }

    fn status(&self) -> Result<Value> {
        let show = systemctl(&[
            "show",
            &self.name,
            "--property=ActiveState,SubState,UnitFileState,FragmentPath",
        ])?;
        let fields: std::collections::HashMap<_, _> = show
            .lines()
            .filter_map(|line| line.split_once('='))
            .collect();
        let uid = fs::metadata("/proc/self")?.uid().to_string();
        let linger = Command::new("loginctl")
            .args(["show-user", &uid, "--property=Linger", "--value"])
            .output()
            .ok()
            .filter(|out| out.status.success())
            .and_then(|out| match String::from_utf8_lossy(&out.stdout).trim() {
                "yes" => Some(true),
                "no" => Some(false),
                _ => None,
            });
        Ok(
            json!({"active":fields.get("ActiveState"),"state":fields.get("SubState"),
            "startup":fields.get("UnitFileState"),"loaded_from":fields.get("FragmentPath"),"linger":linger}),
        )
    }
}

pub(super) fn systemctl(args: &[&str]) -> Result<String> {
    let out = Command::new("systemctl")
        .args(["--user", "--no-pager"])
        .args(args)
        .output()
        .context("Could not run systemctl --user")?;
    ensure!(
        out.status.success(),
        "systemctl --user {} failed: {}",
        args[0],
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8(out.stdout)?)
}

// No shell expansion. Disable systemd variable interpolation with the ':'
// command prefix, quote path arguments and escape unit specifiers.
pub(crate) fn quoted(path: &Path) -> Result<String> {
    let s = path.to_str().context("systemd paths must be UTF-8")?;
    ensure!(
        path.is_absolute() && !s.chars().any(char::is_control),
        "expected an absolute path without control characters"
    );
    Ok(format!(
        "\"{}\"",
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%")
    ))
}

fn render(
    home: &Path,
    port: u16,
    peer: Option<SocketAddr>,
    web: Option<PathBuf>,
) -> Result<String> {
    let web = web.map(fs::canonicalize).transpose()?;
    if let Some(dir) = &web {
        ensure!(
            dir.join("index.html").is_file(),
            "Web UI directory is missing index.html"
        );
    }
    render_for(&env::current_exe()?, home, port, peer, web)
}

pub(crate) fn render_for(
    executable: &Path,
    home: &Path,
    port: u16,
    peer: Option<SocketAddr>,
    web: Option<PathBuf>,
) -> Result<String> {
    let mut command = format!(
        ":{} --home {} serve --port {port}",
        quoted(executable)?,
        quoted(home)?
    );
    if let Some(addr) = peer {
        command.push_str(&format!(" --peer-listen {addr}"));
    }
    if let Some(dir) = web {
        command.push_str(&format!(" --web-dir {}", quoted(&dir)?));
    }
    Ok(format!(
        "[Unit]\nDescription=Agentdrome local console\n\n[Service]\nType=exec\nUMask=0077\nExecStart={command}\nRestart=on-failure\nRestartSec=5s\n\n[Install]\nWantedBy=default.target\n"
    ))
}

impl Service {
    pub fn run(self, home: &Path) -> Result<Value> {
        let home = std::path::absolute(home)?;
        let unit = Unit::for_home(&home)?;
        let existing = unit.existing()?;
        let mut result = json!({"unit":unit.name,"path":unit.path,"home":home,"installed":existing.is_some(),"preserves_data":true});
        let mut next = None;
        let (verb, apply) = match self {
            Self::Status => {
                if existing.is_some() {
                    match unit.status() {
                        Ok(info) => result["manager"] = info,
                        Err(error) => result["manager_error"] = json!(error.to_string()),
                    }
                }
                return Ok(result);
            }
            Self::Install {
                port,
                peer_listen,
                web_dir,
                apply,
            } => {
                next = Some(unit.marked(&render(&home, port, peer_listen, web_dir)?));
                result["unit_text"] = json!(next);
                ("install", apply)
            }
            Self::Start { apply } => ("start", apply),
            Self::Stop { apply } => ("stop", apply),
            Self::Restart { apply } => ("restart", apply),
            Self::Enable { linger, apply } => {
                result["enable_user_wide_linger"] = json!(linger);
                ("enable", apply)
            }
            Self::Disable { apply } => ("disable", apply),
            Self::Uninstall { apply } => ("uninstall", apply),
        };
        ensure!(
            verb == "install" || existing.is_some(),
            "No managed unit for this home. Run service install --apply first"
        );
        result["action"] = json!(verb);
        result["status"] = json!(if apply { "ok" } else { "preview" });
        if !apply {
            return Ok(result);
        }
        let _guard = super::rollout::service_guard(&unit, &home, verb)?;
        match verb {
            "install" => {
                unit.reload(existing.as_deref(), next.as_deref())?;
                result["installed"] = json!(true);
            }
            "uninstall" => {
                systemctl(&["disable", "--now", &unit.name])?;
                unit.reload(existing.as_deref(), None)?;
                result["installed"] = json!(false);
            }
            _ => {
                systemctl(&[verb, &unit.name])?;
                if result["enable_user_wide_linger"] == true {
                    let uid = fs::metadata("/proc/self")?.uid().to_string();
                    let exit = Command::new("loginctl")
                        .args(["enable-linger", &uid])
                        .status()
                        .context("Service enabled. Could not run loginctl for boot startup")?;
                    ensure!(
                        exit.success(),
                        "Service enabled. Could not enable user-wide linger"
                    );
                }
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_literal_systemd_arguments() -> Result<()> {
        let body = render(Path::new("/tmp/a %h \"b\" $HOME \\"), 7840, None, None)?;
        assert!(body.contains(r#"--home "/tmp/a %%h \"b\" $HOME \\" serve"#));
        assert!(quoted(Path::new("/tmp/a\nExecStart=bad")).is_err());
        Ok(())
    }
}
