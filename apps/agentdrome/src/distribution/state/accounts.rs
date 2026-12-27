//! A registry handover transfers public records and explicitly drops local
//! authorizations. Validate that boundary before feeding a page to a disabled
//! implementation and again during independent readback.
use super::ACCOUNTS;
use agentdrome_contracts::{Fault, Outcome, PluginInfo};
use agentdrome_core::TransferChecks;
use serde::Deserialize;
use serde_json::{Value, json};

pub(super) const CHECKS: TransferChecks = TransferChecks {
    endpoint,
    page,
    readback,
};

pub(super) fn confirm(input: &Value) -> Outcome<()> {
    if std::env::var_os("AGENTDROME_VAULT_KEY_FILE").is_some() {
        return Err(Fault::new(
            "unavailable",
            "当前账号库使用外置密钥文件，不能用本机独立密钥库接管。",
        ));
    }
    if input["apply"] == true
        && (input["expect"].as_str().is_none() || input["reauthorize"] != true)
    {
        return Err(Fault::new(
            "invalid_request",
            "先预演账号目录交接，核对重新授权范围。确认需 --expect 指定 plan_sha256 并加 --reauthorize。",
        ));
    }
    Ok(())
}

fn invalid() -> Fault {
    Fault::new(
        "invalid_request",
        "无法核实账号目录、独立密钥保护或重新授权状态，保留原绑定。",
    )
}

