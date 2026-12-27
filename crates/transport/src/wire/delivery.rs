//! Authorization for a queued event stays on its originating host. A peer
//! only ever sees the v1 JSON value, never a capability or a reusable token.
use super::{Packet, channel, offline};
use agentdrome_contracts::{Fault, Outcome};
use serde_json::Value;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{Semaphore, mpsc},
    time::timeout,
};
use uuid::Uuid;

pub type Events = mpsc::Sender<Delivery>;
type Check = Arc<dyn Fn() -> Outcome<()> + Send + Sync>;

/// The receiver rechecks protected frames after any local backpressure.
pub struct Delivery {
    value: Value,
    check: Option<Check>,
}

impl Delivery {
    pub fn guarded(value: Value, check: Check) -> Self {
        Self {
            value,
            check: Some(check),
        }
    }

    pub fn into_value(self) -> Outcome<Value> {
        if let Some(check) = self.check {
            check()?;
        }
        Ok(self.value)
    }
}

impl From<Value> for Delivery {
    fn from(value: Value) -> Self {
        Self { value, check: None }
    }
}

/// One reply can already be queued when the socket writer rejects its first
/// event. Suppress the rest of that reply even if the task has been reaped.
#[derive(Clone, Default)]
pub(super) struct Ticket {
    closed: Arc<AtomicBool>,
    check: Option<Check>,
}

impl Ticket {
    pub(super) fn same_call(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.closed, &other.closed)
    }

    pub(super) fn closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub(super) fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }

    pub(super) fn check(&self) -> Outcome<()> {
        if let Some(check) = &self.check {
            // The caller's diagnostic may contain local details.
            check().map_err(|_| Fault::new("forbidden", "Stream authorization revoked"))?;
        }
        Ok(())
    }

    pub(super) async fn forward(
        &mut self,
        id: Uuid,
        mut rx: mpsc::Receiver<Delivery>,
        window: Option<&Semaphore>,
        queue: &mpsc::Sender<Packet>,
    ) -> Outcome<()> {
        while let Some(event) = rx.recv().await {
            // Keep the most recent guard for the trailing response, too.
            if event.check.is_some() {
                self.check = event.check;
            }
            self.check()?;
            if let Some(window) = window {
                // Wait only in this call. Keep our place in the credit queue
                // while a stalled consumer cannot return its first credit.
                let credit = timeout(Duration::from_secs(90), window.acquire());
                tokio::pin!(credit);
                let permit = loop {
                    tokio::select! {
                        biased;
                        result = &mut credit => break result.map_err(|_| channel::slow())?
                            .map_err(|_| channel::slow())?,
                        _ = tokio::time::sleep(Duration::from_millis(250)), if self.check.is_some() => self.check()?,
                    }
                };
                self.check()?;
                permit.forget();
            }
            let slot = queue.reserve().await.map_err(|_| offline())?;
            self.check()?;
            slot.send(Packet::Event {
                id,
                event: event.value,
                local: Some(self.clone()),
            });
        }
        Ok(())
    }
}
