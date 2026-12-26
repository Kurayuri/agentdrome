//! Transfer compatibility is declared by the endpoints. The host never
//! interprets application rows and does not echo arbitrary export metadata.
use super::{Transfer, Verification, bad};
use agentdrome_contracts::{Fault, Outcome, valid_id};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Requirements {
    required: BTreeSet<String>,
    supports: BTreeSet<String>,
    summary: BTreeMap<String, Value>,
}

fn read(page: &Value) -> Outcome<Requirements> {
    let Some(info) = page.get("migration") else {
        return Ok(Requirements::default());
    };
    let req: Requirements =
        serde_json::from_value(info.clone()).map_err(|_| bad("Invalid transfer metadata"))?;
    if req.required.len() + req.supports.len() + req.summary.len() > 128
        || !req
            .required
            .iter()
            .chain(&req.supports)
            .chain(req.summary.keys())
            .all(|id| valid_id(id))
        || !req
            .summary
            .values()
            .all(|v| v.is_boolean() || v.is_u64() || v.as_str().is_some_and(valid_id))
    {
        return Err(bad(
            "Invalid transfer compatibility identifiers or counters",
        ));
    }
    Ok(req)
}

/// Some stores refer to data that must stay in place. In addition to
/// comparing all rows, require the destination to independently reproduce the
/// same compatibility claims (e.g. a directory identity) after publication.
pub(super) fn target_proof(first: &Value) -> Outcome<BTreeSet<String>> {
    let proof = read(first)?.required;
    if proof.is_empty() {
        return Err(bad("Missing protected target compatibility requirements"));
    }
    Ok(proof)
}

pub(super) fn review(
    op: &Transfer<'_>,
    mut summary: Value,
    source: &Verification,
    destination: &Verification,
    first: &Value,
    existing: &Value,
    versions: &Value,
) -> Outcome<Value> {
    let old = read(first)?;
    let new = read(existing)?;
    let incompatible: Vec<_> = old.required.difference(&new.supports).collect();
    summary["source_snapshot"] = json!(source.snapshot);
    summary["destination_snapshot"] = json!(destination.snapshot);
    summary["source_summary"] = json!(old.summary);
    summary["destination_summary"] = json!(new.summary);
    summary["incompatible"] = json!(incompatible);
    // The destination may currently be empty or hold an older data format.
    // Its restore contract determines which new data it accepts.
    let compatible = if versions.is_null() {
        source.schema == 1
    } else {
        versions
            .as_array()
            .is_some_and(|formats| formats.iter().any(|v| v.as_u64() == Some(source.schema)))
    };
    summary["schema_compatible"] = json!(compatible);
    summary["group"] = json!(op.group);
    let material = json!([
        summary,
        source.schema,
        destination.schema,
        source.previous,
        destination.previous,
        old.required,
        new.supports
    ]);
    let token = hex::encode(Sha256::digest(
        serde_json::to_vec(&material).map_err(|_| bad("Invalid transfer plan"))?,
    ));
    if op.expect.is_some_and(|expected| expected != token) {
        return Err(Fault::new(
            "conflict",
            "The source or destination changed. Preview the transfer again.",
        ));
    }
    if op.apply && (!incompatible.is_empty() || !compatible) {
        return Err(bad(
            "Destination cannot preserve this snapshot. Inspect the transfer preview.",
        ));
    }
    summary["plan_sha256"] = json!(token);
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compatibility_and_snapshot_are_checked_before_restore() {
        let mut op = Transfer {
            checks: None,
            app: None,
            from: "one",
            to: "two",
            export: "export",
            restore: "restore",
            group: &["read"],
            optional: &[],
            required_grants: &[],
            apply: false,
            overwrite: false,
            expect: None,
        };
        let page = json!({"schema":1,"snapshot":"a","total":0,"migration":{"required":["decimal"],"summary":{"count":0}}});
        let empty = json!({});
        let src = Verification::new(&page).unwrap();
        let preview = review(&op, json!({}), &src, &src, &page, &empty, &Value::Null).unwrap();
        assert_eq!(preview["incompatible"], json!(["decimal"]));
        op.apply = true;
        assert!(review(&op, json!({}), &src, &src, &page, &empty, &Value::Null).is_err());
        let dst = json!({"migration":{"supports":["decimal"]}});
        let version_two =
            Verification::new(&json!({"schema":2,"snapshot":"new","total":0})).unwrap();
        assert!(
            review(
                &op,
                json!({}),
                &version_two,
                &src,
                &page,
                &dst,
                &Value::Null
            )
            .is_err()
        );
        assert!(
            review(
                &op,
                json!({}),
                &version_two,
                &src,
                &page,
                &dst,
                &json!([1, 2])
            )
            .is_ok()
        );
        let plan = review(&op, json!({}), &src, &src, &page, &dst, &Value::Null).unwrap();
        op.expect = plan["plan_sha256"].as_str();
        assert_eq!(
            review(&op, json!({}), &src, &src, &page, &dst, &Value::Null).unwrap(),
            plan
        );
        let other = Verification::new(&json!({"schema":1,"snapshot":"b","total":0})).unwrap();
        assert_eq!(
            review(&op, json!({}), &src, &other, &page, &dst, &Value::Null)
                .unwrap_err()
                .code,
            "conflict"
        );
        assert!(
            read(&json!({"migration":{"summary":{"text":"a row should not be returned"}}}))
                .is_err()
        );
    }
}
