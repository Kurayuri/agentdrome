//! UTC epoch seconds on the wire, fixed offsets for deterministic grouping.
//! Calendar arithmetic uses a shifted UTC date and never the host time zone.
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Datelike, Days, Months};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Granularity {
    Hour,
    Day,
    Week,
    Month,
}

pub fn offset_schema() -> Value {
    json!({"type":"integer","minimum":-840,"maximum":840,"default":0,
        "title":"UTC 偏移分钟数（东八区填 480）"})
}

pub fn take_offset(query: &mut Value) -> Result<i64> {
    let raw = query
        .as_object_mut()
        .context("invalid query")?
        .remove("utc_offset_minutes")
        .unwrap_or(json!(0));
    let minutes = raw.as_i64().context("invalid UTC offset")?;
    ensure!((-840..=840).contains(&minutes), "invalid UTC offset");
    Ok(minutes)
}

impl Granularity {
    pub fn bounds(self, at: i64, minutes: i64) -> Result<(i64, i64)> {
        let offset = minutes * 60;
        let ts = at.checked_add(offset).context("time outside calendar")?;
        let (start, end) = match self {
            Self::Hour | Self::Day => {
                let step = if matches!(self, Self::Hour) {
                    3600
                } else {
                    86400
                };
                let floor = ts.div_euclid(step) * step;
                (
                    floor,
                    floor.checked_add(step).context("time outside calendar")?,
                )
            }
            Self::Week | Self::Month => {
                let date = DateTime::from_timestamp(ts, 0)
                    .context("time outside calendar")?
                    .date_naive();
                let (from, to) = if matches!(self, Self::Week) {
                    let dow = date.weekday().num_days_from_monday();
                    let from = date
                        .checked_sub_days(Days::new(dow.into()))
                        .context("invalid week")?;
                    (
                        from,
                        from.checked_add_days(Days::new(7))
                            .context("invalid week")?,
                    )
                } else {
                    let from = date.with_day(1).context("invalid month")?;
                    (
                        from,
                        from.checked_add_months(Months::new(1))
                            .context("invalid month")?,
                    )
                };
                (
                    from.and_time(chrono::NaiveTime::MIN).and_utc().timestamp(),
                    to.and_time(chrono::NaiveTime::MIN).and_utc().timestamp(),
                )
            }
        };
        Ok((
            start.checked_sub(offset).context("invalid time")?.max(0),
            end.checked_sub(offset).context("invalid time")?,
        ))
    }
}
