//! A closed set of local, read-only calls. In particular the old Socket CLI's
//! query_session() resumes the target; this diagnostic never does that.
use super::{files::Root, model::uuid};
use agentdrome_platform::process::local_peer;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    os::{fd::AsRawFd, unix::net::UnixStream},
    time::{Duration, Instant},
};
use tungstenite::{Message, WebSocket, client::client_with_config, protocol::WebSocketConfig};

pub const CONTROL: &str = "app-server-control/app-server-control.sock";
const TIMEOUT: Duration = Duration::from_secs(3);
const MAX_FRAME: usize = 128 * 1024;

fn send(stream: &mut WebSocket<UnixStream>, message: Value) -> Result<()> {
    stream.send(Message::Text(message.to_string().into()))?;
    Ok(())
}

fn response(stream: &mut WebSocket<UnixStream>, id: u32, deadline: Instant) -> Result<Value> {
    for _ in 0..32 {
        let timeout = deadline
            .checked_duration_since(Instant::now())
            .context("套接字诊断超时")?;
        stream.get_mut().set_read_timeout(Some(timeout))?;
        let Message::Text(text) = stream.read()? else {
            continue;
        };
        let mut reply: Value = serde_json::from_str(&text)?;
        if reply["id"] != id || reply.get("method").is_some() {
            continue;
        }
        ensure!(
            reply.get("error").is_none() && reply["result"].is_object(),
            "不支持此只读查询"
        );
        return Ok(reply["result"].take());
    }
    bail!("未收到本机套接字答复")
}

fn loaded(socket: UnixStream, target: &str) -> Result<Option<bool>> {
    local_peer(&socket)?;
    socket.set_read_timeout(Some(TIMEOUT))?;
    socket.set_write_timeout(Some(TIMEOUT))?;
    let deadline = Instant::now() + TIMEOUT;
    let limits = WebSocketConfig::default()
        .max_message_size(Some(MAX_FRAME))
        .max_frame_size(Some(MAX_FRAME));
    let (mut stream, _) = client_with_config("ws://localhost/", socket, Some(limits))
        .map_err(|_| anyhow::anyhow!("无法握手"))?;
    send(
        &mut stream,
        json!({"method":"initialize","id":0,"params":{
        "clientInfo":{"name":"agentdrome","title":"Agentdrome","version":env!("CARGO_PKG_VERSION")},
        "capabilities":{"experimentalApi":true,"requestAttestation":false}}}),
    )?;
    response(&mut stream, 0, deadline)?;
    send(&mut stream, json!({"method":"initialized","params":{}}))?;
    let mut params = json!({"limit":100});
    for id in 1..=8 {
        send(
            &mut stream,
            json!({"method":"thread/loaded/list","id":id,"params":params}),
        )?;
        let result = response(&mut stream, id, deadline)?;
        let data = result["data"].as_array().context("无效会话列表")?;
        ensure!(
            data.len() <= 100 && data.iter().all(|v| v.as_str().is_some_and(uuid)),
            "会话列表格式不符"
        );
        if data.iter().any(|v| v == target) {
            return Ok(Some(true));
        }
        if result["nextCursor"].is_null() {
            return Ok(Some(false));
        }
        let cursor = result["nextCursor"].as_str().context("无效分页标识")?;
        ensure!((1..=512).contains(&cursor.len()), "无效分页标识");
        params["cursor"] = json!(cursor);
    }
    Ok(None)
}

pub fn diagnose(root: &Root, id: &str) -> Result<Value> {
    ensure!(uuid(id), "请选择一个会话");
    let (state, loaded) = if root.exists(CONTROL)? {
        // Pin the verified socket inode throughout connect; never re-resolve
        // a potentially replaced pathname or connect to a TCP address.
        let fd = root.socket(CONTROL)?;
        let stream = UnixStream::connect(format!("/proc/self/fd/{}", fd.as_raw_fd()))?;
        let found = loaded(stream, id)?;
        (if found.is_some() { "ok" } else { "incomplete" }, found)
    } else {
        ("offline", None)
    };
    Ok(json!({"session_id":id,"status":state,"loaded":loaded,"started":false,"turn_sent":false}))
}
