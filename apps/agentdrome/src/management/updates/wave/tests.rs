use super::*;

fn build(id: &str, version: &str, hash: char) -> Build {
    Build {
        id: id.into(),
        version: version.into(),
        sha256: hash.to_string().repeat(64),
        platform: "linux-x86_64".into(),
        manager: 1,
        data: 1,
    }
}

fn report(node: &str, operation: Option<Uuid>) -> Report {
    let next = build("next", "0.3.1", 'b');
    let base = build("base", "0.3.0", 'a');
    let history = operation
        .map(|id| {
            json!({
                "id":id,"node":node,"at":1,"change":{"type":"switch","release":"next"},
                "phase":"healthy","from":base,"to":next,"backup":null
            })
        })
        .into_iter()
        .collect::<Vec<_>>();
    decode(json!({
        "node": node,"pid":834,"healthy":true,"maintenance":false,"installation":operation,
        "current":if operation.is_some(){&next}else{&base},"previous":null,"releases":[base,next],
        "grant":1,"key_id":"signed","history":history,"free":100,"required":50,"revision":1
    }))
    .unwrap()
}

#[test]
fn expansion_requires_an_exact_live_delegated_receipt() {
    let approval = Uuid::new_v4();
    let id = Uuid::new_v4();
    let local = report("hub", Some(approval));
    let remote = report("pilot", Some(id));
    let attempt = Attempt {
        id,
        approval,
        rollback: false,
        pilot: true,
    };
    assert!(completed(&local, &remote, &attempt));
    let changes: &[fn(&mut Report)] = &[
        |r| r.grant = None,
        |r| r.healthy = false,
        |r| r.current.sha256.clear(),
        |r| r.key_id.clear(),
        |r| r.installation = None,
        |r| r.history.clear(),
        |r| r.history[0].phase = Phase::Recovered,
        |r| r.history[0].node = "other".into(),
        |r| r.history[0].change = Change::Backup {},
        |r| r.history[0].to.sha256.clear(),
    ];
    for modify in changes {
        let mut changed = remote.clone();
        modify(&mut changed);
        assert!(!completed(&local, &changed, &attempt));
    }
    let mut scan = Scan {
        campaign: Campaign {
            hub: "hub".into(),
            installation: Some(approval),
            release: local.current.clone(),
            halted: false,
            members: BTreeMap::from([("pilot".into(), attempt)]),
        },
        local,
        peers: BTreeMap::from([
            (
                "pilot".into(),
                Target {
                    name: "pilot".into(),
                    session: Some("a".into()),
                    report: Some(remote),
                },
            ),
            (
                "other".into(),
                Target {
                    name: "other".into(),
                    session: Some("b".into()),
                    report: Some(report("other", None)),
                },
            ),
        ]),
    };
    assert!(scan.admitted("other", false));
    scan.peers.get_mut("pilot").unwrap().report = None;
    assert!(!scan.admitted("other", false));
    scan.peers.get_mut("pilot").unwrap().report = Some(report("pilot", None));
    assert!(!scan.admitted("other", false));
    assert!(scan.admitted("pilot", false));
    scan.campaign.halted = true;
    assert!(!scan.admitted("pilot", false));
}
