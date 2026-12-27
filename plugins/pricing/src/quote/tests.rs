use super::*;
use crate::directory::Origin;
use serde_json::json;

fn quote(row: &mut Usage, catalog: &Catalog) -> Result<()> {
    Book::new(Policy::Manual, catalog.clone(), Settings::default(), None)?.quote(row)
}

fn usage() -> Usage {
    serde_json::from_value(json!({"id":"rid","app":"codex","at":1,"model":"test","provider":"source","input":3,"output":2,"cache_read":1,"source":"fixture"})).unwrap()
}

#[test]
fn decimal_components_and_existing_cost_are_preserved() {
    let rates = serde_json::from_value(
        json!({"test":{"input":"0.000000000001","output":"2.125","cache_read":"0.10"}}),
    )
    .unwrap();
    let mut row = usage();
    quote(&mut row, &rates).unwrap();
    assert_eq!(row.cost_usd.as_deref(), Some("0.000004350000000003"));
    assert!(row.quote.as_ref().unwrap().version.contains(":2:manual:"));
    assert_eq!(row.cost_kind, CostKind::Estimate);
    row.cost_usd = Some("8.250".into());
    row.cost_kind = CostKind::Recorded;
    row.quote = None;
    quote(&mut row, &rates).unwrap();
    assert_eq!(row.cost_usd.as_deref(), Some("8.250"));
}

#[test]
fn missing_rates_are_not_free_and_requested_tier_needs_its_own_price() {
    let rates = serde_json::from_value(json!({"test":{"input":"1","output":"2"},"test@fast":{"input":"2","output":"4","cache_read":"0"}})).unwrap();
    let mut row = usage();
    quote(&mut row, &rates).unwrap();
    assert_eq!(row.cost_kind, CostKind::Unknown);
    row.tier = Some("flex".into());
    row.cache_read = 0;
    quote(&mut row, &rates).unwrap();
    assert!(row.cost_usd.is_none());
    row.tier = Some("fast".into());
    quote(&mut row, &rates).unwrap();
    assert_eq!(row.cost_usd.as_deref(), Some("0.000014"));
}

#[test]
fn literal_model_suffix_cannot_inherit_a_service_tier_price() {
    let rates = serde_json::from_value(json!({
        "test@fast":{"input":"2","output":"4","cache_read":"0"},
        "test@@fast":{"input":"1","output":"2","cache_read":"0"}
    }))
    .unwrap();
    for (model, tier, expected) in [
        ("test", Some("fast"), Some("0.000014")),
        ("test@fast", None, Some("0.000007")),
        ("test", Some("@fast"), None),
        ("test@fast", Some("fast"), None),
    ] {
        let mut row = usage();
        row.model = model.to_owned();
        row.tier = tier.map(str::to_owned);
        quote(&mut row, &rates).unwrap();
        assert_eq!(row.cost_usd.as_deref(), expected);
    }
}

fn book(policy: Policy, settings: serde_json::Value) -> Book {
    let models = json!({
        "open": {
            "litellm_provider":"openai",
            "input_cost_per_token":0.000002,"output_cost_per_token":0.000004,
            "cache_read_input_token_cost":"2.5e-7","cache_creation_input_token_cost":"7.5e-7",
            "input_cost_per_token_priority":0.000004,"output_cost_per_token_priority":0.000008,
            "cache_read_input_token_cost_priority":"5e-7","cache_creation_input_token_cost_priority":"1.5e-6",
            "input_cost_per_token_above_1k_tokens_priority":"8e-6",
            "output_cost_per_token_above_1k_tokens_priority":"12e-6",
            "cache_read_input_token_cost_above_1k_tokens_priority":"1e-6",
            "cache_creation_input_token_cost_above_1k_tokens_priority":"3e-6",
            "input_cost_per_token_ultrafast":"10e-6","output_cost_per_token_ultrafast":"20e-6",
            "input_cost_per_token_flex":"1e-6","output_cost_per_token_flex":"2e-6",
        },
        "test": {
            "litellm_provider":"anthropic",
            "input_cost_per_token":0.000005,"output_cost_per_token":0.000030,
            "cache_read_input_token_cost":0,"provider_specific_entry":{"fast":3}
        }
    });
    Book::new(
        policy,
        Catalog::new(),
        serde_json::from_value(settings).unwrap(),
        Some(Directory::new(models, Origin::Inline).unwrap()),
    )
    .unwrap()
}

