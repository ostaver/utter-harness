//! Offline metadata is a fallback, not an entitlement list. Discovery owns availability.
use crate::model_filter::is_chat_capable_model;
use crate::models::ProviderModel;
use crate::provider::ApiProtocol;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Rates {
    input: Option<f64>,
    output: Option<f64>,
    cache_read: Option<f64>,
    cache_write: Option<f64>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LongContext {
    input_threshold: u64,
    #[serde(flatten)]
    rates: Rates,
}

/// USD per million tokens. None is unpriced; explicit zeroes are free.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pricing {
    #[serde(flatten)]
    rates: Rates,
    #[serde(skip_serializing_if = "Option::is_none")]
    long_context: Option<LongContext>,
}

impl Pricing {
    pub fn new(input: f64, output: f64, cache_read: Option<f64>, cache_write: Option<f64>) -> Self {
        Self {
            rates: Rates {
                input: Some(input),
                output: Some(output),
                cache_read,
                cache_write,
            },
            long_context: None,
        }
    }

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

    pub fn estimate(&self, prompt: u64, cached: u64, writes: u64, output: u64) -> f64 {
        let rates = self
            .long_context
            .filter(|tier| prompt > tier.input_threshold)
            .map_or(self.rates, |tier| tier.rates);
        let input = rates.input.unwrap_or_default();
        let cached = cached.min(prompt);
        let writes = writes.min(prompt - cached);
        ((prompt - cached - writes) as f64 * input
            + cached as f64 * rates.cache_read.unwrap_or(input)
            + writes as f64 * rates.cache_write.unwrap_or(input)
            + output as f64 * rates.output.unwrap_or_default())
            / 1_000_000.0
    }

    pub fn base_rates(self) -> Option<(f64, f64)> {
        Some((self.rates.input?, self.rates.output?))
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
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

#[derive(Deserialize)]
struct Catalog {
    models: HashMap<String, BTreeMap<String, Metadata>>,
}
static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../assets/models.json")).expect("bundled model catalog")
});

fn provider(base: &str, protocol: ApiProtocol) -> &'static str {
    if let Some(p) = crate::providers::registry::for_route(base, protocol)
        .or_else(|| crate::providers::registry::resolve(base))
    {
        return p.id;
    }
    if protocol == ApiProtocol::OpenAiResponses {
        return "openai-codex";
    }
    let Ok(url) = reqwest::Url::parse(base.trim()) else {
        return "";
    };
    match url.host_str().unwrap_or_default() {
        "api.moonshot.cn" => "moonshot",
        "api.together.ai" => "together",
        "opencode.ai" if url.path().contains("/go/") => "opencode-go",
        "opencode.ai" => "opencode-zen",
        host => crate::providers::registry::PROVIDERS
            .iter()
            .find(|p| {
                p.id != "openai-codex"
                    && reqwest::Url::parse(p.base_url).is_ok_and(|u| u.host_str() == Some(host))
            })
            .map(|p| p.id)
            .unwrap_or(""),
    }
}

pub fn default_id(base: &str, protocol: ApiProtocol) -> &'static str {
    let id = provider(base, protocol);
    crate::providers::registry::PROVIDERS
        .iter()
        .find(|provider| provider.id == id)
        .map(|provider| provider.default_model)
        .unwrap_or("")
}

fn find(provider: &str, id: &str) -> Option<&'static Metadata> {
    let rows = CATALOG.models.get(provider)?;
    let id = if provider == "google" {
        id.trim().trim_start_matches("models/")
    } else {
        id
    };
    rows.get(id).or_else(|| {
        // OpenAI often returns an exact dated snapshot of an undated alias.
        let (alias, date) = id.split_at_checked(id.len().checked_sub(11)?)?;
        (provider == "openai" && chrono::NaiveDate::parse_from_str(date, "-%Y-%m-%d").is_ok())
            .then(|| rows.get(alias))?
    })
}

/// Old messages stored only an ID. Prefer first-party records to reseller rates.
pub fn legacy(id: &str) -> Option<&'static Metadata> {
    [
        "openai",
        "mistral",
        "anthropic",
        "google",
        "deepseek",
        "xai",
        "moonshot",
        "zai",
        "subq",
        "groq",
        "openrouter",
    ]
    .into_iter()
    .find_map(|p| find(p, id))
}

pub fn lookup(base: &str, protocol: ApiProtocol, id: &str) -> Option<&'static Metadata> {
    let p = provider(base, protocol);
    find(p, id).or_else(|| {
        if p == "openai-codex" {
            find("openai", id)
        } else {
            None
        }
    })
}

