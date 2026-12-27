use super::*;
use crate::management::contract::Scope;
use protocol::Event;
use std::collections::BTreeSet;

#[test]
fn only_fixed_typed_settings_and_plain_text_are_admitted() {
    let baseline = json!(settings());
    for field in [
        "argv",
        "args",
        "command",
        "environment",
        "cwd",
        "path",
        "run",
        "operator",
        "owner",
        "session",
        "account",
        "thread",
        "provider",
        "proxy",
        "input",
    ] {
        let mut value = baseline.clone();
        value[field] = json!("extra");
        assert!(decode::<Settings>(value).is_err(), "{field}");
    }
    for (key, value) in [
        ("app", json!("other")),
        ("name", json!(" ")),
        ("name", json!("bad\nlabel")),
        ("account_revision", json!(0)),
        ("account_id", json!(Uuid::nil())),
        ("mode", json!("terminal")),
        ("mode", json!("shell")),
        ("model", json!("-c")),
        ("model", json!("--model demo")),
        ("model", json!("../model")),
        ("model", json!("x; echo nope")),
    ] {
        let mut item = baseline.clone();
        item[key] = value;
        assert!(
            decode::<Settings>(item).and_then(|s| s.validate()).is_err(),
            "{key}"
        );
    }
    let mut command =
        json!({"app":APP,"instance":Uuid::new_v4(),"run":Uuid::new_v4(),"text":"hello"});
    decode::<SendText>(command.clone()).unwrap();
    command["method"] = json!("other");
    assert!(decode::<SendText>(command.clone()).is_err());
    assert!(decode::<Target>(command).is_err());
    assert!(message(" ").is_err());
    assert!(message("a\0b").is_err());
    assert!(message("\u{1b}text").is_err());
    assert!(message(&"x".repeat(4097)).is_err());
    assert!(message("!echo inert\nprint('example')").is_ok());
}

#[test]
fn ownership_is_stable_but_not_transferable_to_another_operator_or_issuer() {
    let temp = TempDir::new().unwrap();
    let record = instance(temp.path());
    let table: Catalog =
        decode(json!({"revision":1,"rows":{record.id.to_string():record}})).unwrap();
    table.owned(&record.owner, record.id).unwrap();
    let mut other = record.owner.clone();
    other.operator = Uuid::new_v4().to_string();
    assert!(table.owned(&other, record.id).is_err());
    other.operator = record.owner.operator.clone();
    other.issuer = Uuid::new_v4().to_string();
    assert!(table.owned(&other, record.id).is_err());
    assert!(table.owned(&record.owner, Uuid::new_v4()).is_err());
}

#[test]
fn listing_control_output_and_paid_messages_are_independent_grants() {
    let id = Uuid::new_v4();
    let selected = Scope {
        app: APP.into(),
        instance: id.to_string(),
    };
    let other = Scope {
        app: APP.into(),
        instance: Uuid::new_v4().to_string(),
    };
    for permission in [
        "instances.read",
        "instances.output",
        "instances.manage",
        "instances.control",
        "instances.interact",
    ] {
        let grant = authority::Delegation {
            scopes: BTreeSet::from([format!("{permission}:{APP}:{id}")]),
            ..Default::default()
        };
        for action in ACTIONS {
            assert_eq!(
                grant.permits(action, &selected),
                action.permission == permission
            );
            assert!(!grant.permits(action, &other));
            assert_eq!(action.verified(), action.id != "instances.list");
        }
    }
}

#[test]
fn raw_notifications_tools_and_other_threads_cannot_feed_output() {
    let mut frame = json!({"method":"item/completed","params":{"threadId":"thread","turnId":"turn",
        "item":{"type":"agentMessage","text":"approved","internal":"private"}}});
    assert!(matches!(
        protocol::project(&frame, "thread", "turn"),
        Ok(Event::Text("approved"))
    ));
    for (thread, turn) in [("thread", ""), ("other", "turn"), ("thread", "old")] {
        assert!(matches!(
            protocol::project(&frame, thread, turn),
            Ok(Event::Skip)
        ));
    }
    for kind in [
        "commandExecution",
        "mcpToolCall",
        "dynamicToolCall",
        "fileChange",
    ] {
        frame["params"]["item"]["type"] = json!(kind);
        assert!(protocol::project(&frame, "thread", "turn").is_err());
    }
    frame["method"] = json!("item/commandExecution/requestApproval");
    frame["id"] = json!(4);
    assert!(protocol::project(&frame, "thread", "turn").is_err());
}

#[test]
fn effective_policy_must_match_the_local_read_only_contract() {
    let mut good = json!({"features":{},"sandbox_mode":"read-only","approval_policy":"never",
        "mcp_servers":{},"web_search":"disabled"});
    for feature in launch::DISABLED {
        good["features"][feature] = json!(false);
    }
    protocol::policy(&good, None).unwrap();
    for feature in launch::DISABLED {
        let mut invalid = good.clone();
        invalid["features"][feature] = json!(true);
        assert!(protocol::policy(&invalid, None).is_err());
    }
    for (key, value) in [
        ("mcp_servers", json!({"other":{}})),
        ("notify", json!(["sample"])),
        ("hooks", json!({})),
        ("openai_base_url", json!("http://localhost")),
        ("chatgpt_base_url", json!("http://localhost")),
        ("model_provider", json!("other")),
        ("sandbox_mode", json!("workspace-write")),
        ("approval_policy", json!("on-request")),
        ("web_search", json!("live")),
    ] {
        let mut invalid = good.clone();
        invalid[key] = value;
        assert!(protocol::policy(&invalid, None).is_err());
    }
}
