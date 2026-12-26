use super::*;
use serde_json::json;

const INSTANCE: &str = "74e98e96-ff83-44c0-b1b9-c6751df10aa7";
const OTHER: &str = "00271117-fc7b-4308-b3cb-01ecb5941e1a";

fn selected(since: i64, instance: Option<&str>) -> Value {
    let mut binding =
        json!({"account_ref":"a","since":since,"config_revision":"config","evidence":"selected"});
    if let Some(id) = instance {
        binding["instance_ref"] = json!(id);
    }
    binding
}

fn directory(bindings: Vec<Value>) -> Result<Discovery> {
    let root = std::env::temp_dir().join("managed");
    Discovery::from_reply(
        "codex",
        std::env::temp_dir(),
        json!({
            "schema":2,"roots":[root],"sources":[{
                "root":root,"instance":"managed_cli","source_ref":"codex:managed:demo","bindings":bindings
            }]
        }),
    )
}

fn instance(bindings: Vec<Value>, started: i64, at: i64) -> Option<String> {
    let source = directory(bindings).unwrap();
    let mut row = crate::detail("codex", "event".to_string(), at, [12, 3, 0, 0]);
    source.homes[1].attribute(&mut row, None, started);
    row.metadata.unwrap().instance
}

#[test]
fn only_unambiguous_contemporaneous_instance_selections_are_attached() {
    let first = selected(10, Some(INSTANCE));
    let second = selected(20, Some(OTHER));
    for start in [0, 12] {
        assert_eq!(
            instance(vec![second.clone(), first.clone()], start, 18).as_deref(),
            Some(INSTANCE)
        );
    }
    for (bindings, start, at) in [
        (vec![first.clone()], 5, 19),
        (vec![first.clone()], 10, 19),
        (vec![first.clone(), second], 12, 25),
        (vec![first.clone(), selected(19, None)], 12, 20),
        (vec![selected(9, None), first.clone()], 12, 20),
        (vec![first.clone(), selected(10, Some(OTHER))], 0, 20),
    ] {
        assert_eq!(
            instance(bindings, start, at).as_deref(),
            Some("managed_cli")
        );
    }
}

#[test]
fn instance_selections_must_identify_a_named_account_profile() {
    assert!(directory(vec![selected(0, Some(INSTANCE))]).is_err());
    for invalid in [
        "",
        "manual",
        "managed_cli",
        "home/data",
        "00000000-0000-0000-0000-000000000000",
    ] {
        assert!(directory(vec![selected(10, Some(invalid))]).is_err());
    }
    let mut claim = selected(10, Some(INSTANCE));
    claim["provider_ref"] = json!("p");
    claim["provider_revision"] = json!(1);
    assert!(directory(vec![claim]).is_err());
    let mut default = selected(10, Some(INSTANCE));
    default["alias"] = json!("agentdrome_abc");
    assert!(
        Discovery::from_reply(
            "codex",
            std::env::temp_dir(),
            json!({"schema":2,"roots":[],"sources":[],"default_bindings":[default]})
        )
        .is_err()
    );
}
