//! Versions, fixed online source and a restricted LiteLLM offline document.
//! No request field is interpreted as a URL, command or target filename.
mod report;

use super::*;
use agentdrome_metrics::money;
pub(super) use report::project;
use serde::Serialize;
use std::collections::BTreeMap;

const ONLINE: &str =
    "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";
const MAX_DOCUMENT: usize = 2 * 1024 * 1024;

pub(super) fn known(key: &str) -> bool {
    matches!(key, "active" | "staged" | "previous" | "seed")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Inspect {
    source: String,
    model: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Update {
    source: String,
    document: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    section: String,
    values: Value,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Pattern {
    kind: String,
    pattern: String,
    model: String,
}

fn section(name: &str, values: Value) -> Outcome<Value> {
    if name == "patterns" {
        let patterns: Vec<Pattern> = decode(values)?;
        if patterns.len() > 256
            || patterns.iter().any(|row| {
                !matches!(row.kind.as_str(), "prefix" | "glob")
                    || !market::label(&row.model)
                    || !market::label(&row.pattern)
            })
        {
            return Err(invalid());
        }
        return Ok(json!(patterns));
    }
    if !matches!(
        name,
        "aliases" | "provider_multipliers" | "tier_multipliers"
    ) {
        return Err(invalid());
    }
    let fields: BTreeMap<String, String> = decode(values)?;
    if fields.len() > 4096
        || fields.iter().any(|(key, value)| {
            !market::label(key)
                || if name == "aliases" {
                    !market::label(value)
                } else {
                    value.len() > 48 || money(value).is_err()
                }
        })
    {
        return Err(invalid());
    }
    Ok(json!(fields))
}

fn settings(raw: &Value) -> Outcome<Value> {
    if !raw.is_object() {
        return Err(invalid());
    }
    let mut result = json!({});
    for group in [
        "aliases",
        "provider_multipliers",
        "tier_multipliers",
        "patterns",
    ] {
        if let Some(values) = raw.get(group) {
            result[group] = section(group, values.clone())?;
        }
    }
    Ok(result)
}

fn number(value: &Value) -> bool {
    value.is_number()
        || value.as_str().is_some_and(|text| {
            !text.is_empty()
                && text.len() <= 64
                && text
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b".+-eE".contains(&b))
        })
}

fn offline(text: &str) -> Outcome<Value> {
    if text.len() > MAX_DOCUMENT {
        return Err(invalid());
    }
    let parsed: Value = serde_json::from_str(text).map_err(|_| invalid())?;
    let mut accepted = json!({});
    for (model, spec) in parsed.as_object().ok_or_else(invalid)? {
        if model == "sample_spec"
            || spec
                .get("mode")
                .is_some_and(|v| !matches!(v.as_str(), Some("chat" | "completion" | "responses")))
            || spec.get("input_cost_per_token").is_none()
                && spec.get("output_cost_per_token").is_none()
        {
            continue;
        }
        let provider = spec["litellm_provider"]
            .as_str()
            .filter(|v| market::label(v) && v.len() <= 128 && !v.contains("://"))
            .ok_or_else(invalid)?;
        if !market::label(model) || model.contains("://") {
            return Err(invalid());
        }
        let mut item = json!({"litellm_provider":provider});
        for (id, value) in spec.as_object().ok_or_else(invalid)? {
            if ![
                "input_cost_per_token",
                "output_cost_per_token",
                "cache_read_input_token_cost",
                "cache_creation_input_token_cost",
            ]
            .iter()
            .any(|prefix| id.starts_with(prefix))
            {
                continue;
            }
            if !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                || id.len() > 96
                || !number(value)
            {
                return Err(invalid());
            }
            item[id] = value.clone();
        }
        if let Some(fast) = spec.pointer("/provider_specific_entry/fast") {
            if !number(fast) {
                return Err(invalid());
            }
            item["provider_specific_entry"] = json!({"fast":fast});
        }
        accepted[model] = item;
    }
    if accepted == json!({}) {
        return Err(invalid());
    }
    Ok(accepted)
}

pub(super) fn request(id: &str, plugin: &str, input: Value) -> Outcome<(&'static str, Value)> {
    match id {
        "pricing.catalog" => {
            let Inspect { source, model } = decode(input)?;
            if !known(&source) || model.as_ref().is_some_and(|s| !market::label(s)) {
                return Err(invalid());
            }
            let mut args = json!({"source":source});
            if let Some(name) = model {
                args["model"] = json!(name);
            }
            Ok(("catalog", args))
        }
        "pricing.compare" => Ok(("compare", market::quote(input, true)?)),
        "pricing.copy" => {
            empty(&input)?;
            Ok(("import", input))
        }
        "pricing.unoverride" => Ok(("unoverride", decode::<market::Key>(input)?.args()?)),
        "pricing.configure" => {
            let edit: Edit = decode(input)?;
            if edit.section == "patterns" && plugin != "price-rules" {
                return Err(invalid());
            }
            let mut args = json!({});
            args[&edit.section] = section(&edit.section, edit.values)?;
            Ok(("configure", args))
        }
        "pricing.refresh" => {
            empty(&input)?;
            Ok(("refresh", input))
        }
        "pricing.update" => {
            let change: Update = decode(input)?;
            let args = match (change.source.as_str(), change.document) {
                ("staged" | "seed" | "previous", None) => json!({"source":change.source}),
                ("inline", Some(document)) => {
                    json!({"source":"inline","models":offline(&document)?})
                }
                _ => return Err(invalid()),
            };
            Ok(("update", args))
        }
        _ => Err(invalid()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_remote_address_or_path_and_catalog_metadata_cannot_be_forwarded() {
        for key in ["url", "path", "command"] {
            let mut bad = json!({});
            bad[key] = json!("other");
            assert!(request("pricing.refresh", "litellm", bad).is_err());
        }
        assert!(
            project(
                "refresh",
                &json!({}),
                &json!({"network":true,"source":"http://other"})
            )
            .is_err()
        );
        let source = json!({"m":{"litellm_provider":"mock","input_cost_per_token":0.0001,"url":"private","headers":{"api_key":"hidden"}}});
        let safe = offline(&source.to_string()).unwrap();
        assert!(safe["m"].get("url").is_none() && safe["m"].get("headers").is_none());
        assert!(
            request(
                "pricing.configure",
                "litellm",
                json!({"section":"patterns","values":[]})
            )
            .is_err()
        );
    }
}
