//! Synchronous, one-request-at-a-time Codex app-server RPC over a verified Unix socket.
use agentdrome_platform::process::local_peer;
use anyhow::{Result, anyhow, bail, ensure};
use serde_json::{Value, json};
use std::{
    os::unix::net::UnixStream,
    path::Path,
    time::{Duration, Instant},
};
use tungstenite::{Message, WebSocket, client::client_with_config, protocol::WebSocketConfig};

const TIMEOUT: Duration = Duration::from_secs(7);

#[derive(Debug)]
pub struct Rejected(pub &'static str);

impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Codex RPC rejected ({})", self.0)
    }
}

impl std::error::Error for Rejected {}

fn rejection(error: &Value) -> Rejected {
    let code = error["data"]["statusCode"]
        .as_i64()
        .or_else(|| error["code"].as_i64());
    Rejected(match code {
        Some(401 | 403) => "auth_expired",
        Some(408 | 504) => "timeout",
        Some(429) => "rate_limited",
        Some(-32601) => "unsupported",
        _ => "upstream_error",
    })
}

pub struct Client {
    stream: WebSocket<UnixStream>,
    next: u32,
    pub peer: u32,
}

pub trait Rpc {
    fn request(&mut self, method: &str, params: Value) -> Result<Value>;
}

impl Client {
    pub fn connect(path: &Path) -> Result<Self> {
        ensure!(path.is_absolute(), "Codex socket path must be absolute");
        let socket = UnixStream::connect(path)?;
        Self::handshake(socket)
    }

    fn handshake(socket: UnixStream) -> Result<Self> {
        let peer = local_peer(&socket)?;
        socket.set_read_timeout(Some(TIMEOUT))?;
        socket.set_write_timeout(Some(TIMEOUT))?;
        let limits = WebSocketConfig::default()
            .max_message_size(Some(8 * 1024 * 1024))
            .max_frame_size(Some(8 * 1024 * 1024));
        let (stream, _) = client_with_config("ws://localhost/", socket, Some(limits))
            .map_err(|_| anyhow!("Codex socket handshake failed"))?;
        let mut client = Self {
            stream,
            next: 0,
            peer,
        };
        client.request("initialize", json!({
            "clientInfo":{"name":"agentdrome","title":"Agentdrome","version":env!("CARGO_PKG_VERSION")},
            "capabilities":{"experimentalApi":true}
        }))?;
        client.send(json!({"method":"initialized","params":{}}))?;
        Ok(client)
    }

    fn send(&mut self, value: Value) -> Result<()> {
        self.stream
            .send(Message::Text(value.to_string().into()))
            .map_err(|_| anyhow!("cannot write to Codex app-server"))
    }
}

impl Rpc for Client {
    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next;
        self.next += 1;
        let mut request = json!({"id":id,"method":method});
        if !params.is_null() {
            request["params"] = params;
        }
        self.send(request)?;
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            let timeout = deadline.saturating_duration_since(Instant::now());
            self.stream.get_mut().set_read_timeout(Some(timeout))?;
            let message = self.stream.read().map_err(|error| match error {
                tungstenite::Error::Io(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                    ) =>
                {
                    anyhow!(Rejected("timeout"))
                }
                _ => anyhow!("Codex RPC {method} disconnected"),
            })?;
            let Message::Text(text) = message else {
                continue;
            };
            let mut value: Value =
                serde_json::from_str(&text).map_err(|_| anyhow!("invalid Codex RPC response"))?;
            if value["id"] != id || value.get("method").is_some() {
                continue;
            }
            // Errors and config results can contain credentials. Never forward them verbatim.
            if let Some(error) = value.get("error") {
                return Err(rejection(error).into());
            }
            ensure!(value.get("result").is_some(), "Codex rejected {method}");
            return Ok(value["result"].take());
        }
        bail!(Rejected("timeout"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_handshake_skips_notifications_and_redacts_rpc_failures() {
        let (stream, peer) = UnixStream::pair().unwrap();
        let server = std::thread::spawn(move || {
            let mut ws = tungstenite::accept(peer).unwrap();
            for (method, response) in [
                ("initialize", json!({"id":0, "result":{}})),
                ("initialized", json!({"method":"server/event"})),
                ("account/read", json!({"id":1, "result":{"account":null}})),
                (
                    "config/read",
                    json!({"id":2, "error":{"message":"forbidden-secret"}}),
                ),
            ] {
                let request: Value =
                    serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
                assert_eq!(request["method"], method);
                ws.send(Message::Text(response.to_string().into())).unwrap();
            }
        });
        let mut client = Client::handshake(stream).unwrap();
        assert_eq!(client.peer, std::process::id());
        assert_eq!(
            client
                .request("account/read", json!({"refreshToken":false}))
                .unwrap(),
            json!({"account":null})
        );
        assert!(
            !client
                .request("config/read", json!({}))
                .unwrap_err()
                .to_string()
                .contains("forbidden-secret")
        );
        server.join().unwrap();
    }
}
