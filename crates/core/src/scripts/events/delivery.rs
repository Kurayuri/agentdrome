//! One in-flight hint per mounted target. Input is a bounded set of local
//! watches, and busy listeners retain at most one dirty bit per topic.
use super::*;
use crate::{ServiceEvent, ServiceEvents};
use futures_util::stream::{FuturesUnordered, StreamExt};
use tokio::time::{Duration, sleep};

async fn next(mut source: ServiceEvents) -> Outcome<(ServiceEvents, ServiceEvent)> {
    let change = source.changed().await?;
    Ok((source, change))
}

pub(super) async fn run(
    subscription: &CordisSubscription,
    listeners: Vec<ServiceEvents>,
    mut ready: bool,
) -> Outcome<()> {
    let mut sources: FuturesUnordered<_> = listeners.into_iter().map(next).collect();
    let mut sequence = 0u64;
    let mut dirty = false;
    loop {
        if !ready && !dirty {
            let (source, event) = sources.next().await.ok_or_else(stale)??;
            // A provider change is announced once, after reconciliation
            // publishes a fresh revision. Never send it on the old one.
            if event != ServiceEvent::Invalidated {
                return Err(stale());
            }
            sources.push(next(source));
            dirty = true;
        }
        let topic = if std::mem::take(&mut ready) {
            CordisTopic::ServiceReady
        } else {
            dirty = false;
            CordisTopic::LedgerUpdated
        };
        sequence = sequence.checked_add(1).ok_or_else(stale)?;
        let send = subscription.event(topic, sequence);
        tokio::pin!(send);
        let result = loop {
            tokio::select! {
                biased;
                receipt = &mut send => break receipt,
                Some(change) = sources.next() => {
                    let (source, event) = change?;
                    if event != ServiceEvent::Invalidated {
                        return Err(stale());
                    }
                    dirty = true;
                    sources.push(next(source));
                }
            }
        };
        match result {
            Ok(_) => {}
            Err(fault) if fault.code == "cordis_invoke_failed" => {}
            Err(fault) if fault.code == "cordis_busy" => {
                match topic {
                    CordisTopic::ServiceReady => ready = true,
                    CordisTopic::LedgerUpdated => dirty = true,
                }
                sleep(Duration::from_millis(25)).await;
            }
            Err(fault) => return Err(fault),
        }
    }
}
