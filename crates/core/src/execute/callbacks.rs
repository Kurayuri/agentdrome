//! A high-volume stream dependency must not relax the limit on unrelated
//! callbacks. Charge invalid calls too, before dispatching to another plugin.
use super::{Outcome, Value, bad};

/// Target fields belong to the host. Input itself remains opaque until the
/// selected service validates it, even if it contains keys such as "node".
pub(super) fn valid_parameters(params: &Value, batch: bool) -> bool {
    params.as_object().is_some_and(|fields| {
        fields.keys().all(|key| {
            if batch {
                matches!(key.as_str(), "capability" | "inputs" | "timeout_s")
            } else {
                matches!(key.as_str(), "capability" | "input")
            }
        })
    })
}

pub(super) struct Budget {
    remaining: usize,
    dedicated: Option<(&'static str, usize)>,
}

impl Budget {
    pub fn new(dedicated: Option<(&'static str, usize)>) -> Self {
        Self {
            remaining: 256,
            dedicated,
        }
    }

    pub fn charge(&mut self, params: &Value, batch: bool) -> Outcome<()> {
        let remaining = match self.dedicated.as_mut() {
            Some((id, remaining)) if !batch && params["capability"] == *id => remaining,
            _ => &mut self.remaining,
        };
        let count = if batch {
            params["inputs"].as_array().map_or(1, |v| v.len().max(1))
        } else {
            1
        };
        *remaining = remaining
            .checked_sub(count)
            .ok_or_else(|| bad("Too many plugin subcalls"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dedicated_stream_budget_cannot_be_spent_on_other_services_or_batches() {
        let event = json!({"capability":"inspect.event"});
        let mut budget = Budget::new(Some(("inspect.event", 4096)));
        let batch = json!({"capability":"inspect.event","inputs":vec![0;256]});
        assert!(budget.charge(&batch, true).is_ok());
        assert!(budget.charge(&event, true).is_err());
        assert!(budget.charge(&Value::Null, false).is_err());
        for _ in 0..4096 {
            budget.charge(&event, false).unwrap();
        }
        assert!(budget.charge(&event, false).is_err());
        let mut ordinary = Budget::new(None);
        ordinary.charge(&batch, true).unwrap();
        assert!(ordinary.charge(&event, false).is_err());
    }
}
