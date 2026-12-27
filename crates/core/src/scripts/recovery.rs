//! Bound recovery to a single script, independently of its number of scopes.
//! Count automatic starts, including workers that die soon after their ready
//! receipt. Only a full healthy minute restores the original retry budget.
use super::*;
use serde_json::{Value, json};
use tokio::time::{Duration, Instant};

#[cfg(test)]
mod tests;

const DELAYS: [u64; 3] = [1, 2, 4];
const STABLE: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Default)]
enum Phase {
    #[default]
    Starting,
    Ready(Instant),
    WaitingService,
    WaitingRuntime,
    Backoff(Instant),
    Paused,
}

#[derive(Default)]
pub(super) struct Recovery {
    pub generation: u64,
    // A second failure may leave every visible counter and the registry
    // unchanged. Only the exact suspension that was reviewed may be retried.
    pub ticket: uuid::Uuid,
    phase: Phase,
    attempts: u8,
    error: Option<&'static str>,
    restarting: bool,
}

fn category(code: &str) -> &'static str {
    match code {
        "cordis_node_missing" => "cordis_node_missing",
        "cordis_node_version" => "cordis_node_version",
        "cordis_runtime_invalid" => "cordis_runtime_invalid",
        "cordis_incompatible_runtime" => "cordis_incompatible_runtime",
        "cordis_timeout" => "cordis_timeout",
        "cordis_cleanup_failed" => "cordis_cleanup_failed",
        "cordis_entry_invalid" => "cordis_entry_invalid",
        "cordis_capability_mismatch" => "cordis_capability_mismatch",
        "cordis_protocol" => "cordis_protocol",
        "cordis_stale_generation" => "cordis_stale_generation",
        "cordis_invoke_failed" => "cordis_invoke_failed",
        "cordis_startup_failed" => "cordis_startup_failed",
        "cordis_entry_mismatch" => "cordis_entry_mismatch",
        "cordis_identity_mismatch" => "cordis_identity_mismatch",
        "plugin_unavailable" => "plugin_unavailable",
        _ => "cordis_unavailable",
    }
}

impl Recovery {
    pub fn blocked(&self) -> bool {
        matches!(
            self.phase,
            Phase::WaitingRuntime | Phase::Paused | Phase::Backoff(_)
        )
    }

    pub fn retryable(&self) -> bool {
        matches!(self.phase, Phase::WaitingRuntime | Phase::Paused)
    }

    pub fn admit(&self) -> Outcome<()> {
        if self.blocked() || self.restarting {
            let code = if matches!(self.phase, Phase::WaitingRuntime) {
                self.error.unwrap_or("cordis_unavailable")
            } else {
                "cordis_unavailable"
            };
            return Err(Fault::new(
                code,
                "Cordis service is not ready. Check runtime diagnostics.",
            ));
        }
        Ok(())
    }

    pub fn tick(&mut self, now: Instant) -> bool {
        match self.phase {
            Phase::Ready(since) if now.duration_since(since) >= STABLE => {
                self.attempts = 0;
                self.error = None;
                false
            }
            Phase::Starting => true,
            Phase::Backoff(until) => now >= until,
            _ => false,
        }
    }

    pub fn waiting(&mut self, generation: u64, error: Option<&str>) {
        self.generation = generation;
        // A temporarily missing route cannot clear a suspension. Otherwise
        // rebinding the route could bypass the explicit retry requirement.
        if self.retryable() || matches!(self.phase, Phase::Backoff(until) if Instant::now() < until)
        {
            return;
        }
        self.phase = Phase::WaitingService;
        self.error = error.map(category);
        self.restarting = false;
    }

    pub fn fail(&mut self, generation: u64, code: &str, now: Instant) {
        self.generation = generation;
        self.ticket = uuid::Uuid::new_v4();
        self.restarting = false;
        self.error = Some(category(code));
        if matches!(
            code,
            "cordis_node_missing"
                | "cordis_node_version"
                | "cordis_runtime_invalid"
                | "cordis_incompatible_runtime"
        ) {
            self.phase = Phase::WaitingRuntime;
        } else if let Some(&delay) = DELAYS.get(self.attempts as usize) {
            self.phase = Phase::Backoff(now + Duration::from_secs(delay));
        } else {
            self.phase = Phase::Paused;
        }
    }

    pub fn begin(&mut self, generation: u64, manual: bool, now: Instant) -> bool {
        self.generation = generation;
        if manual {
            if !self.retryable() {
                return false;
            }
            self.attempts = 0;
            self.restarting = true;
            self.phase = Phase::Starting;
        } else if matches!(self.phase, Phase::Backoff(until) if now >= until) {
            self.attempts += 1;
            self.restarting = true;
            self.phase = Phase::Starting;
        }
        !self.blocked()
    }

    /// A fresh acknowledgement for every still-authorized target is required
    /// before the supervisor can count a successful restart.
    pub fn ready(&mut self, generation: u64, now: Instant) -> bool {
        self.generation = generation;
        if !matches!(self.phase, Phase::Ready(_)) {
            self.phase = Phase::Ready(now);
        }
        std::mem::take(&mut self.restarting)
    }

    pub fn status(&self, id: &str, scopes: usize, now: Instant) -> Value {
        let state = match self.phase {
            Phase::Starting => "starting",
            Phase::Ready(_) => "ready",
            Phase::WaitingService => "waiting_service",
            Phase::WaitingRuntime => "waiting_runtime",
            Phase::Backoff(_) => "backoff",
            Phase::Paused => "paused",
        };
        let retry = match self.phase {
            Phase::Backoff(until) => Some(until.saturating_duration_since(now).as_millis() as u64),
            _ => None,
        };
        json!({"plugin":id,"generation":self.generation,"state":state,
            "attempts":self.attempts,"retry_in_ms":retry,"last_error":self.error,
            "retryable":self.retryable(),"scopes":scopes,
            "retry_id": self.retryable().then_some(self.ticket)})
    }
}
