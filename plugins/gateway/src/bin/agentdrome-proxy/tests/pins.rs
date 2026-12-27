use super::*;

#[test]
fn current_resolution_must_match_the_v1_pin_format() {
    for name in ["gateway", "routing-fixed"] {
        let mut selected = json!({"id":name,"version":"1","bound":true,"builtin":true});
        let pin = Adapter::from_resolution(&selected, name).unwrap();
        assert_eq!(json!(pin), json!({"id":name,"version":"1","digest":null}));
        selected["digest"] = Value::Null;
        assert_eq!(Adapter::from_resolution(&selected, name).unwrap(), pin);
        for invalid in [json!(""), json!(123), json!("b".repeat(63))] {
            selected["digest"] = invalid;
            assert!(Adapter::from_resolution(&selected, name).is_err());
        }
        selected["digest"] = json!("b".repeat(64));
        assert_ne!(Adapter::from_resolution(&selected, name).unwrap(), pin);
        selected["id"] = json!("alternate");
        assert_eq!(
            json!(Adapter::from_resolution(&selected, name).unwrap()),
            json!({"id":"alternate","version":"1","digest":"b".repeat(64)})
        );
        selected["bound"] = json!(false);
        assert!(Adapter::from_resolution(&selected, name).is_err());
        selected["bound"] = json!(true);
        for invalid in [json!(""), Value::Null, json!(true), json!("x".repeat(64))] {
            selected["digest"] = invalid;
            assert!(Adapter::from_resolution(&selected, name).is_err());
        }
        selected.as_object_mut().unwrap().remove("digest");
        assert!(Adapter::from_resolution(&selected, name).is_err());
    }
}

#[test]
fn resolving_legacy_routes_preserves_the_exact_stored_representation() {
    for external in [false, true] {
        let (mut ctx, db) = setup();
        let key = "gateway.local.responses";
        if external {
            ctx.deps[key]["id"] = json!("alternate");
            ctx.deps[key]["digest"] = json!("a".repeat(64));
            ctx.deps[key]["bound"] = json!(true);
        }
        let legacy = plan(&mut ctx, "codex", ONE, Uuid::new_v4()).unwrap();
        let mut row = json!(legacy);
        if !external {
            row["adapter"].as_object_mut().unwrap().remove("digest");
        }
        let body = serde_json::to_string(&row).unwrap();
        db.execute("INSERT INTO routes VALUES('codex',?1)", [&body])
            .unwrap();
        let read = request("proxy.resolve", json!({"generation":legacy.generation}));
        assert_eq!(invoke(&mut ctx, &read, &db, 1).unwrap(), json!(legacy));
        ctx.deps[key]["digest"] = json!("");
        assert!(invoke(&mut ctx, &read, &db, 2).is_err());
        let stored: String = db
            .query_row("SELECT body FROM routes WHERE app='codex'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(stored, body);
    }
}
