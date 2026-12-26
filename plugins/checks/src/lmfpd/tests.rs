use super::*;

const REQUESTED: &str = "gpt-6.3-astra";
const OTHER: &str = "gpt-6.2-sol";
const PRIVATE: &str = "private unreviewed text";

fn round(prediction: &str, probability: f64) -> Value {
    json!({
        "samples":[{"state":"complete","output":PRIVATE},{"state":"complete"}],
        "analysis":{
            "prediction":prediction,"prediction_name":prediction,"used_outputs":2,
            "probability":probability,"probability_status":"reference_calibrated",
            "results":[{"model":prediction,"display_name":prediction,"probability":probability,"score":12.4}],
            "evidence":{"reason":PRIVATE}
        }
    })
}

fn report(mut rounds: Vec<Value>) -> Value {
    for (i, round) in rounds.iter_mut().enumerate() {
        round["index"] = json!(i + 1);
    }
    let total = rounds.len();
    json!({"schema":SINGLE,"request":{"model":REQUESTED,"count":2,"repeat":total},
        "requested_rounds":total,"completed_rounds":total,"cancelled":false,
        "rounds":rounds,"stderr":PRIVATE})
}

fn request(rounds: Vec<Value>) -> Value {
    json!({"requested_model":REQUESTED,"report":report(rounds)})
}

fn verdict(input: &Value, status: &str, reason: &str) -> Value {
    let answer = inspect(input).unwrap();
    assert_eq!(answer["status"], status, "{answer}");
    assert_eq!(answer["reason"], reason, "{answer}");
    assert_eq!(answer["network"], false);
    assert!(!answer.to_string().contains(PRIVATE));
    if status == "inconclusive" {
        assert!(answer["predicted_model"].is_null());
    }
    answer
}

fn non_model() -> Value {
    json!({"samples":[{"state":"complete"},{"state":"complete"}],
        "analysis":{"decision":"not_model","prediction":"","prediction_name":PRIVATE,
            "results":[],"probability":null,"used_outputs":2,"evidence":{"reason":PRIVATE}}})
}

#[test]
fn single_round_consensus_and_explicit_expectations() {
    let mut input = request(vec![round(REQUESTED, 0.8)]);
    input["report"]["analysis"] = input["report"]["rounds"][0]["analysis"].clone();
    let answer = verdict(&input, "match", "match");
    assert_eq!(answer["winner_votes"], 1);
    assert_eq!(answer["probability"], 0.8);
    assert_eq!(answer["predicted_model"], REQUESTED);

    let mut mixed = request(vec![
        round(OTHER, 0.91),
        round(REQUESTED, 0.99),
        round(OTHER, 0.95),
    ]);
    let answer = verdict(&mixed, "mismatch", "model_mismatch");
    assert_eq!(answer["predicted_model"], OTHER);
    assert_eq!(answer["winner_votes"], 2);
    assert_eq!(answer["total_rounds"], 3);
    assert_eq!(answer["scored_rounds"], 3);
    assert!((answer["probability"].as_f64().unwrap() - 0.93).abs() < 1e-12);
    mixed["expected_models"] = json!([OTHER.to_ascii_uppercase()]);
    verdict(&mixed, "match", "match");
    mixed["min_confidence"] = json!(0.95);
    verdict(&mixed, "inconclusive", "low_confidence");
}

#[test]
fn batch_selects_exactly_one_requested_report_never_the_first_by_default() {
    let mut other = report(vec![round(OTHER, 0.95)]);
    other["request"]["model"] = json!(OTHER);
    let mut batch = json!({"requested_model":REQUESTED,"report":{"schema":BATCH,"results":[
        other, report(vec![round(REQUESTED,0.9)])
    ]}});
    verdict(&batch, "match", "match");
    batch["report"]["results"][0]["request"]["model"] = json!(REQUESTED);
    verdict(&batch, "inconclusive", "ambiguous_report");
    batch["report"]["results"] = json!([other]);
    verdict(&batch, "inconclusive", "request_mismatch");
    batch["report"]["results"] = json!([]);
    verdict(&batch, "inconclusive", "invalid_report");
    batch["report"]["cancelled"] = json!(true);
    verdict(&batch, "inconclusive", "cancelled");
}

#[test]
fn top_level_analysis_is_supported_only_with_real_sample_evidence() {
    let mut top = round(REQUESTED, 0.99);
    top["schema"] = json!(SINGLE);
    top["request"] = json!({"model":REQUESTED});
    top.as_object_mut().unwrap().remove("samples");
    let mut input = json!({"requested_model":REQUESTED,"report":top});
    verdict(&input, "inconclusive", "no_samples");
    input["report"]["outputs"] = json!([PRIVATE, PRIVATE]);
    verdict(&input, "match", "match");
    input["report"]["rounds"] = json!([]);
    verdict(&input, "inconclusive", "invalid_report");
}

#[test]
fn corroborated_aliases_can_match_but_free_form_display_names_cannot() {
    let mut item = round("gpt-6-astra", 0.97);
    let display = json!("gpt-6-astra/6.1-sol");
    item["analysis"]["prediction_name"] = display.clone();
    item["analysis"]["results"][0]["display_name"] = display;
    let mut input = request(vec![item]);
    input["expected_models"] = json!(["GPT-6.1-SOL"]);
    verdict(&input, "match", "match");
    let analysis = &mut input["report"]["rounds"][0]["analysis"];
    analysis["prediction_name"] = json!(PRIVATE);
    verdict(&input, "inconclusive", "invalid_prediction");
    let analysis = &mut input["report"]["rounds"][0]["analysis"];
    analysis["prediction_name"] = json!(REQUESTED);
    analysis["results"][0]["display_name"] = json!(REQUESTED);
    verdict(&input, "inconclusive", "invalid_prediction");
}

