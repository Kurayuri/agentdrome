//! Preserve both sides of a request when the transcript carries them. A
//! requested setting alone is not evidence it was honored by the server.
use agentdrome_metrics::{Usage, UsageMetadata, observed};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    request_model: Option<String>,
    response_model: Option<String>,
    request_tier: Option<String>,
    response_tier: Option<String>,
    request_id: Option<String>,
    effort: Option<String>,
}

impl Settings {
    pub fn configure(&mut self, value: &Value) {
        if let Some(model) = value["model"]
            .as_str()
            .or_else(|| value["info"]["model"].as_str())
        {
            self.request_model = observed::model(model);
        }
        if ["service_tier", "serviceTier", "speed"]
            .iter()
            .any(|k| value.get(k).is_some())
        {
            self.request_tier = observed::request_tier(value);
        }
        self.effort = observed::effort(value);
    }

    pub fn different_response(&self, other: &Self) -> bool {
        matches!((&self.request_id, &other.request_id), (Some(a), Some(b)) if a != b)
    }

    pub fn response(mut self, data: &Value) -> Self {
        self.request_id = observed::response_ref(&data["response_id"])
            .or_else(|| observed::response_ref(&data["response"]["id"]))
            .or(self.request_id);
        self.request_model = data["request_model"]
            .as_str()
            .and_then(observed::model)
            .or(self.request_model);
        self.response_model = data["response_model"]
            .as_str()
            .or_else(|| data["response"]["model"].as_str())
            .or_else(|| data["model"].as_str())
            .and_then(observed::model)
            .or(self.response_model);
        self.response_tier = observed::response_tier(&data["response"])
            .or_else(|| observed::response_tier(data))
            .or(self.response_tier);
        self.effort = self.effort.or_else(|| observed::effort(data));
        self
    }

    pub fn attach(&self, row: &mut Usage) {
        row.request_model.clone_from(&self.request_model);
        row.pricing_model = self
            .response_model
            .clone()
            .or_else(|| self.request_model.clone());
        if let Some(model) = &row.pricing_model {
            row.model.clone_from(model);
        }
        row.tier = self
            .response_tier
            .clone()
            .or_else(|| self.request_tier.clone());
        row.tier_source = row.tier.as_ref().map(|_| {
            if self.response_tier.is_some() {
                "response"
            } else {
                "request"
            }
            .to_owned()
        });
        row.effort.clone_from(&self.effort);
        row.metadata = Some(UsageMetadata {
            request_tier: self.request_tier.clone(),
            response_tier: self.response_tier.clone(),
            response_model: self.response_model.clone(),
            request_id: self.request_id.clone(),
            ..UsageMetadata::default()
        });
    }
}
