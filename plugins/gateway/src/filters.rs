//! Optional stages on an approved local route. Verify the whole chain before
//! disclosing anything. Only the stage name can cross the failure boundary.
mod request;
#[cfg(test)]
mod tests;
mod unique;

use agentdrome_plugin_sdk::valid_id;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
enum Stage {
    Request,
    Privacy,
    Event,
}

impl Stage {
    fn capability(self) -> &'static str {
        match self {
            Self::Request => "gateway.filter.request",
            Self::Privacy => "gateway.filter.privacy",
            Self::Event => "gateway.filter.event",
        }
    }

    fn failure(self) -> Failure {
        Failure {
            stage: self,
            status: 502,
        }
    }
}

#[derive(Debug)]
pub(super) struct Failure {
    stage: Stage,
    pub status: u16,
}

impl Failure {
    pub fn report(&self) -> Value {
        json!({"status":self.status,"filter_failure":self.stage})
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pin<'a> {
    stage: Stage,
    id: &'a str,
    version: &'a str,
    digest: &'a str,
    timeout_ms: u64,
    on_error: &'a str,
}

impl Pin<'_> {
    fn authorized(&self, resolved: Option<&Value>) -> bool {
        let Some(handler) = resolved.and_then(|r| r.get(self.stage.capability())) else {
            return false;
        };
        // Only authorized private handlers receive the permissions, effect
        // and dependency fields. A public read is never a fallback.
        valid_id(self.id)
            && !self.version.trim().is_empty()
            && self.digest.len() == 64
            && self.digest.bytes().all(|b| b.is_ascii_hexdigit())
            && self.timeout_ms == 2000
            && self.on_error == "stop"
            && handler["id"] == self.id
            && handler["version"] == self.version
            && handler["digest"] == self.digest
            && handler["bound"] == true
            && handler["effect"] == "read"
            && handler["permissions"] == json!(["model-content"])
            && handler["grants"] == json!([])
            && handler["requires"] == json!([])
    }
}

#[derive(Default)]
pub(super) struct Chain {
    stages: Vec<Stage>,
}

impl Chain {
    pub fn resolve(route: &Value, resolved: Option<&Value>, wire: &str) -> Result<Self, Failure> {
        let mut chain = Self::default();
        let Some(filters) = route.get("filters") else {
            return Ok(chain);
        };
        for item in filters.as_array().ok_or_else(|| Stage::Request.failure())? {
            if !item["stage"].is_string() {
                return Err(Stage::Request.failure());
            }
            let stage = Stage::deserialize(&item["stage"]).map_err(|_| Stage::Request.failure())?;
            let pin = Pin::deserialize(item).map_err(|_| stage.failure())?;
            // The host verifies this gateway's source before dispatch. Reject
            // a stale or incompatible route returned by proxy.resolve as well.
            if route["adapter"]["id"] != "gateway"
                || !route["adapter"]["digest"].is_null()
                || (stage == Stage::Request && !matches!(wire, "responses" | "chat"))
                || chain.stages.last().is_some_and(|last| *last >= stage)
                || !pin.authorized(resolved)
            {
                return Err(stage.failure());
            }
            chain.stages.push(stage);
        }
        Ok(chain)
    }

    pub fn events(&self, wire: &'static str) -> Option<EventFilter> {
        self.stages.contains(&Stage::Event).then_some(EventFilter {
            wire,
            remaining: 4096,
        })
    }
}

fn input(wire: &str, body: &[u8]) -> Value {
    json!({"version":1,"protocol":wire,"body":STANDARD.encode(body)})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    version: u8,
    allow: bool,
}

pub(super) struct EventFilter {
    wire: &'static str,
    remaining: usize,
}

impl EventFilter {
    pub fn allow(
        &mut self,
        block: &[u8],
        call: impl FnOnce(&str, Value) -> anyhow::Result<Value>,
    ) -> bool {
        // Enforce the host callback budget after metering the incoming event.
        if self.remaining == 0 {
            return false;
        }
        self.remaining -= 1;
        let Ok(reply) = call(Stage::Event.capability(), input(self.wire, block)) else {
            return false;
        };
        reply.is_object()
            && matches!(
                Decision::deserialize(&reply),
                Ok(Decision {
                    version: 1,
                    allow: true
                })
            )
    }
}

pub(super) fn event_failure() -> Value {
    Stage::Event.failure().report()
}
