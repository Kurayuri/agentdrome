use super::*;

fn sample() -> Value {
    json!({
        "now":1000,"observed_at":700,"previous":[],
        "metrics":[
            {"key":"codex.primary","label":"private label","percent":0,"reset_at":2000},
            {"key":"team.v2.secondary","label":"weekly","percent":0.01,"reset_at":8000,
                "remaining":null,"used":null,"total":null,"unit":null}
        ]
    })
}

#[test]
fn first_reset_and_restart_never_confuse_an_existing_zero_with_a_new_window() -> Result<()> {
    let mut input = sample();
    let first = check(&input)?;
    let primary = json!({"key":"codex.primary","reset_at":2000});
    let secondary = json!({"key":"team.v2.secondary","reset_at":8000});
    assert_eq!(
        first,
        json!({"status":"ok","network":false,
        "candidates":[primary],"windows":[primary,secondary]})
    );
    assert!(!first.to_string().contains("private label"));

    // The second bucket already existed while nonzero. Returning to zero
    // within that same window isn't a second reset.
    input["previous"] = first["windows"].clone();
    input["metrics"][1]["percent"] = json!(0);
    for delta in [15, -60, 60] {
        input["metrics"][0]["reset_at"] = json!(2000 + delta);
        let next = check(&input)?;
        assert_eq!(next["candidates"], json!([]));
        assert_eq!(next["windows"], first["windows"]);
        input["previous"] = next["windows"].clone();
    }
    input["metrics"][0]["reset_at"] = json!(2061);
    input["metrics"][1]["reset_at"] = json!(16_000);
    let next = check(&input)?;
    assert_eq!(next["candidates"], next["windows"]);
    assert_eq!(next["candidates"].as_array().unwrap().len(), 2);
    input["previous"] = next["windows"].clone();
    assert_eq!(check(&input)?["candidates"], json!([]));
    Ok(())
}

#[test]
fn no_rounding_and_custom_tolerance_uses_the_original_anchor() -> Result<()> {
    let mut input = sample();
    input["metrics"][0]["percent"] = json!(1e-9);
    let first = check(&input)?;
    assert_eq!(first["candidates"], json!([]));
    input["previous"] = first["windows"].clone();
    input["metrics"][0]["reset_at"] = json!(2001);
    input["metrics"][0]["percent"] = json!(0);
    input["tolerance_seconds"] = json!(0);
    assert_eq!(
        check(&input)?["candidates"],
        json!([{"key":"codex.primary","reset_at":2001}])
    );
    input["metrics"][0]["reset_at"] = json!(1999);
    assert!(check(&input).is_err());
    Ok(())
}

#[test]
fn stale_future_incomplete_or_ambiguous_observations_are_rejected_atomically() {
    let mut variants = Vec::new();
    for (field, value) in [
        ("now", json!(0)),
        ("now", json!(i64::MAX)),
        ("observed_at", json!(699)),
        ("observed_at", json!(1001)),
        ("observed_at", json!(i64::MIN)),
        ("tolerance_seconds", json!(3601)),
        ("tolerance_seconds", json!(-1)),
        ("tolerance_seconds", json!(0.5)),
        ("metrics", json!([])),
        ("previous", Value::Null),
        ("additional", json!("private input")),
    ] {
        let mut input = sample();
        input[field] = value;
        variants.push(input);
    }
    for (field, value) in [
        ("percent", Value::Null),
        ("percent", json!("0")),
        ("percent", json!(100.01)),
        ("percent", json!(-1)),
        ("reset_at", Value::Null),
        ("reset_at", json!(1000)),
        ("reset_at", json!(i64::MAX)),
        ("key", json!("codex.primary")),
        ("key", json!("week")),
        ("key", json!("codex.other")),
        ("key", json!("primary")),
        ("key", json!(".primary")),
        ("key", json!("api key.secondary")),
        ("label", json!("  ")),
        ("total", json!(0)),
        ("used", json!(0)),
        ("remaining", json!(10)),
        ("unit", json!("USD")),
        ("unexpected", json!("private input")),
    ] {
        let mut input = sample();
        input["metrics"][1][field] = value;
        variants.push(input);
    }
    for input in variants {
        assert!(check(&input).is_err());
    }
}

#[test]
fn no_live_anchor_can_disappear_or_be_replayed_from_the_past() -> Result<()> {
    let mut input = sample();
    let old = json!({"key":"codex.primary","reset_at":2000});
    for previous in [
        json!([old, old]),
        json!([{"key":"5h","reset_at":1900}]),
        json!([{"key":"codex.primary","reset_at":2061}]),
        json!([{"key":"codex.primary","reset_at":0}]),
        json!([{"key":"extra.primary","reset_at":1001}]),
        json!([{"key":"codex.secondary","reset_at":1001,"unknown":"private input"}]),
    ] {
        input["previous"] = previous;
        assert!(check(&input).is_err());
    }
    input["previous"] = json!([{"key":"extra.primary","reset_at":1000},old]);
    assert!(check(&input).is_err());
    input["now"] = json!(1059);
    input["observed_at"] = json!(1059);
    assert!(check(&input).is_err());
    input["now"] = json!(1060);
    assert_eq!(check(&input)?["candidates"], json!([]));
    Ok(())
}
