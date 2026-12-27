//! A decision cannot add a destination, change the approved adapter, escape
//! a caller grant, select a provider twice or opt the user into retries.
use crate::proxy::{VerifiedRoute, budget::Grant};
use agentdrome_core::PluginSource;
use serde_json::Value;
use std::collections::BTreeSet;
use uuid::Uuid;

pub(super) struct Choice<'a> {
    pub route: &'a Value,
    pub wire: &'a str,
    pub policy: &'a str,
    pub retryable: bool,
}

pub(super) fn validate<'a>(
    verified: &VerifiedRoute,
    response: &'a Value,
    grants: Option<&[Grant]>,
    seen: &mut BTreeSet<Uuid>,
) -> Option<Choice<'a>> {
    let primary = &verified.data;
    let route = &response["route"];
    let wire = route["protocol"].as_str()?;
    let policy = response["policy"].as_str()?;
    let first = seen.is_empty();
    let fixed = policy == "fixed";
    let id = Uuid::parse_str(route["provider_id"].as_str()?).ok()?;
    let rev = route["provider_revision"].as_u64()?;
    if id.is_nil()
        || rev == 0
        || seen.contains(&id)
        || !matches!(policy, "fixed" | "ordered" | "weighted")
        || response["decision"] != if first { "send" } else { "retry" }
        || grants.is_some_and(|list| !list.iter().any(|g| g.id == id && g.revision == rev))
        || [
            "app",
            "generation",
            "adapter",
            "protocol",
            "model",
            "filters",
        ]
        .iter()
        .any(|key| route[*key] != primary[*key])
    {
        return None;
    }
    let routing = &primary["routing"];
    let alternatives = routing["alternatives"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if alternatives.len() > 7 || (!fixed && alternatives.is_empty()) {
        return None;
    }
    if route["provider_id"] == primary["provider_id"] {
        let mut pinned = primary.clone();
        pinned.as_object_mut()?.remove("routing");
        if route != &pinned {
            return None;
        }
    } else if fixed
        || !alternatives
            .iter()
            .any(|candidate| candidate["route"] == *route)
    {
        return None;
    }
    let opted_in = !fixed && routing["allow_retry"] == true;
    if (!first || response["allow_retry"] == true) && !opted_in {
        return None;
    }
    // The controller's allow_retry describes *another* attempt after
    // this one. It must be false for the last remaining candidate.
    let trusted = verified.source == PluginSource::Distribution;
    let retryable = opted_in && trusted && response["allow_retry"].as_bool()?;
    if !first && !trusted {
        return None;
    }
    seen.insert(id);
    Some(Choice {
        route,
        policy,
        wire,
        retryable,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture() -> (VerifiedRoute, Value, Value) {
        let first = json!({
            "app":"codex","provider_id":Uuid::new_v4(),"provider_revision":2,"account_id":Uuid::new_v4(),
            "account_revision":9,"adapter":{"id":"gateway","version":"0.2.0","digest":null},
            "protocol":"responses","model":"demo","generation":Uuid::new_v4(),"base_url":"https://example.invalid/v1"
        });
        let mut alt = first.clone();
        alt["provider_id"] = json!(Uuid::new_v4());
        let mut config = first.clone();
        config["routing"] = json!({"allow_retry":true,"selector":{"id":"routing-ordered"},
            "alternatives":[{"weight":1,"route":alt}]});
        (
            VerifiedRoute {
                data: config,
                source: PluginSource::Distribution,
            },
            first,
            alt,
        )
    }

    #[test]
    fn one_attempt_per_authorized_pinned_route() {
        let (config, first, alt) = fixture();
        let mut seen = BTreeSet::new();
        let send = json!({"decision":"send","policy":"ordered","route":first,"allow_retry":true});
        let mut retry =
            json!({"decision":"retry","policy":"ordered","route":alt,"allow_retry":true});
        assert!(validate(&config, &retry, None, &mut seen).is_none());
        assert!(validate(&config, &send, None, &mut seen).unwrap().retryable);
        assert!(validate(&config, &send, None, &mut seen).is_none());
        let authorized = [Grant {
            id: serde_json::from_value(first["provider_id"].clone()).unwrap(),
            revision: 2,
        }];
        assert!(validate(&config, &retry, Some(&authorized), &mut seen).is_none());
        let mut changed = config.clone();
        changed.data["routing"]["allow_retry"] = json!(false);
        assert!(validate(&changed, &retry, None, &mut seen).is_none());
        for field in [
            "base_url",
            "provider_id",
            "account_revision",
            "account_id",
            "adapter",
            "model",
            "generation",
            "app",
            "protocol",
        ] {
            let mut injected = retry.clone();
            injected["route"][field] = json!("changed");
            assert!(
                validate(&config, &injected, None, &mut seen).is_none(),
                "{field}"
            );
        }
        retry["allow_retry"] = json!(false);
        assert!(
            !validate(&config, &retry, None, &mut seen)
                .unwrap()
                .retryable
        );
        assert!(validate(&config, &retry, None, &mut seen).is_none());
        retry["route"] = first;
        assert!(validate(&config, &retry, None, &mut seen).is_none());
    }

    #[test]
    fn fixed_and_alternate_adapters_cannot_authorize_resends() {
        let (mut config, mut first, alt) = fixture();
        let mut send = json!({"decision":"send","policy":"fixed","route":alt,"allow_retry":false});
        assert!(validate(&config, &send, None, &mut BTreeSet::new()).is_none());
        send["route"] = first.clone();
        assert!(
            !validate(&config, &send, None, &mut BTreeSet::new())
                .unwrap()
                .retryable
        );
        send["allow_retry"] = json!(true);
        assert!(validate(&config, &send, None, &mut BTreeSet::new()).is_none());
        config.source = PluginSource::Installed;
        config.data["adapter"]["id"] = json!("external");
        config.data["adapter"]["digest"] = json!("a".repeat(64));
        first["adapter"] = config.data["adapter"].clone();
        send["route"] = first;
        send["policy"] = json!("ordered");
        assert!(
            !validate(&config, &send, None, &mut BTreeSet::new())
                .unwrap()
                .retryable
        );
    }

    #[test]
    fn a_route_with_a_bundled_pin_cannot_grant_retries_to_an_installed_adapter() {
        let (mut config, first, alt) = fixture();
        config.source = PluginSource::Installed;
        let mut seen = BTreeSet::new();
        let send = json!({"decision":"send","policy":"ordered","route":first,"allow_retry":true});
        assert!(!validate(&config, &send, None, &mut seen).unwrap().retryable);
        let retry = json!({"decision":"retry","policy":"ordered","route":alt,"allow_retry":false});
        assert!(validate(&config, &retry, None, &mut seen).is_none());
    }
}
