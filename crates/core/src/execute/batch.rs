//! An opt-in callback for a single explicitly authorized refresh capability.
//! All children inherit the same node, binding snapshot, phase and call stack.
use super::*;
use futures_util::future::join_all;
use serde_json::json;

impl Executor<'_> {
    pub(super) async fn batch(&self, context: &Context<'_>, params: &Value) -> Outcome<Value> {
        let caller = context.plugin;
        let parent = context.call;
        let name = params["capability"]
            .as_str()
            .ok_or_else(|| bad("Missing dependency name"))?;
        let inputs = params["inputs"]
            .as_array()
            .ok_or_else(|| bad("Missing inputs"))?;
        let limit = self.grants.parallelism(caller.id(), name);
        if parent.phase != Phase::Apply
            || inputs.is_empty()
            || inputs.len() > limit
            || self.registry.host_only(name)
            || !caller.info.manifest.requires.iter().any(|id| id == name)
            || !caller.info.grants.iter().any(|entry| entry == name)
        {
            return Err(Fault::new("forbidden", "Parallel refresh not permitted"));
        }
        let mut req = Invoke::new(name, Value::Null).app(&parent.app);
        req.instance.clone_from(&parent.instance);
        let selected = self.registry.resolve(&req, 1)?;
        if !selected.authorized(caller, self.grants) {
            return Err(Fault::new("forbidden", "Parallel refresh not permitted"));
        }
        if selected.capability.effect != Effect::Refresh {
            return Err(bad("Only independent refreshes can run in parallel"));
        }
        let seconds = params["timeout_s"]
            .as_u64()
            .filter(|t| (1..=45).contains(t))
            .ok_or_else(|| bad("Invalid refresh deadline"))?;
        let rows = join_all(inputs.iter().map(|input| async move {
            let item = json!({"capability":name,"input":input});
            match self
                .dependency(context, &item, Some(Duration::from_secs(seconds)))
                .await
            {
                Ok(value) => json!({"value":value}),
                Err(error) => json!({"error_code":error.code}),
            }
        }))
        .await;
        Ok(Value::Array(rows))
    }
}
