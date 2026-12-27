//! Opt-in Linux user supervisor. Only the supervisor owns the lifecycle.
//! Its child either runs the product or exposes the maintenance console.
mod driver;
mod model;
mod process;
mod systemd;
pub(crate) mod updates;
mod wire;

use agentdrome_contracts::{Fault, Outcome};
use anyhow::{Result, bail, ensure};
pub(crate) use model::{Intent, Status};
pub(crate) use process::Deployment;
use std::{net::SocketAddr, sync::OnceLock};
use uuid::Uuid;
use wire::{Reply, Request};

struct Link {
    channel: Uuid,
    maintenance: bool,
}

static LINK: OnceLock<Link> = OnceLock::new();

/// This is called only by the child, before opening the home or any plugin.
pub(crate) async fn attach(channel: Uuid) -> Result<()> {
    rustix::process::set_parent_process_death_signal(Some(rustix::process::Signal::TERM))?;
    let Reply::Boot { maintenance } = wire::request(channel, Request::Hello).await? else {
        bail!("supervisor did not accept the managed child");
    };
    ensure!(
        LINK.set(Link {
            channel,
            maintenance
        })
        .is_ok(),
        "supervisor already attached"
    );
    Ok(())
}

pub(crate) fn maintenance() -> bool {
    LINK.get().is_some_and(|link| link.maintenance)
}

pub(crate) fn allows(action: &str) -> bool {
    !maintenance()
        || action.starts_with("service.")
        || matches!(
            action,
            "updates.status" | "updates.archive" | "updates.local" | "updates.target"
        )
}

/// The listener, authentication and peer link configuration are ready.
/// Child creation by itself is never a successful start.
pub(crate) async fn ready(port: u16, peers: Option<SocketAddr>) -> Result<()> {
    if let Some(link) = LINK.get() {
        ensure!(
            matches!(
                wire::request(link.channel, Request::Ready { port, peers }).await?,
                Reply::Ok
            ),
            "unexpected supervisor readiness reply"
        );
    }
    Ok(())
}

fn unavailable() -> Fault {
    Fault::new("unavailable", "No independent service manager is available")
}

pub(crate) async fn inspect() -> Outcome<Status> {
    let Some(link) = LINK.get() else {
        return Ok(Status::unmanaged());
    };
    match wire::request(link.channel, Request::Inspect).await {
        Ok(Reply::State(state)) => Ok(state),
        _ => Err(unavailable()),
    }
}

pub(crate) async fn submit(id: Uuid, intent: Intent, guard: String) -> Outcome<()> {
    let link = LINK.get().ok_or_else(unavailable)?;
    match wire::request(link.channel, Request::Submit { id, intent, guard }).await {
        Ok(Reply::Ok) => Ok(()),
        Ok(Reply::Conflict) => Err(Fault::new("conflict", "Service state changed")),
        Ok(_) => Err(unavailable()),
        Err(_) => Err(Fault::new(
            "outcome_unknown",
            "Check the independent supervisor",
        )),
    }
}

/// Allow the manager to hand off only AFTER the target committed its journal.
/// A missing acknowledgement never causes an automatic retry.
pub(crate) async fn recorded(id: Uuid) {
    if let Some(link) = LINK.get() {
        let _ = wire::request(link.channel, Request::Recorded { id }).await;
    }
}

#[cfg(test)]
mod tests {
    use super::{
        model::{Intent, Receipt, Stage, Status, UnitState},
        wire::{self, Request},
    };
    use anyhow::Result;
    use uuid::Uuid;

    #[test]
    fn control_discovery_respects_availability_and_pending_handoffs() -> Result<()> {
        let mut state = Status::unmanaged();
        assert!(state.options().is_empty());
        state.manager_pid = Some(11);
        state.generation = Some(Uuid::new_v4());
        state.unit.state = UnitState::Conflict;
        assert_eq!(state.options(), [Intent::Stop, Intent::Restart]);
        state.unit.state = UnitState::Enabled;
        assert!(state.options().contains(&Intent::Disable));
        assert!(!state.options().contains(&Intent::Uninstall));
        let before = state.guard()?;
        state.generation = Some(Uuid::new_v4());
        assert_ne!(before, state.guard()?);
        state.process_pid = None;
        state.maintenance_pid = Some(42);
        assert!(state.options().contains(&Intent::Start));
        assert!(!state.options().contains(&Intent::Stop));
        state.latest = Some(Receipt {
            id: Uuid::new_v4(),
            intent: Intent::Start,
            stage: Stage::Accepted,
            at: 10,
        });
        assert!(state.options().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn channel_requires_peer_credentials_and_bounded_messages() -> Result<()> {
        use tokio::io::AsyncWriteExt;
        let (mut tx, mut rx) = tokio::io::duplex(32);
        let uid = rustix::process::geteuid().as_raw();
        wire::credentials(Some(10), uid, 10)?;
        assert!(wire::credentials(Some(11), uid, 10).is_err());
        assert!(wire::credentials(Some(10), uid ^ 1, 10).is_err());
        assert!(wire::credentials(None, uid, 10).is_err());
        tx.write_u32(256 * 1024).await?;
        assert!(wire::receive::<Request>(&mut rx).await.is_err());
        Ok(())
    }
}
