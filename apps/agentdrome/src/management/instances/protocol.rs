//! A dedicated local CLI over framed stdio. Never forward a request, tool
//! approval, command, raw protocol row or diagnostic to/from the browser.
use super::resume::Fork;
use super::{
    Outcome, Route,
    catalog::{Instance, Mode},
    changed,
    launch::{DISABLED, Launch},
};
use agentdrome_contracts::Fault;
use agentdrome_platform::launch::validate_model;
use rustix::process::{Pid, Signal, kill_process_group};
use serde_json::{Value, json};
use std::{fs, path::Path, process::ExitStatus, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout},
    sync::mpsc,
    time::timeout,
};
use uuid::Uuid;
use zeroize::Zeroizing;

const MAX_FRAME: usize = 256 * 1024;
const RPC_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) fn unavailable() -> Fault {
    Fault::new("unavailable", "客户端未就绪或不支持受管只读会话")
}

async fn frames(output: ChildStdout, tx: mpsc::Sender<Value>) {
    let mut stream = BufReader::new(output);
    loop {
        let mut bytes = Zeroizing::new(Vec::new());
        if (&mut stream)
            .take(MAX_FRAME as u64 + 1)
            .read_until(b'\n', &mut bytes)
            .await
            .is_err()
            || bytes.len() > MAX_FRAME
            || bytes.last() != Some(&b'\n')
        {
            return;
        }
        let Ok(frame) = serde_json::from_slice::<Value>(&bytes) else {
            return;
        };
        if !frame.is_object() || tx.send(frame).await.is_err() {
            return;
        }
    }
}

pub(super) fn policy(config: &Value, route: Option<&dyn Route>) -> Outcome<()> {
    let provider = config["model_provider"].as_str().unwrap_or("openai");
    if config["sandbox_mode"] != "read-only"
        || config["approval_policy"] != "never"
        || config["web_search"] != "disabled"
        || DISABLED
            .iter()
            .any(|name| config["features"][name] != false)
        || !config["mcp_servers"]
            .as_object()
            .is_some_and(|m| m.is_empty())
        || !config["notify"].is_null()
        || !config["hooks"].is_null()
        || provider != route.map_or("openai", |r| r.provider())
        || route.is_none()
            && (!config["openai_base_url"].is_null()
                || config["chatgpt_base_url"]
                    .as_str()
                    .is_some_and(|s| s.trim_end_matches('/') != "https://chatgpt.com/backend-api")
                || config["model_providers"]
                    .as_object()
                    .is_some_and(|m| !m.is_empty()))
    {
        return Err(unavailable());
    }
    if let Some(route) = route {
        route.verify_config(config)?;
    }
    Ok(())
}

pub(super) enum Event<'a> {
    Text(&'a str),
    Completed(bool),
    Skip,
}

pub(super) fn project<'a>(row: &'a Value, thread: &str, turn: &str) -> Outcome<Event<'a>> {
    let data = &row["params"];
    if row.get("id").is_some() {
        return Err(unavailable());
    }
    if data["threadId"] != thread || turn.is_empty() || thread.is_empty() {
        return Ok(Event::Skip);
    }
    match row["method"].as_str() {
        Some("item/completed") if data["turnId"] == turn => match data["item"]["type"].as_str() {
            Some("agentMessage") => Ok(Event::Text(
                data["item"]["text"].as_str().ok_or_else(unavailable)?,
            )),
            Some("userMessage" | "reasoning" | "plan" | "contextCompaction") => Ok(Event::Skip),
            _ => Err(unavailable()),
        },
        Some("turn/completed") if data["turn"]["id"] == turn => {
            Ok(Event::Completed(data["turn"]["status"] == "completed"))
        }
        _ => Ok(Event::Skip),
    }
}

pub(super) struct Client {
    pub child: Child,
    pub input: ChildStdin,
    pub output: mpsc::Receiver<Value>,
    pub thread: String,
    pub model: Option<String>,
    pub route: Option<Box<dyn Route>>,
}

impl Client {
    pub fn spawn(
        launch: &Launch,
        record: &Instance,
        route: Option<Box<dyn Route>>,
    ) -> Outcome<Self> {
        let mut command = launch.command(record.settings.model.as_deref(), route.as_deref())?;
        let mut child = command.spawn().map_err(|_| unavailable())?;
        let input = child.stdin.take().ok_or_else(unavailable)?;
        let stdout = child.stdout.take().ok_or_else(unavailable)?;
        let (tx, output) = mpsc::channel(4);
        tokio::spawn(frames(stdout, tx));
        Ok(Self {
            child,
            input,
            output,
            thread: String::new(),
            model: None,
            route,
        })
    }

    async fn write(&mut self, frame: Value) -> Outcome<()> {
        let mut bytes = Zeroizing::new(serde_json::to_vec(&frame).map_err(|_| unavailable())?);
        bytes.push(b'\n');
        self.input
            .write_all(&bytes)
            .await
            .map_err(|_| unavailable())
    }

