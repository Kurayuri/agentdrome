use super::{
    Point,
    forecast::{self, Forecast},
};
use agentdrome_metrics::{Total, Usage};
use anyhow::Result;
use serde_json::{Value, json};

pub(super) struct Cycle {
    from: i64,
    to: i64,
    reset: Option<i64>,
    partial_start: bool,
    samples: usize,
    first_at: i64,
    last_at: i64,
    last_percent: Option<f64>,
    peak_percent: Option<f64>,
    forecast: Forecast,
    cost: Total,
}

impl Cycle {
    fn new(
        points: &[Point],
        start: Start,
        to: i64,
        reset: Option<i64>,
        latest_failed: bool,
    ) -> Self {
        let first = &points[0];
        let last = points.last().unwrap();
        Self {
            from: start.at,
            to,
            reset,
            partial_start: start.partial,
            samples: points.len(),
            first_at: first.at,
            last_at: last.at,
            last_percent: last.percent,
            peak_percent: points.iter().filter_map(|p| p.percent).reduce(f64::max),
            forecast: forecast::estimate(points, to, reset, latest_failed),
            cost: Total::default(),
        }
    }

    fn closed(mut self) -> Self {
        if !self.forecast.observed_exhaustion {
            self.forecast.exhausted_at = None;
            self.forecast.reason = Some("该观测区间已结束");
        }
        self
    }

    pub fn value(&self, bound: bool) -> Value {
        json!({"from":self.from,"to":self.to,"reset_at":self.reset,"partial_start":self.partial_start,
            "samples":self.samples,"first_at":self.first_at,"last_at":self.last_at,
            "last_percent":self.last_percent,"peak_percent":self.peak_percent,
            "percent_per_hour":self.forecast.percent_per_hour,
            "remaining_per_hour":self.forecast.remaining_per_hour,
            "exhausted_at":self.forecast.exhausted_at,"reason":self.forecast.reason,
            "observed_exhaustion":self.forecast.observed_exhaustion,
            "cost":bound.then(||self.cost.value())})
    }
}

#[derive(Default)]
pub(super) struct Cycles {
    pub current: Option<Cycle>,
    pub previous: Option<Cycle>,
}

impl Cycles {
    pub fn add_cost(&mut self, u: &Usage) -> Result<()> {
        for c in [&mut self.current, &mut self.previous]
            .into_iter()
            .flatten()
        {
            if u.at >= c.from && u.at < c.to && u.end.is_none_or(|end| end <= c.to) {
                c.cost.add(u)?;
                break;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Start {
    at: i64,
    partial: bool,
}

fn reset(p: &Point) -> Option<i64> {
    p.reset_at.filter(|&v| v > p.at)
}

/// A declared reset is an exclusive bound. A sample exactly on that instant
/// starts a new cycle even when a source keeps advertising an expired reset.
/// A change in a still-future reset over 60 s starts a new observed segment.
pub(super) fn split(
    points: &[Point],
    to: i64,
    latest_failed: bool,
    replaced_at: Option<i64>,
) -> Cycles {
    let to = replaced_at.unwrap_or(to);
    let Some(first) = points.first() else {
        return Cycles::default();
    };
    let mut start = Start {
        at: first.at,
        partial: true,
    };
    let mut index = 0;
    let mut end = reset(first);
    let mut previous = None;
    for (i, p) in points.iter().enumerate().skip(1) {
        let next = reset(p);
        let transition = match (end, next) {
            (Some(t), _) if p.at >= t => Some(Start {
                at: t,
                partial: false,
            }),
            (Some(a), Some(b)) if a.abs_diff(b) > 60 => Some(Start {
                at: p.at,
                partial: true,
            }),
            _ => None,
        };
        if let Some(new) = transition {
            if new.at > start.at {
                previous = Some(Cycle::new(&points[index..i], start, new.at, end, false).closed());
            }
            start = new;
            end = next;
            index = i;
        } else if next.is_some() {
            end = next;
        }
    }
    let current = Cycle::new(
        &points[index..],
        start,
        end.unwrap_or(to).min(to),
        end,
        latest_failed,
    );
    if replaced_at.is_some() || end.is_some_and(|t| t <= to) {
        Cycles {
            current: None,
            previous: if current.from < current.to {
                Some(current.closed())
            } else {
                previous
            },
        }
    } else {
        Cycles {
            current: Some(current),
            previous,
        }
    }
}
