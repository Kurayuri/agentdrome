//! Local parent/child protocol. An abstract Unix address is per generation.
//! It carries no authority. Both endpoints also check Linux peer credentials.
use super::model::{Intent, Status};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{net::SocketAddr, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    time::timeout,
};
use uuid::Uuid;

const MAX_FRAME: usize = 128 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub enum Request {
    Hello,
    Health(super::updates::Health),
    Update(super::updates::Request),
    Ready {
        port: u16,
        peers: Option<SocketAddr>,
    },
    Inspect,
    Submit {
        id: Uuid,
        intent: Intent,
        guard: String,
    },
    Recorded {
        id: Uuid,
    },
}

#[derive(Deserialize, Serialize)]
pub enum Reply {
    Boot { maintenance: bool },
    Update(super::updates::Reply),
    Trial,
    Ok,
    State(Status),
    Conflict,
    Failed,
}

fn address(id: Uuid) -> String {
    format!("\0agentdrome-supervisor-{id}")
}

pub fn bind(id: Uuid) -> Result<UnixListener> {
    Ok(UnixListener::bind(address(id))?)
}

pub fn check(stream: &UnixStream, pid: u32) -> Result<()> {
    let peer = stream.peer_cred()?;
    credentials(peer.pid(), peer.uid(), pid)
}

pub(super) fn credentials(actual: Option<i32>, uid: u32, expected: u32) -> Result<()> {
    ensure!(
        expected > 0
            && actual == Some(i32::try_from(expected)?)
            && uid == rustix::process::geteuid().as_raw(),
        "invalid supervisor peer"
    );
    Ok(())
}

pub async fn send(stream: &mut UnixStream, value: impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(&value)?;
    ensure!(bytes.len() <= MAX_FRAME, "large supervisor frame");
    stream.write_u32(u32::try_from(bytes.len())?).await?;
    stream.write_all(&bytes).await?;
    Ok(())
}

pub async fn receive<T: DeserializeOwned>(stream: &mut (impl AsyncRead + Unpin)) -> Result<T> {
    let size = stream.read_u32().await? as usize;
    ensure!((1..=MAX_FRAME).contains(&size), "invalid supervisor frame");
    let mut bytes = vec![0; size];
    stream.read_exact(&mut bytes).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

pub async fn request(channel: Uuid, payload: Request) -> Result<Reply> {
    let seconds = if matches!(payload, Request::Update(_)) {
        90
    } else {
        20
    };
    timeout(Duration::from_secs(seconds), async {
        let parent = rustix::process::getppid().context("missing supervisor")?;
        let mut stream = UnixStream::connect(address(channel)).await?;
        check(&stream, parent.as_raw_nonzero().get() as u32)?;
        send(&mut stream, payload).await?;
        receive(&mut stream).await
    })
    .await?
}
