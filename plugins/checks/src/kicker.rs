//! Interpret the exact subscription percentages emitted by the Codex adapter.
//! A partial response cannot replace a valid anchor set: doing so could turn a
//! previously seen window into a first observation on the next successful poll.
use agentdrome_metrics::{Metric, text};
use anyhow::{Result, anyhow, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const MAX_WINDOWS: usize = 128;
const LAST_SECOND: i64 = 253_402_300_799;
const MAX_AGE: i64 = 300;
const MAX_TOLERANCE: u32 = 3600;

fn default_tolerance() -> u32 {
    60
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
struct Window {
    key: String,
    reset_at: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    now: i64,
    observed_at: i64,
    metrics: Vec<Metric>,
    previous: Vec<Window>,
    #[serde(default = "default_tolerance")]
    tolerance_seconds: u32,
}

// Use the limit ID and the adapter's slot, never a localized label, a plan
// name, a model identifier or a balance metric.
fn valid_key(key: &str) -> bool {
    key.rsplit_once('.').is_some_and(|(id, slot)| {
        matches!(slot, "primary" | "secondary")
            && (1..=160).contains(&id.len())
            && !id.to_ascii_lowercase().starts_with("sk-")
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
    })
}

pub fn check(value: &Value) -> Result<Value> {
    // Bound collection sizes before serde allocates the owned metrics and
    // anchors. Both the builtin and ProcessV1 callers also bound the frame.
    ensure!(
        ["metrics", "previous"].iter().all(|key| {
            value[*key]
                .as_array()
                .is_none_or(|items| items.len() <= MAX_WINDOWS)
        }),
        "窗口数量或重置时间容差无效"
    );
    // SDK errors are public. Never forward deserialization errors containing
    // caller-supplied fields or labels.
    let input = Input::deserialize(value).map_err(|_| anyhow!("额度窗口输入无效"))?;
    ensure!(
        (1..=LAST_SECOND).contains(&input.now)
            && (1..=input.now).contains(&input.observed_at)
            && input.now - input.observed_at <= MAX_AGE,
        "额度观测时间无效或已过期"
    );
    ensure!(
        input.tolerance_seconds <= MAX_TOLERANCE && !input.metrics.is_empty(),
        "窗口数量或重置时间容差无效"
    );
    let mut previous = BTreeMap::new();
    for anchor in input.previous {
        ensure!(
            valid_key(&anchor.key)
                && (1..=LAST_SECOND).contains(&anchor.reset_at)
                && previous.insert(anchor.key, anchor.reset_at).is_none(),
            "旧窗口标识无效或重复"
        );
    }

    let mut seen = BTreeSet::new();
    let mut windows = Vec::new();
    let mut candidates = Vec::new();
    for metric in input.metrics {
        ensure!(
            valid_key(&metric.key)
                && seen.insert(metric.key.clone())
                && text(&metric.label).is_ok(),
            "订阅窗口标识无效或重复"
        );
        let (Some(percent), Some(reset)) = (metric.percent, metric.reset_at) else {
            anyhow::bail!("缺少已用百分比或重置时间")
        };
        ensure!(
            (0.0..=100.0).contains(&percent)
                && reset > input.now
                && reset <= LAST_SECOND
                && metric.used.is_none()
                && metric.remaining.is_none()
                && metric.total.is_none()
                && metric.unit.is_none(),
            "需要未来重置的明确订阅百分比"
        );
        let old = previous.remove(&metric.key);
        let same = old.filter(|at| at.abs_diff(reset) <= u64::from(input.tolerance_seconds));
        // Retain the original anchor for small jitter rather than walking it
        // forward on every poll. A regression could be a replayed window.
        ensure!(
            same.is_some() || old.is_none_or(|at| reset > at),
            "窗口重置时间回退"
        );
        let window = Window {
            key: metric.key,
            reset_at: same.unwrap_or(reset),
        };
        if same.is_none() && percent == 0.0 {
            candidates.push(window.clone());
        }
        windows.push(window);
    }
    ensure!(
        // A temporarily absent bucket can still return with a reset inside
        // the original tolerance. Keep its receipt until that is impossible.
        previous
            .values()
            .all(|at| *at + i64::from(input.tolerance_seconds) <= input.now),
        "本次观测缺少仍有效的旧窗口"
    );
    Ok(json!({"status":"ok","network":false,"windows":windows,"candidates":candidates}))
}

fn key() -> Value {
    json!({"type":"string","pattern":"^[a-zA-Z0-9_.:-]{1,160}[.](primary|secondary)$"})
}

fn time(title: &str) -> Value {
    json!({"title":title,"type":"integer","minimum":1,"maximum":LAST_SECOND})
}

fn windows(minimum: usize) -> Value {
    json!({"type":"array","minItems":minimum,"maxItems":MAX_WINDOWS,
        "items":{"type":"object","additionalProperties":false,"required":["key","reset_at"],
            "properties":{"key":key(),"reset_at":time("重置时间（Unix 秒）")}}})
}

pub fn input_schema() -> Value {
    let metric = json!({"type":"object","required":["key","label","percent","reset_at"],
        "additionalProperties":false,"properties":{"key":key(),"reset_at":time("重置时间（Unix 秒）"),
            "label":{"type":"string","minLength":1,"maxLength":256},
            "percent":{"type":"number","minimum":0,"maximum":100,"title":"已用百分比"},
            "used":{"type":"null"},"remaining":{"type":"null"},"total":{"type":"null"},"unit":{"type":"null"}}});
    json!({"type":"object","additionalProperties":false,
        "required":["now","observed_at","metrics","previous"],
        "properties":{
            "now":time("检查时间（Unix 秒）"),
            "observed_at":time("观测时间（Unix 秒）"),
            "tolerance_seconds":{"type":"integer","minimum":0,"maximum":MAX_TOLERANCE,
                "default":default_tolerance(),"title":"重置时间容差（秒）"},
            "metrics":{"type":"array","items":metric,"minItems":1,"maxItems":MAX_WINDOWS,"title":"订阅窗口观测"},
            "previous":windows(0)}})
}

pub fn output_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["status","network","windows","candidates"],
        "properties":{"status":{"const":"ok"},"network":{"const":false},
            "windows":windows(1),"candidates":windows(0)}})
}

#[cfg(test)]
mod tests;
