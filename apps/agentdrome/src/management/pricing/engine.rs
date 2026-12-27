//! A policy name selects only a known policy-specific interface. The generic
//! quote and rate actions always use the current resolver's choice.
use super::*;
use agentdrome_contracts::PluginInfo;
use serde::Serialize;

const DIRECTORY: &[&str] = &["litellm", "price-rules", "price-fallback"];

#[derive(Deserialize, Serialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Program {
    pub id: String,
    pub generation: u64,
    pub sha256: Option<String>,
}

fn eligible_policy(p: &Value) -> bool {
    let Some(operations) = p["capabilities"].as_array() else {
        return false;
    };
    p["permissions"] == json!(["network"])
        && p["requires"] == json!(["pricing.list"])
        && p["grants"]
            .as_array()
            .is_some_and(|grants| grants.iter().all(|cap| cap == "pricing.list"))
        && [
            ("pricing.quote", "public", "read"),
            ("pricing.list", "local", "read"),
            ("pricing.save", "local", "write"),
        ]
        .iter()
        .all(|(id, visibility, effect)| {
            operations.iter().any(|cap| {
                cap["id"] == *id && cap["effect"] == *effect && cap["visibility"] == *visibility
            })
        })
}

impl Program {
    fn entry(p: &Value, generation: u64) -> Option<Self> {
        let id = p["id"].as_str()?;
        if p["status"] != "ready" || p["enabled"] != true {
            return None;
        }
        let sha256 = match (id, p["builtin"].as_bool()?) {
            ("pricing" | "litellm", true) => None,
            ("price-rules" | "price-fallback", false) if eligible_policy(p) => {
                let digest = p["sha256"].as_str()?;
                if digest.len() != 64
                    || !digest
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                {
                    return None;
                }
                Some(digest.to_owned())
            }
            _ => return None,
        };
        Some(Self {
            id: id.into(),
            generation,
            sha256,
        })
    }

    fn inspect(&self, plugin: &PluginInfo) -> Outcome<()> {
        let manifest = &plugin.manifest;
        if !matches!(self.id.as_str(), "price-rules" | "price-fallback")
            || manifest.id != self.id
            || manifest.permissions != ["network"]
            || manifest.requires != ["pricing.list"]
            || plugin.grants.iter().any(|id| id != "pricing.list")
        {
            return Err(denied());
        }
        Ok(())
    }
}

async fn available(ctx: &Context<'_>) -> Outcome<(Program, Vec<Program>)> {
    let core = &ctx.app.core;
    let catalog = core.web_plugins().await;
    let generation = catalog["generation"].as_u64().ok_or_else(changed)?;
    let (id, _) = core
        .managed_resolution(
            &Invoke::new("pricing.quote", json!({})),
            generation,
            Effect::Read,
        )
        .await
        .map_err(safe)?;
    let all = catalog["plugins"]
        .as_array()
        .ok_or_else(changed)?
        .iter()
        .filter_map(|p| Program::entry(p, generation))
        .collect::<Vec<_>>();
    let active = all
        .iter()
        .find(|p| p.id == id)
        .ok_or_else(|| Fault::new("unsupported", "当前计价实现没有受管表单。"))?;
    Ok((active.clone(), all))
}

pub(super) async fn view(ctx: &Context<'_>) -> Outcome<Value> {
    let (current, all) = available(ctx).await?;
    let alternatives = all
        .into_iter()
        .filter(|p| DIRECTORY.contains(&p.id.as_str()))
        .collect::<Vec<_>>();
    Ok(json!({"active":current,"directories":alternatives}))
}

pub(super) struct Task {
    target: Program,
    active: Program,
    request: Invoke,
    effect: Effect,
}

