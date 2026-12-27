//! Export pages never cross the management boundary. Render only the known
//! status/counter fields and an opaque digest for arbitrary snapshot labels.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(super) fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn snapshot(raw: &Value) -> String {
    let id = raw.as_str().unwrap_or_default();
    if digest(id) {
        id.to_owned()
    } else {
        format!("{:x}", Sha256::digest(id.as_bytes()))
    }
}

fn metrics(raw: &Value) -> Value {
    let mut safe = json!({});
    for key in [
        "accounts",
        "native",
        "api_keys",
        "ready",
        "reauthorize",
        "retired",
        "assignments",
        "grants",
        "providers",
        "assigned",
        "account_refs",
        "history",
        "active",
        "backups",
        "instances",
        "source_bindings",
        "references_valid",
        "credentials_copied",
        "client_files_moved",
        "manual_rates",
        "aliases",
        "provider_factors",
        "tier_factors",
        "patterns",
        "uses_directory",
        "lanes",
        "usage_progress",
        "checkpoints",
        "scan_progress",
        "delivery_issues",
        "quota_backoff",
        "outbox",
        "quarantine",
        "inbox",
        "blocked_v2",
        "sequences",
    ] {
        if raw[key].is_u64() || raw[key].is_boolean() {
            safe[key] = raw[key].clone();
        }
    }
    safe
}

pub(super) fn project(report: &Value) -> Value {
    let mut safe = json!({});
    for key in [
        "from",
        "to",
        "app",
        "group",
        "all_instances",
        "source_stays_enabled",
        "records",
        "destination_records",
        "overwrite_required",
        "reauthorization_required",
        "unavailable_after_switch",
        "missing_grants",
        "missing_required_grants",
        "source_version",
        "destination_version",
        "source_executable",
        "destination_executable",
        "incompatible",
        "schema_compatible",
        "plan_sha256",
        "impact",
    ] {
        if let Some(value) = report.get(key) {
            safe[key] = value.clone();
        }
    }
    safe["source_snapshot"] = json!(snapshot(&report["source_snapshot"]));
    safe["destination_snapshot"] = json!(snapshot(&report["destination_snapshot"]));
    safe["source_summary"] = metrics(&report["source_summary"]);
    safe["destination_summary"] = metrics(&report["destination_summary"]);
    safe
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn opaque_labels_arbitrary_rows_and_extra_metadata_stay_on_target() {
        let marker = "unreviewed-text";
        let displayed = project(&json!({
            "rows":[marker],"notice":marker,"source_snapshot":marker,
            "source_summary":{"accounts":3,"native":marker,"arbitrary":marker},
            "destination_summary":{"uses_directory":false}
        }));
        assert!(!displayed.to_string().contains(marker));
        assert!(digest(displayed["source_snapshot"].as_str().unwrap()));
        assert_eq!(displayed["source_summary"], json!({"accounts":3}));
        assert_eq!(
            displayed["destination_summary"],
            json!({"uses_directory":false})
        );
    }
}
