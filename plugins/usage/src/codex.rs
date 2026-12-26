//! Decode a rollout without retaining messages, tool arguments or instructions.
//! Pair session children with the parent timeline *before* emitting billable events.
use crate::{
    detail,
    read::{identity, label, records, seconds},
    settings::Settings,
    sources::Origins,
};
use agentdrome_metrics::{Usage, observed};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
};

type Counts = [u64; 4];

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct Reading {
    counts: Counts,
    known: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct Supplement {
    id: String,
    // The same supplemental record replayed in a child page has a different
    // event key. Compare only its opaque response fingerprint across pages.
    fingerprint: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct Sample {
    at: i64,
    supplement: Option<Supplement>,
    total: Option<Reading>,
    last: Option<Reading>,
    settings: Settings,
}

impl Sample {
    fn replays(&self, parent: &Self) -> bool {
        self.supplement.as_ref().map(|s| &s.fingerprint)
            == parent.supplement.as_ref().map(|s| &s.fingerprint)
            && self.total == parent.total
            && self.last == parent.last
            && !self.settings.different_response(&parent.settings)
            && (self.total.is_some() || self.at == parent.at)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    thread: String,
    pub page: String,
    provider_alias: Option<String>,
    parent: Option<String>,
    start: i64,
    continuation: bool,
    samples: Vec<Sample>,
}

impl Segment {
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    fn extends(&self, shorter: &Self) -> bool {
        self.thread == shorter.thread
            && self.page == shorter.page
            && self.provider_alias == shorter.provider_alias
            && self.parent == shorter.parent
            && self.start == shorter.start
            && self.continuation == shorter.continuation
            && self.samples.starts_with(&shorter.samples)
    }
}

fn counters(value: &Value) -> Option<Reading> {
    if value.get("input_tokens").is_none() && value.get("output_tokens").is_none() {
        return None;
    }
    let input = value["input_tokens"].as_u64();
    let output = value["output_tokens"].as_u64();
    let counts = [
        input.unwrap_or(0),
        output.unwrap_or(0),
        value["cached_input_tokens"].as_u64().unwrap_or(0),
        value["cache_write_input_tokens"]
            .as_u64()
            .or_else(|| value["cache_creation_input_tokens"].as_u64())
            .unwrap_or(0),
    ];
    // Some clients omit cache categories. An explicit null, negative or
    // non-integral value is not evidence of zero consumption.
    let known = input.is_some()
        && output.is_some()
        && [
            "cached_input_tokens",
            "cache_write_input_tokens",
            "cache_creation_input_tokens",
        ]
        .iter()
        .all(|k| value.get(k).is_none_or(Value::is_u64))
        && counts[2] <= counts[0]
        && counts[3] <= counts[0] - counts[2];
    Some(Reading { counts, known })
}

/// Keep the last reported total separate from individually measured calls.
/// A later cumulative-only event includes those calls in its own counters.
#[derive(Default)]
struct Baseline {
    total: Option<Reading>,
    individual: Counts,
    indeterminate: bool,
}

impl Baseline {
    fn consume(&mut self, sample: &Sample) -> Option<Reading> {
        if let Some(total) = sample.total {
            // A second rate-limit lane can repeat an old total after a
            // standalone call. It cannot acknowledge any intervening units.
            if total.known && self.total == Some(total) {
                return Some(match sample.last {
                    Some(last) => self.record(last),
                    None => self.delta(total),
                });
            }
            let previous = std::mem::take(self);
            self.total = Some(total);
            return Some(sample.last.unwrap_or_else(|| previous.delta(total)));
        }
        let last = sample.last?;
        if !last.known {
            // No safe delta exists until the next reported total.
            self.total = Some(last);
        }
        Some(self.record(last))
    }

    fn record(&mut self, last: Reading) -> Reading {
        if last.known {
            for (sum, amount) in self.individual.iter_mut().zip(last.counts) {
                if let Some(next) = sum.checked_add(amount) {
                    *sum = next;
                } else {
                    self.indeterminate = true;
                }
            }
        } else {
            self.indeterminate = true;
        }
        last
    }

    fn delta(&self, total: Reading) -> Reading {
        let unknown = Reading {
            counts: [0; 4],
            known: false,
        };
        if !total.known || self.total.is_some_and(|v| !v.known) {
            return unknown;
        }
        let previous = self.total.map_or([0; 4], |v| v.counts);
        let reset = total.counts[0] < previous[0] || total.counts[1] < previous[1];
        let mut counts = if reset {
            total.counts
        } else {
            std::array::from_fn(|i| total.counts[i].saturating_sub(previous[i]))
        };
        // Keep the original event sequence: unchanged totals never acquired
        // an ordinal. A formerly positive delta must retain its ID even if
        // all its units have already been counted on standalone records.
        if counts == [0; 4] {
            return Reading {
                counts,
                known: true,
            };
        }
        if self.indeterminate
            || (reset && self.individual != [0; 4])
            || (!reset && (total.counts[2] < previous[2] || total.counts[3] < previous[3]))
        {
            return unknown;
        }
        for (count, already_measured) in counts.iter_mut().zip(self.individual) {
            let Some(left) = count.checked_sub(already_measured) else {
                return unknown;
            };
            *count = left;
        }
        if counts == [0; 4] || counts[2] > counts[0] || counts[3] > counts[0] - counts[2] {
            return unknown;
        }
        Reading {
            counts,
            known: true,
        }
    }
}

pub fn parse(path: &Path) -> Result<Segment> {
    let mut segment = Segment::default();
    let mut settings = Settings::default();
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
                    segment.provider_alias =
                        label(&payload["model_provider"]).filter(|s| s.starts_with("agentdrome_"));
                    let stem = path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .trim_end_matches(".zst")
                        .trim_end_matches(".jsonl");
                    let page_marker = format!("{}_", segment.thread);
                    segment.page = match stem.rsplit_once(&page_marker) {
                        Some((_, page)) => identity(page).context("invalid page identity")?.into(),
                        None => segment.thread.clone(),
                    };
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
                    settings.configure(context);
                    pending = None;
                }
                Some("token_usage_record") => {
                    pending = None;
                    if let Some(last) = counters(&payload["usage"])
                        && (!last.known || last.counts != [0; 4])
                    {
                        // Use exactly the legacy suffix before hashing. Opaque
                        // response IDs need not satisfy the current label rules.
                        let response = payload["response_id"]
                            .as_str()
                            .map(str::trim)
                            .filter(|s| agentdrome_metrics::text(s).is_ok())
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("line{line}"));
                        let legacy =
                            format!("codex_session:thread-v1:{}:usage:{response}", segment.page);
                        pending = Some(Sample {
                            at: seconds(&v["timestamp"]).unwrap_or_default(),
                            supplement: Some(Supplement {
                                id: observed::supplement_ref(&legacy)
                                    .context("invalid supplement identity")?,
                                fingerprint: format!("{:x}", Sha256::digest(response.as_bytes())),
                            }),
                            last: Some(last),
                            total: None,
                            settings: settings.clone().response(payload),
                        });
                    }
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
                    let at = seconds(&v["timestamp"]).context("missing usage timestamp")?;
                    let mut measured = settings.clone();
                    if let Some(mut response) = pending.take() {
                        if last.is_some_and(|r| r.known && r.counts == [0; 4]) {
                            response.total = total;
                            if response.at == 0 {
                                response.at = at;
                            }
                            segment.samples.push(response);
                            return Ok(());
                        }
                        // Only attach a supplemental response ID to a matching
                        // adjacent measurement. Never join by session ID alone.
                        if response.last == last && at.abs_diff(response.at) <= 5 {
                            measured = response.settings;
                        }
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
                        at,
                        settings: measured.response(payload).response(info),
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
    origins: &Origins,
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
        let mut baseline = Baseline::default();
        let mut pages = HashMap::new();
        for segment in group {
            if let Some(&other) = pages.get(&segment.page) {
                let longest: &Segment = other;
                if !longest.extends(segment) {
                    return None;
                }
                continue;
            }
            pages.insert(&segment.page, *segment);
            let mut skip = 0;
            if let Some(parent_id) = &segment.parent {
                let parent = resolve(parent_id, groups, memo, stack, origins, output)?;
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
                baseline = Baseline::default();
            }
            if segment.continuation
                && baseline.total.is_none()
                && baseline.individual == [0; 4]
                && segment.samples.first().is_some_and(|s| s.last.is_none())
            {
                return None;
            }
            let mut index = 0;
            for (position, sample) in segment.samples.iter().enumerate() {
                let reading = baseline.consume(sample)?;
                history.push(sample);
                if reading.known && reading.counts == [0; 4] {
                    continue;
                }
                let id = if let Some(response) = &sample.supplement {
                    response.id.clone()
                } else {
                    index += 1;
                    format!("codex_session:thread-v1:{}:{index}", segment.page)
                };
                if position < skip {
                    continue;
                }
                let mut counts = if reading.known {
                    reading.counts
                } else {
                    [0; 4]
                };
                counts[0] -= counts[2] + counts[3];
                let mut row = detail("codex", id, sample.at, counts);
                sample.settings.attach(&mut row);
                row.metadata.get_or_insert_default().tokens_known = reading.known;
                if let Some(source) = origins.at(&segment.page, position) {
                    source.attribute(&mut row, segment.provider_alias.as_deref(), segment.start);
                }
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

pub fn combine(segments: &[Segment], origins: &Origins, output: &mut Vec<Usage>) -> usize {
    let mut groups: BTreeMap<&str, Vec<&Segment>> = BTreeMap::new();
    for segment in segments {
        groups.entry(&segment.thread).or_default().push(segment);
    }
    for pages in groups.values_mut() {
        pages.sort_by_key(|page| {
            (
                page.start,
                page.continuation,
                &page.page,
                std::cmp::Reverse(page.len()),
            )
        });
    }
    let mut memo = HashMap::new();
    let mut stack = HashSet::new();
    groups
        .keys()
        .filter(|id| resolve(id, &groups, &mut memo, &mut stack, origins, output).is_none())
        .count()
}