#[test]
fn probability_has_to_be_calibrated_and_clear_the_threshold_in_both_directions() {
    for id in [REQUESTED, OTHER] {
        verdict(
            &request(vec![round(id, 0.79)]),
            "inconclusive",
            "low_confidence",
        );
        let mut missing = request(vec![round(id, 0.99)]);
        missing["report"]["rounds"][0]["analysis"]["probability_status"] = json!("unavailable");
        verdict(&missing, "inconclusive", "uncalibrated");
        for p in [Value::Null, json!(1.1), json!(-0.1), json!("0.95")] {
            let mut input = request(vec![round(id, 0.99)]);
            input["report"]["rounds"][0]["analysis"]["probability"] = p;
            verdict(&input, "inconclusive", "uncalibrated");
        }
    }
    let tied = request(vec![round(OTHER, 0.99), round(REQUESTED, 0.8)]);
    verdict(&tied, "inconclusive", "no_majority");
    let weak = request(vec![
        round(OTHER, 0.99),
        round(OTHER, 0.75),
        round(REQUESTED, 0.85),
    ]);
    verdict(&weak, "inconclusive", "low_confidence");
}

#[test]
fn non_model_requires_explicit_unanimity_and_complete_samples() {
    let answer = verdict(
        &request(vec![non_model(), non_model()]),
        "mismatch",
        "not_model",
    );
    assert_eq!(answer["not_model_rounds"], 2);
    assert_eq!(answer["scored_rounds"], 0);
    assert!(answer["predicted_model"].is_null() && answer["probability"].is_null());
    verdict(
        &request(vec![non_model(), round(OTHER, 0.99), round(OTHER, 0.99)]),
        "inconclusive",
        "mixed_evidence",
    );
    for original in [non_model(), round(REQUESTED, 0.99)] {
        for samples in [
            json!([]),
            json!([{"state":"failed","error":PRIVATE}]),
            json!([{"state":"complete","output":""},{"state":"complete"}]),
            json!([{"state":"complete","error":PRIVATE},{"state":"complete"}]),
        ] {
            let mut item = original.clone();
            item["samples"] = samples;
            verdict(&request(vec![item]), "inconclusive", "no_samples");
        }
        for used in [json!(0), Value::Null, json!("2")] {
            let mut item = original.clone();
            item["analysis"]["used_outputs"] = used;
            verdict(&request(vec![item]), "inconclusive", "no_samples");
        }
    }
    verdict(
        &request(vec![non_model(), json!({"error":PRIVATE})]),
        "inconclusive",
        "unscorable",
    );
}

#[test]
fn malformed_reports_cannot_supply_identity_or_diagnostics() {
    for (field, value, reason) in [
        (
            "/report/schema",
            json!("not-supported"),
            "unsupported_schema",
        ),
        ("/report/cancelled", json!(true), "cancelled"),
        ("/report/request/model", json!(OTHER), "request_mismatch"),
        ("/report/request/count", json!(4), "inconsistent_counts"),
        ("/report/requested_rounds", json!(2), "inconsistent_counts"),
        ("/report/completed_rounds", json!(0), "inconsistent_counts"),
        ("/report/rounds/0/index", json!(0), "inconsistent_counts"),
        (
            "/report/rounds/0/analysis/used_outputs",
            json!(3),
            "inconsistent_counts",
        ),
        (
            "/report/rounds/0/analysis/results",
            json!([]),
            "invalid_prediction",
        ),
        (
            "/report/rounds/0/analysis/results/0/model",
            json!(OTHER),
            "invalid_prediction",
        ),
        (
            "/report/rounds/0/analysis/results/0/probability",
            json!(0.7),
            "invalid_prediction",
        ),
    ] {
        let mut input = request(vec![round(REQUESTED, 0.99)]);
        *input.pointer_mut(field).unwrap() = value;
        verdict(&input, "inconclusive", reason);
    }
    for injected in [
        PRIVATE,
        "sk-private",
        "https://private",
        "../private",
        "A\nB",
    ] {
        verdict(
            &request(vec![round(injected, 0.99)]),
            "inconclusive",
            "invalid_prediction",
        );
    }
    for (field, value) in [
        ("requested_model", json!(PRIVATE)),
        ("expected_models", json!(["a", "A"])),
        ("min_confidence", json!(1.01)),
        ("min_confidence", json!(PRIVATE)),
        ("raw_input", json!(PRIVATE)),
    ] {
        let mut input = request(vec![round(REQUESTED, 0.99)]);
        input[field] = value;
        assert!(!inspect(&input).unwrap_err().to_string().contains(PRIVATE));
    }
}

#[test]
fn repeated_thresholds_stay_exact_and_cancelled_evidence_is_never_counted() {
    let mut input = request(vec![round(REQUESTED, 0.8); 11]);
    let answer = verdict(&input, "match", "match");
    assert_eq!(answer["probability"], 0.8);
    input["report"]["rounds"][8]["cancelled"] = json!(true);
    verdict(&input, "inconclusive", "cancelled");
    let batch = json!({"requested_model":REQUESTED,"report":{"schema":BATCH,"error":PRIVATE,
        "results":[report(vec![round(REQUESTED,0.99)])]}});
    verdict(&batch, "inconclusive", "invalid_report");
}