#[test]
fn aggregate_turn_cannot_establish_per_call_context() {
    let book = book(Policy::Strict, json!({}));
    let mut row = usage();
    row.app = "grokbuild".into();
    row.source = "grok_session".into();
    row.pricing_model = Some("open".into());
    row.tier = Some("priority".into());
    row.input = 1000;
    // The additional cached token is enough to cross the 1k boundary.
    book.quote(&mut row).unwrap();
    assert_eq!(row.cost_kind, CostKind::Unknown);
    assert!(row.cost_usd.is_none());
    let q = row.quote.as_ref().unwrap();
    assert_eq!(q.reason.as_deref(), Some("aggregate_context_unknown"));
    assert!(q.rates.is_none() && q.components.is_none());
    assert_eq!(q.version, book.version);
    assert!(q.version.starts_with("litellm:4:"));

    let mut flat = row.clone();
    flat.input -= 1;
    book.quote(&mut flat).unwrap();
    assert_eq!(flat.cost_usd.as_deref(), Some("0.0040125"));

    let mut proxy = row.clone();
    proxy.source = "proxy".into();
    book.quote(&mut proxy).unwrap();
    assert_eq!(proxy.cost_usd.as_deref(), Some("0.008025"));

    // Algorithm 2 used this same long rate even for a sum of calls. Its
    // historic estimate and the complete, verifiable quote remain frozen.
    let mut prior = proxy;
    prior.source = row.source.clone();
    prior.quote.as_mut().unwrap().version = book.version.replacen(":4:", ":2:", 1);
    let original = prior.clone();
    book.quote(&mut prior).unwrap();
    assert_eq!(prior, original);

    row.quote = None;
    row.cost_kind = CostKind::Recorded;
    row.cost_usd = Some("0.015".into());
    book.quote(&mut row).unwrap();
    assert_eq!(row.cost_usd.as_deref(), Some("0.015"));
    assert!(row.quote.is_none());
}

#[test]
fn aggregate_context_depends_only_on_changes_to_metered_components() {
    let schedule = json!({
        "test":{
            "litellm_provider":"local",
            "input_cost_per_token":"1e-6","output_cost_per_token":"2e-6",
            "cache_read_input_token_cost":"1e-6",
            "input_cost_per_token_above_1k_tokens":"1e-6",
            "output_cost_per_token_above_1k_tokens":"3e-6",
            "cache_read_input_token_cost_above_2k_tokens":"2e-6",
            "cache_read_input_token_cost_above_3k_tokens":"1e-6"
        }
    });
    let book = Book::new(
        Policy::Strict,
        Catalog::new(),
        Settings::default(),
        Some(Directory::new(schedule, Origin::Inline).unwrap()),
    )
    .unwrap();
    for (input, output, cache, expected) in [
        (2000, 0, 0, Some("0.002")),
        (2000, 1, 0, None),
        (1000, 0, 1000, Some("0.002")),
        (1000, 0, 1001, None),
        // The cache rate changes and returns to the starting value.
        (3000, 0, 1, None),
        (3001, 0, 0, Some("0.003001")),
    ] {
        let mut row = usage();
        row.app = "grokbuild".into();
        row.source = "grok_session".into();
        row.input = input;
        row.output = output;
        row.cache_read = cache;
        let mut original = row.clone();
        book.quote(&mut row).unwrap();
        original.accept_quote(row.clone()).unwrap();
        assert_eq!(
            row.cost_usd.as_deref(),
            expected,
            "{input}/{output}/{cache}"
        );
        let q = row.quote.unwrap();
        if expected.is_none() {
            assert_eq!(q.reason.as_deref(), Some("aggregate_context_unknown"));
        } else {
            assert!(q.rule.as_deref().unwrap().contains("group_linear"));
            assert_eq!(q.rates.unwrap().output, None);
        }
    }
}

