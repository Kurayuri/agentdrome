//! Conservative extrapolation inside one observed cycle. Rates are derived
//! before downsampling, and unchanged plateaus keep their elapsed time.
use super::Point;

#[derive(Default)]
pub(super) struct Forecast {
    pub percent_per_hour: Option<f64>,
    pub remaining_per_hour: Option<f64>,
    pub exhausted_at: Option<i64>,
    pub observed_exhaustion: bool,
    pub reason: Option<&'static str>,
}

impl Forecast {
    fn unavailable(mut self, why: &'static str) -> Self {
        self.reason = Some(why);
        self
    }
}

pub(super) fn estimate(
    points: &[Point],
    to: i64,
    reset: Option<i64>,
    failure: Option<i64>,
) -> Forecast {
    let mut estimate = Forecast::default();
    let last = points.last().unwrap();
    let percent = last.percent.is_some();
    let left = if let Some(value) = last.percent {
        100. - value
    } else if let Some(n) = last.remaining {
        n
    } else {
        return estimate.unavailable("缺少可比的使用率或剩余额度");
    };
    if left <= 0. {
        estimate.exhausted_at = Some(last.at);
        estimate.observed_exhaustion = true;
        return estimate;
    }
    if failure.is_some_and(|at| at > last.at) {
        return estimate.unavailable("最近一次观测失败");
    }
    let level = |p: &Point| {
        if percent {
            p.percent
        } else if p.percent.is_none() {
            p.remaining.map(|n| -n)
        } else {
            None
        }
    };
    let latest = level(last).unwrap();
    let mut start = last.at;
    let mut base = latest;
    let mut last_change = last.at;
    let mut plateau = true;
    for p in points.iter().rev().skip(1) {
        if p.at == start {
            continue;
        }
        if reset.is_some() && p.reset_at.is_none_or(|r| r <= p.at) {
            break;
        }
        let Some(value) = level(p) else { break };
        let gap = if reset.is_some() { 3600 } else { 600 };
        if start - p.at > gap || value > base {
            break;
        }
        if value != base {
            plateau = false;
        }
        if plateau {
            last_change = p.at;
        }
        base = value;
        start = p.at;
    }
    if last.at == start {
        return estimate.unavailable("可比较的观测样本不足");
    }
    let delta = latest - base;
    let rate = delta / (last.at - start) as f64;
    if !rate.is_finite() || rate <= 0. || (percent && delta < 1. - 1e-9) {
        return estimate.unavailable("未观测到足够的持续消耗");
    }
    let hourly = rate * 3600.;
    if !hourly.is_finite() {
        return estimate.unavailable("消耗速度超出范围");
    }
    if percent {
        estimate.percent_per_hour = Some(hourly)
    } else {
        estimate.remaining_per_hour = Some(hourly)
    }
    if reset.is_some_and(|v| v <= to) {
        return estimate.unavailable("周期已结束");
    }
    if to.saturating_sub(1) - last_change > 600 {
        return estimate.unavailable("观测已过期或额度长时间未变化");
    }
    if last.reset_at.is_some_and(|v| v <= last.at) {
        return estimate.unavailable("重置时间已过，等待新观测");
    }
    let seconds = (left / rate).ceil();
    if !(1.0..=i64::MAX as f64).contains(&seconds) {
        return estimate.unavailable("预计时间超出范围");
    }
    let Some(end) = last.at.checked_add(seconds as i64) else {
        return estimate.unavailable("预计时间超出范围");
    };
    if end < to {
        return estimate.unavailable("预计时间已过，等待新观测");
    }
    if reset.is_some_and(|reset| end >= reset) {
        return estimate.unavailable("按当前速度可用至重置");
    }
    estimate.exhausted_at = Some(end);
    estimate
}
