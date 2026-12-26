use super::resolve;
use serde_json::json;

#[test]
fn builtins_keep_the_raw_model_and_only_project_its_label() {
    for (view, name) in [
        ("exact", "gemini-4-neon-XHIGH"),
        ("base", "gemini-4-neon"),
        ("series", "gemini-4"),
        ("family", "gemini"),
    ] {
        let mut input = json!({"items":[{"app":"agy","model":"gemini-4-neon-XHIGH"}]});
        input["view"] = json!(view);
        let result = resolve(input.clone(), true, false).unwrap();
        assert_eq!(result["items"][0]["group"], name);
        assert_eq!(result["items"][0]["model"], "gemini-4-neon-XHIGH");
        if view != "exact" {
            assert!(resolve(input, false, false).is_err());
        }
    }
}

#[test]
fn pipeline_scopes_suffixes_and_short_circuits_only_after_a_match() {
    let query = json!({"view":"custom","rules":[
        {"kind":"stripEffort","appType":"codex"},
        {"kind":"stripSuffix","pattern":"-turbo,-flash"},
        {"kind":"prefix","pattern":"demo","target":"Group"},
        {"kind":"glob","pattern":"?[/]*","target":"Unicode"},
        {"kind":"exact","pattern":"rest","target":"Other"},
        {"kind":"glob","pattern":"*","target":"Fallback"}
    ],"items":[
        {"app":"codex","model":"demo-turbo-HIGH"},
        {"app":"agy","model":"demonstration"},
        {"app":"codex","model":"🌱[/]v2"},
        {"app":"codex","model":"rest-Flash-thINKing"},
        {"app":"agy","model":"rest-Flash-thINKing"}
    ]});
    let output = resolve(query, true, true).unwrap();
    let labels: Vec<_> = output["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["group"].as_str().unwrap())
        .collect();
    assert_eq!(
        labels,
        ["Group", "Fallback", "Unicode", "Other", "Fallback"]
    );
}

#[test]
fn no_prices_or_arbitrary_fields_and_invalid_rules_are_rejected() {
    let invalid = [
        json!({"items":[{"app":"a","model":"m","cost_usd":"6"}]}),
        json!({"items":[{"app":"a","model":"m","pricing_model":"x"}]}),
        json!({"items":[],"view":"custom","rules":[]}),
        json!({"items":[],"view":"custom","rules":[{"kind":"keepSegments","pattern":"0"}]}),
        json!({"items":[],"view":"custom","rules":[{"kind":"prefix","pattern":"model"}]}),
        json!({"items":[],"view":"base","rules":[{"kind":"stripEffort"}]}),
    ];
    for q in invalid {
        assert!(resolve(q, true, false).is_err())
    }
}
