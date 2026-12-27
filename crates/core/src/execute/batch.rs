//! An opt-in callback for a single explicitly authorized refresh capability.
//! All children inherit the same node, binding snapshot, phase and call stack.
use super::*;
use futures_util::future::join_all;
use serde_json::json;

impl Executor<'_> {
    pub(super) async fn batch(
        &self,
        caller: &Plugin,
        parent: &Call,
        params: &Value,
        stack: &[String],
    ) -> Outcome<Value> {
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
            || !caller.info.grants.iter().any(|entry| entry == name)
        {
            return Err(Fault::new("forbidden", "Parallel refresh not permitted"));
        }
        let mut req = Invoke::new(name, Value::Null).app(&parent.app);
        req.instance.clone_from(&parent.instance);
        if self.registry.select(&req)?.capability(name)?.effect != Effect::Refresh {
            return Err(bad("Only independent refreshes can run in parallel"));
        }
        let seconds = params["timeout_s"]
            .as_u64()
            .filter(|t| (1..=45).contains(t))
            .ok_or_else(|| bad("Invalid refresh deadline"))?;
        let rows = join_all(inputs.iter().map(|input| async move {
            let item = json!({"capability":name,"input":input});
            match timeout(
                Duration::from_secs(seconds),
                self.dependency(caller, parent, &item, stack.to_vec()),
            )
            .await
            {
                Ok(Ok(value)) => json!({"value":value}),
                Ok(Err(e)) => json!({"error_code":e.code}),
                Err(_) => json!({"error_code":"plugin_timeout"}),
            }
        }))
        .await;
        Ok(Value::Array(rows))
    }
}
