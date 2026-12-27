//! Data from an installed program is advisory. Do not forward its messages,
//! arbitrary metadata, or samples other than the two documented constants.
use super::*;

pub(super) fn decision(value: &Value) -> Outcome<Option<&str>> {
    if value.is_null() {
        return Ok(None);
    }
    match value.as_str() {
        Some(
            v @ ("active" | "absent" | "invalid_grant" | "wrong_audience" | "wrong_scope"
            | "not_yet_valid" | "expired" | "revoked" | "unverified" | "clock_rollback"),
        ) => Ok(Some(v)),
        _ => Err(changed()),
    }
}

fn validate(node: &str, data: &Value) -> Outcome<()> {
    if data["demo"] != true || data["audience"] != node || !data["revision"].is_u64() {
        return Err(changed());
    }
    Ok(())
}

pub(super) fn status(node: &str, data: &Value) -> Outcome<Value> {
    validate(node, data)?;
    if data["issuer"] != "delegation.example.invalid"
        || data["subject"] != "demo-account"
        || !data["online"].is_boolean()
        || !data["clock_skew"].is_boolean()
        || decision(&data["state"])?.is_none()
        || !(data["revocation"].is_null()
            || matches!(
                data["revocation"].as_str(),
                Some("confirmed" | "unconfirmed")
            ))
    {
        return Err(changed());
    }
    let mut report = fields(
        data,
        &["revision", "state", "online", "clock_skew", "revocation"],
    );
    let grant = &data["grant"];
    if !grant.is_null() {
        if grant["issuer"] != data["issuer"]
            || grant["subject"] != data["subject"]
            || grant["audience"] != node
            || !sample_scope(&grant["scope"])
            || !grant["issued_at"].is_i64()
            || !grant["expires_at"].is_i64()
            || decode::<Uuid>(grant["reference"].clone()).is_err()
        {
            return Err(changed());
        }
        report["grant"] = fields(grant, &["scope", "reference", "issued_at", "expires_at"]);
    }
    if let Some(reason) = decision(&data["decision"])? {
        let accepted = reason == "active";
        let sample = if accepted {
            if grant["scope"] == "demo.profile" {
                json!({"name":"演练用户"})
            } else {
                json!({"requests":3})
            }
        } else {
            Value::Null
        };
        if data["allowed"] != accepted || data["sample"] != sample {
            return Err(changed());
        }
        report["decision"] = json!(reason);
        report["sample"] = sample;
    }
    Ok(report)
}

pub(super) fn audit(node: &str, data: &Value) -> Outcome<Value> {
    validate(node, data)?;
    let entries = rows(data, "entries")?;
    if entries.len() > 100 {
        return Err(changed());
    }
    let mut output = Vec::new();
    for row in entries {
        if !row["at"].is_i64()
            || !row["revision"].is_u64()
            || decision(&row["state"])?.is_none()
            || !OPERATIONS
                .iter()
                .any(|(_, op, eff)| row["action"] == *op && *eff == Effect::Write)
        {
            return Err(changed());
        }
        let mut item = fields(row, &["at", "revision", "state", "action"]);
        item["decision"] = json!(decision(&row["decision"])?);
        output.push(item);
    }
    Ok(json!({"entries":output,"revision":data["revision"]}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exercise_result_is_scoped_and_cannot_return_an_arbitrary_payload() {
        let mut value = json!({"audience":"target","demo":true,"revision":1,"state":"absent","clock_skew":false,
            "online":true,"issuer":"delegation.example.invalid","subject":"demo-account","message":"untrusted"});
        assert!(status("other", &value).is_err());
        assert!(status("target", &value).unwrap().get("message").is_none());
        value["decision"] = json!("wrong_scope");
        value["allowed"] = json!(false);
        value["sample"] = json!({"name":"unexpected"});
        assert!(status("target", &value).is_err());
    }
}