#[test]
fn zero_short_rates_cannot_imply_a_tier_ratio_for_long_context() {
    let schedule = json!({
        "test":{
            "litellm_provider":"local",
            "input_cost_per_token":0,"output_cost_per_token":"1e-6",
            "input_cost_per_token_priority":0,
            "input_cost_per_token_above_1k_tokens":"4e-6",
            "input_cost_per_token_above_2k_tokens_priority":0
        }
    });
    let book = Book::new(
        Policy::Strict,
        Catalog::new(),
        Settings::default(),
        Some(Directory::new(schedule, Origin::Inline).unwrap()),
    )
    .unwrap();
    for (input, expected) in [(1000, Some("0")), (2000, None), (2001, Some("0"))] {
        let mut row = usage();
        row.tier = Some("priority".into());
        row.cache_read = 0;
        row.output = 0;
        row.input = input;
        book.quote(&mut row).unwrap();
        assert_eq!(row.cost_usd.as_deref(), expected);
        if expected.is_none() {
            assert_eq!(
                row.quote.unwrap().reason.as_deref(),
                Some("component_unpriced")
            );
        }
    }
}

#[test]
fn tier_and_long_context_prices_are_not_multiplied_twice() {
    let book = book(
        Policy::Strict,
        json!({
            "aliases":{"observed":"open"},
            "provider_multipliers":{"p":"2"},
            "tier_multipliers":{"open@priority":"99"}
        }),
    );
    let mut row = usage();
    row.input = 1000;
    row.cache_write = 2;
    row.tier = Some("fast".into());
    row.tier_source = Some("request".into());
    row.metadata = Some(
        serde_json::from_value(json!({"evidence":"selected","provider_ref":"p",
        "request_tier":"fast","response_tier":"priority","response_model":"observed"}))
        .unwrap(),
    );
    let mut original = row.clone();
    book.quote(&mut row).unwrap();
    original.accept_quote(row.clone()).unwrap();
    assert_eq!(row.cost_usd.as_deref(), Some("0.016062"));
    let q = row.quote.unwrap();
    assert_eq!(q.catalog, "litellm:openai");
    assert_eq!(q.model, "open");
    assert_eq!(q.tier.as_deref(), Some("priority"));
    assert_eq!(q.tier_source.as_deref(), Some("response"));
    assert_eq!(q.tier_multiplier, "1");
    assert_eq!(q.provider_multiplier, "2");
    assert_eq!(q.multiplier_source.as_deref(), Some("configured_provider"));
    assert_eq!(q.rule.as_deref(), Some("alias/priority/above-1000"));
    let parts = q.components.unwrap();
    assert_eq!(parts.input, "0.016");
    assert_eq!(parts.output, "0.000048");
    assert_eq!(parts.cache_read, "0.000002");
    assert_eq!(parts.cache_write, "0.000012");
}

#[test]
fn explicit_short_prices_use_the_actual_tier_and_preserve_the_request() {
    let book = book(Policy::Strict, json!({}));
    for (requested, actual, expected) in [
        ("fast", None, "0.000028"),
        ("priority", Some("default"), "0.000014"),
        ("priority", Some("standard"), "0.000014"),
        ("ultrafast", None, "0.00007"),
        ("flex", None, "0.000007"),
    ] {
        let mut row = usage();
        row.pricing_model = Some("open".into());
        row.cache_read = 0;
        row.metadata = Some(
            serde_json::from_value(json!({
                "request_tier":requested,"response_tier":actual,"response_model":"test"
            }))
            .unwrap(),
        );
        let mut before = row.clone();
        book.quote(&mut row).unwrap();
        assert_eq!(row.cost_usd.as_deref(), Some(expected));
        before.accept_quote(row).unwrap();
    }
}

