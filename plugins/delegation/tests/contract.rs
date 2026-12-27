//! A second adapter exercises the public API independently of the demo
//! storage, command schema and SDK process boundary.
use agentdrome_delegation::{Decision::*, Grant, Observation, Policy, Provider, Revocation};
use std::cell::RefCell;

struct Scripted(RefCell<Vec<Observation>>);
impl Provider for Scripted {
    fn issue(&mut self, _: &Policy, _: i64) -> anyhow::Result<Grant> {
        panic!("checking a grant cannot issue it")
    }

    fn inspect(&self, reference: &str, _: i64) -> Observation {
        assert_eq!(reference, "first");
        self.0.borrow_mut().pop().expect("unexpected introspection")
    }

    fn revoke(&mut self, _: &str) -> Revocation {
        panic!("checking a grant cannot mutate the provider")
    }
}

fn fixture() -> (Policy, Grant) {
    let policy = Policy {
        issuer: "fixture.invalid".into(),
        subject: "sample".into(),
        audience: "target".into(),
        scope: "fixture.read".into(),
        ttl_seconds: 60,
    };
    let grant = Grant {
        reference: "first".into(),
        issuer: policy.issuer.clone(),
        subject: policy.subject.clone(),
        audience: policy.audience.clone(),
        scope: policy.scope.clone(),
        issued_at: 100,
        expires_at: 160,
    };
    (policy, grant)
}

#[test]
fn exact_metadata_and_a_half_open_authority_window() {
    let (policy, grant) = fixture();
    let provider = Scripted(RefCell::new(vec![
        Observation::Active {
            grant: grant.clone(),
            observed_at: 159,
        },
        Observation::Active {
            grant: grant.clone(),
            observed_at: 100,
        },
    ]));
    let check = |g: &Grant, at| policy.authorize(&provider, g, "target", "fixture.read", at);
    assert_eq!(check(&grant, 99), NotYetValid);
    assert_eq!(check(&grant, 100), Active);
    assert_eq!(check(&grant, 159), Active);
    assert_eq!(check(&grant, 160), Expired);
    let reject = |grant| assert_eq!(check(&grant, 120), InvalidGrant);
    reject(Grant {
        issuer: "another.invalid".into(),
        ..grant.clone()
    });
    reject(Grant {
        subject: "another".into(),
        ..grant.clone()
    });
    reject(Grant {
        reference: "".into(),
        ..grant.clone()
    });
    reject(Grant {
        expires_at: 161,
        ..grant.clone()
    });
    reject(Grant {
        expires_at: 100,
        ..grant.clone()
    });
    reject(Grant {
        issued_at: i64::MIN,
        expires_at: i64::MAX,
        ..grant.clone()
    });
    assert_eq!(
        check(
            &Grant {
                audience: "other".into(),
                ..grant.clone()
            },
            100
        ),
        WrongAudience
    );
    assert_eq!(
        check(
            &Grant {
                scope: "fixture.*".into(),
                ..grant
            },
            100
        ),
        WrongScope
    );
}

#[test]
fn every_use_requires_the_same_grant_and_a_fresh_positive_observation() {
    let (policy, grant) = fixture();
    let active = |grant, observed_at| Observation::Active { grant, observed_at };
    let provider = Scripted(RefCell::new(vec![
        Observation::Revoked,
        active(
            Grant {
                reference: "new".into(),
                ..grant.clone()
            },
            120,
        ),
        active(
            Grant {
                expires_at: 161,
                ..grant.clone()
            },
            120,
        ),
        active(grant.clone(), 160),
        active(grant.clone(), 119),
        Observation::Unavailable,
        active(grant.clone(), 120),
    ]));
    let check = |node, scope, at| policy.authorize(&provider, &grant, node, scope, at);
    assert_eq!(check("different", "fixture.read", 100), WrongAudience);
    assert_eq!(check("target", "fixture.write", 100), WrongScope);
    assert_eq!(check("target", "fixture.read", 160), Expired);
    for expected in [
        Active,
        Unverified,
        Unverified,
        Expired,
        InvalidGrant,
        InvalidGrant,
        Revoked,
    ] {
        assert_eq!(check("target", "fixture.read", 120), expected);
    }
    assert!(provider.0.borrow().is_empty());
}