fn positive(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|n| *n > 0)
}

pub fn dollars(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|n| n.is_finite() && *n >= 0.0)
}

fn price(entry: &Value) -> Option<Pricing> {
    let p = &entry["pricing"];
    let rate = |key: &str| {
        let usd = dollars(&p[key])? * 1_000_000.0;
        usd.is_finite().then_some(usd)
    };
    if p.get("prompt").is_some() || p.get("completion").is_some() {
        return Some(Pricing::new(
            rate("prompt")?,
            rate("completion")?,
            rate("input_cache_read"),
            rate("input_cache_write"),
        ));
    }
    let cost: Pricing = serde_json::from_value(entry.get("cost")?.clone()).ok()?;
    cost.known().then_some(cost)
}

fn strings(v: &Value) -> Option<Vec<String>> {
    let values: Vec<_> = v
        .as_array()?
        .iter()
        .filter_map(|item| item.as_str().or_else(|| item["effort"].as_str()))
        .map(str::to_owned)
        .collect();
    (!values.is_empty()).then_some(values)
}

pub fn model(base: &str, protocol: ApiProtocol, id: &str, entry: &Value) -> ProviderModel {
    let mut m = lookup(base, protocol, id).cloned().unwrap_or_default();
    let top = &entry["top_provider"];
    let cap = &entry["capabilities"];
    m.context_window = [
        &entry["context_window"],
        &entry["context_length"],
        &entry["max_context_length"],
        &entry["max_context_window"],
        &entry["contextWindow"],
        &entry["inputTokenLimit"],
        &top["context_length"],
        &entry["limit"]["context"],
        &entry["meta"]["n_ctx_train"],
    ]
    .into_iter()
    .find_map(positive)
    .or(m.context_window)
    .or_else(|| legacy(id)?.context_window);
    m.max_tokens = [
        &entry["max_output_tokens"],
        &entry["max_completion_tokens"],
        &entry["outputTokenLimit"],
        &top["max_completion_tokens"],
        &entry["maxTokens"],
        &entry["limit"]["output"],
    ]
    .into_iter()
    .find_map(positive)
    .or(m.max_tokens);
    if let Some(name) = entry["display_name"]
        .as_str()
        .or_else(|| entry["displayName"].as_str())
        .or_else(|| entry["name"].as_str().filter(|n| !n.starts_with("models/")))
    {
        m.name = Some(name.to_owned());
    }
    if let Some(input) = strings(&entry["architecture"]["input_modalities"])
        .or_else(|| strings(&entry["input_modalities"]))
        .or_else(|| strings(&entry["input"]))
    {
        m.input = input;
    }
    if let Some(output) = strings(&entry["architecture"]["output_modalities"])
        .or_else(|| strings(&entry["output_modalities"]))
    {
        m.output = output;
    }
    if let Some(tokenizer) = entry["architecture"]["tokenizer"]
        .as_str()
        .or_else(|| entry["tokenizer"].as_str())
    {
        m.tokenizer = Some(tokenizer.to_owned());
    }
    if cap["vision"].as_bool() == Some(true) && !m.input.iter().any(|s| s == "image") {
        m.input.push("image".into());
    }
    if let Some(efforts) = strings(&entry["supported_reasoning_levels"])
        .or_else(|| strings(&entry["supported_reasoning_efforts"]))
    {
        m.efforts = efforts;
        m.reasoning = Some(true);
    }
    let supports = |param: &str| {
        entry["supported_parameters"]
            .as_array()
            .map(|list| list.iter().any(|s| s == param))
    };
    m.tools = cap["function_calling"]
        .as_bool()
        .or_else(|| entry["supports_tools"].as_bool())
        .or_else(|| supports("tools"))
        .or(m.tools);
    m.reasoning = entry["reasoning"]
        .as_bool()
        .or_else(|| cap["reasoning"].as_bool())
        .or_else(|| supports("reasoning").map(|r| r || supports("reasoning_effort") == Some(true)))
        .or(m.reasoning);
    if entry["pricing"].get("prompt").is_some()
        || entry["pricing"].get("completion").is_some()
        || entry["cost"].is_object()
    {
        m.pricing = price(entry);
    }
    ProviderModel {
        id: id.into(),
        metadata: m,
        is_default: entry["is_default"].as_bool() == Some(true)
            || entry["default"].as_bool() == Some(true),
    }
}

