//! One private, full-duplex connection per child. The pipe driver correlates
//! frames, but only the original invocation can execute a dependency.
mod callback;
mod driver;
mod frame;
mod notification;
mod writer;

use super::{deadline, runtime::Snapshot, unavailable};
use agentdrome_contracts::{Fault, Outcome};
use callback::{Answer, Capacity, Parent};
pub(super) use notification::EventGate;
use notification::{MAX_NOTIFICATIONS, Notification};
use serde_json::Value;
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    process::{Child, Command},
    sync::{Mutex, Notify, OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch},
    time::timeout,
};

const MAX_PENDING: usize = 16;
const BUFFER: usize = 16 * 1024 * 1024;
// One lifecycle frame, including the maximum capability list and entry path.
const LIFECYCLE_BYTES: usize = 64 * 1024;
const EXIT: Duration = Duration::from_secs(2);
type Reply = oneshot::Sender<Outcome<Value>>;

pub(super) fn protocol() -> Fault {
    Fault::new("cordis_protocol", "Invalid Cordis bridge frame")
}

pub(super) fn busy() -> Fault {
    Fault::new("cordis_busy", "Cordis request queue full")
}

// Include the complete envelope, LF and the widest negotiated request ID.
// Measure the declaration itself before expanding it to a JSON tree.
pub(super) fn lifecycle_size(value: &impl serde::Serialize) -> Outcome<()> {
    if frame::measure(value)? as usize > LIFECYCLE_BYTES {
        return Err(frame::too_large());
    }
    Ok(())
}

pub(super) fn receipt_size(value: &Value) -> Outcome<()> {
    lifecycle_size(&serde_json::json!({"jsonrpc":"2.0","id":frame::MAX_ID,"result":value}))
}

struct Request {
    method: &'static str,
    params: Value,
    pending: Pending,
    quota: Option<OwnedSemaphorePermit>,
}

struct Pending {
    reply: Reply,
    parent: Option<Parent>,
    event: Option<Notification>,
    sent: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stop {
    Running,
    Close,
    Abort,
}

pub(super) struct Bridge {
    requests: mpsc::Sender<Request>,
    notifications: mpsc::Sender<Request>,
    event_slots: Arc<Semaphore>,
    slots: Arc<Semaphore>,
    outbound: Arc<Semaphore>,
    lifecycle: Mutex<()>,
    control: Arc<Semaphore>,
    wake: Arc<Notify>,
    stop: watch::Sender<Stop>,
    done: watch::Receiver<Option<Outcome<()>>>,
    pub entry: PathBuf,
}

// Lifecycle changes do not have a rollback protocol. A missing handshake,
// mount or disposal acknowledgement retires this worker, never its peers.
struct Change<'a>(Option<&'a Bridge>);

impl Drop for Change<'_> {
    fn drop(&mut self) {
        if let Some(bridge) = self.0 {
            bridge.abort();
        }
    }
}

impl Bridge {
    pub fn start(mut command: Command, snapshot: Snapshot) -> Outcome<Self> {
        let child = command.spawn().map_err(|_| unavailable())?;
        let (requests, queue) = mpsc::channel(MAX_PENDING + 1);
        let (notifications, events) = mpsc::channel(MAX_NOTIFICATIONS);
        let (replies, answers) = mpsc::channel(callback::CHANNEL);
        let (stop, signal) = watch::channel(Stop::Running);
        let (result, done) = watch::channel(None);
        let entry = snapshot.files.path().join("plugin.mjs");
        let outbound = Arc::new(Semaphore::new(BUFFER));
        let wake = Arc::new(Notify::new());
        let channels = Channels {
            queue,
            events,
            answers,
            signal,
            wake: wake.clone(),
            limits: Capacity {
                replies,
                inbound: Arc::new(Semaphore::new(BUFFER)),
                outbound: outbound.clone(),
            },
        };
        tokio::spawn(async move {
            let status = run(child, channels).await;
            drop(snapshot);
            result.send_replace(Some(status));
        });
        Ok(Self {
            requests,
            notifications,
            event_slots: Arc::new(Semaphore::new(MAX_NOTIFICATIONS)),
            slots: Arc::new(Semaphore::new(MAX_PENDING)),
            outbound,
            lifecycle: Mutex::new(()),
            control: Arc::new(Semaphore::new(LIFECYCLE_BYTES)),
            wake,
            stop,
            done,
            entry,
        })
    }

