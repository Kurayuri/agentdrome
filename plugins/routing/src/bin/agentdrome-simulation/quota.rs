//! A batch supplies synthetic, single-window token pools. Every policy owns
//! its own copy, while model aliases within that policy share one balance.
use super::input::{Candidate, Pool, Request};
use serde::Serialize;

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Within,
    Ahead,
    Insufficient,
    Unknown,
    Expired,
}

#[derive(Clone, Copy, Serialize)]
pub struct Projection {
    pub quota: State,
    pub remaining: Option<u64>,
    pub pressure_bps: Option<i64>,
}

impl Projection {
    pub fn inspect(pools: &[Pool], route: &Candidate, request: &Request) -> Self {
        let mut view = Self {
            quota: State::Unknown,
            pressure_bps: None,
            remaining: None,
        };
        let Some(pool) = pools.iter().find(|p| Some(p.id) == route.pool_id) else {
            return view;
        };
        if request.at >= pool.reset_at {
            view.quota = State::Expired;
            return view;
        }
        view.remaining = Some(pool.remaining);
        if pool.remaining == 0 || request.tokens() > pool.remaining {
            view.quota = State::Insufficient;
            return view;
        }
        // Projected spent share minus elapsed window share, in basis
        // points. Round away from zero so even slight overspend stays visible.
        let capacity = i128::from(pool.spent + pool.remaining);
        let window = i128::from(pool.reset_at - pool.since);
        let delta = i128::from(pool.spent + request.tokens()) * window
            - capacity * i128::from(request.at - pool.since);
        let denom = capacity * window;
        let pressure = (delta.abs() * 10_000 + denom - 1) / denom * delta.signum();
        view.pressure_bps = Some(pressure as i64);
        view.quota = if delta > 0 {
            State::Ahead
        } else {
            State::Within
        };
        view
    }
}

pub fn debit(pools: &mut [Pool], route: &Candidate, request: &Request) {
    if let Some(pool) = pools
        .iter_mut()
        .find(|p| Some(p.id) == route.pool_id && request.at < p.reset_at)
    {
        // The production fixed and ordered policies do not consult quota.
        // A hypothetical overrun is counted separately, never a negative pool.
        let used = pool.remaining.min(request.tokens());
        pool.spent += used;
        pool.remaining -= used;
    }
}
