use agentdrome_metrics::Metric;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub(super) struct Point {
    pub at: i64,
    pub percent: Option<f64>,
    pub remaining: Option<f64>,
    pub used: Option<f64>,
    pub total: Option<f64>,
    pub reset_at: Option<i64>,
}

impl Point {
    pub fn new(at: i64, m: Metric) -> Self {
        let percent = m
            .percent
            .or_else(|| {
                let total = m.total.filter(|n| *n > 0.)?;
                let used = m.used.or_else(|| m.remaining.map(|v| total - v))?;
                Some(used / total * 100.)
            })
            .filter(|p| (0.0..=100.).contains(p));
        Self {
            at,
            percent,
            remaining: m.remaining,
            used: m.used,
            total: m.total,
            reset_at: m.reset_at,
        }
    }

    fn height(&self) -> f64 {
        self.percent
            .or(self.remaining)
            .or(self.used)
            .or(self.total)
            .unwrap_or(0.)
    }
}

// Preserve both extrema per segment, plus both endpoints. Aggregation and
// forecasts always use original samples, even when the chart is reduced.
pub(super) fn chart(points: &[Point], limit: usize) -> Vec<&Point> {
    if points.len() <= limit {
        return points.iter().collect();
    }
    let mut result = vec![&points[0]];
    let width = (points.len() - 2).div_ceil((limit - 2) / 2);
    for segment in points[1..points.len() - 1].chunks(width) {
        let values = segment.iter().enumerate();
        let low = values
            .clone()
            .min_by(|a, b| a.1.height().total_cmp(&b.1.height()))
            .unwrap()
            .0;
        let high = values
            .max_by(|a, b| a.1.height().total_cmp(&b.1.height()))
            .unwrap()
            .0;
        result.push(&segment[low.min(high)]);
        if low != high {
            result.push(&segment[high.max(low)]);
        }
    }
    result.push(points.last().unwrap());
    result
}
