//! Human-readable summaries. Redirects and --json retain all result fields.
use super::{field, rows};
use serde_json::Value;
use std::fmt::Write;

pub(super) fn doctor(report: &Value) -> String {
    let mut out = format!("Checked {} plugins\n", field(report, "checked"));
    for issue in rows(&report["issues"]) {
        writeln!(
            out,
            "{}  {}  {}  {}",
            field(issue, "code"),
            field(issue, "plugin"),
            field(issue, "capability"),
            field(issue, "repair")
        )
        .unwrap();
    }
    let metrics = &report["metrics"];
    if metrics.is_object() {
        writeln!(
            out,
            "\n{:<12} {:<22} {:>8} {:>8} {:>8} {:>8} {:>10}  LAST ERROR",
            "RUNTIME", "PLUGIN", "CALLS", "FAILED", "ACTIVE", "RESTARTS", "AVG US"
        )
        .unwrap();
        for key in ["runtimes", "plugins"] {
            for row in rows(&metrics[key]) {
                let label = if key == "runtimes" {
                    "(total)".to_owned()
                } else {
                    field(row, "plugin")
                };
                writeln!(
                    out,
                    "{:<12} {label:<22} {:>8} {:>8} {:>8} {:>8} {:>10}  {}",
                    field(row, "runtime"),
                    field(row, "calls"),
                    field(row, "failed"),
                    field(row, "active"),
                    field(row, "restarts"),
                    field(row, "average_us"),
                    field(row, "last_error")
                )
                .unwrap();
                let failures = row["errors"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter(|(name, _)| agentdrome_contracts::valid_id(name))
                    .filter_map(|(name, value)| {
                        value
                            .as_u64()
                            .filter(|count| *count > 0)
                            .map(|count| format!("{name}={count}"))
                    })
                    .collect::<Vec<_>>();
                if !failures.is_empty() {
                    writeln!(out, "  {}", failures.join("  ")).unwrap();
                }
            }
        }
        if ["omitted_calls", "omitted_restarts"]
            .iter()
            .any(|name| metrics[*name].as_u64().unwrap_or(0) > 0)
        {
            writeln!(
                out,
                "Runtime totals include {} calls and {} restarts outside the per-plugin limit.",
                field(metrics, "omitted_calls"),
                field(metrics, "omitted_restarts")
            )
            .unwrap();
        }
    }
    let status = &report["scripts"];
    if status.is_object() {
        writeln!(
            out,
            "\nHost mode {}  registry generation {}",
            field(status, "mode"),
            field(status, "generation")
        )
        .unwrap();
        if status["mode"] == "cli" {
            out.push_str("One-shot CLI. No resident worker or restart history is available.\n");
        }
        for row in rows(&status["plugins"]) {
            let id = field(row, "plugin");
            writeln!(
                out,
                "{id}  {}  scopes={}  attempts={}  error={}",
                field(row, "state"),
                field(row, "scopes"),
                field(row, "attempts"),
                field(row, "last_error")
            )
            .unwrap();
            if let Some(ms) = row["retry_in_ms"].as_u64() {
                writeln!(out, "  Next automatic attempt in {ms} ms").unwrap();
            }
            if row["state"] == "waiting_runtime" {
                out.push_str(
                    "  Run agentdrome plugin runtime and check Node.js 24 and the Cordis assets.\n",
                );
            }
            if row["retryable"] == true && agentdrome_contracts::valid_id(&id) {
                writeln!(
                    out,
                    "  Review with agentdrome plugin retry {id} and add --apply to retry once."
                )
                .unwrap();
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn user_can_distinguish_source_runtime_and_enablement_on_one_node() {
        let listing = super::super::plugins(&json!([
            {"manifest":{"id":"static-provider"},"execution":"builtin","source":"distribution","enabled":false,"registry_generation":32},
            {"manifest":{"id":"other"},"execution":"process_v1","source":"distribution","enabled":true},
            {"manifest":{"id":"user"},"execution":"process_v1","source":"installed","enabled":true},
            {"manifest":{"id":"query"},"execution":"cordis","package_id":"demo","source":"installed","enabled":true},
        ]));
        for text in [
            "generation 32",
            "static",
            "builtin",
            "bundled",
            "external",
            "process_v1",
            "cordis",
            "Package  demo",
            "no",
            "yes",
        ] {
            assert!(listing.contains(text), "{listing}");
        }
    }

    #[test]
    fn show_unavailable_worker_repair_and_bounded_metrics() {
        let output = doctor(&json!({"checked":2,"issues":[],
            "metrics":{"omitted_calls":4,"omitted_restarts":1,"runtimes":[{"runtime":"cordis","calls":3,"last_error":"timeout","errors":{"timeout":2}}]},
            "scripts":{"mode":"service","generation":8,"plugins":[
                {"plugin":"brief","state":"waiting_runtime","retryable":true},
                {"plugin":"other","state":"backoff","retryable":false,"retry_in_ms":405}
            ]}
        }));
        for text in [
            "4 calls",
            "cordis",
            "timeout=2",
            "generation 8",
            "405 ms",
            "plugin retry brief",
            "Node.js 24",
        ] {
            assert!(output.contains(text), "{output}");
        }
        assert!(!output.contains("plugin retry other"));
    }
}
