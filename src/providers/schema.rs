//! Shared by the catalog compiler and runtime.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Rates {
    pub(crate) input: Option<f64>,
    pub(crate) output: Option<f64>,
    pub(crate) cache_read: Option<f64>,
    pub(crate) cache_write: Option<f64>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LongContext {
    pub(crate) input_threshold: u64,
    #[serde(flatten)]
    pub(crate) rates: Rates,
}

/// USD per million tokens. None is unpriced; explicit zeroes are free.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pricing {
    #[serde(flatten)]
    pub(crate) rates: Rates,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) long_context: Option<LongContext>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Metadata {
    pub name: Option<String>,
    pub context_window: Option<u64>,
    pub max_tokens: Option<u64>,
    pub input: Vec<String>,
    pub output: Vec<String>,
    pub reasoning: Option<bool>,
    pub efforts: Vec<String>,
    pub tools: Option<bool>,
    pub tokenizer: Option<String>,
    pub pricing: Option<Pricing>,
}

impl Metadata {
    pub fn valid(&self, id: &str) -> bool {
        let valid = |s: &str| !s.is_empty() && s.trim() == s && !s.chars().any(char::is_control);
        valid(id)
            && self.name.as_deref().is_some_and(valid)
            && self.input.iter().any(|s| s == "text")
            && self.context_window != Some(0)
            && self.max_tokens != Some(0)
            && self.efforts.iter().all(|s| valid(s))
            && self.pricing.is_none_or(|p| {
                p.known() && p.long_context.is_none_or(|tier| tier.input_threshold > 0)
            })
    }
}

impl Pricing {
    pub fn known(&self) -> bool {
        let valid = |r: Rates| {
            r.input.is_some()
                && r.output.is_some()
                && [r.input, r.output, r.cache_read, r.cache_write]
                    .into_iter()
                    .flatten()
                    .all(|n| n.is_finite() && n >= 0.0)
        };
        valid(self.rates) && self.long_context.is_none_or(|tier| valid(tier.rates))
    }
}
