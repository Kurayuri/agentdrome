//! A child can only call services authorized for a live parent, on the
//! connection that issued that parent. No child-supplied context is forwarded.
use super::{Bridge, busy, frame, protocol, unavailable};
use crate::{cordis::services::Access, registry::Lease};
use agentdrome_contracts::{Fault, Outcome};
use futures_util::{StreamExt, stream::FuturesUnordered};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    future::{Future, pending},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::{
    sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc, oneshot},
    time::Instant,
};

pub(super) const PER_CALL: usize = 16;
pub(super) const CHANNEL: usize = 64;

/// Waiting and replying consume the same slot. Once a callback is admitted
/// its result never has to compete for capacity with another invocation.
pub(super) struct Answer {
    pub owner: u64,
    pub bytes: Vec<u8>,
    pub _quota: Option<OwnedSemaphorePermit>,
}

struct Ticket {
    owner: u64,
    seq: u64,
    channel: mpsc::OwnedPermit<Answer>,
    outbound: Arc<Semaphore>,
    _inbound: OwnedSemaphorePermit,
}

impl Ticket {
    fn answer(self, result: Outcome<Value>) {
        let mut quota = None;
        let bytes = match result {
            Ok(value) => {
                let mut msg = json!({"jsonrpc":"2.0","id":format!("cb:{}",self.seq)});
                msg["result"] = value;
                let encoded = frame::measure(&msg).and_then(|size| {
                    quota = Some(
                        self.outbound
                            .try_acquire_many_owned(size)
                            .map_err(|_| busy())?,
                    );
                    frame::encode(&msg)
                });
                encoded.unwrap_or_else(|fault| frame::rejected(self.seq, frame::error_code(&fault)))
            }
            Err(error) => frame::rejected(self.seq, frame::error_code(&error)),
        };
        self.channel.send(Answer {
            owner: self.owner,
            bytes,
            _quota: quota,
        });
    }
}

struct Callback {
    params: Value,
    ticket: Ticket,
}

pub(super) struct Lifetime {
    pub deadline: Instant,
    lease: Option<Lease>,
    access: Option<Access>,
    cancelled: AtomicBool,
    wake: Arc<Notify>,
}

impl Lifetime {
    pub fn check(&self) -> Outcome<()> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(Fault::new("cancelled", "Cordis call cancelled"));
        }
        if Instant::now() >= self.deadline {
            return Err(super::deadline());
        }
        self.authorized()
    }

    pub fn authorized(&self) -> Outcome<()> {
        self.publish(|| ())
    }

    pub fn publish<T>(&self, send: impl FnOnce() -> T) -> Outcome<T> {
        let deliver = || match &self.lease {
            Some(lease) => lease.publish(send),
            None => Ok(send()),
        };
        match &self.access {
            Some(access) => access.publish(deliver)?,
            None => deliver(),
        }
    }

    async fn revoked(&self) {
        match (&self.lease, &self.access) {
            (Some(lease), Some(access)) => tokio::select! {
                _ = lease.revoked() => {},
                _ = access.revoked() => {},
            },
            (Some(lease), None) => lease.revoked().await,
            (None, Some(access)) => access.revoked().await,
            (None, None) => pending().await,
        }
    }
}

struct Cancel(Arc<Lifetime>);
impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.cancelled.store(true, Ordering::Release);
        self.0.wake.notify_one();
    }
}

/// The pipe driver owns this record from admission to the terminal reply.
pub(super) struct Parent {
    pub id: String,
    pub generation: String,
    pub life: Arc<Lifetime>,
    pub cancel_by: Option<Instant>,
    pub active: usize,
    services: HashSet<String>,
    remaining: usize,
    callbacks: mpsc::Sender<Callback>,
    _slot: OwnedSemaphorePermit,
}

pub(super) struct Capacity {
    pub replies: mpsc::Sender<Answer>,
    pub inbound: Arc<Semaphore>,
    pub outbound: Arc<Semaphore>,
}

