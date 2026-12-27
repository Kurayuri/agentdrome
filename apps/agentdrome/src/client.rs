//! A command either owns a short-lived local host or reuses its active service.
use crate::{
    host::{App, Startup},
    http::Endpoint,
};
use agentdrome_contracts::{Invoke, Snapshot};
use agentdrome_transport::Request;
use anyhow::Result;
use serde_json::{Value, json};
use std::{fs, path::Path, sync::Arc};

pub enum Client {
    Direct(Arc<App>),
    Running(Endpoint),
}
pub fn is_running(home: &Path) -> Result<bool> {
    let path = home.join("host.lock");
    if !path.try_exists()? {
        return Ok(false);
    }
    let lock = fs::OpenOptions::new().read(true).write(true).open(path)?;
    match lock.try_lock() {
        Ok(()) => Ok(false),
        Err(fs::TryLockError::WouldBlock) => Ok(true),
        Err(fs::TryLockError::Error(e)) => Err(e.into()),
    }
}
impl Client {
    pub(crate) async fn open(home: &Path, startup: Startup) -> Result<Self> {
        agentdrome_core::private_dir(home)?;
        // A concurrent one-shot command owns the lock but publishes no HTTP
        // endpoint. Wait for its lock, or for a new service to finish booting.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            match App::open_with(home, None, None, startup).await {
                Ok(app) => return Ok(Self::Direct(app)),
                Err(error) if error.is::<agentdrome_core::HostBusy>() => {
                    if let Ok(endpoint) = Endpoint::read(home) {
                        return Ok(Self::Running(endpoint));
                    }
                    if std::time::Instant::now() >= deadline {
                        return Err(error);
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
                Err(error) => return Err(error),
            }
        }
    }
    pub async fn rpc(&self, method: &str, params: Value) -> Result<Value> {
        let req = Request::new(method, params);
        match self {
            Self::Direct(app) if method == "local" => {
                let store = app.core.store();
                let (controls, _) = crate::local::Controls::open(store)?;
                Ok(controls.cli(store, req.params)?)
            }
            Self::Direct(app) => Ok(app.dispatch(req, true).await?),
            Self::Running(endpoint) => endpoint.call(&req).await,
        }
    }
    pub async fn action(&self, mut req: Invoke, node: &str, apply: bool) -> Result<Value> {
        req.node = node.to_owned();
        let mut response = self.rpc("invoke", json!(req)).await?;
        if req.capability == "plugin.bind" {
            let start = std::time::Instant::now();
            let mut previous = 0;
            while response["status"] == "preview"
                && response["result"]["review"]["continuable"] == true
            {
                if !apply {
                    response["next"] = json!(
                        "Repeat this preview to continue checking history. No binding has changed."
                    );
                    if matches!(self, Self::Direct(_)) {
                        response.as_object_mut().unwrap().remove("operation_id");
                    }
                    return Ok(response);
                }
                let count = response["result"]["review"]["records"]
                    .as_u64()
                    .unwrap_or(0);
                anyhow::ensure!(
                    count > previous && start.elapsed().as_secs() < 300,
                    "History changed or validation took too long. Binding retained. Preview again."
                );
                previous = count;
                response = self.rpc("invoke", json!(req)).await?;
            }
        }
        if response["status"] == "preview" {
            if apply {
                response = self
                    .rpc(
                        "confirm",
                        json!({"node":node,"operation_id":response["operation_id"]}),
                    )
                    .await?;
            } else if matches!(self, Self::Direct(_)) {
                response.as_object_mut().unwrap().remove("operation_id");
                response["next"] = json!("Run again with --apply to authorize this operation");
            }
        }
        Ok(response)
    }
    pub async fn status(&self, node: &str, app: Option<String>) -> Result<Value> {
        let snapshot: Snapshot =
            serde_json::from_value(self.rpc("snapshot", json!({"node":node})).await?)?;
        let mut targets = std::collections::BTreeSet::new();
        for p in snapshot.plugins {
            if p.status != "ready" || p.manifest.find("runtime.status").is_none() {
                continue;
            }
            let instances = if p.manifest.instances.is_empty() {
                vec!["default".into()]
            } else {
                p.manifest.instances
            };
            for name in p.manifest.apps {
                if app.as_ref().is_some_and(|a| *a != name) {
                    continue;
                }
                for instance in &instances {
                    targets.insert((name.clone(), instance.clone()));
                }
            }
        }
        let mut rows = Vec::new();
        for (app, instance) in targets {
            let mut req = Invoke::new("runtime.status", json!({})).app(&app);
            req.instance = instance.clone();
            match self.action(req, node, false).await {
                Ok(v) => rows.push(v["result"].clone()),
                Err(e) => rows.push(
                    json!({"app":app,"instance":instance,"status":"unknown","error":e.to_string()}),
                ),
            }
        }
        Ok(json!({"node":snapshot.node,"instances":rows}))
    }
}
