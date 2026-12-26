//! A dashboard's latest-by-target view omits V1 rows and breaks ties by ID.
//! A billable decision needs evidence from the whole latest relevant second.
use super::{App, Fault, Invoke, Outcome, Target, Value, json, now, unavailable};
use uuid::{Uuid, Variant};

#[cfg(test)]
mod tests;

const PAGE: usize = 500;
const MAX_PAGES: usize = 8;

#[derive(PartialEq, Default)]
pub(super) struct Sample {
    pub at: i64,
    pub metrics: Value,
}

fn stale() -> Fault {
    unavailable("stale_sample")
}

// Only the timestamp of a canonical Observation::new_id() is evidence of
// subsecond order. Its nonce and all older IDs carry no timing information.
fn nanos(id: &str, at: i64) -> Option<u128> {
    let (digits, nonce) = id.strip_prefix("quota:")?.split_once(':')?;
    let uuid = Uuid::parse_str(nonce).ok()?;
    if digits.len() != 20
        || !digits.bytes().all(|c| c.is_ascii_digit())
        || uuid.get_version_num() != 4
        || uuid.get_variant() != Variant::RFC4122
        || uuid.to_string() != nonce
    {
        return None;
    }
    let ns = digits.parse::<u128>().ok()?;
    (ns / 1_000_000_000 == u128::try_from(at).ok()?).then_some(ns)
}

#[derive(Default)]
struct Latest {
    sample: Option<Sample>,
    capture: Option<u128>,
    snapshot: Option<String>,
    offset: usize,
}

impl Latest {
    // The page's byte cap can yield fewer than PAGE rows even when more follow.
    fn more(&mut self, page: &Value, node: &str, target: &Target, now: i64) -> Outcome<bool> {
        let stamp = page["snapshot"]
            .as_str()
            .filter(|v| !v.is_empty())
            .ok_or_else(stale)?;
        if self.snapshot.get_or_insert_with(|| stamp.to_owned()) != stamp {
            return Err(stale());
        }
        let rows = page["observations"].as_array().ok_or_else(stale)?;
        let more = page["has_more"].as_bool().ok_or_else(stale)?;
        if rows.len() > PAGE || (more && rows.is_empty()) {
            return Err(stale());
        }
        for row in rows {
            if !self.visit(row, node, target, now)? {
                return Ok(false);
            }
        }
        self.offset += rows.len();
        Ok(more)
    }

    // The bundled reader orders rows by descending second, then ID. All
    // canonical timestamps within a second are therefore also descending.
    fn visit(&mut self, row: &Value, node: &str, target: &Target, now: i64) -> Outcome<bool> {
        let at = row["at"].as_i64().ok_or_else(stale)?;
        if row["node"] != node || row["app"] != "codex" {
            return Err(stale());
        }
        if self.sample.as_ref().is_some_and(|sample| at < sample.at) {
            return Ok(false);
        }
        let stamp = &row["target_v2"];
        if stamp.is_null() {
            // V1 default-login observations can invalidate evidence but
            // never establish a pool, even when their measured usage is zero.
            return match row["provider"].as_str() {
                None | Some("native" | "native:current" | "unknown") => Err(stale()),
                Some(_) => Ok(true),
            };
        }
        if stamp["id"] != "native:current" {
            return Ok(true);
        }
        if let Some(ns) = row["id"].as_str().and_then(|id| nanos(id, at)) {
            if let Some(previous) = self.capture {
                if ns < previous {
                    return Ok(true);
                }
                if ns > previous {
                    return Err(stale());
                }
            }
            self.capture = Some(ns);
        }
        if !(now.saturating_sub(300)..=now).contains(&at)
            || row["status"] != "ok"
            || row["provider"] != "native"
            || stamp["pool_ref"] != target.pool
            || stamp["revision"] != target.revision
            || !stamp["account_ref"].is_null()
            || !stamp["provider_ref"].is_null()
            || !row["metrics"]
                .as_array()
                .is_some_and(|metrics| !metrics.is_empty())
        {
            return Err(stale());
        }
        if let Some(sample) = &self.sample {
            if at != sample.at || sample.metrics != row["metrics"] {
                return Err(stale());
            }
        } else {
            self.sample = Some(Sample {
                at,
                metrics: row["metrics"].clone(),
            });
        }
        Ok(true)
    }
}

pub(super) async fn latest(app: &App, target: &Target, generation: u64) -> Outcome<Sample> {
    let node = &app.core.node.id;
    let at = now();
    let mut latest = Latest::default();
    // A full page can end in the middle of the deciding second. Bound the
    // read and fail closed on truncation or movement between pages.
    for _ in 0..MAX_PAGES {
        let req = Invoke::new(
            "telemetry.quota",
            json!({
                "node":node, "app":"codex", "from":at.saturating_sub(300),
                "limit":PAGE, "offset":latest.offset
            }),
        );
        let page = app
            .core
            .builtin_query(&req, "telemetry", generation)
            .await?;
        if !latest.more(&page, node, target, at)? {
            return latest.sample.ok_or_else(stale);
        }
    }
    Err(stale())
}
