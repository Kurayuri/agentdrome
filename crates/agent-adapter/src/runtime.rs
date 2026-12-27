//! The same read/preview/apply contract for native daemons, hubs and desktops.
use agentdrome_platform::{desktop, process::Process, proxy::Proxy};
use agentdrome_plugin_sdk::{Call, Phase};
use anyhow::{Context as _, Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::{path::PathBuf, process::Command};

#[derive(Serialize)]
pub struct State {
    pub status: &'static str,
    pub target: &'static str,
    pub pid: Option<u32>,
    pub start_ticks: Option<u64>,
    pub version: Option<String>,
}

impl State {
    pub fn new(target: &'static str, status: &'static str) -> Self {
        Self {
            status,
            target,
            pid: None,
            start_ticks: None,
            version: None,
        }
    }

    pub fn running(target: &'static str, process: &Process) -> Self {
        Self {
            pid: Some(process.pid),
            start_ticks: Some(process.start),
            ..Self::new(target, "running")
        }
    }

    fn render(&self, call: &Call) -> Result<Value> {
        let mut value = serde_json::to_value(self)?;
        value["app"] = json!(call.app);
        value["instance"] = json!(call.instance);
        Ok(value)
    }

    pub fn matches(&self, process: &Process) -> bool {
        self.pid == Some(process.pid) && self.start_ticks == Some(process.start)
    }
}

pub trait Runtime {
    fn inspect(&self) -> Result<State>;
    fn start(&self, proxy: &Proxy) -> Result<()>;
    fn stop(&self, expected: &State) -> Result<()>;

    /// Evaluate launch requirements before interrupting a running instance.
    fn preflight(&self, proxy: &Proxy) -> Result<()>;

    /// If a runtime supports version selection, bind each start or restart
    /// confirmation to the executable that passed preflight.
    fn launch_review(&self) -> Result<Option<Value>> {
        Ok(None)
    }

    /// Acquire any application-native lock *before* reading the current state.
    fn lock(&self) -> Result<impl Sized> {
        Ok(())
    }

    fn dispatch(&self, call: &Call) -> Result<Value> {
        let action = call.capability.as_str();
        if action == "runtime.status" {
            return self.inspect()?.render(call);
        }
        ensure!(
            matches!(action, "runtime.start" | "runtime.stop" | "runtime.restart"),
            "unsupported runtime action"
        );
        let proxy: Proxy = serde_json::from_value(call.input.clone())?;
        proxy.check()?;
        let apply = matches!(call.phase, Phase::Apply);
        let _lock = if apply { Some(self.lock()?) } else { None };
        let state = self.inspect()?;
        ensure!(
            matches!(state.status, "running" | "stopped")
                || state.status == "unhealthy" && state.pid.is_some() && action != "runtime.start",
            "cannot safely operate on this instance"
        );
        let starting =
            action != "runtime.stop" && (state.status == "stopped" || action == "runtime.restart");
        if starting {
            self.preflight(&proxy)?;
        }
        let mut preview = state.render(call)?;
        if starting && let Some(receipt) = self.launch_review()? {
            preview["launch"] = receipt;
        }
        preview["interrupts_tasks"] = json!(state.status != "stopped" && action != "runtime.start");
        preview["action"] = json!(action);
        if matches!(call.phase, Phase::Preview) {
            return Ok(preview);
        }
        ensure!(
            apply && call.preview.as_ref() == Some(&preview),
            "runtime changed, preview again"
        );

        if action != "runtime.start" && state.status != "stopped" {
            self.stop(&state)?;
            ensure!(self.inspect()?.status == "stopped", "stop not verified");
        }
        if starting {
            self.start(&proxy)?;
        }
        let after = self.inspect()?;
        ensure!(
            after.status
                == if action == "runtime.stop" {
                    "stopped"
                } else {
                    "running"
                },
            "runtime transition not verified"
        );
        after.render(call)
    }
}

pub struct Desktop<F> {
    pub executable: Option<PathBuf>,
    pub prepare: F,
}

impl<F: Fn(&mut Command, &Proxy, bool) -> Result<()>> Runtime for Desktop<F> {
    fn inspect(&self) -> Result<State> {
        let Some(exe) = &self.executable else {
            return Ok(State::new("desktop", "unavailable"));
        };
        Ok(match desktop::inspect(exe)? {
            Some(process) => State::running("desktop", &process),
            None => State::new("desktop", "stopped"),
        })
    }

    fn preflight(&self, proxy: &Proxy) -> Result<()> {
        let exe = self.executable.as_ref().context("desktop not installed")?;
        let mut command = Command::new(exe);
        proxy.configure(&mut command, true)?;
        (self.prepare)(&mut command, proxy, false)
    }

    fn start(&self, proxy: &Proxy) -> Result<()> {
        let exe = self.executable.as_ref().context("desktop not installed")?;
        let mut command = Command::new(exe);
        proxy.configure(&mut command, true)?;
        (self.prepare)(&mut command, proxy, true)?;
        desktop::start(exe, &mut command)?;
        Ok(())
    }

    fn stop(&self, expected: &State) -> Result<()> {
        let exe = self.executable.as_ref().context("desktop not installed")?;
        let process = desktop::inspect(exe)?.context("desktop already stopped")?;
        ensure!(expected.matches(&process), "desktop changed");
        process.stop()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct Fixture {
        version: Cell<u64>,
        running: Cell<bool>,
        ready: Cell<bool>,
    }
    impl Runtime for Fixture {
        fn inspect(&self) -> Result<State> {
            let mut state = State::new(
                "fixture",
                if self.running.get() {
                    "running"
                } else {
                    "stopped"
                },
            );
            state.start_ticks = Some(self.version.get());
            Ok(state)
        }
        fn preflight(&self, _: &Proxy) -> Result<()> {
            ensure!(self.ready.get(), "unavailable binary");
            Ok(())
        }
        fn start(&self, _: &Proxy) -> Result<()> {
            self.running.set(true);
            self.version.set(self.version.get() + 1);
            Ok(())
        }
        fn stop(&self, _: &State) -> Result<()> {
            self.running.set(false);
            Ok(())
        }
    }
    #[test]
    fn stale_or_unlaunchable_restart_leaves_original_running() {
        let fixture = Fixture {
            version: Cell::new(1),
            running: Cell::new(true),
            ready: Cell::new(true),
        };
        let mut call = Call {
            node: "test".into(),
            local_node: "local".into(),
            hub_id: None,
            app: "mock".into(),
            instance: "default".into(),
            capability: "runtime.restart".into(),
            input: json!({}),
            preview: None,
            phase: Phase::Preview,
            role: Default::default(),
        };
        call.preview = Some(fixture.dispatch(&call).unwrap());
        assert_eq!(fixture.version.get(), 1);
        call.phase = Phase::Apply;
        fixture.version.set(2);
        assert!(fixture.dispatch(&call).is_err());
        fixture.version.set(1);
        fixture.ready.set(false);
        assert!(fixture.dispatch(&call).is_err());
        assert!(fixture.running.get());
        fixture.ready.set(true);
        assert!(fixture.dispatch(&call).is_ok());
        assert_eq!(fixture.version.get(), 2);
    }
}