impl Task {
    pub async fn build(ctx: &Context<'_>, mut input: Value) -> Outcome<Self> {
        let target: Program = decode(
            input
                .as_object_mut()
                .and_then(|v| v.remove("target"))
                .ok_or_else(invalid)?,
        )?;
        let (active, catalog) = available(ctx).await?;
        if !catalog.contains(&target) {
            return Err(changed());
        }
        let id = ctx.action.id;
        let effect = match id {
            "pricing.rates" | "pricing.catalog" | "pricing.quote" | "pricing.compare" => {
                Effect::Read
            }
            "pricing.refresh" => Effect::Refresh,
            _ => Effect::Write,
        };
        let (name, args) = match id {
            "pricing.rates" | "pricing.quote" | "pricing.save" | "pricing.reprice" => {
                if target != active {
                    return Err(changed());
                }
                match id {
                    "pricing.rates" => {
                        empty(&input)?;
                        ("pricing.list", input)
                    }
                    "pricing.quote" => ("pricing.quote", market::quote(input, false)?),
                    "pricing.save" => ("pricing.save", market::save(input)?),
                    _ => ("telemetry.reprice", history::request(ctx, input)?),
                }
            }
            _ => {
                if !DIRECTORY.contains(&target.id.as_str()) {
                    return Err(invalid());
                }
                directory::request(id, &target.id, input)?
            }
        };
        let is_directory = !name.contains('.');
        let capability = if is_directory {
            format!("{}.{name}", target.id)
        } else {
            name.to_owned()
        };
        let mut request = Invoke::new(capability, args);
        if name == "telemetry.reprice" {
            request.app = ctx.scope.app.clone();
            request.instance = ctx.scope.instance.clone();
            request.expected_plugin = Some("telemetry".into());
        } else {
            request.expected_plugin = Some(target.id.clone());
        }
        // Match the executor's child invocation. Resolving a global default
        // alone cannot authorize the actual app/instance callback. Both the
        // parent and child must resolve under this exact registry generation.
        if let Some(callback) = match name {
            "telemetry.reprice" => Some("pricing.quote"),
            "import" => Some("pricing.list"),
            _ => None,
        } {
            let mut dependency = Invoke::new(callback, json!({})).app(&request.app);
            dependency.instance.clone_from(&request.instance);
            dependency.expected_plugin = Some(active.id.clone());
            let (_, builtin) = ctx
                .app
                .core
                .managed_resolution(&dependency, active.generation, Effect::Read)
                .await
                .map_err(safe)?;
            if builtin != active.sha256.is_none() {
                return Err(changed());
            }
        }
        Ok(Self {
            target,
            active,
            request,
            effect,
        })
    }

    pub async fn execute(&self, ctx: &Context<'_>, approved: Option<&Value>) -> Outcome<Value> {
        let core = &ctx.app.core;
        let request = &self.request;
        let generation = self.target.generation;
        let effect = self.effect.clone();
        ctx.check()?;
        let handler = request.expected_plugin.as_deref().ok_or_else(invalid)?;
        if handler != "telemetry"
            && let Some(digest) = self.target.sha256.as_deref()
        {
            return core
                .reviewed_operation(request, generation, digest, effect, approved, |info| {
                    self.target.inspect(info)?;
                    ctx.check()
                })
                .await
                .map_err(safe);
        }
        match (effect, approved) {
            (Effect::Read, None) => core.builtin_query(request, handler, generation).await,
            (effect, None) => {
                core.builtin_preview(request, handler, generation, effect)
                    .await
            }
            (effect, Some(guard)) => {
                core.builtin_apply(request, handler, generation, effect, guard, || ctx.check())
                    .await
            }
        }
        .map_err(safe)
    }

    pub fn project(&self, output: &Value) -> Outcome<Value> {
        let mut data = match self.request.capability.as_str() {
            "pricing.list" => market::rates(output)?,
            "pricing.save" => market::saved(output)?,
            "pricing.quote" => market::priced(&self.request.input, output)?,
            "telemetry.reprice" => history::project(&self.request.input, output)?,
            capability => {
                let (_, op) = capability.split_once('.').ok_or_else(invalid)?;
                directory::project(op, &self.request.input, output)?
            }
        };
        data["implementation"] = json!(self.target);
        data["active_implementation"] = json!(self.active.id);
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_hash_does_not_admit_an_unrelated_manifest_or_stale_generation() {
        let valid = json!({"id":"price-rules","builtin":false,"status":"ready","enabled":true,
            "sha256":"a".repeat(64),"permissions":["network"],"requires":["pricing.list"],"grants":["pricing.list"],
            "capabilities":[{"id":"pricing.quote","visibility":"public","effect":"read"},
                {"id":"pricing.list","visibility":"local","effect":"read"},
                {"id":"pricing.save","visibility":"local","effect":"write"}]});
        let admitted = Program::entry(&valid, 2).unwrap();
        assert!(Program::entry(&valid, 3).unwrap() != admitted);
        for (field, bad) in [
            ("permissions", json!(["network", "private-data"])),
            ("grants", json!(["other.read"])),
            ("requires", json!(["pricing.list", "other.read"])),
            ("enabled", json!(false)),
            ("sha256", json!("")),
        ] {
            let mut other = valid.clone();
            other[field] = bad;
            assert!(Program::entry(&other, 2).is_none());
        }
        let mut wrong = valid.clone();
        wrong["capabilities"][0]["visibility"] = json!("private");
        assert!(Program::entry(&wrong, 2).is_none());
        wrong = valid;
        wrong["sha256"] = json!("b".repeat(64));
        assert!(Program::entry(&wrong, 2).unwrap() != admitted);
    }
}
