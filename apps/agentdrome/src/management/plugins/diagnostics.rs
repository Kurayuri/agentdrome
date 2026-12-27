use serde_json::{Value, json};

fn fields(source: &Value, names: &[&str]) -> Value {
    Value::Object(
        names
            .iter()
            .filter_map(|&key| source.get(key).map(|value| (key.to_owned(), value.clone())))
            .collect(),
    )
}

fn runtime(row: &Value) -> Value {
    let mut out = fields(
        row,
        &[
            "plugin",
            "runtime",
            "calls",
            "active",
            "succeeded",
            "failed",
            "restarts",
            "average_us",
            "last_error",
        ],
    );
    out["errors"] = fields(
        &row["errors"],
        &[
            "busy",
            "waiting",
            "revoked",
            "timeout",
            "dropped",
            "cancelled",
            "forbidden",
            "invalid",
            "protocol",
            "unavailable",
            "plugin_error",
            "internal",
        ],
    );
    out
}

fn worker(row: &Value) -> Value {
    fields(
        row,
        &[
            "plugin",
            "generation",
            "state",
            "attempts",
            "retry_in_ms",
            "last_error",
            "retryable",
            "scopes",
        ],
    )
}

/// Only registry identifiers and fixed repair suggestions may leave the node.
/// Local discovery details can contain paths or output from a third party.
pub(super) fn report(source: Value) -> Value {
    let issues = source["issues"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| {
            let repair = match item["code"].as_str() {
                Some("missing_grants") => "在「已登记插件」核对各项依赖，按需逐项核准。",
                Some("missing_global_owner") => {
                    "先核对状态备份与原实现。初次绑定请到「能力绑定」选择原实现，已有数据需恢复原绑定或办理交接。"
                }
                _ => item["repair"].as_str().unwrap_or("请核对插件的登记和绑定状态。"),
            };
            let mut issue = json!({"code":item["code"],"repair":repair});
            for field in ["app", "instance", "plugin", "capability", "capabilities"] {
                if let Some(value) = item.get(field) {
                    issue[field] = value.clone();
                }
            }
            issue
        })
        .collect::<Vec<_>>();
    let mut output = json!({"checked":source["checked"],"issues":issues});
    if let Some(metrics) = source.get("metrics") {
        let mut summary = fields(metrics, &["omitted_calls", "omitted_restarts"]);
        for key in ["runtimes", "plugins"] {
            summary[key] = Value::Array(
                metrics[key]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(runtime)
                    .collect(),
            );
        }
        output["metrics"] = summary;
    }
    if let Some(scripts) = source.get("scripts") {
        let mut summary = fields(scripts, &["mode", "generation"]);
        summary["plugins"] = Value::Array(
            scripts["plugins"]
                .as_array()
                .into_iter()
                .flatten()
                .map(worker)
                .collect(),
        );
        output["scripts"] = summary;
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_omits_local_failure_output_and_command_line_instructions() {
        let result = report(json!({
            "checked":2, "path":"private",
            "metrics":{"plugins":[{"plugin":"test","calls":1,"raw":"private",
                "errors":{"timeout":1,"detail":"private"}}],"path":"private"},
            "scripts":{"mode":"service","plugins":[
                {"plugin":"test","state":"paused","retry_id":"private","stderr":"private"}
            ]},
            "issues":[
                {"code":"missing_grants","plugin":"reader","capabilities":["account.get"],
                    "repair":"plugin authorize","detail":"private"},
                {"code":"discovery_failed","plugin":"broken","repair":"检查程序","stderr":"private"}
            ]
        }));
        assert_eq!(result["checked"], 2);
        assert_eq!(result["metrics"]["plugins"][0]["errors"]["timeout"], 1);
        assert_eq!(result["scripts"]["plugins"][0]["state"], "paused");
        assert_eq!(result["issues"][0]["capabilities"][0], "account.get");
        assert_eq!(result["issues"][1]["repair"], "检查程序");
        assert!(!result.to_string().contains("private"));
        assert!(!result.to_string().contains("plugin authorize"));
    }
}
