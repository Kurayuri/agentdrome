//! Dedicated app-server stdio, no shell, external callback, daemon takeover,
//! browser-supplied argument, or forwarding of client diagnostics.
use super::{
    accounts,
    proof::{self, Proof},
};
use agentdrome_platform::command::configured;
use rustix::process::{Pid, Signal, kill_process_group};
use serde_json::{Value, json};
use std::{env, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::timeout,
};
use uuid::Uuid;
use zeroize::Zeroizing;

pub(super) const URL: &str = "https://auth.openai.com/codex/device";
const RPC_LIMIT: Duration = Duration::from_secs(8);
const MAX_LINE: usize = 64 * 1024;
type Check<T> = Result<T, &'static str>;

pub(super) struct Client {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    login: Option<Uuid>,
}

fn challenge(result: &Value) -> Check<(Uuid, Zeroizing<String>)> {
    if result["type"] != "chatgptDeviceCode" || result["verificationUrl"] != URL {
        return Err("unsupported");
    }
    let login = result["loginId"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or("failed")?;
    let code = result["userCode"].as_str().ok_or("failed")?;
    if code.len() != 9
        || !code.bytes().enumerate().all(|(i, c)| {
            if i == 4 {
                c == b'-'
            } else {
                c.is_ascii_uppercase() || c.is_ascii_digit()
            }
        })
    {
        return Err("failed");
    }
    Ok((login, Zeroizing::new(code.to_owned())))
}

impl Client {
    pub fn spawn(home: &Path) -> Check<Self> {
        let spec = accounts::spec("codex").map_err(|_| "unsupported")?;
        let bin = configured(spec.program, spec.binary_env).ok_or("unavailable")?;
        let path = env::var_os("PATH").unwrap_or_default();
        let path = env::join_paths(env::split_paths(&path).filter(|p| p.is_absolute()))
            .map_err(|_| "unavailable")?;
        let mut child = Command::new(bin)
            .args([
                "app-server",
                "--listen",
                "stdio://",
                "-c",
                r#"cli_auth_credentials_store="file""#,
            ])
            .current_dir(home)
            .env_clear()
            .env("PATH", path)
            .env("HOME", home)
            .env(spec.home_env, home)
            .env("LANG", "C.UTF-8")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| "unavailable")?;
        Ok(Self {
            input: child.stdin.take().ok_or("failed")?,
            output: BufReader::new(child.stdout.take().ok_or("failed")?),
            child,
            login: None,
        })
    }

    async fn send(&mut self, data: Value) -> Check<()> {
        let mut line = serde_json::to_vec(&data).map_err(|_| "failed")?;
        line.push(b'\n');
        self.input.write_all(&line).await.map_err(|_| "failed")
    }

    async fn next(&mut self) -> Check<Value> {
        let mut line = Zeroizing::new(Vec::new());
        (&mut self.output)
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut line)
            .await
            .map_err(|_| "failed")?;
        if line.len() > MAX_LINE || line.last() != Some(&b'\n') {
            return Err("failed");
        }
        serde_json::from_slice(&line).map_err(|_| "failed")
    }

    async fn request(&mut self, id: u32, method: &str, params: Value) -> Check<Value> {
        timeout(RPC_LIMIT, async {
            self.send(json!({"id":id, "method":method, "params":params}))
                .await?;
            for _ in 0..128 {
                let mut row = self.next().await?;
                if row["id"] != id || row.get("method").is_some() {
                    continue;
                }
                if row.get("error").is_some() {
                    return Err(if method == "account/login/start" {
                        "unsupported"
                    } else {
                        "failed"
                    });
                }
                return Ok(row["result"].take());
            }
            Err("failed")
        })
        .await
        .map_err(|_| "failed")?
    }

    pub async fn initialize(&mut self, home: &Path) -> Check<()> {
        let response = self
            .request(
                1,
                "initialize",
                json!({
                    "clientInfo":{"name":"agentdrome","version":env!("CARGO_PKG_VERSION")},
                    "capabilities":{"experimentalApi":true}
                }),
            )
            .await?;
        if response["codexHome"].as_str() != home.to_str() || home.to_str().is_none() {
            return Err("wrong_profile");
        }
        self.send(json!({"method":"initialized"})).await
    }

    pub async fn authorize(&mut self, show: impl FnOnce(Zeroizing<String>)) -> Check<()> {
        let result = self
            .request(
                2,
                "account/login/start",
                json!({"type":"chatgptDeviceCode"}),
            )
            .await?;
        let (login, code) = challenge(&result)?;
        self.login = Some(login);
        drop(result);
        show(code);
        loop {
            let row = self.next().await?;
            if row["method"] != "account/login/completed"
                || row["params"]["loginId"] != login.to_string()
            {
                continue;
            }
            self.login = None;
            if row["params"]["success"] == true && row["params"]["error"].is_null() {
                return Ok(());
            }
            let expired = row["params"]["error"]
                .as_str()
                .is_some_and(|msg| msg.to_ascii_lowercase().contains("expired"));
            return Err(if expired { "expired" } else { "failed" });
        }
    }

    pub async fn verify(&mut self, home: &Path, node: &str) -> Check<Proof> {
        let file = proof::local(home, node).ok_or("unverified")?;
        let mut previous = None;
        for id in [3, 4] {
            let data = self
                .request(id, "account/read", json!({"refreshToken":false}))
                .await?;
            if data.get("account").is_some_and(Value::is_null) {
                return Err("signed_out");
            }
            let current = Proof::read(node, &data, &file).ok_or("unverified")?;
            if previous.as_ref().is_some_and(|p| p != &current)
                || proof::local(home, node).as_ref() != Some(&file)
            {
                return Err("changed");
            }
            previous = Some(current);
        }
        previous.ok_or("unverified")
    }

    pub async fn close(mut self) {
        if let Some(login) = self.login.take() {
            let _ = timeout(
                Duration::from_millis(750),
                self.request(5, "account/login/cancel", json!({"loginId":login})),
            )
            .await;
        }
        self.terminate();
        let _ = self.child.wait().await;
    }

    fn terminate(&mut self) {
        if let Some(id) = self.child.id().and_then(|id| Pid::from_raw(id as i32)) {
            let _ = kill_process_group(id, Signal::KILL);
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.terminate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_official_device_challenge_only() {
        let mut data = json!({"type":"chatgptDeviceCode","loginId":Uuid::new_v4(),
            "userCode":"HW3N-1234","verificationUrl":URL});
        assert!(challenge(&data).is_ok());
        for code in [
            "abc1-abcd",
            "AAAA-AAAA\n",
            "A B -1234",
            "fake://browser",
            "AAAAA1234",
        ] {
            data["userCode"] = json!(code);
            assert!(challenge(&data).is_err());
        }
        data["userCode"] = json!("TEST-1234");
        data["verificationUrl"] = json!("https://auth.openai.com.invalid/codex/device");
        assert!(challenge(&data).is_err());
    }
}
