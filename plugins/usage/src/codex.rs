//! Decode a rollout without retaining messages, tool arguments or instructions.
//! Pair session children with the parent timeline *before* emitting billable events.
use crate::{
    detail,
    read::{label, records, seconds},
};
use agentdrome_metrics::Usage;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
};

type Counts = [u64; 4];

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct Sample {
    at: i64,
    supplement: Option<String>,
    total: Option<Counts>,
    last: Option<Counts>,
    model: String,
    tier: Option<String>,
    effort: Option<String>,
}

impl Sample {
    fn replays(&self, parent: &Self) -> bool {
        self.supplement == parent.supplement
            && self.total == parent.total
            && self.last == parent.last
            && (self.total.is_some() || self.at == parent.at)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    thread: String,
    page: String,
    parent: Option<String>,
    start: i64,
    continuation: bool,
    samples: Vec<Sample>,
}

fn counters(value: &Value) -> Option<Counts> {
    let input = value["input_tokens"].as_u64();
    let output = value["output_tokens"].as_u64();
    if input.is_none() && output.is_none() {
        return None;
    }
    Some([
        input.unwrap_or(0),
        output.unwrap_or(0),
        value["cached_input_tokens"].as_u64().unwrap_or(0),
        value["cache_write_input_tokens"]
            .as_u64()
            .or_else(|| value["cache_creation_input_tokens"].as_u64())
            .unwrap_or(0),
    ])
}

fn difference(total: Counts, before: Counts) -> Counts {
    if total[0] < before[0] || total[1] < before[1] {
        return total;
    }
    std::array::from_fn(|i| total[i].saturating_sub(before[i]))
}

pub fn parse(path: &Path) -> Result<Segment> {
    let mut segment = Segment::default();
    let mut model = "unknown".to_owned();
    let (mut tier, mut effort) = (None, None);
    let mut lanes = HashMap::new();
    let mut previous = None;
    let mut pending = None;
    records(
        path,
        &[
            "session_meta",
            "turn_context",
            "thread_settings_applied",
            "token_count",
            "token_usage_record",
        ],
        |line, v| {
            let payload = &v["payload"];
            match v["type"].as_str() {
                Some("session_meta") if segment.thread.is_empty() => {
                    segment.thread = label(&payload["id"])
                        .or_else(|| label(&payload["thread_id"]))
                        .context("missing thread identity")?;
                    let stem = path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .trim_end_matches(".zst")
                        .trim_end_matches(".jsonl");
                    let page_marker = format!("{}_", segment.thread);
                    segment.page = stem
                        .rsplit_once(&page_marker)
                        .map_or_else(|| segment.thread.clone(), |(_, page)| page.to_string());
                    segment.start = seconds(&v["timestamp"])
                        .or_else(|| seconds(&payload["timestamp"]))
                        .unwrap_or(0);
                    let fork = label(&payload["forked_from_id"]);
                    let spawn =
                        label(&payload["source"]["subagent"]["thread_spawn"]["parent_thread_id"]);
                    ensure!(
                        fork.is_none() || spawn.is_none() || fork == spawn,
                        "ambiguous parent"
                    );
                    segment.continuation = payload["history_base"]["thread_id"].as_str()
                        == Some(&segment.thread)
                        || segment.page != segment.thread;
                    let fresh_branch = payload["forked_from_ordinal_exclusive"]
                        .as_u64()
                        .is_some_and(|n| n > 0 && v["ordinal"].as_u64() == Some(n));
                    if !fresh_branch && !segment.continuation {
                        segment.parent = fork.or(spawn);
                    }
                }
                Some("turn_context") | Some("event_msg")
                    if v["type"] == "turn_context"
                        || payload["type"] == "thread_settings_applied" =>
                {
                    let context = if v["type"] == "turn_context" {
                        payload
                    } else {
                        if payload["thread_id"].as_str() != Some(&segment.thread) {
                            return Ok(());
                        }
                        &payload["thread_settings"]
                    };
                    if let Some(next) =
                        label(&context["model"]).or_else(|| label(&context["info"]["model"]))
                    {
                        model = next;
                    }
                    if context.get("service_tier").is_some() {
                        tier = label(&context["service_tier"]);
                    }
                    effort = label(&context["effort"])
                        .or_else(|| label(&context["reasoning_effort"]))
                        .or_else(|| label(&context["reasoning"]["effort"]));
                }
                Some("token_usage_record") => {
                    pending = counters(&payload["usage"])
                        .filter(|counts| *counts != [0; 4])
                        .map(|counts| Sample {
                            at: seconds(&v["timestamp"]).unwrap_or_default(),
                            supplement: Some(
                                label(&payload["response_id"])
                                    .unwrap_or_else(|| format!("line{line}")),
                            ),
                            last: Some(counts),
                            total: None,
                            model: model.clone(),
                            tier: tier.clone(),
                            effort: effort.clone(),
                        });
                }
                Some("event_msg") if payload["type"] == "token_count" => {
                    let info = &payload["info"];
                    let total = counters(&info["total_token_usage"]);
                    let last = counters(&info["last_token_usage"]);
                    if last.is_none() && total.is_none() {
                        return Ok(());
                    }
                    // Compaction sometimes writes the response units only on the
                    // preceding token_usage_record, followed by an empty last delta.
                    if let Some(mut response) = pending.take()
                        && last == Some([0; 4])
                    {
                        response.total = total;
                        segment.samples.push(response);
                        return Ok(());
                    }
                    let signature = (total, last);
                    let lane = label(&payload["rate_limits"]["limit_id"]).unwrap_or_default();
                    let seen = total.is_some()
                        && (lanes.insert(lane, signature) == Some(signature)
                            || previous == Some(signature));
                    previous = Some(signature);
                    if seen {
                        return Ok(());
                    }
                    segment.samples.push(Sample {
                        supplement: None,
                        at: seconds(&v["timestamp"]).context("missing usage timestamp")?,
                        model: label(&info["model"]).unwrap_or_else(|| model.clone()),
                        tier: tier.clone(),
                        effort: effort.clone(),
                        total,
                        last,
                    });
                }
                _ => {}
            }
            Ok(())
        },
    )?;
    ensure!(!segment.thread.is_empty(), "incomplete rollout metadata");
    Ok(segment)
}

/// Resolve ancestor timelines once. A missing/ambiguous ancestor or cycle is
/// retried on the next scan rather than billing a copied conversation.
fn resolve<'a>(
    id: &'a str,
    groups: &BTreeMap<&'a str, Vec<&'a Segment>>,
    memo: &mut HashMap<&'a str, Option<Vec<&'a Sample>>>,
    stack: &mut HashSet<&'a str>,
    output: &mut Vec<Usage>,
) -> Option<Vec<&'a Sample>> {
    if let Some(found) = memo.get(id) {
        return found.clone();
    }
    let group = groups.get(id)?;
    if stack.len() >= 128 || !stack.insert(id) {
        return None;
    }
    let result = (|| {
        let mut rows = Vec::new();
        let mut history: Vec<&Sample> = vec![];
        let mut prior = None;
        let mut pages = HashMap::new();
        for segment in group {
            if let Some(other) = pages.insert(&segment.page, segment) {
                if other != segment {
                    return None;
                }
                continue;
            }
            let mut skip = 0;
            if let Some(parent_id) = &segment.parent {
                let parent = resolve(parent_id, groups, memo, stack, output)?;
                let timeline: Vec<_> = parent
                    .into_iter()
                    .filter(|s| segment.start == 0 || s.at <= segment.start)
                    .collect();
                // Only a contiguous replay at the beginning can be inherited.
                // Equal token counts later in a session are independent calls.
                skip = segment
                    .samples
                    .iter()
                    .zip(timeline.iter())
                    .take_while(|(a, b)| a.replays(b))
                    .count();
                if skip == 0
                    && !segment.samples.is_empty()
                    && let Some(i) = timeline.iter().rposition(|s| segment.samples[0].replays(s))
                {
                    let n = segment
                        .samples
                        .iter()
                        .zip(timeline[i..].iter())
                        .take_while(|(a, b)| a.replays(b))
                        .count();
                    if n == timeline.len() - i {
                        skip = n;
                    }
                }
            }
            if !segment.continuation {
                prior = None;
            }
            if segment.continuation
                && prior.is_none()
                && segment.samples.first().is_some_and(|s| s.last.is_none())
            {
                return None;
            }
            let mut index = 0;
            for (position, sample) in segment.samples.iter().enumerate() {
                let mut counts = sample.last.unwrap_or_else(|| {
                    difference(sample.total.unwrap(), prior.unwrap_or_default())
                });
                if sample.total.is_some() {
                    prior = sample.total;
                }
                history.push(sample);
                if counts == [0; 4] {
                    continue;
                }
                let suffix = if let Some(response) = &sample.supplement {
                    format!("usage:{response}")
                } else {
                    index += 1;
                    index.to_string()
                };
                if position < skip {
                    continue;
                }
                counts[2] = counts[2].min(counts[0]);
                counts[3] = counts[3].min(counts[0] - counts[2]);
                counts[0] -= counts[2] + counts[3];
                let mut row = detail(
                    "codex",
                    format!("codex_session:thread-v1:{}:{suffix}", segment.page),
                    sample.at,
                    sample.model.clone(),
                    counts,
                );
                row.tier = sample.tier.clone();
                row.tier_source = row.tier.as_ref().map(|_| "request".to_owned());
                row.effort = sample.effort.clone();
                row.validate().ok()?;
                rows.push(row);
            }
        }
        output.extend(rows);
        Some(history)
    })();
    stack.remove(id);
    memo.insert(id, result.clone());
    result
}

pub fn combine(segments: &[Segment], output: &mut Vec<Usage>) -> usize {
    let mut groups: BTreeMap<&str, Vec<&Segment>> = BTreeMap::new();
    for segment in segments {
        groups.entry(&segment.thread).or_default().push(segment);
    }
    for pages in groups.values_mut() {
        pages.sort_by_key(|page| (page.start, page.continuation, &page.page));
    }
    let mut memo = HashMap::new();
    let mut stack = HashSet::new();
    groups
        .keys()
        .filter(|id| resolve(id, &groups, &mut memo, &mut stack, output).is_none())
        .count()
}