#[test]
fn fast_multiplier_is_traceable_and_is_applied_exactly_once() {
    for (settings, total, multiplier, source) in [
        (json!({}), "0.000225", "3", "litellm_fast"),
        (
            json!({"tier_multipliers":{"test@fast":"1.5"},"provider_multipliers":{"source":"0.8"}}),
            "0.00009",
            "1.5",
            "configured_tier+configured_provider",
        ),
    ] {
        let mut row = usage();
        row.tier = Some("fast".into());
        book(Policy::Strict, settings).quote(&mut row).unwrap();
        let q = row.quote.unwrap();
        assert_eq!(q.tier_multiplier, multiplier);
        assert_eq!(q.multiplier_source.as_deref(), Some(source));
        assert_eq!(row.cost_usd.as_deref(), Some(total));
    }
}

#[test]
fn fallback_is_explicit_and_never_invents_missing_rates() {
    let strict = book(Policy::Strict, json!({}));
    let compat = book(Policy::Fallback, json!({}));
    let mut no_tier = usage();
    no_tier.tier = Some("priority".into());
    strict.quote(&mut no_tier).unwrap();
    assert_eq!(
        no_tier.quote.as_ref().unwrap().reason.as_deref(),
        Some("tier_unpriced")
    );
    assert!(no_tier.cost_usd.is_none());
    compat.quote(&mut no_tier).unwrap();
    assert_eq!(no_tier.cost_usd.as_deref(), Some("0.000075"));
    assert!(
        no_tier
            .quote
            .unwrap()
            .rule
            .unwrap()
            .ends_with("/base_fallback")
    );
    let mut no_cache = usage();
    no_cache.cache_write = 12;
    for pricing in [&strict, &compat] {
        pricing.quote(&mut no_cache).unwrap();
        assert_eq!(
            no_cache.quote.as_ref().unwrap().reason.as_deref(),
            Some("component_unpriced")
        );
        assert!(no_cache.cost_usd.is_none());
    }
}

#[test]
fn unmeasured_is_not_free_and_zero_charge_is_not_repriced() {
    let catalog =
        serde_json::from_value(json!({"test":{"input":"0","output":"0","cache_read":"0"}}))
            .unwrap();
    let mut zero = usage();
    quote(&mut zero, &catalog).unwrap();
    assert_eq!(zero.cost_usd.as_deref(), Some("0"));
    let original = zero.clone();
    book(Policy::Strict, json!({})).quote(&mut zero).unwrap();
    assert_eq!(zero, original);
    let mut unknown = usage();
    unknown.input = 0;
    unknown.output = 0;
    unknown.cache_read = 0;
    unknown.metadata = Some(serde_json::from_value(json!({"tokens_known":false})).unwrap());
    quote(&mut unknown, &catalog).unwrap();
    assert_eq!(
        unknown.quote.as_ref().unwrap().reason.as_deref(),
        Some("tokens_unknown")
    );
    assert!(unknown.cost_usd.is_none());
    book(Policy::Strict, json!({})).quote(&mut unknown).unwrap();
    assert!(unknown.cost_usd.is_none());
}

#[test]
fn unsupported_precision_and_context_overflow_are_reported_per_record() {
    let mut overflow = usage();
    overflow.input = u64::MAX;
    let engine = book(
        Policy::Strict,
        json!({"provider_multipliers":{"source":"0.000000000000000001"}}),
    );
    engine.quote(&mut overflow).unwrap();
    assert_eq!(
        overflow.quote.unwrap().reason.as_deref(),
        Some("context_overflow")
    );
    let mut small = usage();
    engine.quote(&mut small).unwrap();
    assert_eq!(
        small.quote.unwrap().reason.as_deref(),
        Some("amount_unrepresentable")
    );
    assert!(small.cost_usd.is_none());
}

#[test]
fn comparison_uses_numeric_amounts_without_rewriting_the_original_text() {
    let mut row = usage();
    row.input = 1_000_000;
    row.output = 0;
    row.cache_read = 0;
    row.cost_kind = CostKind::Recorded;
    row.cost_usd = Some("1.00".into());
    let report = crate::compare::run(
        Path::new("."),
        Policy::Strict,
        &json!({
            "records": [row], "rates":{"test":{"input":"1","output":"2"}}
        }),
    )
    .unwrap();
    let delta = &report["comparisons"][0];
    assert_eq!(delta["before"], "1.00");
    assert_eq!(delta["after"], "1");
    assert_eq!(delta["changed"], false);
}