impl Parent {
    /// Return a short refusal without waiting for a handler or a queue slot.
    pub fn accept(
        &mut self,
        limits: &Capacity,
        owner: u64,
        seq: u64,
        request: frame::Call,
        size: u32,
    ) -> Outcome<()> {
        if request.generation != self.generation {
            return Err(protocol());
        }
        self.life.check()?;
        // A syntactically valid but unauthorized call still costs one.
        self.remaining = self
            .remaining
            .checked_sub(1)
            .ok_or_else(|| Fault::new("size_limit", "Cordis callback limit exceeded"))?;
        if !self.services.contains(&request.capability) {
            return Err(Fault::new("forbidden", "Undeclared Cordis service"));
        }
        if let Some(access) = &self.life.access {
            access.claim(&request.capability)?;
        }
        if self.active >= PER_CALL {
            return Err(busy());
        }
        let ticket = Ticket {
            owner,
            seq,
            _inbound: limits
                .inbound
                .clone()
                .try_acquire_many_owned(size)
                .map_err(|_| busy())?,
            channel: limits
                .replies
                .clone()
                .try_reserve_owned()
                .map_err(|_| busy())?,
            outbound: limits.outbound.clone(),
        };
        let mut params = json!({"capability":request.capability});
        params["input"] = request.input;
        self.callbacks
            .try_send(Callback { params, ticket })
            .map_err(|_| busy())?;
        self.active += 1;
        Ok(())
    }
}

impl Bridge {
    pub async fn invoke<F, Fut>(
        &self,
        ctx: super::super::CordisCall<'_>,
        mut params: Value,
        access: Option<Access>,
        mut callback: F,
    ) -> Outcome<Value>
    where
        F: FnMut(Value) -> Fut + Send,
        Fut: Future<Output = Outcome<Value>> + Send,
    {
        let (reply, mut terminal) = oneshot::channel();
        let (callbacks, mut events) = mpsc::channel(PER_CALL);
        if let Some(access) = &access {
            params["revision"] = json!(access.revision.to_string());
        }
        let life = Arc::new(Lifetime {
            deadline: ctx.deadline,
            lease: ctx.lease,
            access,
            cancelled: AtomicBool::new(false),
            wake: self.wake.clone(),
        });
        life.check()?;
        let parent = Parent {
            id: ctx.id.to_string(),
            generation: ctx.generation.to_string(),
            life: life.clone(),
            callbacks,
            services: ctx.services.iter().cloned().collect(),
            remaining: 256,
            active: 0,
            cancel_by: None,
            _slot: self.slots.clone().try_acquire_owned().map_err(|_| busy())?,
        };
        params["call_id"] = json!(parent.id);
        params["phase"] = json!("query");
        params["remaining_ms"] = json!(90000);
        params["services"] = Value::Object(
            parent
                .services
                .iter()
                .map(|k| (k.clone(), json!(1)))
                .collect(),
        );
        params["capability"] = json!(ctx.call.capability);
        params["input"] = ctx.call.input.clone();
        self.submit("invoke", params, reply, Some(parent))?;
        let _cancel = Cancel(life.clone());

        // Borrow the surrounding executor. Dropping this one future cancels
        // every descendant, including a blocked synchronous v1 child.
        let mut children = FuturesUnordered::new();
        loop {
            tokio::select! {
                biased;
                _ = life.revoked() => return Err(Fault::new("forbidden", "Cordis authorization was revoked")),
                result = &mut terminal => {
                    life.check()?;
                    return result.map_err(|_| unavailable())?;
                }
                Some((ticket, result)) = children.next(), if !children.is_empty() => {
                    life.check()?;
                    Ticket::answer(ticket, result);
                }
                Some(event) = events.recv() => {
                    life.check()?;
                    let work = callback(event.params);
                    children.push(async move { (event.ticket, work.await) });
                }
            }
        }
    }
}
