//! One private, full-duplex connection per child. A single driver owns both
//! pipes and correlates replies. It never holds a routing or lifecycle lock.
use super::{deadline, runtime::Snapshot, unavailable};
use agentdrome_contracts::{Fault, MAX_FRAME, Outcome};
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::{mpsc, oneshot, watch},
    time::timeout,
};

const MAX_PENDING: usize = 16;
const EXIT: Duration = Duration::from_secs(2);
type Reply = oneshot::Sender<Outcome<Value>>;

pub(super) fn protocol() -> Fault {
    Fault::new("cordis_protocol", "Invalid Cordis bridge reply")
}

fn parse(frame: &[u8]) -> Outcome<(u64, Outcome<Value>)> {
    let mut msg: Value = serde_json::from_slice(frame).map_err(|_| protocol())?;
    // Calls from a child need a separate, host-authorized dispatch path.
    // They cannot currently be treated as replies, even with a valid id.
    if msg["jsonrpc"] != "2.0" || msg.as_object().is_none_or(|o| o.len() != 3) {
        return Err(protocol());
    }
    let id = msg["id"].as_u64().ok_or_else(protocol)?;
    if let Some(value) = msg.get_mut("result") {
        return Ok((id, Ok(value.take())));
    }
    let error = &msg["error"];
    let name = error["data"]["code"].as_str().ok_or_else(protocol)?;
    let code = match name {
        "parse_error" => -32700,
        "invalid_request" => -32600,
        "method_not_found" => -32601,
        "invalid_params" => -32602,
        "incompatible_runtime"
        | "identity_mismatch"
        | "invalid_state"
        | "stale_generation"
        | "entry_mismatch"
        | "capability_mismatch"
        | "startup_failed"
        | "invoke_failed"
        | "cleanup_failed"
        | "size_limit" => -32000,
        _ => return Err(protocol()),
    };
    if error["code"] != code || !error["message"].is_string() {
        return Err(protocol());
    }
    // Only the enumerated error name crosses the process boundary.
    Ok((
        id,
        Err(Fault::new(
            format!("cordis_{name}"),
            "Cordis request failed",
        )),
    ))
}

struct Request {
    method: &'static str,
    params: Value,
    reply: Reply,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stop {
    Running,
    Close,
    Abort,
}

pub(super) struct Bridge {
    requests: mpsc::Sender<Request>,
    stop: watch::Sender<Stop>,
    done: watch::Receiver<Option<Outcome<()>>>,
    pub entry: PathBuf,
}

// Until the bridge supports per-call cancellation, abandoning an accepted
// request retires its process. No request is transparently resubmitted.
struct Cancel<'a>(Option<&'a Bridge>);

impl Drop for Cancel<'_> {
    fn drop(&mut self) {
        if let Some(bridge) = self.0 {
            bridge.abort();
        }
    }
}

impl Bridge {
    pub fn start(mut command: Command, snapshot: Snapshot) -> Outcome<Self> {
        let child = command.spawn().map_err(|_| unavailable())?;
        let (requests, queue) = mpsc::channel(MAX_PENDING);
        let (stop, signal) = watch::channel(Stop::Running);
        let (result, done) = watch::channel(None);
        let entry = snapshot.files.path().join("plugin.mjs");
        tokio::spawn(async move {
            let status = run(child, queue, signal).await;
            drop(snapshot);
            result.send_replace(Some(status));
        });
        Ok(Self {
            requests,
            stop,
            done,
            entry,
        })
    }

    pub fn abort(&self) {
        self.stop.send_replace(Stop::Abort);
    }

    pub async fn close(&self) -> Outcome<()> {
        self.stop.send_if_modified(|state| {
            if *state != Stop::Running {
                return false;
            }
            *state = Stop::Close;
            true
        });
        let mut done = self.done.clone();
        done.wait_for(Option::is_some)
            .await
            .map_err(|_| unavailable())?
            .clone()
            .ok_or_else(unavailable)?
    }

