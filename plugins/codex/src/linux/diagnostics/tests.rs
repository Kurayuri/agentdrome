use super::*;
use std::collections::VecDeque;

struct Service(VecDeque<Value>);
impl Rpc for Service {
    fn request(&mut self, method: &str, input: Value) -> Result<Value> {
        assert_eq!(method, "experimentalFeature/list");
        assert_eq!(input["limit"], 100);
        self.0.pop_front().context("unexpected RPC")
    }
}

#[test]
fn shares_only_expected_feature_values_and_distinguishes_missing_from_false() {
    let config=parse(b"api_key_model_discovery  stable false\nauth_elicitation under development true\nprivate-only beta false\n").unwrap();
    let mut service = Service(VecDeque::from([
        json!({"data":[{"name":"api_key_model_discovery","enabled":false}],"nextCursor":"secret-cursor"}),
        json!({"data":[{"name":"auth_elicitation","enabled":false},{"name":"secret-service","enabled":false}]}),
    ]));
    let report = compare(Some(config), Some(remote(&mut service).unwrap()), vec![]);
    assert_eq!(report["status"], "unknown");
    assert_eq!(report["differences"], 1);
    assert_eq!(report["missing"], 2);
    assert_eq!(report["features"][0]["status"], "match");
    assert_eq!(report["features"][2]["daemon"], Value::Null);
    assert!(!report.to_string().contains("secret"));
    assert!(!report.to_string().contains("private"));
}

#[test]
fn invalid_or_repeated_pages_cannot_look_like_a_complete_comparison() {
    for bad in [
        json!({"data":[{"name":"code_mode_host","enabled":1}]}),
        json!({"data":[{"name":"auth_elicitation","enabled":true}]}),
        json!({"data":[],"nextCursor":"repeat"}),
        json!({"data":[],"nextCursor":false}),
        json!({"nextCursor":null}),
    ] {
        let first =
            json!({"data":[{"name":"auth_elicitation","enabled":true}],"nextCursor":"repeat"});
        assert!(remote(&mut Service(VecDeque::from([first, bad]))).is_err());
    }
    assert!(parse(b"auth_elicitation stage true\nauth_elicitation beta false").is_err());
    assert!(parse(b"auth_elicitation stage 1").is_err());
}
