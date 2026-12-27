//! Two independent approvals, followed by one acknowledgement. Only status
//! reads are retried after a lost response. Neither side trusts a bare code.
use super::{
    Actor, App, authority, changed, denied,
    state::{Code, Invitation, Phase, digest},
    trust,
};
use agentdrome_contracts::{Fault, Outcome, Role};
use agentdrome_transport::{
    EnrollmentAction as Step, EnrollmentHandler, EnrollmentRequest, EnrollmentStatus as Status,
    PublicIdentity,
};
use async_trait::async_trait;
use std::{collections::BTreeSet, sync::Weak, time::Duration};
use subtle::ConstantTimeEq;

#[async_trait]
impl EnrollmentHandler for App {
    async fn enroll(&self, node: PublicIdentity, request: EnrollmentRequest) -> Status {
        if self.core.node.role != Role::Hub || self.management.pairing.endpoint.get().is_none() {
            return Status::Rejected;
        }
        // A slow operation must not resurrect an invitation when its original
        // confirmation or the transport handshake has already expired.
        let Ok(_gate) = self.management.mutation.try_lock() else {
            return Status::Busy;
        };
        receive(self, node, request).unwrap_or(Status::Rejected)
    }
}

fn receive(app: &App, node: PublicIdentity, request: EnrollmentRequest) -> Outcome<Status> {
    let mut book = app.management.pairing.book()?;
    let key = digest(&request.invite);
    let entry = book
        .invitations
        .iter_mut()
        .find(|e| bool::from(e.hash.ct_eq(&key)))
        .ok_or_else(denied)?;
    let scopes: BTreeSet<_> = request.scopes.into_iter().collect();
    let presented = agentdrome_transport::Peer {
        identity: node,
        endpoint: None,
    };
    if entry.phase == Phase::Expired {
        return Ok(Status::Expired);
    }
    if request.action == Step::Apply {
        if entry.phase != Phase::Issued {
            return Err(denied());
        }
        authority::current(app, &entry.actor)?;
        authority::validate(&scopes)?;
        trust::check_add(app, &presented)?;
        entry.phase = Phase::Pending;
        entry.peer = Some(presented);
        entry.scopes = scopes;
        return Ok(Status::Pending);
    }
    if entry.peer.as_ref() != Some(&presented) || entry.scopes != scopes {
        return Err(denied());
    }
    if entry.phase == Phase::Completed {
        // A late status read following a lost Ack must never undo removal.
        return if request.action == Step::Status && app.network.peers().contains(&presented) {
            Ok(Status::Completed)
        } else {
            Err(denied())
        };
    }
    if entry.phase == Phase::Cancelled {
        return Ok(Status::Cancelled);
    }
    if !matches!(entry.phase, Phase::Pending | Phase::Approved) {
        return Err(denied());
    }
    if request.action == Step::Cancel || authority::current(app, &entry.actor).is_err() {
        entry.phase = Phase::Cancelled;
        return Ok(Status::Cancelled);
    }
    match request.action {
        Step::Status => Ok(if entry.phase == Phase::Approved {
            Status::Approved
        } else {
            Status::Pending
        }),
        Step::Ack if entry.phase == Phase::Approved => {
            if let Err(error) = trust::change(app, &presented, true, BTreeSet::new()) {
                entry.phase = Phase::Failed;
                return Err(error);
            }
            entry.phase = Phase::Completed;
            Ok(Status::Completed)
        }
        _ => Err(denied()),
    }
}

fn flight(code: &Code, scopes: &BTreeSet<String>, action: Step) -> EnrollmentRequest {
    EnrollmentRequest {
        invite: code.secret.clone(),
        scopes: scopes.iter().cloned().collect(),
        action,
    }
}

/// Reserve the node's only enrollment slot before handing the application to
/// the hub. The worker can outlive an individual page, never a host restart.
pub(super) async fn join(
    app: &App,
    actor: &Actor,
    code: Code,
    scopes: BTreeSet<String>,
) -> Outcome<()> {
    let service = &app.management;
    let weak = service.console()?.app.clone();
    {
        let mut book = service.pairing.book()?;
        book.can_join(&code)?;
        trust::check_add(app, &code.hub)?;
        let mut request = Invitation::new(&code, actor, Phase::Pending);
        request.peer = Some(code.hub.clone());
        request.scopes = scopes.clone();
        book.joining = Some(request);
    }
    let result = app
        .network
        .enroll(&code.hub, flight(&code, &scopes, Step::Apply))
        .await;
    let error = match result {
        Ok(Status::Pending) => None,
        Err(_) => Some(Fault::new(
            "outcome_unknown",
            "Check the invitation status at both endpoints",
        )),
        Ok(status) => {
            let mut book = service.pairing.book()?;
            let entry = book.pending(code.id())?;
            entry.phase = match status {
                Status::Expired => Phase::Expired,
                Status::Cancelled => Phase::Cancelled,
                _ => Phase::Failed,
            };
            if status == Status::Busy {
                // The hub rejected admission before reading this application.
                book.joining = None;
                return Err(Fault::new(
                    "busy",
                    "Hub is busy, review the invitation again",
                ));
            }
            return Err(denied());
        }
    };
    tokio::spawn(watch(weak, code, scopes));
    error.map_or(Ok(()), Err)
}

async fn watch(weak: Weak<App>, code: Code, scopes: BTreeSet<String>) {
    let id = code.id();
    let mut sent = false;
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let Some(app) = weak.upgrade() else { return };
        let service = &app.management;
        let Ok(phase) = service.pairing.book().and_then(|book| {
            book.joining
                .as_ref()
                .filter(|v| v.id == id)
                .map(|v| v.phase)
                .ok_or_else(changed)
        }) else {
            return;
        };
        if phase == Phase::Cancelled {
            // The admin explicitly cancelled this attempt. Failure to notify
            // cannot restore local consent or allow a subsequent Ack.
            let _ = app
                .network
                .enroll(&code.hub, flight(&code, &scopes, Step::Cancel))
                .await;
            return;
        }
        if phase != Phase::Pending {
            return;
        }
        let Ok(mut status) = app
            .network
            .enroll(&code.hub, flight(&code, &scopes, Step::Status))
            .await
        else {
            continue;
        };
        if matches!(status, Status::Pending | Status::Busy) {
            continue;
        }
        let _gate = service.mutation.lock().await;
        {
            let Ok(mut book) = service.pairing.book() else {
                return;
            };
            let Ok(request) = book.pending(id) else {
                continue;
            };
            if authority::current(&app, &request.actor).is_err()
                || trust::check_add(&app, &code.hub).is_err()
            {
                request.phase = Phase::Cancelled;
                continue;
            }
        }
        if status == Status::Approved && !sent {
            sent = true;
            let Ok(reply) = app
                .network
                .enroll(&code.hub, flight(&code, &scopes, Step::Ack))
                .await
            else {
                continue;
            };
            if reply == Status::Busy {
                // This negative admission receipt proves no write was made.
                sent = false;
                continue;
            }
            status = reply;
        }
        let Ok(mut book) = service.pairing.book() else {
            return;
        };
        let Ok(request) = book.pending(id) else {
            return;
        };
        request.phase = match status {
            Status::Completed if sent && authority::current(&app, &request.actor).is_ok() => {
                if trust::change(&app, &code.hub, true, scopes).is_ok() {
                    Phase::Completed
                } else {
                    Phase::Failed
                }
            }
            Status::Expired => Phase::Expired,
            Status::Cancelled => Phase::Cancelled,
            Status::Approved | Status::Busy | Status::Pending => continue,
            _ => Phase::Failed,
        };
        return;
    }
}
