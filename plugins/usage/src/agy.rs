use crate::{
    detail,
    read::{identity, records, seconds},
    settings::Settings,
};
use agentdrome_metrics::Usage;
use anyhow::{Context, Result};
use std::{collections::BTreeMap, path::Path};

pub fn parse(path: &Path) -> Result<Vec<Usage>> {
    let session = path
        .ancestors()
        .nth(3)
        .and_then(|p| p.file_name())
        .and_then(|v| v.to_str())
        .and_then(identity)
        .context("invalid AGY session directory")?;
    let mut steps = BTreeMap::new();
    records(path, &["PLANNER_RESPONSE"], |_, v| {
        if v["type"] != "PLANNER_RESPONSE" {
            return Ok(());
        }
        let index = v["step_index"].as_u64().context("missing AGY step")?;
        // A step can be rewritten several times. Do not account for drafts.
        let outcome = match v["status"].as_str() {
            Some("DONE") => "success",
            Some("ERROR" | "FAILED") => "failed",
            Some("CANCELLED" | "CANCELED") => "cancelled",
            _ => {
                steps.remove(&index);
                return Ok(());
            }
        };
        let at = seconds(&v["created_at"])
            .or_else(|| seconds(&v["timestamp"]))
            .context("missing AGY timestamp")?;
        // AGY's sparse export omits zero components. A missing measurement
        // or invalid counter is different from an explicitly reported zero.
        let counts = [
            "input_tokens",
            "output_tokens",
            "cache_read_tokens",
            "cache_write_tokens",
        ];
        let known = counts.iter().any(|key| v.get(key).is_some())
            && counts
                .iter()
                .all(|key| v.get(key).is_none_or(|n| n.is_u64()));
        let tokens = if known {
            counts.map(|key| v[key].as_u64().unwrap_or_default())
        } else {
            [0; 4]
        };
        let mut row = detail("agy", format!("agy:{session}:{index}"), at, tokens);
        let mut settings = Settings::default();
        settings.configure(&v["request"]);
        settings.response(&v).attach(&mut row);
        let meta = row.metadata.get_or_insert_default();
        meta.outcome = Some(outcome.into());
        meta.tokens_known = known;
        row.success_count = Some(u64::from(outcome == "success"));
        row.validate()?;
        steps.insert(index, row);
        Ok(())
    })?;
    Ok(steps.into_values().collect())
}
