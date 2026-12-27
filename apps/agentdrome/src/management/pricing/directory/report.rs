//! Keep external policy reports typed all the way to the browser. Do not
//! forward a model document, upstream headers or executable-specific fields.
use super::*;

fn metadata(raw: &Value) -> Outcome<Value> {
    if !raw["version"].as_str().is_some_and(market::label)
        || !raw["source"].as_str().is_some_and(market::label)
        || !raw["models"].is_u64()
        || (!raw["warning"].is_null() && raw["warning"] != "invalid_active_catalog")
    {
        return Err(invalid());
    }
    Ok(fields(raw, &["version", "source", "models", "warning"]))
}

fn schedule(raw: &Value) -> Outcome<Value> {
    if raw.is_null() {
        return Ok(json!({}));
    }
    if !raw["provider"].as_str().is_some_and(market::label)
        || (!raw["fast"].is_null() && !number(&raw["fast"]))
    {
        return Err(invalid());
    }
    for (tier, table) in raw["prices"].as_object().ok_or_else(invalid)? {
        if !matches!(
            tier.as_str(),
            "standard" | "priority" | "fast" | "ultrafast" | "flex" | "scale"
        ) {
            return Err(invalid());
        }
        for (threshold, units) in table.as_object().ok_or_else(invalid)? {
            if threshold.parse::<u64>().is_err()
                || !units.as_array().is_some_and(|rates| {
                    rates.len() == 4 && rates.iter().all(|rate| rate.is_null() || number(rate))
                })
            {
                return Err(invalid());
            }
        }
    }
    Ok(fields(raw, &["provider", "fast", "prices"]))
}

pub(in crate::management::pricing) fn project(
    op: &str,
    args: &Value,
    data: &Value,
) -> Outcome<Value> {
    let mut result = match op {
        "catalog" => {
            let mut report = metadata(data)?;
            for item in ["staged", "previous"] {
                if !data[item].is_null() {
                    report[item] = if data[item]["error"] == "invalid_cache" {
                        json!({"error":"invalid_cache"})
                    } else {
                        metadata(&data[item])?
                    };
                }
            }
            report["selected"] = args["source"].clone();
            report["settings"] = settings(&data["settings"])?;
            report["rates"] = market::rates(data)?["rates"].take();
            if args["model"].is_string() {
                let support = &data["support"];
                if support["requested"] != args["model"]
                    || !support["model"].as_str().is_some_and(market::label)
                    || !matches!(
                        support["rule"].as_str(),
                        Some("alias" | "exact" | "prefix" | "glob")
                    )
                    || !support["catalog_match"].is_boolean()
                    || !support["manual_override"].is_boolean()
                {
                    return Err(invalid());
                }
                report["support"] = fields(
                    &data["support"],
                    &[
                        "requested",
                        "model",
                        "rule",
                        "exact_match",
                        "catalog_match",
                        "manual_override",
                        "standard_available",
                    ],
                );
                report["prices"] = schedule(&data["model_prices"])?;
            }
            report
        }
        "compare" => market::priced(args, data)?,
        "unoverride" => market::saved(data)?,
        "configure" => {
            json!({"before":settings(&data["before"])?,"after":settings(&data["after"])?,
            "impact":"仅替换选定的规则组。其他规则、手工覆盖和原有账目保持不变。"})
        }
        "import" => {
            let mut projection = fields(
                data,
                &[
                    "source_plugin",
                    "target_plugin",
                    "source_version",
                    "target_version",
                    "same_implementation",
                    "unchanged",
                ],
            );
            let changes = data["changes"].as_array().ok_or_else(invalid)?;
            projection["changes"] = json!(
                changes
                    .iter()
                    .map(market::saved)
                    .collect::<Outcome<Vec<_>>>()?
            );
            projection["impact"] =
                json!("按键合并当前手工表，覆盖目标同名条目，保留其他目标项。不会改变计价绑定。");
            projection
        }
        "refresh" if data["network"] == true => {
            if data["source"] != ONLINE {
                return Err(denied());
            }
            json!({"network":true,"source":ONLINE,"before":metadata(&data["before"])?,
                "impact":"确认后从固定 HTTPS 来源下载并校验候选目录。需另行预演后才会生效。"})
        }
        "refresh" if data["status"] == "failed" => {
            return Err(Fault::new(
                "unavailable",
                "下载或校验未完成。生效目录保持不变，旧暂存版本可能仍然存在。",
            ));
        }
        "refresh" | "update" => {
            let mut details = fields(data, &["added", "removed", "changed", "has_more"]);
            if ["added", "removed", "changed"]
                .iter()
                .any(|key| !data[*key].is_u64())
            {
                return Err(invalid());
            }
            if let Some(samples) = data["samples"].as_array() {
                if samples.iter().any(|row| {
                    !matches!(
                        row["action"].as_str(),
                        Some("removed" | "changed" | "added")
                    ) || !row["model"].as_str().is_some_and(market::label)
                }) {
                    return Err(invalid());
                }
                details["samples"] = json!(
                    samples
                        .iter()
                        .take(20)
                        .map(|s| fields(s, &["action", "model"]))
                        .collect::<Vec<_>>()
                );
            }
            details["before"] = metadata(&data["before"])?;
            details["after"] = metadata(&data["after"])?;
            details["impact"] = json!(if op == "refresh" {
                "候选目录已暂存，当前目录保持不变。"
            } else {
                "替换整份目录，保留手工覆盖、别名和历史金额。"
            });
            details
        }
        _ => return Err(invalid()),
    };
    if op == "update" {
        result["selected"] = args["source"].clone();
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn malformed_model_details_cannot_be_forwarded_as_rates() {
        let mut report = json!({"provider":"test","prices":{"standard":{"0":["1","2","0",null]}},"private":"ignored"});
        assert!(schedule(&report).unwrap().get("private").is_none());
        report["prices"]["standard"]["0"][1] = json!({"data":"unrelated"});
        assert!(schedule(&report).is_err());
        report["prices"]["standard"]["0"] = json!(["2", "3"]);
        assert!(schedule(&report).is_err());
        assert!(metadata(&json!({"version":"valid","source":{"raw":{}},"models":3})).is_err());
    }
}