    async fn request(&mut self, method: &str, params: Value) -> Outcome<Value> {
        let id = Uuid::new_v4().to_string();
        timeout(RPC_TIMEOUT, async {
            self.write(json!({"id":id,"method":method,"params":params}))
                .await?;
            for _ in 0..128 {
                let mut row = self.output.recv().await.ok_or_else(unavailable)?;
                if row.get("id").is_none() {
                    continue;
                }
                if row["id"] != id
                    || row.get("method").is_some()
                    || row.get("error").is_some()
                    || !row["result"].is_object()
                {
                    return Err(unavailable());
                }
                return Ok(row["result"].take());
            }
            Err(unavailable())
        })
        .await
        .map_err(|_| unavailable())?
    }

    pub async fn initialize(
        &mut self,
        home: &Path,
        record: &Instance,
        fork: Option<Fork<'_>>,
    ) -> Outcome<()> {
        let initialized = self
            .request(
                "initialize",
                json!({
                    "clientInfo":{"name":"agentdrome","version":env!("CARGO_PKG_VERSION")},
                    "capabilities":{"experimentalApi":true}
                }),
            )
            .await?;
        let expected = self.route.as_ref().map_or(home, |p| p.home());
        if expected.to_str().is_none() || initialized["codexHome"].as_str() != expected.to_str() {
            return Err(changed());
        }
        self.write(json!({"method":"initialized"})).await?;
        let cwd = &record.project.path;
        let settings = self.request("config/read", json!({"cwd":cwd})).await?;
        policy(&settings["config"], self.route.as_deref())?;
        let model = self
            .route
            .as_ref()
            .map(|p| p.model().to_owned())
            .or_else(|| record.settings.model.clone());
        if let Some(m) = &model
            && settings["config"]["model"] != m.as_str()
        {
            return Err(changed());
        }
        self.model = model.clone();
        if record.settings.mode == Mode::Interactive {
            let mut params = json!({
                "cwd":cwd, "sandbox":"read-only","approvalPolicy":"never",
                "model":model,"ephemeral":true
            });
            let result = if let Some(source) = fork {
                source.verify()?;
                params["threadId"] = json!(source.thread);
                params["path"] = json!(source.rollout);
                params["excludeTurns"] = json!(true);
                let forked = self.request("thread/fork", params).await?;
                source.verify()?;
                if forked["thread"]["id"] == source.thread.to_string()
                    || forked["thread"]["forkedFromId"] != source.thread.to_string()
                {
                    return Err(changed());
                }
                forked
            } else {
                self.request("thread/start", params).await?
            };
            let actual = result["model"].as_str().ok_or_else(unavailable)?;
            let expected_provider = self.route.as_ref().map_or("openai", |r| r.provider());
            if result["approvalPolicy"] != "never"
                || result["sandbox"]["type"] != "readOnly"
                || result["sandbox"]["networkAccess"] != false
                || result["cwd"].as_str() != cwd.to_str()
                || result["thread"]["ephemeral"] != true
                || result["modelProvider"] != expected_provider
                || model.as_ref().is_some_and(|m| m != actual)
                || validate_model(actual).is_err()
            {
                return Err(changed());
            }
            self.model = Some(actual.to_owned());
            self.thread = result["thread"]["id"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 128)
                .ok_or_else(unavailable)?
                .to_owned();
        }
        let pid = self.child.id().ok_or_else(unavailable)?;
        if fs::read_link(format!("/proc/{pid}/cwd")).as_ref().ok() != Some(cwd)
            || self.child.try_wait().map_err(|_| unavailable())?.is_some()
        {
            return Err(changed());
        }
        Ok(())
    }

    pub async fn turn(&mut self, text: &str) -> Outcome<String> {
        if self.thread.is_empty() {
            return Err(changed());
        }
        if let Some(route) = &self.route {
            route.check()?;
        }
        let result = self
            .request(
                "turn/start",
                json!({
                    "threadId":self.thread,"approvalPolicy":"never",
                    "sandboxPolicy":{"type":"readOnly","networkAccess":false},
                    "input":[{"type":"text","text":text,"text_elements":[]}]
                }),
            )
            .await?;
        let turn = &result["turn"];
        if turn["status"] != "inProgress" {
            return Err(unavailable());
        }
        turn["id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 128)
            .map(str::to_owned)
            .ok_or_else(unavailable)
    }

    fn signal(&self, signal: Signal) {
        if let Some(id) = self.child.id().and_then(|n| Pid::from_raw(n as i32)) {
            let _ = kill_process_group(id, signal);
        }
    }

    pub async fn close(&mut self) -> Option<ExitStatus> {
        let _ = self.input.shutdown().await;
        if let Ok(exit) = timeout(Duration::from_millis(700), self.child.wait()).await {
            return exit.ok();
        }
        self.signal(Signal::KILL);
        timeout(Duration::from_secs(2), self.child.wait())
            .await
            .ok()?
            .ok()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.signal(Signal::KILL);
    }
}
