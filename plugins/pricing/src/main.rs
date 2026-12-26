//! Offline pricing. The catalog is explicit so unknown models never acquire a guessed price.
mod catalog;

use agentdrome_metrics::{CostKind, Usage, money};
use agentdrome_plugin_sdk::{Call, Capability, Context, Effect, Manifest, Visibility, serve};
use anyhow::{Context as _, Result, ensure};
use catalog::Catalog;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct Request {
    records: Vec<Usage>,
    rates: Option<Catalog>,
}

fn main() -> Result<()> {
    let manifest = Manifest::new("pricing", "本地计价", "按模型和服务档位的每百万 Token 单价估算美元费用")
        .capability(Capability::new("pricing.list", "查看本机费率", Effect::Read)
            .visibility(Visibility::Local)
            .description("使用此计价插件的应用共用本机费率表。")
            .output(json!({"type":"object","required":["rates"]})))
        .capability(Capability::new("pricing.save", "设置模型费率", Effect::Write)
            .visibility(Visibility::Local).resource("rates")
            .description("使用此计价插件的应用共用本机费率表。按每百万 Token 的美元单价计算，留空缓存单价表示未知。仅影响后续计价。")
            .input(catalog::schema())
            .output(json!({"type":"object","required":["key","before","after"]})))
        .capability(Capability::new("pricing.quote", "估算费用", Effect::Read)
            .input(json!({"type":"object","required":["records"],"properties":{"records":{"type":"array"},"rates":{"type":"object"}}}))
            .output(json!({"type":"object","required":["records"]})));
    serve(manifest, handle)
}

fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    match call.capability.as_str() {
        "pricing.list" => return Ok(json!({"rates":catalog::load(ctx.data_dir())?})),
        "pricing.save" => return catalog::save(ctx.data_dir(), call),
        "pricing.quote" => {}
        _ => anyhow::bail!("unsupported pricing capability"),
    }
    let mut request: Request = serde_json::from_value(call.input.clone())?;
    let catalog = match request.rates {
        Some(rates) => rates,
        None => catalog::load(ctx.data_dir())?,
    };
    for record in &mut request.records {
        quote(record, &catalog)?;
    }
    Ok(json!({"records":request.records}))
}

fn quote(record: &mut Usage, catalog: &Catalog) -> Result<()> {
    record.validate()?;
    if record.cost_kind != CostKind::Unknown || record.end.is_some() {
        return Ok(());
    }
    let model = record.pricing_model.as_deref().unwrap_or(&record.model);
    let Some(rates) = catalog::key(model, record.tier.as_deref()).and_then(|key| catalog.get(&key))
    else {
        return Ok(());
    };
    let mut sum = Decimal::ZERO;
    for (count, rate) in [
        (record.input, Some(&rates.input)),
        (record.output, Some(&rates.output)),
        (record.cache_read, rates.cache_read.as_ref()),
        (record.cache_write, rates.cache_write.as_ref()),
    ] {
        if count == 0 {
            continue;
        }
        let Some(rate) = rate else { return Ok(()) };
        let unit = money(rate)?;
        // The wire format supports 18 fractional USD digits, including the per-million factor.
        ensure!(unit.scale() <= 12, "price exceeds supported precision");
        let amount = unit
            .checked_mul(Decimal::from(count))
            .context("price overflow")?;
        ensure!(
            amount.scale() >= unit.scale() || amount / Decimal::from(count) == unit,
            "price overflow"
        );
        let next = sum.checked_add(amount).context("price overflow")?;
        ensure!(
            next.checked_sub(sum) == Some(amount) && next.checked_sub(amount) == Some(sum),
            "price overflow"
        );
        sum = next;
    }
    let cost = sum
        .checked_div(Decimal::from(1_000_000))
        .context("price overflow")?;
    ensure!(
        cost.checked_mul(Decimal::from(1_000_000)) == Some(sum),
        "price overflow"
    );
    record.cost_usd = Some(cost.normalize().to_string());
    record.cost_kind = CostKind::Estimate;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(row.cost_kind, CostKind::Estimate);
        row.cost_usd = Some("8.250".into());
        row.cost_kind = CostKind::Recorded;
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
}
