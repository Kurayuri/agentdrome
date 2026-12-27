//! One plan authorizes one whole directory package. Discovery and drain
//! happen before the commit gate. No per-component partial publication.
use super::{
    Core, PackageChange, internal_error,
    registry::{Registry, packages::PackagePlan},
};
use agentdrome_contracts::{Fault, Outcome};
use serde_json::Value;
use std::sync::Arc;

fn changed() -> Fault {
    Fault::new("conflict", "Package preview is no longer current")
}

impl Core {
    pub async fn packages(&self) -> Value {
        self.registry.read().await.package_list()
    }

    async fn package_draft(
        self: &Arc<Self>,
        change: PackageChange,
    ) -> Outcome<(Arc<Registry>, PackagePlan)> {
        let snapshot = self.registry.pin().await;
        let core = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut plan = snapshot.package_plan(&core.store, &core.node.id, change)?;
            snapshot.package_impact(&core.grants, &core.node.id, &mut plan)?;
            Ok((snapshot, plan))
        })
        .await
        .map_err(internal_error)?
    }

    /// Read-only. Authorizing a file upload does not authorize discovery.
    pub async fn preview_package(self: &Arc<Self>, change: PackageChange) -> Outcome<Value> {
        Ok(self.package_draft(change).await?.1.report)
    }

    /// The caller has independently approved the authority to execute code.
    /// Recompute on the actual target, including all current bindings and
    /// grants, before admitting discovery or touching a running scope.
    pub async fn apply_package(
        self: &Arc<Self>,
        change: PackageChange,
        reviewed: &Value,
        admit: impl Fn() -> Outcome<()> + Send + Sync,
    ) -> Outcome<Value> {
        admit()?;
        let (old, plan) = self.package_draft(change).await?;
        if &plan.report != reviewed {
            return Err(changed());
        }
        let ids = plan.drain.clone();
        // The candidate retains exactly the approved bytes. V1 discovery
        // uses a separate directory and can fail without stopping the old one.
        let prepared = plan.prepare(&self.store, reviewed, &admit).await?;
        let _drain = if ids.is_empty() {
            None
        } else {
            Some(
                self.drain_programs(old.clone(), ids.iter().cloned().collect())
                    .await?,
            )
        };
        admit()?;
        let stages = self
            .stage_scripts(&old, prepared.candidate(), &ids, &admit)
            .await?;
        let publish = async {
            let sealed = prepared.seal().await?;
            let _gate = self.mutation.write().await;
            let mut registry = self.registry.write().await;
            if registry.generation != old.generation {
                return Err(changed());
            }
            admit()?;
            registry.publish_package(&self.store, sealed, &admit)
        };
        let report = match publish.await {
            Ok(report) => report,
            Err(error) => {
                stages.cancel().await;
                return Err(error);
            }
        };
        stages.publish();
        let action = report["action"].as_str().unwrap_or("publish");
        self.log(
            &agentdrome_contracts::Invoke::new(format!("plugin.package.{action}"), Value::Null),
            report["id"].as_str().unwrap_or_default(),
            "applied",
            "",
        )
        .map_err(|_| {
            Fault::new(
                "outcome_unknown",
                "Inspect the installed package before retrying",
            )
        })?;
        Ok(report)
    }
}
