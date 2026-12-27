//! Transfer a stateful capability group as one operation. The host understands
//! the pagination envelope but never interprets the business rows.
mod owner;
mod plan;
use crate::{Core, registry::bad};
use agentdrome_contracts::{Effect, Invoke, Outcome, Phase, PluginInfo, Visibility};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const PAGE_LIMIT: u64 = 100;

/// Verify both the plugin receipt and the actual ordered JSON rows on each pass.
/// Length prefixes keep adjacent scalar rows unambiguous across page boundaries.
struct Verification {
    schema: u64,
    snapshot: String,
    total: u64,
    received: u64,
    previous: String,
    content: Sha256,
}

impl Verification {
    fn new(first: &Value) -> Outcome<Self> {
        Ok(Self {
            schema: first["schema"]
                .as_u64()
                .ok_or_else(|| bad("Missing snapshot schema"))?,
            snapshot: first["snapshot"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| bad("Missing snapshot identifier"))?
                .to_owned(),
            total: first["total"]
                .as_u64()
                .ok_or_else(|| bad("Missing snapshot count"))?,
            received: 0,
            previous: String::new(),
            content: Sha256::new(),
        })
    }

    fn accept(&mut self, page: &Value) -> Outcome<()> {
        let rows = page["rows"]
            .as_array()
            .ok_or_else(|| bad("Missing snapshot rows"))?;
        let count = rows.len() as u64;
        let digest = page["digest"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| bad("Missing snapshot digest"))?;
        if page["schema"] != self.schema
            || page["snapshot"] != self.snapshot
            || page["total"] != self.total
            || page["offset"] != self.received
            || page["previous"] != self.previous
            || count > PAGE_LIMIT
            || count > self.total - self.received
            || (count == 0 && self.total > 0)
        {
            return Err(bad("Inconsistent snapshot page"));
        }
        let end = self.received + count;
        match page.get("next") {
            Some(Value::Null) if end == self.total => {}
            Some(Value::String(cursor)) if end < self.total && !cursor.is_empty() => {}
            _ => return Err(bad("Invalid snapshot continuation")),
        }
        for row in rows {
            let mut canonical = row.clone();
            canonical.sort_all_objects();
            let bytes = serde_json::to_vec(&canonical).map_err(|_| bad("Invalid snapshot row"))?;
            self.content.update((bytes.len() as u64).to_be_bytes());
            self.content.update(bytes);
        }
        self.received = end;
        self.previous = digest.to_owned();
        Ok(())
    }

    fn complete(&self) -> bool {
        self.received == self.total
    }

    fn confirm(&self, ack: &Value) -> Outcome<()> {
        if ack["total"] != self.total
            || ack["received"] != self.received
            || ack["complete"] != self.complete()
            || ack["digest"] != self.previous
        {
            return Err(bad("Destination did not acknowledge the complete page"));
        }
        Ok(())
    }
}

/// Optional distribution checks execute inside the same mutation gate as
/// the transfer. The host cannot infer domain requirements from row hashes.
pub struct TransferChecks {
    pub endpoint: fn(&PluginInfo) -> Outcome<()>,
    pub page: fn(&Value) -> Outcome<()>,
    pub readback: fn(&Value, &Value) -> Outcome<()>,
}

pub struct Transfer<'a> {
    pub checks: Option<&'a TransferChecks>,
    /// For a protected target, move its entire single-application store.
    /// None keeps the existing global transfer semantics.
    pub app: Option<&'a str>,
    pub from: &'a str,
    pub to: &'a str,
    pub export: &'a str,
    pub restore: &'a str,
    pub group: &'a [&'a str],
    pub optional: &'a [&'a str],
    pub required_grants: &'a [&'a str],
    pub apply: bool,
    pub overwrite: bool,
    pub expect: Option<&'a str>,
}
impl Core {
    pub async fn transfer(&self, op: Transfer<'_>) -> Outcome<Value> {
        self.transfer_checked(op, None, || Ok(())).await
    }