pub fn discovered(base: &str, protocol: ApiProtocol, value: &Value) -> Vec<ProviderModel> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut best = (u8::MAX, u64::MAX);
    let mut index = 0;
    let preferred = default_id(base, protocol);
    let account = value["default_model"]
        .as_str()
        .or_else(|| value["default_model_slug"].as_str());
    let entries = value["models"]
        .as_array()
        .or_else(|| value["data"].as_array());
    for entry in entries.into_iter().flatten() {
        let Some(id) = entry["slug"]
            .as_str()
            .or_else(|| entry["id"].as_str())
            .or_else(|| {
                entry["name"]
                    .as_str()
                    .map(|name| name.rsplit('/').next().unwrap_or(name))
            })
            .map(str::trim)
        else {
            continue;
        };
        if entry["visibility"].as_str().is_some_and(|s| s != "list")
            || entry["capabilities"]["completion_chat"] == false
            || entry["supportedGenerationMethods"]
                .as_array()
                .is_some_and(|methods| {
                    !methods.iter().any(|method| {
                        matches!(
                            method.as_str(),
                            Some("generateContent" | "streamGenerateContent")
                        )
                    })
                })
            || !is_chat_capable_model(id)
            || !seen.insert(id)
        {
            continue;
        }
        let m = model(base, protocol, id, entry);
        if !m.metadata.output.is_empty() && !m.metadata.output.iter().any(|s| s == "text") {
            continue;
        }
        let rank = if Some(id) == account {
            0
        } else if m.is_default {
            1
        } else if entry["priority"].is_u64() {
            2
        } else if id == preferred {
            3
        } else {
            4
        };
        let key = (rank, entry["priority"].as_u64().unwrap_or_default());
        if key < best {
            best = key;
            index = out.len();
        }
        out.push(m);
    }
    if !out.is_empty() {
        out[..=index].rotate_right(1);
        for (i, row) in out.iter_mut().enumerate() {
            row.is_default = i == 0;
        }
    }
    out
}

pub fn fallback(base: &str, protocol: ApiProtocol, configured: &str) -> Vec<ProviderModel> {
    let preferred = default_id(base, protocol);
    let configured = configured.trim();
    let rows = CATALOG.models.get(provider(base, protocol));
    let mut out = Vec::with_capacity(rows.map_or(1, BTreeMap::len));
    for id in [configured, preferred] {
        if is_chat_capable_model(id) && out.first().is_none_or(|m: &ProviderModel| m.id != id) {
            out.push(model(base, protocol, id, &Value::Null));
        }
    }
    if let Some(rows) = rows {
        for (id, metadata) in rows {
            if id != configured && id != preferred && is_chat_capable_model(id) {
                out.push(ProviderModel {
                    id: id.clone(),
                    metadata: metadata.clone(),
                    is_default: false,
                });
            }
        }
    }
    if let Some(first) = out.first_mut() {
        first.is_default = true;
    }
    out
}

