//! Dimension checks for the default subscription. Neither discovery nor
//! reading history requests a quota refresh. The preflight is repeated
//! against the local default login immediately before dispatch.
use super::*;
use agentdrome_contracts::Effect;

mod history;

#[derive(Serialize)]
pub(super) struct Target {
    pub pool: String,
    pub revision: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Decision {
    status: String,
    network: bool,
    pub candidates: Vec<Window>,
    pub windows: Vec<Window>,
    #[serde(skip)]
    sample: history::Sample,
}

impl Decision {
    pub fn observed_at(&self) -> i64 {
        self.sample.at
    }

    pub async fn still_current(&self, app: &App, target: &Target, generation: u64) -> bool {
        history::latest(app, target, generation)
            .await
            .is_ok_and(|current| current == self.sample)
    }
}

fn verification() -> Invoke {
    Invoke::new(
        "account.verify_default",
        json!({"quota":true,"verify_default":true}),
    )
    .app("codex")
}

pub(super) async fn admit<T>(
    app: &App,
    kind: Kind,
    generation: u64,
    commit: impl FnOnce() -> Outcome<T> + Send,
) -> Outcome<T> {
    let mut required = vec![
        (kind.action(), kind.plugin(), Effect::Read),
        (verification(), "codex", Effect::Read),
        (
            Invoke::new("account.status", json!({})).app("codex"),
            "codex",
            Effect::Read,
        ),
        (
            Invoke::new("quota.targets", json!({})).app("codex"),
            "quota",
            Effect::Read,
        ),
    ];
    if kind == Kind::Kicker {
        required.extend([
            (
                Invoke::new("quota.native", json!({})).app("codex"),
                "codex",
                Effect::Refresh,
            ),
            (
                Invoke::new("telemetry.quota", json!({})),
                "telemetry",
                Effect::Read,
            ),
        ]);
    }
    app.core.admit_local(generation, &required, commit).await
}

pub(super) async fn verify(core: &Core, pool: &str, generation: u64) -> Outcome<()> {
    let proof = core
        .builtin_query(&verification(), "codex", generation)
        .await?;
    if proof["status"] != "authenticated"
        || proof["quota"]["status"] != "ready"
        || proof["quota"]["verified_default"] != true
        || proof["quota"]["pool_ref"] != pool
    {
        return Err(unavailable("unverified"));
    }
    Ok(())
}

fn digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit())
}

pub(super) async fn current(app: &App, kind: Kind, generation: u64) -> Outcome<Target> {
    admit(app, kind, generation, || Ok(())).await?;
    let data = app
        .core
        .builtin_query(
            &Invoke::new("quota.targets", json!({})).app("codex"),
            "quota",
            generation,
        )
        .await?;
    let mut entries = data["targets"]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .filter(|r| r["id"] == "native:current");
    let row = entries.next().ok_or_else(|| unavailable("unverified"))?;
    let pool = row["pool_ref"]
        .as_str()
        .filter(|s| s.strip_prefix("native:").is_some_and(digest))
        .ok_or_else(|| unavailable("unverified"))?;
    let revision = row["revision"]
        .as_str()
        .filter(|s| digest(s))
        .ok_or_else(invalid)?;
    if entries.next().is_some()
        || row["node"] != app.core.node.id
        || row["app"] != "codex"
        || row["status"] != "ready"
        || row["kind"] != "native"
        || row["custody"] != "local"
        || row["login_status"] != "authenticated"
        || row["available"] != true
        || !row["account_ref"].is_null()
        || !row["provider_ref"].is_null()
    {
        return Err(unavailable("unverified"));
    }
    verify(&app.core, pool, generation).await?;
    Ok(Target {
        pool: pool.into(),
        revision: revision.into(),
    })
}

pub(super) async fn check(
    app: &App,
    target: &Target,
    previous: &[Window],
    generation: u64,
) -> Outcome<Decision> {
    let sample = history::latest(app, target, generation).await?;
    let mut req = Kind::Kicker.action();
    req.input =
        json!({"now":now(),"observed_at":sample.at,"metrics":sample.metrics,"previous":previous});
    let assessed = app.core.builtin_query(&req, "kicker", generation).await?;
    let mut decision: Decision = serde_json::from_value(assessed).map_err(|_| invalid())?;
    decision.sample = sample;
    if decision.status != "ok"
        || decision.network
        || decision.windows.is_empty()
        || decision.windows.len() > 128
    {
        return Err(invalid());
    }
    Ok(decision)
}

pub(super) async fn native(kind: Kind) -> Outcome<Native> {
    tokio::task::spawn_blocking(move || Native::resolve(kind == Kind::Lmfpd))
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or_else(|| unavailable("program_changed"))
}

impl Plan {
    pub(super) async fn resolve(app: &App, config: Arm, generation: u64) -> Outcome<Self> {
        config.validate()?;
        let native = native(config.kind).await?;
        let target = current(app, config.kind, generation).await?;
        Ok(Self {
            config,
            native,
            pool: target.pool,
            revision: target.revision,
        })
    }
}
