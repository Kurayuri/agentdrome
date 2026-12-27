//! Exercise the in-process entry points without an SDK context, clock or store.
use agentdrome_checks::{check_kicker, inspect_lmfpd, kicker_manifest, lmfpd_manifest};
use agentdrome_plugin_sdk::{Call, Effect, Manifest, Phase, Role, Visibility};
use anyhow::Result;
use serde_json::{Value, json};

const PRIVATE: &str = "private sample body";

fn query(capability: &str, input: Value) -> Call {
    Call {
        capability: capability.into(),
        input,
        local_node: "device".into(),
        node: "device".into(),
        app: "codex".into(),
        instance: "default".into(),
        phase: Phase::Query,
        preview: None,
        role: Role::Node,
        hub_id: Some("paired-hub".into()),
    }
}

fn local_only(manifest: Manifest, call: Call, run: fn(&Call) -> Result<Value>) -> Result<()> {
    assert_eq!(manifest.apps, ["codex"]);
    assert_eq!(manifest.instances, ["default"]);
    assert!(manifest.requires.is_empty() && manifest.permissions.is_empty());
    assert_eq!(manifest.capabilities.len(), 1);
    let capability = manifest.find(&call.capability).unwrap();
    assert_eq!(capability.effect, Effect::Read);
    assert_eq!(capability.visibility, Visibility::Local);
    assert!(capability.inject.is_empty());
    let result = run(&call)?;
    assert_eq!(run(&call)?, result);
    assert_eq!(result["network"], false);
    assert!(!result.to_string().contains(PRIVATE));

    for invalid in [
        Call {
            capability: PRIVATE.into(),
            ..call.clone()
        },
        Call {
            node: "paired-hub".into(),
            ..call.clone()
        },
        Call {
            local_node: String::new(),
            ..call.clone()
        },
        Call {
            node: String::new(),
            local_node: String::new(),
            ..call.clone()
        },
        Call {
            app: "other".into(),
            ..call.clone()
        },
        Call {
            instance: "custom".into(),
            ..call.clone()
        },
        Call {
            phase: Phase::Preview,
            ..call.clone()
        },
        Call {
            phase: Phase::Apply,
            ..call.clone()
        },
        Call {
            preview: Some(json!(PRIVATE)),
            ..call.clone()
        },
        Call {
            input: json!({ (PRIVATE): PRIVATE }),
            ..call
        },
    ] {
        let error = run(&invalid).unwrap_err();
        assert!(!error.to_string().contains(PRIVATE));
    }
    Ok(())
}

fn window(index: usize) -> Value {
    json!({"key":format!("limit-{index}.primary"), "label":PRIVATE,
           "percent":0, "reset_at":5000})
}

#[test]
fn kicker_checks_local_scope_and_bounds_the_full_observation() -> Result<()> {
    let rows = (0..128).map(window).collect::<Vec<_>>();
    let mut call = query(
        "kicker.check",
        json!({
            "now":1000, "observed_at":700, "previous":[], "metrics":rows
        }),
    );
    let candidates = check_kicker(&call)?["candidates"].take();
    assert_eq!(candidates.as_array().unwrap().len(), 128);
    call.input["previous"] = candidates;
    assert_eq!(check_kicker(&call)?["candidates"], json!([]));
    local_only(kicker_manifest(), call.clone(), check_kicker)?;
    for key in ["metrics", "previous"] {
        let mut oversized = call.clone();
        oversized.input[key]
            .as_array_mut()
            .unwrap()
            .push(window(128));
        assert!(check_kicker(&oversized).is_err());
    }
    Ok(())
}

#[test]
fn lmfpd_bounds_requested_models_and_untrusted_evidence() -> Result<()> {
    let expected = (0..32).map(|n| format!("model-{n}")).collect::<Vec<_>>();
    let round = json!({
        "outputs": vec![PRIVATE; 1024],
        "analysis": {"used_outputs":1024, "decision":"not_model", "results":[]}
    });
    let mut call = query(
        "lmfpd.inspect",
        json!({
            "requested_model":"model-0", "expected_models":expected,
            "report":{"schema":"fpd-detection-v1","request":{"model":"model-0"},"rounds":[round]}
        }),
    );
    assert_eq!(inspect_lmfpd(&call)?["reason"], "not_model");
    local_only(lmfpd_manifest(), call.clone(), inspect_lmfpd)?;
    call.input["report"]["rounds"][0]["outputs"]
        .as_array_mut()
        .unwrap()
        .push(json!(PRIVATE));
    let result = inspect_lmfpd(&call)?;
    assert_eq!(result["reason"], "no_samples");
    assert!(!result.to_string().contains(PRIVATE));
    call.input["expected_models"]
        .as_array_mut()
        .unwrap()
        .push(json!("model-32"));
    assert!(inspect_lmfpd(&call).is_err());
    Ok(())
}
