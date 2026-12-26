use crate::{
    detail,
    read::{label, records, seconds},
};
use agentdrome_metrics::Usage;
use anyhow::{Context, Result};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};

pub fn parse(path: &Path) -> Result<Vec<Usage>> {
    let session = path
        .ancestors()
        .nth(3)
        .and_then(|p| p.file_name())
        .and_then(|v| v.to_str())
        .context("invalid AGY session directory")?;
    let mut steps = BTreeMap::new();
    records(path, &["PLANNER_RESPONSE"], |_, v| {
        if v["type"] != "PLANNER_RESPONSE" {
            return Ok(());
        }
        let index = v["step_index"].as_u64().context("missing AGY step")?;
        // The exporter rewrites steps as generation finishes; only the last state counts.
        if v["status"] != "DONE" {
            steps.remove(&index);
            return Ok(());
        }
        let tokens = [
            "input_tokens",
            "output_tokens",
            "cache_read_tokens",
            "cache_write_tokens",
        ]
        .map(|key| v[key].as_u64().unwrap_or(0));
        if tokens == [0; 4] {
            steps.remove(&index);
            return Ok(());
        }
        let at = seconds(&v["created_at"])
            .or_else(|| seconds(&v["timestamp"]))
            .context("missing AGY timestamp")?;
        let model = label(&v["model"]).unwrap_or_else(|| "unknown".into());
        let mut row = detail("agy", format!("agy:{session}:{index}"), at, model, tokens);
        row.effort = label(v.get("reasoning_effort").unwrap_or(&Value::Null));
        row.validate()?;
        steps.insert(index, row);
        Ok(())
    })?;
    Ok(steps.into_values().collect())
}
