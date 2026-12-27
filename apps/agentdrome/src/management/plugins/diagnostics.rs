use serde_json::{Value, json};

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
    json!({"checked":source["checked"],"issues":issues})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_omits_local_failure_output_and_command_line_instructions() {
        let result = report(json!({
            "checked":2, "path":"private",
            "issues":[
                {"code":"missing_grants","plugin":"reader","capabilities":["account.get"],
                    "repair":"plugin authorize","detail":"private"},
                {"code":"discovery_failed","plugin":"broken","repair":"检查程序","stderr":"private"}
            ]
        }));
        assert_eq!(result["checked"], 2);
        assert_eq!(result["issues"][0]["capabilities"][0], "account.get");
        assert_eq!(result["issues"][1]["repair"], "检查程序");
        assert!(!result.to_string().contains("private"));
        assert!(!result.to_string().contains("plugin authorize"));
    }
}
