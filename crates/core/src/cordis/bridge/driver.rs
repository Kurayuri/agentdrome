//! This loop is the only reader and writer. It never awaits a child callback,
//! a lifecycle lock or capacity held by the opposite side of the connection.
use super::{
    Capacity, Channels, EXIT, Stop, callback, deadline, frame, protocol, unavailable,
    writer::{self, Calls, Packet},
};
use agentdrome_contracts::{Fault, MAX_FRAME, Outcome};
use serde_json::json;
use std::{collections::VecDeque, future::pending};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::Child,
    time::{Instant, sleep_until},
};

fn receive(
    calls: &mut Calls,
    limits: &Capacity,
    controls: &mut VecDeque<Packet>,
    previous: &mut u64,
    bytes: &[u8],
) -> Outcome<()> {
    match frame::parse(bytes)? {
        frame::Frame::Reply(id, mut result) => {
            if !calls.get(&id).is_some_and(|call| call.sent) {
                return Err(protocol());
            }
            let call = calls.remove(&id).ok_or_else(protocol)?;
            if call.parent.is_none() && bytes.len() > super::LIFECYCLE_BYTES {
                let _ = call.reply.send(Err(protocol()));
                return Err(protocol());
            }
            if let Some(parent) = call.parent {
                if let Err(error) = parent.life.check() {
                    result = Err(error);
                } else if parent.active > 0 && result.is_ok() {
                    // A detached promise cannot continue on its parent's authority.
                    result = Err(Fault::new(
                        "cordis_invoke_failed",
                        "Incomplete Cordis callback",
                    ));
                }
            }
            if let Some(event) = call.event
                && let Err(error) = event.gate.check()
            {
                result = Err(error);
            }
            let _ = call.reply.send(result);
        }
        frame::Frame::Request(seq, request) => {
            if seq <= *previous {
                return Err(protocol());
            }
            *previous = seq;
            let (id, parent) = calls
                .iter_mut()
                .filter(|(_, call)| call.sent)
                .filter_map(|(id, call)| Some((*id, call.parent.as_mut()?)))
                .find(|(_, parent)| parent.id == request.parent)
                .ok_or_else(protocol)?;
            if let Err(error) = parent.accept(limits, id, seq, request, bytes.len() as u32) {
                if error.code == "cordis_protocol" || controls.len() >= callback::CHANNEL {
                    return Err(protocol());
                }
                controls.push_back(Packet::control(frame::rejected(
                    seq,
                    frame::error_code(&error),
                )));
            }
        }
    }
    Ok(())
}

// Keep the slot until the script acknowledges cancellation. Otherwise repeated
// cancellations could start arbitrarily many handlers in one worker.
fn cancellations(calls: &mut Calls, controls: &mut VecDeque<Packet>) -> Outcome<Option<Instant>> {
    let mut nearest = None;
    for entry in calls.values_mut().filter(|c| c.sent) {
        let Some(parent) = entry.parent.as_mut() else {
            continue;
        };
        if parent.cancel_by.is_none() && parent.life.check().is_err() {
            let bytes = frame::encode(&json!({
                "jsonrpc":"2.0","method":"cancel",
                "params":{"call_id":parent.id,"generation":parent.generation}
            }))?;
            controls.push_front(Packet::control(bytes));
            parent.cancel_by = Some(Instant::now() + EXIT);
        }
        if parent.cancel_by.is_some_and(|by| Instant::now() >= by) {
            return Err(deadline());
        }
        let by = parent.cancel_by.unwrap_or(parent.life.deadline);
        nearest = Some(nearest.map_or(by, |old: Instant| old.min(by)));
    }
    Ok(nearest)
}

async fn grace(by: Option<Instant>) {
    match by {
        Some(by) => sleep_until(by).await,
        None => pending().await,
    }
}

pub(super) async fn drive(
    child: &mut Child,
    mut channels: Channels,
    calls: &mut Calls,
) -> Outcome<()> {
    let mut input = child.stdin.take().ok_or_else(unavailable)?;
    let mut output = BufReader::new(child.stdout.take().ok_or_else(unavailable)?);
    let mut bytes = Vec::new();
    let mut controls = VecDeque::new();
    let mut outgoing: Option<Packet> = None;
    let mut id = 0;
    let mut previous = 0;
    loop {
        let mut by = cancellations(calls, &mut controls)?;
        if let Some(packet) = &mut outgoing
            && !packet.keep(calls, &mut by)?
        {
            outgoing = None;
        }
        if outgoing.is_none() {
            outgoing = controls.pop_front();
        }
        let mut limited = (&mut output).take((MAX_FRAME + 1 - bytes.len()) as u64);
        tokio::select! {
            _ = channels.signal.changed() => {
                return if *channels.signal.borrow() == Stop::Close && calls.is_empty() {
                    Ok(())
                } else {
                    Err(unavailable())
                };
            }
            _ = child.wait() => return Err(unavailable()),
            _ = channels.wake.notified() => {}
            _ = grace(by) => {}
            read = limited.read_until(b'\n', &mut bytes) => {
                if read.map_err(|_| unavailable())? == 0 {
                    return Err(unavailable());
                }
                if bytes.len() > MAX_FRAME || bytes.last() != Some(&b'\n') {
                    return Err(protocol());
                }
                receive(calls, &channels.limits, &mut controls,&mut previous, &bytes)?;
                bytes.clear();
            }
            written = writer::write(&mut input, outgoing.as_ref()) => {
                let packet = outgoing.as_mut().ok_or_else(protocol)?;
                if packet.advance(written?, calls)? {
                    outgoing = None;
                }
            }
            Some(answer) = channels.answers.recv(), if outgoing.is_none() => {
                outgoing = Some(Packet::answer(answer, calls));
            }
            next = channels.queue.recv(), if outgoing.is_none() => {
                let Some(item) = next else { return Err(unavailable()) };
                if id == frame::MAX_ID { return Err(protocol()); }
                id += 1;
                outgoing = writer::request(item, id, calls);
            }
            // Event work cannot consume the lifecycle lane or the slots
            // reserved for a pending invocation and its terminal replies.
            Some(item) = channels.events.recv(), if outgoing.is_none()
                && channels.queue.is_empty() && channels.answers.is_empty() => {
                if id == frame::MAX_ID { return Err(protocol()); }
                id += 1;
                outgoing = writer::request(item, id, calls);
            }
        }
    }
}
