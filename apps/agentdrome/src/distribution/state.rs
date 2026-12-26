//! Migration workflows are chosen by the distribution. A private export or
//! restore targets a specific implementation, never an ambient binding.
use super::{Grants, LEDGER, LEDGER_OPTIONAL, MANAGED, PRICING, PROVIDERS, SYNC};
use crate::host::invalid;
use agentdrome_contracts::Outcome;
use agentdrome_core::{Core, Transfer};
use serde_json::Value;

struct Family {
    id: &'static str,
    members: &'static [&'static str],
    additional: &'static [&'static str],
    optional: &'static [&'static str],
    export: &'static str,
    restore: &'static str,
    grants: &'static [&'static str],
}

const FAMILIES: &[Family] = &[
    Family {
        id: "telemetry",
        members: LEDGER,
        additional: &[],
        optional: LEDGER_OPTIONAL,
        export: "telemetry.export",
        restore: "telemetry.restore",
        grants: &[],
    },
    Family {
        id: "pricing",
        members: PRICING,
        additional: &[],
        optional: &[],
        export: "pricing.export",
        restore: "pricing.restore",
        grants: &[],
    },
    Family {
        id: "providers",
        members: PROVIDERS,
        additional: &[],
        optional: &[],
        export: "provider.snapshot",
        restore: "provider.restore",
        grants: &["account.import", "account.resolve"],
    },
    Family {
        id: "managed",
        members: MANAGED,
        additional: &[],
        optional: &[],
        export: "managed.export",
        restore: "managed.restore",
        grants: &[],
    },
    Family {
        id: "sync",
        members: SYNC,
        additional: &["telemetry.destinations"],
        optional: &[],
        export: "delivery.export",
        restore: "delivery.restore",
        grants: &[
            "telemetry.compare",
            "telemetry.ingest",
            "quota.collect",
            "quota.query",
        ],
    },
];

pub(super) fn policy(mut policy: Grants) -> Grants {
    for family in FAMILIES {
        policy = policy.direct(family.restore);
        // A user-facing ledger export remains readable on the owning node.
        if !family.members.contains(&family.export) {
            policy = policy.direct(family.export);
        }
    }
    policy
}

pub async fn replace(core: &Core, input: &Value) -> Outcome<Value> {
    let from = input["from"].as_str().ok_or_else(invalid)?;
    let to = input["to"].as_str().ok_or_else(invalid)?;
    let key = match input.get("group") {
        Some(group) => group.as_str().ok_or_else(invalid)?,
        None => "telemetry",
    };
    let family = FAMILIES.iter().find(|f| f.id == key).ok_or_else(invalid)?;
    let group = [family.members, family.additional].concat();
    let app = match (key, &input["app"]) {
        ("managed", Value::String(app)) if matches!(app.as_str(), "codex" | "agy") => {
            if input["apply"] == true && input["expect"].as_str().is_none() {
                return Err(agentdrome_contracts::Fault::new(
                    "invalid_request",
                    "先预演受管选择迁移，核对目标后用 --expect 指定 plan_sha256",
                ));
            }
            Some(app.as_str())
        }
        ("managed", _) => return Err(invalid()),
        (_, Value::Null) => None,
        _ => return Err(invalid()),
    };
    core.transfer(Transfer {
        app,
        from,
        to,
        group: &group,
        optional: family.optional,
        export: family.export,
        restore: family.restore,
        required_grants: family.grants,
        expect: input["expect"].as_str(),
        apply: input["apply"] == true,
        overwrite: input["overwrite"] == true,
    })
    .await
}
