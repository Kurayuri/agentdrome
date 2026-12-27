//! Management contract and journal tests. All identities, data and network
//! links belong to temporary fixtures. No WebAuthn bypass or worker is started.
use super::*;
use crate::{
    host::App,
    identity::Identity,
    local::Controls,
    management::{
        self,
        authority::{self, Delegation},
        contract::{Action, METHOD, Request, Risk, VERSION, decode},
    },
};
use agentdrome_contracts::Role;
use agentdrome_transport::{Peer, Request as Rpc};
use anyhow::Result;
use std::{collections::BTreeSet, sync::Arc};
use tempfile::TempDir;
use tokio::time::{sleep, timeout};

fn actor(issuer: &str) -> Actor {
    Actor {
        owner: Owner {
            issuer: issuer.into(),
            operator: Uuid::new_v4().to_string(),
        },
        session: Uuid::new_v4().simple().to_string(),
        generation: 1,
        verified_until: 0,
    }
}

fn error<T>(result: Outcome<T>) -> String {
    result.err().expect("request must be rejected").code
}

async fn host(temp: &TempDir, name: &str, role: Role) -> Result<Arc<App>> {
    let home = temp.path().join(name);
    // Parallel fixtures can briefly inherit the just-closed lock through
    // plugin discovery before exec. Retry only this fixture's own restart.
    let restarting = home.join("host.lock").try_exists()?;
    let deadline = Instant::now() + Duration::from_millis(250);
    let app = loop {
        match App::open(&home, Some(role), Some(name)).await {
            Err(error)
                if restarting
                    && error.is::<agentdrome_core::HostBusy>()
                    && Instant::now() < deadline =>
            {
                sleep(Duration::from_millis(2)).await
            }
            result => break result?,
        }
    };
    let store = app.core.store();
    let (controls, _) = Controls::open(store)?;
    app.management
        .attach(&app, controls, Arc::new(Identity::open(store, 3210)?))?;
    Ok(app)
}

fn request(node: &str, command: Value) -> Value {
    json!({"node":node, "version":VERSION, "command":command})
}

#[path = "tests/contracts.rs"]
mod contracts;
#[path = "tests/operations.rs"]
mod operations;
#[path = "tests/targets.rs"]
mod targets;
