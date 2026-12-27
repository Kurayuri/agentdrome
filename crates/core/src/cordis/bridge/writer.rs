//! Write frames atomically with respect to each other. If cancellation arrives
//! mid-frame, finish only the started frame within a bounded grace period.
//! A withdrawn lease blocks even partial writes and retires the connection.
use super::{
    Answer, EXIT, EventGate, Pending, Request, callback::Lifetime, deadline, frame, protocol,
    unavailable,
};
use agentdrome_contracts::Outcome;
use serde_json::json;
use std::{
    collections::HashMap,
    future::{pending, poll_fn},
    pin::Pin,
    sync::Arc,
    task::Poll,
};
use tokio::{io::AsyncWrite, process::ChildStdin, sync::OwnedSemaphorePermit, time::Instant};

pub(super) type Calls = HashMap<u64, Pending>;

enum Purpose {
    Request(u64),
    Callback(u64),
    Control,
}

enum Authority {
    Call(Arc<Lifetime>),
    Event(Arc<EventGate>),
}

impl Authority {
    fn check(&self) -> Outcome<()> {
        match self {
            Self::Call(life) => life.check(),
            Self::Event(gate) => gate.check(),
        }
    }

    fn authorized(&self) -> Outcome<()> {
        match self {
            Self::Call(life) => life.authorized(),
            Self::Event(gate) => gate.check(),
        }
    }

    fn publish<T>(&self, send: impl FnOnce() -> T) -> Outcome<T> {
        match self {
            Self::Call(life) => life.publish(send),
            Self::Event(gate) => gate.publish(send),
        }
    }
}

pub(super) struct Packet {
    purpose: Purpose,
    bytes: Vec<u8>,
    offset: usize,
    life: Option<Authority>,
    abort_by: Option<Instant>,
    _quota: Option<OwnedSemaphorePermit>,
}

impl Packet {
    pub fn control(bytes: Vec<u8>) -> Self {
        Self {
            purpose: Purpose::Control,
            bytes,
            offset: 0,
            life: None,
            abort_by: None,
            _quota: None,
        }
    }

    pub fn answer(answer: Answer, calls: &Calls) -> Self {
        Self {
            purpose: Purpose::Callback(answer.owner),
            bytes: answer.bytes,
            offset: 0,
            abort_by: None,
            life: calls
                .get(&answer.owner)
                .and_then(|c| c.parent.as_ref())
                .map(|p| Authority::Call(p.life.clone())),
            _quota: answer._quota,
        }
    }

    pub fn keep(&mut self, calls: &mut Calls, next: &mut Option<Instant>) -> Outcome<bool> {
        let owner = match self.purpose {
            Purpose::Request(id) | Purpose::Callback(id) => id,
            Purpose::Control => return Ok(true),
        };
        let denied = self.life.as_ref().and_then(|l| l.check().err());
        if calls.contains_key(&owner) && denied.is_none() {
            return Ok(true);
        }
        if self.offset == 0 {
            if let Purpose::Request(_) = self.purpose
                && let Some(call) = calls.remove(&owner)
            {
                let _ = call.reply.send(Err(denied.unwrap_or_else(deadline)));
            }
            return Ok(false);
        }
        if let Some(life) = &self.life {
            life.authorized()?;
        }
        let grace = *self.abort_by.get_or_insert_with(|| Instant::now() + EXIT);
        if Instant::now() >= grace {
            return Err(deadline());
        }
        *next = Some(next.map_or(grace, |by| by.min(grace)));
        Ok(true)
    }

    pub fn advance(&mut self, n: usize, calls: &mut Calls) -> Outcome<bool> {
        self.offset += n;
        if self.offset < self.bytes.len() {
            return Ok(false);
        }
        match self.purpose {
            Purpose::Request(id) => calls.get_mut(&id).ok_or_else(protocol)?.sent = true,
            Purpose::Callback(id) => {
                if let Some(parent) = calls.get_mut(&id).and_then(|p| p.parent.as_mut()) {
                    parent.active = parent.active.checked_sub(1).ok_or_else(protocol)?;
                }
            }
            Purpose::Control => {}
        }
        Ok(true)
    }
}

pub(super) fn request(mut item: Request, id: u64, calls: &mut Calls) -> Option<Packet> {
    let life = item
        .pending
        .parent
        .as_ref()
        .map(|parent| Authority::Call(parent.life.clone()))
        .or_else(|| {
            item.pending
                .event
                .as_ref()
                .map(|e| Authority::Event(e.gate.clone()))
        });
    if let Some(parent) = &item.pending.parent {
        if let Err(error) = parent.life.check() {
            let _ = item.pending.reply.send(Err(error));
            return None;
        }
        if calls
            .values()
            .filter_map(|p| p.parent.as_ref())
            .any(|p| p.id == parent.id)
        {
            let _ = item.pending.reply.send(Err(protocol()));
            return None;
        }
        let ms = parent
            .life
            .deadline
            .saturating_duration_since(Instant::now())
            .as_millis();
        item.params["remaining_ms"] = json!(ms.clamp(1, 90000) as u64);
    }
    let mut msg = json!({"jsonrpc":"2.0","id":id,"method":item.method});
    msg["params"] = item.params;
    match frame::encode(&msg) {
        Ok(bytes) => {
            calls.insert(id, item.pending);
            Some(Packet {
                purpose: Purpose::Request(id),
                bytes,
                offset: 0,
                life,
                abort_by: None,
                _quota: item.quota,
            })
        }
        Err(error) => {
            let _ = item.pending.reply.send(Err(error));
            None
        }
    }
}

pub(super) async fn write(input: &mut ChildStdin, packet: Option<&Packet>) -> Outcome<usize> {
    let Some(packet) = packet else {
        return pending().await;
    };
    poll_fn(|cx| {
        if packet.offset == 0 && packet.life.as_ref().is_some_and(|l| l.check().is_err()) {
            // Let keep() discard it before starting a new application frame.
            return Poll::Ready(Ok(0));
        }
        let mut send = || Pin::new(&mut *input).poll_write(cx, &packet.bytes[packet.offset..]);
        let result = match packet.life.as_ref() {
            Some(life) => match life.publish(send) {
                Err(_) if packet.offset == 0 => return Poll::Ready(Ok(0)),
                result => result?,
            },
            None => send(),
        };
        match result {
            Poll::Ready(Ok(0) | Err(_)) => Poll::Ready(Err(unavailable())),
            Poll::Ready(Ok(n)) => Poll::Ready(Ok(n)),
            Poll::Pending => Poll::Pending,
        }
    })
    .await
}
