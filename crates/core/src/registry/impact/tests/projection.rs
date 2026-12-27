use super::*;

#[test]
fn mandatory_loss_pauses_the_dependent_chain_but_not_help() {
    let r = affected();
    let mut paused = r.clone();
    paused.projected_enabled("meter", false).unwrap();
    let impact = compare(&r, &paused);
    assert_eq!(impact["summary"]["pause"], 3);
    assert_eq!(impact["node"], NODE);
    assert_eq!(impact["complete"], true);
    assert_eq!(impact["changes"].as_array().unwrap().len(), 3);
    assert!(!impact.to_string().contains("brief.help"));
    let render = row(&impact, "render");
    assert_eq!(render["reason"], "disabled");
    assert_eq!(render["before"]["status"], "ready");
    assert_eq!(render["after"]["status"], "waiting");
    assert_eq!(
        render["after"]["chain"],
        json!([
            {"capability":"render","plugin":"view","version":1},
            {"capability":"brief.show","plugin":"brief","version":1},
            {"capability":"meter.read","plugin":"meter","version":1}
        ])
    );
    let resumed = compare(&paused, &r);
    assert_eq!(resumed["summary"]["resume"], 3);
    assert_eq!(row(&resumed, "render")["before"], render["after"]);
    assert_eq!(row(&resumed, "render")["after"], render["before"]);
}

#[test]
fn private_grants_revoke_only_consumers_that_need_the_edge() {
    let mut r = affected();
    r.plugins
        .get_mut("meter")
        .unwrap()
        .info
        .manifest
        .capabilities[0]
        .visibility = Visibility::Private;
    r.plugins
        .get_mut("brief")
        .unwrap()
        .info
        .grants
        .push("meter.read".into());
    let lease = r.lease("brief");
    let review = r
        .change_impact(
            &Grants::default(),
            NODE,
            &WebChange::Dependency {
                id: "brief".into(),
                capability: "meter.read".into(),
                allow: false,
            },
            &Invoke::new("plugin.authorize", Value::Null),
            &json!({"next":[]}),
            None,
        )
        .unwrap();
    assert_eq!(
        review["grants"],
        json!([{"plugin":"brief","added":[],"removed":["meter.read"]}])
    );
    assert_eq!(review["summary"]["pause"], 2);
    assert_eq!(review["summary"]["authorization"], 1);
    assert_eq!(row(&review, "brief.show")["reason"], "forbidden");
    assert_eq!(
        row(&review, "render")["after"]["chain"][2]["plugin"],
        "meter"
    );
    assert_eq!(r.plugin("brief").unwrap().info.grants, ["meter.read"]);
    lease.check().unwrap();
    let mut optional = r.clone();
    optional
        .plugins
        .get_mut("brief")
        .unwrap()
        .info
        .manifest
        .capabilities[0]
        .inject
        .clear();
    let mut revoked = optional.clone();
    revoked
        .plugins
        .get_mut("brief")
        .unwrap()
        .info
        .grants
        .clear();
    let impact = compare(&optional, &revoked);
    assert_eq!(impact["changes"], json!([]));
    assert_eq!(impact["summary"]["authorization"], 1);
}

#[test]
fn explicit_owner_version_and_cycle_are_not_silently_replaced() {
    let mut r = affected();
    r.config
        .bindings
        .push(bind("meter", "meter.read", "app", "default"));
    let mut newer = r.clone();
    newer
        .plugins
        .get_mut("meter")
        .unwrap()
        .info
        .manifest
        .capabilities[0]
        .version = 2;
    let impact = compare(&r, &newer);
    assert_eq!(row(&impact, "render")["reason"], "version_mismatch");
    assert_eq!(row(&impact, "meter.read")["version"], 1);
    let mut cycle = r.clone();
    cycle.plugins.get_mut("meter").unwrap().info.manifest =
        consumer("meter", "meter.read", "render").app("app");
    let impact = compare(&r, &cycle);
    assert_eq!(row(&impact, "render")["reason"], "cycle");
    assert_eq!(
        row(&impact, "render")["after"]["chain"][3]["plugin"],
        "view"
    );
}

#[test]
fn long_explanations_and_wire_rows_have_explicit_limits_and_stable_order() {
    let mut manifests = vec![provider("service0", "cap0")];
    for i in 1..22 {
        manifests.push(consumer(
            &format!("service{i}"),
            &format!("cap{i}"),
            &format!("cap{}", i - 1),
        ));
    }
    let r = registry(manifests);
    let mut paused = r.clone();
    paused.projected_enabled("service0", false).unwrap();
    let impact = compare(&r, &paused);
    let root = &row(&impact, "cap21")["after"];
    assert_eq!(root["chain"].as_array().unwrap().len(), 16);
    assert_eq!(root["chain_omitted"], 6);
    assert_eq!(root["chain"][0]["plugin"], "service21");
    assert_eq!(root["chain"][15]["plugin"], "service0");
    let mut wide = provider("multi", "root");
    for i in 0..45 {
        wide = wide.capability(read(&format!("wide{i}")));
    }
    for i in 0..7 {
        wide = wide.app(format!("app{i}"));
    }
    let r = registry([wide]);
    let mut paused = r.clone();
    paused.projected_enabled("multi", false).unwrap();
    let report = compare(&r, &paused);
    assert_eq!(report, compare(&r, &paused));
    assert_eq!(report["complete"], false);
    assert_eq!(report["summary"]["pause"], 322);
    assert_eq!(
        report["omitted"].as_u64().unwrap() as usize + report["changes"].as_array().unwrap().len(),
        322
    );
}