    pub fn abort(&self) {
        self.stop.send_replace(Stop::Abort);
    }

    pub fn running(&self) -> bool {
        *self.stop.borrow() == Stop::Running && !self.requests.is_closed()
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

    fn submit(
        &self,
        method: &'static str,
        params: Value,
        reply: Reply,
        parent: Option<Parent>,
    ) -> Outcome<()> {
        if *self.stop.borrow() != Stop::Running {
            return Err(unavailable());
        }
        let budget = if parent.is_some() {
            &self.outbound
        } else {
            &self.control
        };
        let quota = budget
            .clone()
            .try_acquire_many_owned(frame::measure(&params)?)
            .map_err(|_| busy())?;
        self.requests
            .try_send(Request {
                method,
                params,
                pending: Pending {
                    reply,
                    parent,
                    event: None,
                    sent: false,
                },
                quota: Some(quota),
            })
            .map_err(|e| match e {
                mpsc::error::TrySendError::Full(_) => busy(),
                mpsc::error::TrySendError::Closed(_) => unavailable(),
            })
    }

    pub async fn request(
        &self,
        method: &'static str,
        params: Value,
        budget: Duration,
    ) -> Outcome<Value> {
        self.change(method, params, budget, None, || Ok(())).await
    }

    pub async fn change(
        &self,
        method: &'static str,
        params: Value,
        budget: Duration,
        expected: Option<&Value>,
        begin: impl FnOnce() -> Outcome<()>,
    ) -> Outcome<Value> {
        lifecycle_size(&serde_json::json!({
            "jsonrpc":"2.0","id":frame::MAX_ID,"method":method,"params":params
        }))?;
        if let Some(expected) = expected {
            receipt_size(expected)?;
        }
        // The extra request slot belongs to a single lifecycle change. Wait
        // before arming its timeout and abort guard. Ordinary calls, callbacks
        // and cancellations never need this lock, including during drain.
        let _admission = self.lifecycle.lock().await;
        begin()?;
        if expected.is_some() {
            // A partial callback write disables the ordinary request queue.
            // Recheck withdrawals even if its parent future is not polled.
            self.wake.notify_one();
        }
        let mut change = Change(Some(self));
        let (reply, rx) = oneshot::channel();
        self.submit(method, params, reply, None)?;
        let reply = timeout(budget, rx)
            .await
            .map_err(|_| deadline())?
            .map_err(|_| unavailable())?;
        // A withdrawal is irreversible. Without the exact receipt the host
        // and child may disagree about which service owns a name.
        if let Some(expected) = expected
            && reply.as_ref().ok() != Some(expected)
        {
            return Err(reply.err().unwrap_or_else(protocol));
        }
        change.0 = None;
        reply
    }
}

struct Channels {
    queue: mpsc::Receiver<Request>,
    events: mpsc::Receiver<Request>,
    answers: mpsc::Receiver<Answer>,
    signal: watch::Receiver<Stop>,
    wake: Arc<Notify>,
    limits: Capacity,
}

async fn run(mut child: Child, channels: Channels) -> Outcome<()> {
    let mut pending = HashMap::new();
    let result = driver::drive(&mut child, channels, &mut pending).await;
    // The driver has dropped stdin. Let the bootstrap run its EOF cleanup.
    let failure = match result {
        Ok(()) => match timeout(EXIT, child.wait()).await {
            Ok(Ok(status)) if status.success() => return Ok(()),
            Ok(_) => unavailable(),
            Err(_) => deadline(),
        },
        Err(error) => error,
    };
    // Stop descendants as soon as the pipe breaks, before waiting to reap.
    for active in pending.into_values() {
        let _ = active.reply.send(Err(failure.clone()));
    }
    super::runtime::terminate(&mut child).await;
    Err(failure)
}