pub fn effort(reasoning: Option<bool>, levels: &[String], requested: String) -> String {
    use crate::model_filter::{EffortTier, pick_effort_with_fallback};
    if reasoning == Some(false) {
        return String::new();
    }
    if levels.is_empty() {
        return requested;
    }
    let Some(target) = EffortTier::parse(&requested) else {
        return requested;
    };
    let allowed: Vec<_> = levels.iter().filter_map(|s| EffortTier::parse(s)).collect();
    pick_effort_with_fallback(target, &allowed).map_or(requested, |tier| tier.as_str().into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ApiProtocol::{ChatCompletions as Chat, OpenAiResponses as Plan};
    use serde_json::json;

    #[test]
    fn account_default_wins_and_unlisted_models_are_not_injected() {
        let base = "https://api.mistral.ai/v1";
        let rows = discovered(
            base,
            Chat,
            &json!({"data":[
                {"id":"mistral-large-latest"}, {"id":"private", "is_default":true},
                {"id":"private"}, {"id":"embeddings"}, {"id":"old", "capabilities":{"completion_chat":false}}
            ]}),
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "private");
        assert!(rows[1].metadata.context_window.is_some());
        let rows = discovered(base, Chat, &json!({"data":[{"id":"my-alias"}]}));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "my-alias");
        assert!(rows[0].metadata.pricing.is_none());
        assert!(fallback("https://api.mistral.ai.example/v1", Chat, "").is_empty());
    }

    #[test]
    fn live_catalog_enriches_sparse_rows_and_preserves_endpoint_limits() {
        let base = "https://api.openai.com/v1";
        let rows = discovered(
            base,
            Plan,
            &json!({"models":[
                {"slug":"hidden","visibility":"hidden","priority":0},
                {"slug":"gpt-4o-mini","priority":2,"context_window":0},
                {"slug":"gpt-5","priority":1,"context_window":"32000","supported_reasoning_levels":[{"effort":"low"},{"effort":"high"}]}
            ]}),
        );
        assert_eq!(rows.len(), 2);
        let m = &rows[0].metadata;
        assert_eq!(m.context_window, Some(32000));
        assert_eq!(effort(m.reasoning, &m.efforts, "medium".into()), "high");
        assert_eq!(rows[1].metadata.context_window, Some(128000));
        assert_eq!(
            rows[1]
                .metadata
                .pricing
                .unwrap()
                .estimate(1_000_000, 0, 0, 0),
            0.15
        );
        assert_eq!(
            lookup(base, Chat, "gpt-4o-mini-2024-07-18")
                .unwrap()
                .context_window,
            Some(128000)
        );
        assert!(legacy("my-gpt-4o-mini").is_none());
    }

    #[test]
    fn offline_presets_have_provider_specific_limits_and_prices() {
        for (base, protocol) in [
            ("https://api.openai.com/v1", Chat),
            ("https://api.openai.com/v1", Plan),
            ("https://api.mistral.ai/v1", Chat),
            ("https://openrouter.ai/api/v1", Chat),
            ("https://api.subq.ai/v1", Chat),
        ] {
            let rows = fallback(base, protocol, "");
            assert_eq!(rows[0].id, default_id(base, protocol));
            assert!(rows[0].metadata.context_window.is_some(), "{base}");
            assert!(
                rows.iter()
                    .all(|row| row.metadata.pricing.is_none_or(|p| p.known()))
            );
        }
    }

    #[test]
    fn openrouter_rates_convert_once_and_survive_history_reload() {
        let m = model("https://openrouter.ai/api/v1",Chat,"custom",&json!({
            "top_provider":{"context_length":65536,"max_completion_tokens":8192},
            "architecture":{"input_modalities":["text","image"],"output_modalities":["text"]},
            "supported_parameters":["tools","reasoning"],
            "pricing":{"prompt":"0.000002","completion":"0.000008","input_cache_read":"0.000001","input_cache_write":"0.000004"}
        })).metadata;
        assert_eq!(m.max_tokens, Some(8192));
        assert_eq!(m.context_window, Some(65536));
        assert_eq!(m.tools, Some(true));
        assert_eq!(m.input, ["text", "image"]);
        let saved = serde_json::to_string(&m.pricing).unwrap();
        let p: Pricing = serde_json::from_str(&saved).unwrap();
        assert_eq!(p.estimate(1_000_000, 500_000, 250_000, 1_000_000), 10.0);
        assert!(price(&json!({"pricing":{"prompt":"-1","completion":"0"}})).is_none());
        assert!(
            price(&json!({"pricing":{"prompt":0,"completion":"0"}}))
                .unwrap()
                .known()
        );
    }

    #[test]
    fn long_context_applies_only_above_the_input_threshold() {
        let p = price(&json!({"cost":{"input":1,"output":2,"longContext":{"inputThreshold":100,"input":3,"output":4}}})).unwrap();
        assert_eq!(p.estimate(100, 20, 0, 1), 102.0 / 1e6);
        assert_eq!(p.estimate(101, 20, 0, 1), 307.0 / 1e6);
    }

    #[test]
    fn effort_clears_non_reasoning_models_and_clamps_to_supported_levels() {
        assert_eq!(effort(Some(false), &[], "low".into()), "");
        assert_eq!(
            effort(Some(false), &["low".into(), "high".into()], "low".into()),
            ""
        );
        assert_eq!(
            effort(Some(true), &["medium".into(), "high".into()], "low".into()),
            "medium"
        );
        assert_eq!(effort(None, &[], "low".into()), "low");
    }

    #[test]
    fn gemini_lookup_and_legacy_normalize_models_prefix() {
        let base = "https://generativelanguage.googleapis.com/v1beta";
        let prefixed = lookup(base, ApiProtocol::Gemini, "models/gemini-2.0-flash")
            .expect("prefixed gemini-2.0-flash");
        assert_eq!(prefixed.reasoning, Some(false));
        assert!(prefixed.context_window.is_some());
        let plain = lookup(base, ApiProtocol::Gemini, "gemini-2.0-flash").unwrap();
        assert_eq!(prefixed.context_window, plain.context_window);
        assert_eq!(
            legacy("models/gemini-2.0-flash").and_then(|m| m.reasoning),
            Some(false)
        );
    }
}
