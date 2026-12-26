use agentdrome_metrics::Metric;
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

fn amount(value: &Value) -> Result<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|n| n.is_finite())
        .context("invalid balance amount")
}

fn balance(currency: &str, remaining: f64) -> Metric {
    Metric {
        key: format!("balance.{currency}"),
        label: format!("余额 ({currency})"),
        percent: None,
        reset_at: None,
        used: None,
        remaining: Some(remaining),
        total: None,
        unit: Some(currency.to_owned()),
    }
}

fn currency(code: &str) -> Result<&str> {
    ensure!(
        code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase()),
        "invalid balance currency"
    );
    Ok(code)
}

pub fn metrics(method: &str, data: &[u8]) -> Result<Vec<Metric>> {
    let body: Value = serde_json::from_slice(data)?;
    ensure!(
        body.get("error").is_none_or(Value::is_null) && body["success"] != false,
        "balance query failed"
    );
    match method {
        "credit_grants" => {
            let unit = match body.get("currency") {
                Some(value) => currency(value.as_str().context("invalid currency")?)?,
                None => "USD",
            };
            let mut metric = balance(unit, amount(&body["total_available"])?);
            metric.total = body.get("total_granted").map(amount).transpose()?;
            metric.used = body.get("total_used").map(amount).transpose()?;
            ensure!(
                metric.total.is_none_or(|n| n >= 0.) && metric.used.is_none_or(|n| n >= 0.),
                "invalid credit totals"
            );
            if let (Some(used), Some(total)) = (metric.used, metric.total)
                && total > 0.
                && used <= total
            {
                metric.percent = Some((used / total) * 100.);
            }
            Ok(vec![metric])
        }
        "deepseek" => {
            let entries = body["balance_infos"]
                .as_array()
                .context("missing balances")?;
            ensure!(
                (1..=128).contains(&entries.len()),
                "invalid number of balance entries"
            );
            let mut currencies = std::collections::HashSet::new();
            entries
                .iter()
                .map(|item| {
                    let currency =
                        currency(item["currency"].as_str().context("missing currency")?)?;
                    ensure!(currencies.insert(currency), "duplicate currency");
                    Ok(balance(currency, amount(&item["total_balance"])?))
                })
                .collect()
        }
        _ => bail!("unsupported method"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_is_not_zero_and_currency_is_explicit() {
        let data = br#"{"balance_infos":[{"currency":"CNY","total_balance":"0.00"},{"currency":"USD","total_balance":3.5}]}"#;
        let values = metrics("deepseek", data).unwrap();
        assert_eq!(values[0].remaining, Some(0.));
        assert_eq!(values[0].unit.as_deref(), Some("CNY"));
        assert!(values[1].percent.is_none());
        assert_eq!(values[1].remaining, Some(3.5));
        assert!(metrics("deepseek", br#"{"balance_infos":[]}"#).is_err());
        assert!(
            metrics(
                "deepseek",
                br#"{"balance_infos":[{"currency":"CNY","total_balance":"NaN"}]}"#
            )
            .is_err()
        );
        assert!(metrics("credit_grants", b"{}").is_err());
        assert!(metrics("credit_grants", br#"{"error":"x","total_available":0}"#).is_err());
        let values = metrics(
            "credit_grants",
            br#"{"total_available":75,"total_granted":100,"total_used":25}"#,
        )
        .unwrap();
        assert_eq!(values[0].remaining, Some(75.));
        assert_eq!(values[0].percent, Some(25.));
        let values = metrics(
            "credit_grants",
            br#"{"currency":"CNY","total_available":1}"#,
        )
        .unwrap();
        assert_eq!(values[0].unit.as_deref(), Some("CNY"));
    }
}