fn endpoint(plugin: &PluginInfo) -> Outcome<()> {
    let manifest = &plugin.manifest;
    if ["account.snapshot", "account.restore"]
        .iter()
        .any(|id| manifest.find(id).is_none())
    {
        return Err(Fault::new(
            "unavailable",
            "此账号库未提供可校验的目录快照和恢复接口。保留原绑定，停机备份后按原实现说明升级或导出。",
        ));
    }
    if plugin
        .grants
        .iter()
        .any(|grant| grant != "provider.references")
    {
        return Err(Fault::new(
            "invalid_request",
            "账号库交接只允许 provider.references 授权。请在本机用 plugin authorize 核对并移除额外授权。",
        ));
    }
    let dependencies = ["provider.references", "provider.list"];
    if manifest.permissions != ["vault"]
        || manifest.requires.len() != dependencies.len()
        || !dependencies
            .iter()
            .all(|id| manifest.requires.iter().any(|v| v == id))
        || manifest.capabilities.len() != ACCOUNTS.len() + 2
        || !manifest.capabilities.iter().all(|cap| {
            ACCOUNTS.contains(&cap.id.as_str())
                || matches!(cap.id.as_str(), "account.snapshot" | "account.restore")
        })
    {
        return Err(invalid());
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Counts {
    accounts: u64,
    native: u64,
    api_keys: u64,
    ready: u64,
    reauthorize: u64,
    retired: u64,
    assignments: u64,
    grants: u64,
}

fn only(data: &Value, fields: &[&str]) -> bool {
    data.as_object()
        .is_some_and(|obj| obj.keys().all(|k| fields.contains(&k.as_str())))
}

fn public(row: &Value) -> bool {
    match row["kind"].as_str() {
        Some("retired") => only(row, &["kind", "id"]) && row["id"].is_string(),
        Some("assignment") => {
            only(row, &["kind", "entry"])
                && only(
                    &row["entry"],
                    &[
                        "id",
                        "at",
                        "actor",
                        "account_id",
                        "revision",
                        "node",
                        "event",
                        "previous_expiry",
                        "expires_at",
                    ],
                )
                && row["entry"].as_object().is_some_and(|e| {
                    e.values()
                        .all(|v| v.is_string() || v.is_number() || v.is_null())
                })
        }
        Some("current") => {
            let a = &row["account"];
            only(row, &["kind", "account"])
                && only(
                    a,
                    &[
                        "id", "name", "app", "kind", "custody", "nodes", "revision", "status",
                        "group", "tags", "expiry",
                    ],
                )
                && matches!(
                    (a["kind"].as_str(), a["status"].as_str()),
                    (Some("native"), Some("login_required"))
                        | (Some("api_key"), Some("unavailable"))
                )
                && ["name", "id", "app", "custody"]
                    .iter()
                    .all(|k| a[*k].is_string())
                && a["revision"].is_u64()
                && a.get("group").is_none_or(Value::is_string)
                && ["nodes", "tags"].iter().all(|k| {
                    a.get(k).is_none_or(|v| {
                        v.as_array()
                            .is_some_and(|items| items.iter().all(Value::is_string))
                    })
                })
                && a.get("expiry")
                    .is_none_or(|v| v.as_object().is_some_and(|e| e.values().all(Value::is_u64)))
        }
        _ => false,
    }
}

// Snapshots and cursors are also transmitted to the new implementation.
// Keep the metadata channel as narrow as the public record format.
fn envelope(value: &Value) -> bool {
    let digest = |s: &str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
    let (Some(snapshot), Some(current), Some(previous), Some(rows), Some(offset), Some(total)) = (
        value["snapshot"].as_str(),
        value["digest"].as_str(),
        value["previous"].as_str(),
        value["rows"].as_array(),
        value["offset"].as_u64(),
        value["total"].as_u64(),
    ) else {
        return false;
    };
    if !digest(snapshot)
        || !digest(current)
        || !(if offset == 0 {
            previous.is_empty()
        } else {
            digest(previous)
        })
    {
        return false;
    }
    let Some(end) = offset.checked_add(rows.len() as u64) else {
        return false;
    };
    match value.get("next") {
        Some(Value::Null) => end == total,
        Some(Value::String(cursor)) => {
            end < total && cursor == &format!("{snapshot}:{end}:{current}")
        }
        _ => false,
    }
}

fn page(value: &Value) -> Outcome<()> {
    if value["schema"] != 1
        || !envelope(value)
        || !only(
            value,
            &[
                "schema",
                "snapshot",
                "total",
                "offset",
                "previous",
                "rows",
                "digest",
                "next",
                "migration",
            ],
        )
        || !value["rows"]
            .as_array()
            .is_some_and(|v| v.iter().all(public))
    {
        return Err(invalid());
    }
    if value["offset"] == 0 {
        let info = &value["migration"];
        let counts: Counts =
            serde_json::from_value(info["summary"].clone()).map_err(|_| invalid())?;
        let version = json!(["account-reauth-v1"]);
        if !only(info, &["required", "supports", "summary"])
            || info["required"] != version
            || info["supports"] != version
            || counts.native.checked_add(counts.api_keys) != Some(counts.accounts)
            || counts.reauthorize != counts.api_keys
            || counts.ready > counts.api_keys
            || counts.grants > counts.api_keys.saturating_mul(128)
            || counts
                .accounts
                .checked_add(counts.retired)
                .and_then(|n| n.checked_add(counts.assignments))
                != value["total"].as_u64()
        {
            return Err(invalid());
        }
    } else if value.get("migration").is_some() {
        return Err(invalid());
    }
    Ok(())
}

fn readback(source: &Value, target: &Value) -> Outcome<()> {
    let mut expected = source.clone();
    expected["ready"] = json!(0);
    if target != &expected {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_text_cannot_be_smuggled_in_a_snapshot_name_or_cursor() {
        let stamp = "b".repeat(64);
        let mut first = json!({"snapshot":stamp,"digest":stamp,"previous":"","rows":[{}],
                               "offset":0,"total":2,"next":format!("{stamp}:1:{stamp}")});
        assert!(envelope(&first));
        for field in ["snapshot", "digest", "previous", "next"] {
            let mut bad = first.clone();
            bad[field] = json!("unreviewed-text");
            assert!(!envelope(&bad));
        }
        first["total"] = json!(1);
        first["next"] = Value::Null;
        assert!(envelope(&first));
    }

    #[test]
    fn credentials_or_active_rows_cannot_cross_the_transfer_boundary() {
        let base = json!({"kind":"current","account":{"kind":"api_key","status":"unavailable",
            "id":"one","name":"demo","app":"codex","custody":"local","revision":12,"nodes":[]}});
        assert!(public(&base));
        for field in [
            "secret", "vault", "api_key", "group", "tags", "nodes", "expiry",
        ] {
            let mut bad = base.clone();
            bad["account"][field] = json!({"private":"value"});
            assert!(!public(&bad), "{field}");
        }
        let mut ready = base;
        ready["account"]["status"] = json!("ready");
        assert!(!public(&ready));
        let summary = json!({"accounts":2,"ready":1});
        assert!(readback(&summary, &summary).is_err());
        assert!(readback(&summary, &json!({"accounts":2,"ready":0})).is_ok());
        assert!(readback(&summary, &json!({"accounts":1,"ready":0})).is_err());
    }
}
