//! Local CLI authorization. Validate adapter output before resolving a provider.
use crate::{
    host::{App, invalid},
    relay::offline,
};
use agentdrome_contracts::{Fault, Invoke, Outcome, Role};
use agentdrome_transport::Request;
use serde_json::{Value, json};
use uuid::Uuid;
impl App {
    async fn credential(&self, app: &str, id: &str, revision: u64) -> Outcome<Value> {
        let api = agentdrome_native_spec::lookup(app)
            .and_then(|a| a.direct)
            .ok_or_else(invalid)?;
        if revision == 0 || Uuid::parse_str(id).is_err() {
            return Err(invalid());
        }
        let req = Invoke::new("provider.resolve", json!({"id":id,"revision":revision})).app(app);
        let mut provider = self.local_service(&req).await?;
        if provider["id"] != id
            || provider["revision"] != revision
            || provider["app"] != app
            || provider["protocol"] != api.protocol()
        {
            return Err(Fault::new(
                "invalid_provider",
                "Provider identity or protocol changed",
            ));
        }
        if provider["assigned"] == true {
            if self.core.node.role != Role::Node {
                return Err(offline());
            }
            let hub = self.network.hub().ok_or_else(offline)?;
            let session = self.network.session_id(hub).ok_or_else(offline)?;
            provider["api_key"] = json!(self.relay.lease(&session, &provider)?);
        }
        if !provider["api_key"]
            .as_str()
            .is_some_and(|key| !key.is_empty())
        {
            return Err(Fault::new(
                "invalid_provider",
                "Provider unavailable for this credential request",
            ));
        }
        Ok(provider)
    }
    pub(crate) async fn native(&self, req: &Request) -> Outcome<Value> {
        use crate::native::profile::Selection;
        use agentdrome_native_spec::{Api, lookup};
        let app = req.params["app"].as_str().ok_or_else(invalid)?;
        let spec = lookup(app).ok_or_else(invalid)?;
        if req.method == "credential" {
            if spec.direct != Some(Api::ResponsesHelper) {
                return Err(invalid());
            }
            let id = req.params["id"].as_str().ok_or_else(invalid)?;
            let rev = req.params["revision"].as_u64().ok_or_else(invalid)?;
            return self.credential(app, id, rev).await;
        }
        let account = req.params["account_id"].as_str();
        let instance = req.params["instance_id"].as_str();
        if (!req.params["account_id"].is_null() && account.is_none())
            || (!req.params["instance_id"].is_null() && instance.is_none())
            || account.is_some() && instance.is_some()
            || account.is_some_and(|id| Uuid::parse_str(id).is_err())
        {
            return Err(invalid());
        }
        let mut input = json!({});
        if let Some(id) = account {
            input["account_id"] = json!(id);
        }
        if let Some(id) = instance {
            input["instance_id"] = json!(id);
        }
        let instance = instance
            .map(Uuid::parse_str)
            .transpose()
            .map_err(|_| invalid())?;
        let mut launch = self
            .local_service(&Invoke::new("runtime.launch", input).app(app))
            .await?;
        let selected = Selection::parse(
            spec,
            self.core.store().home(),
            launch.clone(),
            account,
            instance,
        )
        .map_err(|_| {
            Fault::new(
                "invalid_profile",
                "启动描述与受管账号、实例、目录或参数不符，请重新核对",
            )
        })?;
        if let Selection::Provider {
            provider_id,
            revision,
            ..
        } = selected
        {
            launch["provider"] = self
                .credential(app, &provider_id.to_string(), revision)
                .await?;
        }
        Ok(launch)
    }
}
