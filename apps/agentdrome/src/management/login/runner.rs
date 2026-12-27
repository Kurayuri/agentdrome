//! Login never holds the global mutation gate while the user is in a browser.
//! The worker independently checks the initiating session, grant, connection,
//! account revision and installed adapters, including while a CLI is silent.
use super::{
    App,
    accounts::Account,
    codex::Client,
    proof::{self, Proof},
    sessions::{Attempt, State},
};
use agentdrome_contracts::now;
use std::{io::ErrorKind, path::Path, time::Duration};
use tokio::time::{interval, sleep};

pub(super) fn vacant(home: &Path) -> bool {
    home.join("auth.json")
        .symlink_metadata()
        .is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

pub(super) async fn recheck(app: &App, account: &Account, generation: u64) -> Option<Proof> {
    account.check(app, generation).await.ok()?;
    let home = account.profile(app, false).ok()?;
    let node = &app.core.node.id;
    let before = proof::local(&home, node)?;
    let mut client = Client::spawn(&home).ok()?;
    let result = async {
        client.initialize(&home).await.ok()?;
        client.verify(&home, node).await.ok()
    }
    .await;
    client.close().await;
    account.check(app, generation).await.ok()?;
    let current = account.profile(app, false).ok()?;
    if current != home || proof::local(&current, node)? != before {
        return None;
    }
    result
}

async fn watch(app: &App, task: &Attempt) -> &'static str {
    let mut tick = interval(Duration::from_millis(750));
    let mut round = 0;
    loop {
        tick.tick().await;
        if now() >= task.expires {
            return "expired";
        }
        if task.check(app).is_err() || app.core.generation().await != task.generation {
            return "changed";
        }
        if round == 3 {
            if task.account.check(app, task.generation).await.is_err() {
                return "changed";
            }
            round = 0;
        }
        round += 1;
    }
}

async fn device(app: &App, task: &Attempt, client: &mut Client, home: &Path, login: bool) -> State {
    if let Err(reason) = client.initialize(home).await {
        return State::Ended(reason);
    }
    if login {
        if !vacant(home) {
            return State::Ended("existing");
        }
        if task.account.check(app, task.generation).await.is_err() || task.check(app).is_err() {
            return State::Ended("changed");
        }
        if let Err(reason) = client
            .authorize(|code| {
                app.management.login.update(task, State::Waiting(code));
            })
            .await
        {
            return State::Ended(reason);
        }
    }
    app.management.login.update(task, State::Checking);
    match client.verify(home, &app.core.node.id).await {
        Ok(proof) => State::Verified(proof),
        Err(reason) => State::Ended(reason),
    }
}

async fn external(app: &App, task: &Attempt, login: bool) -> State {
    loop {
        let observation = match task.account.agy_status(app, task.generation).await {
            Ok(status) => status,
            Err(_) => return State::Ended("changed"),
        };
        if !login || observation == "shared_keyring" {
            return State::Ended(observation);
        }
        app.management
            .login
            .update(task, State::External(observation));
        sleep(Duration::from_secs(4)).await;
    }
}

async fn work(app: &App, task: &Attempt, client: &mut Option<Client>, login: bool) -> State {
    if task.account.check(app, task.generation).await.is_err() || task.check(app).is_err() {
        return State::Ended("changed");
    }
    let Ok(home) = task.account.profile(app, login) else {
        return State::Ended("unavailable");
    };
    if task.account.app == "agy" {
        return external(app, task, login).await;
    }
    if login && !vacant(&home) {
        return State::Ended("existing");
    }
    if !login && proof::local(&home, &app.core.node.id).is_none() {
        return State::Ended("unverified");
    }
    let cli = match Client::spawn(&home) {
        Ok(child) => client.insert(child),
        Err(reason) => return State::Ended(reason),
    };
    device(app, task, cli, &home, login).await
}

pub(super) async fn run(app: &App, task: &Attempt) {
    let mut client = None;
    let seconds = (task.expires - now()).clamp(0, 240) as u64;
    let mut result = tokio::select! {
        biased;
        _ = task.stop.notified() => State::Ended("cancelled"),
        _ = sleep(Duration::from_secs(seconds)) => State::Ended("expired"),
        reason = watch(app, task) => State::Ended(reason),
        result = work(app, task, &mut client, task.action.id == "login.start") => result,
    };
    if let Some(child) = client {
        child.close().await;
    }
    if matches!(result, State::Verified(_))
        && (task.account.check(app, task.generation).await.is_err() || task.check(app).is_err())
    {
        result = State::Ended("changed");
    }
    app.management.login.update(task, result);
}
