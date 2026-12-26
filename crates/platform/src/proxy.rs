//! Only change the child's environment. Avoid putting credentials in argv.
use anyhow::{Result, ensure};
use serde::Deserialize;
use std::{env, process::Command};
use url::Url;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Proxy {
    pub proxy: Option<String>,
    pub no_proxy: bool,
}

const PROXY_VARS: [&str; 3] = ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY"];

fn inherited(name: &str) -> Option<String> {
    [name.to_owned(), name.to_ascii_lowercase()]
        .into_iter()
        .find_map(|var| env::var(var).ok().filter(|s| !s.trim().is_empty()))
}

fn validate(text: &str) -> Result<Url> {
    let parsed = Url::parse(text)?;
    ensure!(
        matches!(parsed.scheme(), "http" | "https" | "socks5" | "socks5h")
            && parsed.host_str().is_some()
            && parsed.query().is_none()
            && parsed.fragment().is_none()
            && matches!(parsed.path(), "" | "/")
            && !text.chars().any(char::is_whitespace),
        "invalid proxy URL"
    );
    Ok(parsed)
}

impl Proxy {
    pub fn check(&self) -> Result<()> {
        if let Some(url) = &self.proxy {
            ensure!(!self.no_proxy, "proxy conflicts with no_proxy");
            let url = validate(url)?;
            ensure!(
                url.username().is_empty() && url.password().is_none(),
                "set authenticated proxies through the local service environment"
            );
        }
        Ok(())
    }

    pub fn configure(&self, cmd: &mut Command, electron: bool) -> Result<()> {
        self.check()?;
        if self.no_proxy {
            for name in PROXY_VARS
                .into_iter()
                .chain(["NO_PROXY", "FTP_PROXY", "PROXY_URL"])
            {
                cmd.env_remove(name).env_remove(name.to_ascii_lowercase());
            }
            if electron {
                cmd.arg("--no-proxy-server");
            }
            return Ok(());
        }
        let Some(url) = self
            .proxy
            .clone()
            .or_else(|| PROXY_VARS.into_iter().find_map(inherited))
            .or_else(|| inherited("PROXY_URL"))
        else {
            return Ok(());
        };
        let parsed = validate(&url)?;
        if electron {
            ensure!(
                parsed.username().is_empty() && parsed.password().is_none(),
                "Electron proxy must not contain credentials"
            );
            cmd.arg(format!(
                "--proxy-server={}",
                url.replacen("socks5h://", "socks5://", 1)
            ));
        }
        for name in PROXY_VARS {
            let value = self
                .proxy
                .clone()
                .or_else(|| inherited(name))
                .unwrap_or_else(|| url.clone());
            cmd.env(name, &value).env(name.to_ascii_lowercase(), &value);
        }
        let bypass = [
            inherited("NO_PROXY").unwrap_or_default(),
            "localhost,127.0.0.1,::1".into(),
        ]
        .join(",");
        let bypass = bypass.trim_start_matches(',');
        cmd.env("NO_PROXY", bypass).env("no_proxy", bypass);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_proxy_is_only_for_the_child() {
        let mut command = Command::new("electron-fixture");
        let mut proxy = Proxy {
            proxy: Some("socks5h://localhost:7890".into()),
            no_proxy: false,
        };
        proxy.configure(&mut command, true).unwrap();
        assert!(
            command
                .get_args()
                .any(|arg| arg == "--proxy-server=socks5://localhost:7890")
        );
        proxy.no_proxy = true;
        assert!(proxy.check().is_err());
        proxy.no_proxy = false;
        proxy.proxy = Some("https://user:secret@example.invalid".into());
        assert!(proxy.check().is_err());
    }
}
