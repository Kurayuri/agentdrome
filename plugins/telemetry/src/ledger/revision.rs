//! A newer native measurement can correct counters or supply response facts.
//! Staging and ingestion must agree about which revisions are replays.
use super::{Entry, Metric};
use agentdrome_metrics::{Usage, UsageMetadata};

#[derive(PartialEq, Eq)]
pub(super) enum Change {
    Replay,
    Update,
    Conflict,
}

pub fn replayed(prior: &Entry, row: &Usage) -> bool {
    classify(prior, row) == Change::Replay
}

pub(super) fn classify(prior: &Entry, row: &Usage) -> Change {
    let Metric::Usage(old) = &prior.metric else {
        return Change::Conflict;
    };
    let same_counts = old.tokens_known() == row.tokens_known()
        && (old.input, old.output, old.cache_read, old.cache_write)
            == (row.input, row.output, row.cache_read, row.cache_write);
    if prior.rank != 0 {
        // Native logs can carry fewer fields than a historical import.
        return if old.end.is_none() && same_counts {
            Change::Replay
        } else {
            Change::Conflict
        };
    }
    let response = ResponseChange::between(old, row);
    if same_counts && old.at == row.at && old.source == row.source && old.model == row.model {
        // Scanner generations can restart revision numbers. An earlier draft
        // must not overwrite the last confirmed response or be sent again.
        if !prior.native() || row.revision <= old.revision {
            return Change::Replay;
        }
        if !response.observed {
            return Change::Replay;
        }
    }
    // A changed counter, timestamp or model may carry a fresh quote. Keep
    // the old measurement intact if that quote no longer has the previously
    // observed response facts. A later complete revision can still settle.
    if row.revision > old.revision && !response.lost && preserves_origin(old, row) {
        Change::Update
    } else {
        Change::Conflict
    }
}

// Only explicit response observations count here. A different quote,
// requested setting or newly missing field cannot reopen a settled price.
struct ResponseChange {
    observed: bool,
    lost: bool,
}

impl ResponseChange {
    fn check<T: PartialEq>(&mut self, old: Option<T>, new: Option<T>) {
        if new != old {
            self.observed |= new.is_some();
            self.lost |= new.is_none();
        }
    }

    fn between(before: &Usage, after: &Usage) -> Self {
        let unknown = UsageMetadata::default();
        let old = before.metadata.as_ref().unwrap_or(&unknown);
        let new = after.metadata.as_ref().unwrap_or(&unknown);
        let mut change = Self {
            observed: !old.tokens_known && new.tokens_known,
            lost: old.tokens_known && !new.tokens_known,
        };
        change.check(response_tier(before), response_tier(after));
        change.check(old.response_model.as_ref(), new.response_model.as_ref());
        change.check(old.outcome.as_ref(), new.outcome.as_ref());
        change.check(before.success_count, after.success_count);
        change.check(before.status_code, after.status_code);
        change.check(before.first_token_ms, after.first_token_ms);
        change.check(before.latency_ms, after.latency_ms);
        change.check(old.request_id.as_ref(), new.request_id.as_ref());
        change
    }
}

fn response_tier(row: &Usage) -> Option<&str> {
    row.metadata
        .as_ref()
        .and_then(|m| m.response_tier.as_deref())
        .or_else(|| {
            row.tier
                .as_deref()
                .filter(|_| row.tier_source.as_deref() == Some("response"))
        })
}

/// A rebuilt scanner can have a different view of the same session's
/// location. A newer revision must not transfer its ownership.
/// Conflicting corrections keep their original quotation in quarantine.
fn preserves_origin(before: &Usage, after: &Usage) -> bool {
    if before.provider != after.provider || before.source != after.source {
        return false;
    }
    let unknown = UsageMetadata::default();
    let old = before.metadata.as_ref().unwrap_or(&unknown);
    let new = after.metadata.as_ref().unwrap_or(&unknown);
    // V1 has no profile binding. It can acquire a standalone source label.
    // Once linked, even a counter correction must keep the original response ID.
    old.evidence == new.evidence
        && (old.request_id.is_none() || old.request_id == new.request_id)
        && (before.metadata.is_none() || old.source_ref == new.source_ref)
        && old.instance == new.instance
        && old.account_ref == new.account_ref
        && old.provider_ref == new.provider_ref
        && old.config_revision == new.config_revision
        && old.provider_revision == new.provider_revision
}
