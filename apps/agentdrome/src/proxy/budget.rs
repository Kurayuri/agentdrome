//! The trusted CLI can scope a short-lived proxy lease to one caller. Only
//! references and attempt outcomes cross the boundary into the budget store.
use super::VerifiedRoute;
use crate::host::{App, invalid};
use agentdrome_contracts::{Fault, Invoke, Outcome, valid_id};
use agentdrome_core::PluginSource;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};
use uuid::Uuid;

#[derive(Clone)]
pub(super) struct Caller {
    name: String,
    revision: u64,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Grant {
    pub(super) id: Uuid,
    pub(super) revision: u64,
}

#[derive(Deserialize)]
struct Checked {
    allowed: bool,
    app: String,
    caller: String,
    revision: u64,
    providers: Vec<Grant>,
    models: Vec<String>,
}

fn denied() -> Fault {
    Fault::new(
        "forbidden",
        "调用方、模型或供应商未获授权，请核对本机授权和版本。",
    )
}

impl Checked {
    fn admits(&self, app: &str, caller: &Caller, verified: &VerifiedRoute) -> bool {
        let route = &verified.data;
        let mut ids = BTreeSet::new();
        self.allowed
            && verified.source == PluginSource::Distribution
            && self.app == app
            && self.caller == caller.name
            && self.revision > 0
            && self.revision == caller.revision
            && self.models.iter().any(|model| route["model"] == *model)
            && self
                .providers
                .iter()
                .all(|grant| !grant.id.is_nil() && grant.revision > 0 && ids.insert(grant.id))
            && self.providers.iter().any(|grant| {
                route["provider_id"] == grant.id.to_string()
                    && route["provider_revision"] == grant.revision
            })
    }
}

impl Caller {
    pub(super) async fn issue(
        host: &App,
        app: &str,
        name: String,
        route: &VerifiedRoute,
    ) -> Outcome<Self> {
        if !valid_id(&name) {
            return Err(invalid());
        }
        let grant = Self::check(host, app, json!({"caller":name})).await?;
        let caller = Self {
            name,
            revision: grant.revision,
        };
        if !grant.admits(app, &caller, route) {
            return Err(denied());
        }
        Ok(caller)
    }

    async fn check(host: &App, app: &str, params: Value) -> Outcome<Checked> {
        let value = host
            .local_service(&Invoke::new("caller.check", params).app(app))
            .await
            .map_err(|_| denied())?;
        serde_json::from_value(value).map_err(|_| denied())
    }

    pub(super) async fn authorized(
        &self,
        host: &App,
        app: &str,
        route: &VerifiedRoute,
    ) -> Outcome<Vec<Grant>> {
        let check = Self::check(
            host,
            app,
            json!({"caller":self.name,"revision":self.revision}),
        )
        .await?;
        if !check.admits(app, self, route) {
            return Err(denied());
        }
        Ok(check.providers)
    }

    pub(super) async fn reserve(
        &self,
        host: &App,
        app: &str,
        boot: Uuid,
        attempt: Uuid,
        route: &Value,
        policy: &str,
    ) -> Outcome<()> {
        let input = json!({"caller":self.name,"revision":self.revision,"attempt":attempt,"boot":boot,
            "provider_id":route["provider_id"],"provider_revision":route["provider_revision"],
            "model":route["model"],"policy":policy});
        let result = host
            .local_service(&Invoke::new("caller.reserve", input).app(app))
            .await
            .map_err(|_| denied())?;
        if result["allowed"] == true
            && result["reason"] == "reserved"
            && result["attempt"] == json!(attempt)
        {
            return Ok(());
        }
        match result["reason"].as_str() {
            Some("concurrency" | "budget") => {
                Err(Fault::new("busy", "调用方已达到并发或当日请求上限。"))
            }
            _ => Err(denied()),
        }
    }
}

/// Deliver the outcome to the originating boot epoch only. Dropping a client
/// cannot refund the reservation. A host crash also leaves its charge intact.
pub(super) async fn finish(
    host: &Arc<App>,
    app: &str,
    boot: Uuid,
    attempt: Uuid,
    outcome: &str,
) -> bool {
    let input = json!({"attempt":attempt,"boot":boot,"outcome":outcome});
    host.local_service(&Invoke::new("caller.finish", input).app(app))
        .await
        .is_ok_and(|v| v["finished"] == true && v["attempt"] == json!(attempt))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn caller_check_requires_matching_application_model_and_both_revisions() {
        let provider = Uuid::new_v4();
        let caller = Caller {
            name: "worker".into(),
            revision: 5,
        };
        let route = VerifiedRoute {
            data: json!({"provider_id":provider,"provider_revision":3,"model":"demo",
                "adapter":{"id":"gateway","digest":null,"builtin":true}}),
            source: PluginSource::Distribution,
        };
        let input = json!({"app":"codex","caller":"worker","revision":5,"allowed":true,
            "models":["demo"],"providers":[{"id":provider,"revision":3}]});
        let check = |v: Value| {
            serde_json::from_value::<Checked>(v)
                .unwrap()
                .admits("codex", &caller, &route)
        };
        assert!(check(input.clone()));
        let installed = VerifiedRoute {
            data: route.data.clone(),
            source: PluginSource::Installed,
        };
        assert!(
            !serde_json::from_value::<Checked>(input.clone())
                .unwrap()
                .admits("codex", &caller, &installed)
        );
        for (field, value) in [
            ("/app", json!("agy")),
            ("/caller", json!("other")),
            ("/allowed", json!(false)),
            ("/models/0", json!("other")),
            ("/revision", json!(6)),
            ("/providers/0/revision", json!(4)),
            ("/providers/0/id", json!(Uuid::new_v4())),
        ] {
            let mut changed = input.clone();
            *changed.pointer_mut(field).unwrap() = value;
            assert!(!check(changed), "{field}");
        }
    }
}