    pub async fn request(
        &self,
        method: &'static str,
        params: Value,
        budget: Duration,
    ) -> Outcome<Value> {
        if *self.stop.borrow() != Stop::Running {
            return Err(unavailable());
        }
        let (reply, rx) = oneshot::channel();
        self.requests
            .try_send(Request {
                method,
                params,
                reply,
            })
            .map_err(|e| match e {
                mpsc::error::TrySendError::Full(_) => {
                    Fault::new("cordis_busy", "Cordis request queue full")
                }
                mpsc::error::TrySendError::Closed(_) => unavailable(),
            })?;
        let mut cancel = Cancel(Some(self));
        let reply = timeout(budget, rx).await.map_err(|_| deadline())?;
        cancel.0 = None;
        reply.map_err(|_| unavailable())?
    }
}

async fn run(
    mut child: Child,
    queue: mpsc::Receiver<Request>,
    signal: watch::Receiver<Stop>,
) -> Outcome<()> {
    let mut pending = HashMap::new();
    let result = drive(&mut child, queue, signal, &mut pending).await;
    // The driver has dropped stdin. Let the bootstrap run its EOF cleanup.
    let failure = match result {
        Ok(()) => match timeout(EXIT, child.wait()).await {
            Ok(Ok(status)) if status.success() => return Ok(()),
            Ok(_) => unavailable(),
            Err(_) => deadline(),
        },
        Err(error) => error,
    };
    super::runtime::terminate(&mut child).await;
    for reply in pending.into_values() {
        let _ = reply.send(Err(failure.clone()));
    }
    Err(failure)
}

async fn drive(
    child: &mut Child,
    mut queue: mpsc::Receiver<Request>,
    mut signal: watch::Receiver<Stop>,
    pending: &mut HashMap<u64, Reply>,
) -> Outcome<()> {
    let mut input = child.stdin.take().ok_or_else(unavailable)?;
    let mut output = BufReader::new(child.stdout.take().ok_or_else(unavailable)?);
    let mut frame = Vec::new();
    let mut outgoing = Vec::new();
    let mut offset = 0;
    let mut id = 0u64;
    loop {
        // read_until and write are cancellation-safe. Keep partial data and
        // account for it in the same frame budget on every select iteration.
        let mut limited = (&mut output).take((MAX_FRAME + 1 - frame.len()) as u64);
        tokio::select! {
            biased;
            _ = signal.changed() => {
                return if *signal.borrow() == Stop::Close && pending.is_empty() {
                    Ok(())
                } else {
                    Err(unavailable())
                };
            }
            _ = child.wait() => return Err(unavailable()),
            read = limited.read_until(b'\n', &mut frame) => {
                if read.map_err(|_| unavailable())? == 0 {
                    return Err(unavailable());
                }
                if frame.len() > MAX_FRAME || frame.last() != Some(&b'\n') {
                    return Err(protocol());
                }
                let (received, value) = parse(&frame)?;
                // A pending id is not evidence that the complete request
                // has already been delivered across the pipe.
                if received == id && offset != outgoing.len() {
                    return Err(protocol());
                }
                frame.clear();
                let reply = pending.remove(&received).ok_or_else(protocol)?;
                let _ = reply.send(value);
            }
            written = input.write(&outgoing[offset..]), if offset < outgoing.len() => {
                let n = written.map_err(|_| unavailable())?;
                if n == 0 {
                    return Err(unavailable());
                }
                offset += n;
            }
            next = queue.recv(), if offset == outgoing.len() && pending.len() < MAX_PENDING => {
                let Some(request) = next else { return Ok(()) };
                if id == 9_007_199_254_740_991 {
                    return Err(protocol());
                }
                id += 1;
                outgoing = serde_json::to_vec(&json!({
                    "jsonrpc":"2.0","id":id,"method":request.method,"params":request.params,
                })).map_err(|_| protocol())?;
                if outgoing.len() >= MAX_FRAME {
                    let _ = request.reply.send(Err(Fault::new("size_limit","Cordis frame exceeds limit")));
                    outgoing.clear();
                } else {
                    outgoing.push(b'\n');
                    pending.insert(id, request.reply);
                }
                offset = 0;
            }
        }
    }
}
