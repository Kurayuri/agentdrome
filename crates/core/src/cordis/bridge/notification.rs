//! No invocation identity or callback channel is attached to a notification.
//! The dedicated slots remain reserved until the child replies, even when
//! the task awaiting its receipt is cancelled.
use super::{Bridge, Pending, Request, busy, lifecycle_size, unavailable};
use agentdrome_contracts::{Fault, Outcome};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::sync::{Notify, OwnedSemaphorePermit, mpsc, oneshot};

pub(super) const MAX_NOTIFICATIONS: usize = 8;

pub(super) struct Notification {
    pub gate: Arc<EventGate>,
    _worker: OwnedSemaphorePermit,
    _subscription: OwnedSemaphorePermit,
}

pub(crate) struct EventGate {
    live: Mutex<bool>,
    check: Arc<dyn Fn() -> Outcome<()> + Send + Sync>,
    wake: Arc<Notify>,
}

fn denied() -> Fault {
    Fault::new("forbidden", "Cordis subscription is not active")
}

impl EventGate {
    pub fn revoke(&self) {
        *self.live.lock().unwrap() = false;
        self.wake.notify_one();
    }

    pub fn check(&self) -> Outcome<()> {
        self.publish(|| ())
    }

    /// Never run an outside check under the write guard. Keep the actual
    /// nonblocking write ordered with synchronous local revocation.
    pub fn publish<T>(&self, send: impl FnOnce() -> T) -> Outcome<T> {
        if !*self.live.lock().unwrap() {
            return Err(denied());
        }
        if (self.check)().is_err() {
            self.revoke();
            return Err(denied());
        }
        let live = self.live.lock().unwrap();
        if !*live {
            return Err(denied());
        }
        Ok(send())
    }
}

impl Bridge {
    pub fn event_gate(&self, check: Arc<dyn Fn() -> Outcome<()> + Send + Sync>) -> Arc<EventGate> {
        Arc::new(EventGate {
            live: Mutex::new(true),
            check,
            wake: self.wake.clone(),
        })
    }

    pub fn notification(
        &self,
        method: &'static str,
        params: Value,
        gate: Arc<EventGate>,
        subscription: OwnedSemaphorePermit,
    ) -> Outcome<oneshot::Receiver<Outcome<Value>>> {
        if !self.running() {
            return Err(unavailable());
        }
        gate.check()?;
        lifecycle_size(&json!({
            "jsonrpc":"2.0", "id":super::frame::MAX_ID, "method":method, "params":params
        }))?;
        let permit = self
            .event_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| busy())?;
        let (reply, receiver) = oneshot::channel();
        self.notifications
            .try_send(Request {
                method,
                params,
                quota: None, // capped at eight 64 KiB envelopes, independent of calls
                pending: Pending {
                    reply,
                    parent: None,
                    sent: false,
                    event: Some(Notification {
                        gate,
                        _worker: permit,
                        _subscription: subscription,
                    }),
                },
            })
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => busy(),
                mpsc::error::TrySendError::Closed(_) => unavailable(),
            })?;
        Ok(receiver)
    }
}