    /// Interactive transfers pin a registry generation and recheck the caller
    /// before every page and publication. The legacy local transaction keeps
    /// its original inputs, checks and plan hash.
    pub async fn transfer_checked(
        &self,
        op: Transfer<'_>,
        generation: Option<u64>,
        authorize: impl Fn() -> Outcome<()> + Send + Sync,
    ) -> Outcome<Value> {
        let _gate = self.mutation.write().await;
        // Serialize writers while keeping the original bindings available
        // to readers during export, staging and the independent readback.
        let registry = self.registry.read().await.clone();
        if generation.is_some_and(|value| value != registry.generation)
            || generation.is_some() && op.apply && op.expect.is_none()
        {
            return Err(agentdrome_contracts::Fault::new(
                "conflict",
                "Review the current transfer again",
            ));
        }
        let pairing = self.pairing_generation();
        let admit = || {
            if generation.is_some() && self.pairing_generation() != pairing {
                return Err(agentdrome_contracts::Fault::new(
                    "conflict",
                    "Pairing changed during review",
                ));
            }
            authorize()
        };
        admit()?;
        let src = registry.plugin(op.from)?;
        let dst = registry.plugin(op.to)?;
        if op.from == op.to
            || src.info.status != "ready"
            || dst.info.status == "failed"
            || op.app.is_none() && dst.info.enabled
        {
            return Err(bad(
                "Select an active source and a distinct disabled destination",
            ));
        }
        let all = [op.group, op.optional].concat();
        let covers = |previous: &[String], next: &[String]| {
            next.is_empty() || !previous.is_empty() && previous.iter().all(|v| next.contains(v))
        };
        let draft = op
            .app
            .map(|app| registry.target_transfer(&op, app))
            .transpose()?;
        if draft.is_none() && !registry.owns_group(op.from, &all)
            || !covers(&src.info.manifest.apps, &dst.info.manifest.apps)
            || !covers(&src.info.manifest.instances, &dst.info.manifest.instances)
        {
            return Err(bad(
                "Cannot discard existing scopes or bindings owned by another plugin",
            ));
        }
        for id in op.group {
            let old = src.capability(id)?;
            let new = dst.capability(id)?;
            if old.version != new.version
                || old.effect != new.effect
                || old.visibility != new.visibility
            {
                return Err(bad("Destination does not implement the same contract"));
            }
            if draft.is_none() {
                registry.validate_transfer_route(src, dst, id)?;
            }
        }
        for endpoint in [src, dst] {
            if let Some(checks) = op.checks {
                (checks.endpoint)(&endpoint.info)?;
            }
            let export = endpoint.capability(op.export)?;
            let restore = endpoint.capability(op.restore)?;
            if export.effect != Effect::Read
                || export.visibility == Visibility::Public
                || restore.effect != Effect::Write
                || restore.visibility != Visibility::Private
            {
                return Err(bad(
                    "Expected non-public export and private restore capabilities",
                ));
            }
        }
        if src.capability(op.export)?.visibility != dst.capability(op.export)?.visibility {
            return Err(bad("Export visibility must be preserved"));
        }
        let executor = self.executor(&registry);
        let read = |cursor: Value| {
            self.prepare(
                &Invoke::new(op.export, json!({"cursor":cursor,"limit":PAGE_LIMIT}))
                    .app(op.app.unwrap_or_default()),
                &self.node.id,
                Phase::Query,
                None,
            )
        };
        admit()?;
        let first = executor.call(src, &read(Value::Null), None).await?;
        admit()?;
        let existing = executor.call(dst, &read(Value::Null), None).await?;
        if let Some(checks) = op.checks {
            (checks.page)(&first)?;
            (checks.page)(&existing)?;
        }
        let mut source = Verification::new(&first)?;
        let mut destination = Verification::new(&first)?;
        let mut before = Verification::new(&existing)?;
        source.accept(&first)?;
        before.accept(&existing)?;
        let target_proof = op.app.map(|_| plan::target_proof(&first)).transpose()?;
        let displaced = before.total;
        let unavailable = src
            .info
            .manifest
            .capabilities
            .iter()
            .filter(|c| draft.is_none() && dst.info.manifest.find(&c.id).is_none())
            .map(|c| &c.id)
            .collect::<Vec<_>>();
        let absent: Vec<_> = op
            .required_grants
            .iter()
            .copied()
            .filter(|id| {
                !dst.info.grants.iter().any(|g| g == id)
                    || !dst.info.manifest.requires.iter().any(|g| g == id)
            })
            .collect();
        let mut summary = json!({"from":op.from,"to":op.to,"records":source.total,"destination_records":displaced,
            "overwrite_required":displaced>0,"unavailable_after_switch":unavailable,
            "missing_grants":registry.missing_grants(dst),"missing_required_grants":absent});
        if let (Some(app), Some(next)) = (op.app, &draft) {
            summary["app"] = json!(app);
            summary["all_instances"] = json!(true);
            summary["source_stays_enabled"] = json!(next.plugin(op.from)?.info.enabled);
        }
        let candidate = draft.unwrap_or_else(|| registry.cutover_candidate(op.from, op.to, &all));
        if let Some(revision) = generation {
            summary["impact"] =
                registry.transfer_impact(&candidate, &self.grants, &self.node.id, op.app)?;
            summary["registry_generation"] = json!(revision);
            summary["pairing_generation"] = json!(pairing);
        }
        if generation.is_some() || op.app.is_some() || op.checks.is_some() {
            summary["source_version"] = json!(src.info.manifest.version);
            summary["destination_version"] = json!(dst.info.manifest.version);
            summary["source_executable"] = json!(registry.installed_digest(op.from));
            summary["destination_executable"] = json!(registry.installed_digest(op.to));
        }
        let summary = plan::review(
            &op,
            summary,
            &source,
            &before,
            &first,
            &existing,
            &dst.capability(op.restore)?.input_schema["x-data-versions"],
        )?;
        if !op.apply {
            return Ok(summary);
        }
        if !absent.is_empty() {
            return Err(bad(
                "Explicitly grant the required dependencies before transferring state",
            ));
        }
        if displaced > 0 && !op.overwrite {
            return Err(bad(
                "Destination is not empty. Back it up and explicitly authorize replacement.",
            ));
        }
        let mut page = first.clone();
        loop {
            let request =
                Invoke::new(op.restore, json!({"page":page})).app(op.app.unwrap_or_default());
            let write = self.prepare(&request, &self.node.id, Phase::Apply, None);
            admit()?;
            let ack = executor.call(dst, &write, None).await?;
            source.confirm(&ack)?;
            if source.complete() {
                break;
            }
            admit()?;
            page = executor.call(src, &read(page["next"].take()), None).await?;
            if let Some(checks) = op.checks {
                (checks.page)(&page)?;
            }
            source.accept(&page)?;
        }
        let mut cursor = Value::Null;
        loop {
            admit()?;
            let mut check = executor.call(dst, &read(cursor), None).await?;
            if let Some(checks) = op.checks {
                (checks.page)(&check)?;
                if destination.received == 0 {
                    (checks.readback)(&summary["source_summary"], &check["migration"]["summary"])?;
                }
            }
            if destination.received == 0
                && let Some(expected) = &target_proof
                && &plan::target_proof(&check)? != expected
            {
                return Err(bad("Target compatibility changed during transfer"));
            }
            destination.accept(&check)?;
            if destination.complete() {
                break;
            }
            cursor = check["next"].take();
        }
        if source.previous != destination.previous {
            return Err(bad("Destination digest mismatch"));
        }
        if source.content.finalize() != destination.content.finalize() {
            return Err(bad("Destination rows differ from the source snapshot"));
        }
        // A managed directory or an independent writer can change outside
        // the host gate. Check the original snapshot again after readback.
        if generation.is_some() {
            admit()?;
            let final_source = executor.call(src, &read(Value::Null), None).await?;
            if ["schema", "snapshot", "total", "digest", "migration"]
                .iter()
                .any(|key| final_source[*key] != first[*key])
            {
                return Err(agentdrome_contracts::Fault::new(
                    "conflict",
                    "Source changed during transfer",
                ));
            }
        }
        {
            let mut current = self.registry.write().await;
            if current.generation != registry.generation {
                return Err(bad("Plugin bindings changed during transfer"));
            }
            admit()?;
            current.publish_binding(&self.store, candidate)?;
        }
        self.log(
            &Invoke::new("plugin.replace", Value::Null).app(op.app.unwrap_or_default()),
            op.to,
            "ok",
            op.from,
        )
        .map_err(|error| {
            if generation.is_some() {
                // Publication is durable. A later audit failure is not a rollback.
                agentdrome_contracts::Fault::new("outcome_unknown", "Check the published owner")
            } else {
                error
            }
        })?;
        Ok(summary)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first() -> Value {
        json!({"schema":1,"snapshot":"one","offset":0,"total":2,
               "rows":[{"a":1}],"previous":"","digest":"a","next":"cursor"})
    }

    #[test]
    fn reject_generation_change_unlinked_receipts_and_inconsistent_boundaries() {
        let head = first();
        let mut verification = Verification::new(&head).unwrap();
        verification.accept(&head).unwrap();
        let tail = json!({"schema":1,"snapshot":"one","offset":1,"total":2,
                          "rows":[{"b":2}],"previous":"a","digest":"b","next":null});
        for (key, changed) in [
            ("schema", json!(2)),
            ("snapshot", json!("two")),
            ("offset", json!(0)),
            ("total", json!(7)),
            ("rows", json!([])),
            ("rows", json!([{}, {}])),
            ("previous", json!("another")),
            ("next", json!("extra")),
        ] {
            let mut page = tail.clone();
            page[key] = changed;
            assert!(verification.accept(&page).is_err(), "{key}");
        }
        verification.accept(&tail).unwrap();
        let mut ack = json!({"received":2,"total":3,"complete":true,"digest":"b"});
        assert!(verification.confirm(&ack).is_err());
        ack["total"] = json!(2);
        verification.confirm(&ack).unwrap();
    }

    #[test]
    fn empty_ledger_is_complete_after_one_page() {
        let page = json!({"schema":1,"snapshot":"empty","offset":0,"total":0,
                          "rows":[],"previous":"","digest":"e","next":null});
        let mut verification = Verification::new(&page).unwrap();
        verification.accept(&page).unwrap();
        verification
            .confirm(&json!({"received":0,"total":0,"complete":true,"digest":"e"}))
            .unwrap();
    }
}
