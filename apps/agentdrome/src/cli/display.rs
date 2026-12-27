//! Human-readable discovery in a terminal. Redirected output, --json, previews
//! and arbitrary plugin replies preserve the full wire data.
use super::{Command, PluginCommand};
use serde_json::Value;
use std::fmt::Write;
mod diagnostics;

pub(super) type Renderer = fn(&Value) -> String;

pub(super) fn renderer(command: &Command) -> Option<Renderer> {
    match command {
        Command::Nodes
        | Command::Pair {
            command: super::PairCommand::List,
        } => Some(nodes),
        Command::Fleet => Some(fleet),
        Command::Quota {
            command: super::quota::Quota::Targets { .. },
        } => Some(quota_targets),
        Command::Quota {
            command: super::quota::Quota::Status { .. },
        } => Some(quota_status),
        Command::Status { .. } => Some(status),
        Command::Plugin {
            command: PluginCommand::List,
        } => Some(plugins),
        Command::Plugin {
            command: PluginCommand::Doctor,
        } => Some(diagnostics::doctor),
        Command::Capabilities => Some(capabilities),
        Command::Audit => Some(audit),
        _ => None,
    }
}

fn rows(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

// Plugin metadata and node names can contain whitespace. Keep each result on
// one line without interpreting terminal control sequences.
fn field(row: &Value, key: &str) -> String {
    match &row[key] {
        Value::String(text) if !text.is_empty() => {
            text.chars().filter(|c| !c.is_control()).take(160).collect()
        }
        Value::Number(n) => n.to_string(),
        _ => "-".to_owned(),
    }
}

fn nodes(data: &Value) -> String {
    let mut out = format!("{:<12} {:<9} {:<36}  NAME\n", "ROLE", "STATE", "NODE ID");
    for row in rows(data) {
        let state = if row["online"] == true {
            "online"
        } else {
            "offline"
        };
        writeln!(
            out,
            "{:<12} {state:<9} {:<36}  {}",
            field(row, "role"),
            field(row, "id"),
            field(row, "name")
        )
        .unwrap();
    }
    out
}

fn observed(value: &Value) -> String {
    value
        .as_i64()
        .and_then(|at| chrono::DateTime::from_timestamp(at, 0))
        .map(|utc| {
            utc.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| "-".into())
}

fn quota_targets(data: &Value) -> String {
    let mut out = String::new();
    for target in rows(&data["result"]["targets"]) {
        writeln!(
            out,
            "{}  {}  {}  {}  {}  login={}  plan={}",
            field(target, "node"),
            field(target, "app"),
            field(target, "custody"),
            field(target, "capability"),
            field(target, "status"),
            field(target, "login_status"),
            field(target, "plan")
        )
        .unwrap();
        writeln!(
            out,
            "  account={} ({})  provider={} ({})",
            field(target, "account_name"),
            field(target, "account_ref"),
            field(target, "provider_name"),
            field(target, "provider_ref")
        )
        .unwrap();
        writeln!(
            out,
            "  --target {}@{}",
            field(target, "id"),
            field(target, "revision")
        )
        .unwrap();
    }
    if out.is_empty() {
        out.push_str("No quota targets found.\n");
    }
    out
}

fn quota_status(data: &Value) -> String {
    let result = &data["result"];
    let mut out = format!(
        "{} targets, {} pools, {} with successful samples\n",
        field(result, "total"),
        field(result, "pools"),
        field(result, "measured_pools")
    );
    for entry in rows(&result["balances"]) {
        writeln!(
            out,
            "  {}: {} {} left across {} pools, reset {}",
            field(entry, "key"),
            field(entry, "remaining"),
            field(entry, "unit"),
            field(entry, "pools"),
            observed(&entry["reset_at"])
        )
        .unwrap();
    }
    for row in rows(&result["items"]) {
        let target = &row["target_v2"];
        writeln!(
            out,
            "{}  {}  {}  {}  account={}  provider={}  plan={}",
            field(row, "node"),
            field(row, "app"),
            field(target, "id"),
            field(row, "status"),
            field(target, "account_ref"),
            field(row, "provider"),
            field(target, "plan")
        )
        .unwrap();
        writeln!(
            out,
            "  observed {}  last success {}  revision {}",
            observed(&row["at"]),
            observed(&row["last_success_at"]),
            field(target, "revision")
        )
        .unwrap();
        for m in rows(&row["metrics"]) {
            writeln!(
                out,
                "  {}  used={} / {}  percent={}  remaining={}  unit={}  reset={}",
                field(m, "label"),
                field(m, "used"),
                field(m, "total"),
                field(m, "percent"),
                field(m, "remaining"),
                field(m, "unit"),
                observed(&m["reset_at"])
            )
            .unwrap();
        }
    }
    if result["has_more"] == true {
        out.push_str("More targets available. Use --offset to continue.\n");
    }
    out
}

fn contract(value: &Value) -> String {
    if value.is_null() {
        return "not declared".into();
    }
    let versions = rows(&value["versions"])
        .iter()
        .filter_map(Value::as_u64)
        .map(|v| format!("v{v}"))
        .collect::<Vec<_>>()
        .join(",");
    format!("{} {versions}", field(value, "state"))
}

fn service(out: &mut String, view: &Value) {
    if !view.is_object() {
        out.push_str("  service not reported\n");
        return;
    }
    writeln!(
        out,
        "  service {}  uptime at observation {}s  rollout history {}",
        field(view, "mode"),
        field(view, "uptime_seconds"),
        field(view, "history_status"),
    )
    .unwrap();
    for update in rows(&view["rollouts"]) {
        writeln!(
            out,
            "    batch={}  {}  {} -> {}  result={}  stage={}  started {}  finished {}",
            field(update, "batch"),
            field(update, "action"),
            field(update, "from_version"),
            field(update, "to_version"),
            field(update, "status"),
            field(update, "stage"),
            observed(&update["started_at"]),
            observed(&update["finished_at"]),
        )
        .unwrap();
    }
}

fn fleet(data: &Value) -> String {
    let mut out = String::new();
    for row in rows(&data["nodes"]) {
        let node = &row["node"];
        let observation = &row["observation"];
        let comparison = &row["comparison"];
        writeln!(
            out,
            "{}  {}  {}  {}",
            field(node, "name"),
            field(node, "role"),
            field(node, "id"),
            if node["online"] == true {
                "online"
            } else {
                "offline"
            }
        )
        .unwrap();
        writeln!(
            out,
            "  {}{}  observed {}",
            field(row, "mode"),
            if observation["partial"] == true {
                " (partial)"
            } else {
                ""
            },
            observed(&observation["at"])
        )
        .unwrap();
        if !observation.is_null() {
            let version = if observation["host_version"].is_string() {
                field(observation, "host_version")
            } else {
                "not reported".to_owned()
            };
            let note = if comparison["host_match"] == false {
                " (different from hub)"
            } else {
                ""
            };
            writeln!(
                out,
                "  host {version}{note}  public targets {}",
                field(observation, "public_targets")
            )
            .unwrap();
            service(&mut out, &observation["service"]);
        }
        if !comparison.is_null() {
            writeln!(
                out,
                "  public differences vs hub: {}{}",
                field(comparison, "total"),
                if comparison["truncated"] == true {
                    " (first targets shown)"
                } else {
                    ""
                }
            )
            .unwrap();
            for change in rows(&comparison["changes"]) {
                writeln!(
                    out,
                    "    {}  hub={}  node={}",
                    field(change, "target"),
                    contract(&change["hub"]),
                    contract(&change["node"])
                )
                .unwrap();
            }
        }
        for item in rows(&observation["entries"]) {
            writeln!(
                out,
                "  {}/{}  {} [{}]  {}{}",
                field(item, "app"),
                field(item, "instance"),
                field(item, "kind"),
                field(item, "subject"),
                field(item, "status"),
                if item["warning"] == true {
                    "  (check account.status)"
                } else {
                    ""
                }
            )
            .unwrap();
        }
    }
    out
}

fn status(data: &Value) -> String {
    let node = &data["node"];
    let mut out = format!(
        "{}  {}  {}\n",
        field(node, "name"),
        field(node, "role"),
        field(node, "id")
    );
    writeln!(
        out,
        "{:<12} {:<12} {:<14} {:>7}  VERSION",
        "APP", "INSTANCE", "STATE", "PID"
    )
    .unwrap();
    let instances = rows(&data["instances"]);
    if instances.is_empty() {
        out.push_str("No matching runtime plugins. Check agentdrome plugin list.\n");
    }
    for row in instances {
        writeln!(
            out,
            "{:<12} {:<12} {:<14} {:>7}  {}",
            field(row, "app"),
            field(row, "instance"),
            field(row, "status"),
            field(row, "pid"),
            field(row, "version")
        )
        .unwrap();
        if row["error"].is_string() {
            writeln!(out, "  {}", field(row, "error")).unwrap();
        }
    }
    out
}

fn plugins(data: &Value) -> String {
    let mut out = format!(
        "{:<22} {:<11} {:<12} {:<8} {:<12} {:<10} NAME\n",
        "PLUGIN", "SOURCE", "RUNTIME", "ENABLED", "STATE", "VERSION"
    );
    if let Some(revision) = rows(data)
        .first()
        .and_then(|row| row["registry_generation"].as_u64())
    {
        out.insert_str(0, &format!("Registry generation {revision}\n"));
    }
    for row in rows(data) {
        let m = &row["manifest"];
        let source = match (row["execution"].as_str(), row["source"].as_str()) {
            (Some("builtin"), _) => "static",
            (_, Some("distribution")) => "bundled",
            _ if row["package_id"].is_string() => "package",
            (_, Some("installed")) => "external",
            _ if row["builtin"] == true => "bundled",
            _ => "installed",
        };
        let enabled = match row["enabled"].as_bool() {
            Some(true) => "yes",
            Some(false) => "no",
            None => "-",
        };
        writeln!(
            out,
            "{:<22} {source:<11} {:<12} {enabled:<8} {:<12} {:<10} {}",
            field(m, "id"),
            field(row, "execution"),
            field(row, "status"),
            field(m, "version"),
            field(m, "name")
        )
        .unwrap();
        if row["package_id"].is_string() {
            writeln!(out, "  Package  {}", field(row, "package_id")).unwrap();
        }
        if row["error"].is_string() {
            writeln!(out, "  {}", field(row, "error")).unwrap();
        }
        let missing = rows(&row["missing_grants"]);
        if !missing.is_empty() {
            let deps = missing
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            writeln!(out, "  Missing grants  {deps}").unwrap();
        }
    }
    out
}

fn capabilities(data: &Value) -> String {
    let mut out = String::new();
    service(&mut out, &data["service"]);
    for plugin in rows(&data["plugins"]) {
        let m = &plugin["manifest"];
        let apps = rows(&m["apps"])
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        let scope = if apps.is_empty() { "*" } else { &apps };
        writeln!(
            out,
            "{}  {}  [{}]",
            field(m, "id"),
            field(plugin, "status"),
            scope
        )
        .unwrap();
        for cap in rows(&m["capabilities"]) {
            writeln!(
                out,
                "  {:<26} {:<8} {:<8} {}",
                field(cap, "id"),
                field(cap, "effect"),
                field(cap, "visibility"),
                field(cap, "title")
            )
            .unwrap();
        }
    }
    out.push_str("Use --json for schemas, bindings and grants.\n");
    out
}

fn audit(data: &Value) -> String {
    let mut out = format!(
        "{:<19} {:<11} {:<22} {:<16} PLUGIN\n",
        "LOCAL TIME", "STATE", "ACTION", "TARGET"
    );
    for entry in rows(&data["entries"]) {
        let timestamp = observed(&entry["at"]);
        let target = format!("{}/{}", field(entry, "app"), field(entry, "instance"));
        writeln!(
            out,
            "{timestamp:<19} {:<11} {:<22} {target:<16} {}",
            field(entry, "status"),
            field(entry, "capability"),
            field(entry, "plugin")
        )
        .unwrap();
        if entry["message"].as_str().is_some_and(|v| !v.is_empty()) {
            writeln!(out, "  {}", field(entry, "message")).unwrap();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fleet_shows_history_without_guessing_a_host_version() {
        let text = fleet(
            &json!({"nodes":[{"node":{"online":false}, "mode":"historical",
            "observation":{"at":1700000000}, "comparison":{"total":1,"changes":[{
                "target":"status/a/default", "hub":{"state":"ready","versions":[2]},
                "node":{"state":"disabled","versions":[1]}}]}}]}),
        );
        assert!(text.contains("offline") && text.contains("historical"));
        assert!(text.contains("host not reported"));
        assert!(text.contains("status/a/default  hub=ready v2  node=disabled v1"));
    }

    #[test]
    fn service_keeps_historical_uptime_and_shows_rollout_results() {
        let service = json!({"mode":"serving","uptime_seconds":128,"history_status":"ok",
            "rollouts":[{"batch":"canary-2","action":"rollback","status":"rolled_back",
                "from_version":"0.3.0","to_version":"0.2.0","stage":"healthy","started_at":1700000000,
                "finished_at":1700000030,"raw":"private"}]});
        let report = fleet(
            &json!({"nodes":[{"mode":"historical","node":{"online":false},
            "observation":{"at":1700000060,"service":service}}]}),
        );
        assert!(report.contains("historical") && report.contains("uptime at observation 128s"));
        for text in [report, capabilities(&json!({"service":service}))] {
            assert!(text.contains("batch=canary-2") && text.contains("rollback  0.3.0 -> 0.2.0"));
            assert!(text.contains("result=rolled_back") && text.contains("stage=healthy"));
            assert!(!text.contains("private"));
        }
    }

    #[test]
    fn status_preserves_target_and_neutralizes_control_characters() {
        let data = json!({"node":{"id":"test","name":"工作站\n\u{1b}[2J","role":"node"},
            "instances":[{"app":"demo","instance":"default","status":"running","pid":634,"version":"1.0"}]});
        let text = status(&data);
        assert_eq!(text.lines().count(), 3);
        assert!(text.contains("工作站") && text.contains("634") && text.contains("demo"));
        assert!(!text.contains('\u{1b}'));
    }

    #[test]
    fn terminal_lists_explain_disabled_and_incomplete_implementations() {
        let list = json!([{"manifest":{"id":"demo","name":"测试","version":"1","apps":["a"],
            "capabilities":[{"id":"demo.read","effect":"read","title":"读取","visibility":"public"}]},
            "builtin":false,"status":"disabled","missing_grants":["other.read"],"error":"unavailable"}]);
        let text = plugins(&list);
        assert!(
            text.contains("disabled")
                && text.contains("other.read")
                && text.contains("unavailable")
        );
        let actions = capabilities(&json!({"plugins":list}));
        assert!(
            actions.contains("demo.read") && actions.contains("public") && actions.contains("[a]")
        );
    }
}
