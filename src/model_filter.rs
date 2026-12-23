use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex, OnceLock};

const ALLOWED_EXACT_MODELS: &[&str] = &[
    "zai-glm-5-3-flash",
    "glm-5-3-flash",
    "zai-glm-5-3",
    "glm-5-3",
    "zai-glm-5-4",
    "glm-5-4",
    "codestral-latest",
];

/// SubQ Savant (api.subq.ai) long-context chat models. The provider speaks the
/// OpenAI chat wire format, but requires `temperature` to be exactly `1` and
/// streams opaque encoded `reasoning` token blobs (not human-readable thinking).
pub fn is_subq_savant_model(id: &str) -> bool {
    id.trim().to_ascii_lowercase().starts_with("subq-savant")
}

/// SubQ Snap is a typed decision endpoint (yes/no/choice/score), not a chat
/// model; keep it out of BYOM chat listings.
pub fn is_subq_snap_model(id: &str) -> bool {
    id.trim().to_ascii_lowercase().starts_with("subq-snap")
}

/// Request temperature actually sent to the provider: SubQ Savant rejects any
/// value other than exactly `1` with HTTP 400, so it is forced regardless of
/// the user's slider.
pub fn effective_temperature(model: &str, requested: f64) -> f64 {
    if is_subq_savant_model(model) {
        1.0
    } else if requested.is_finite() {
        requested.clamp(0.0, 2.0)
    } else {
        0.7
    }
}

/// Different gateways (including paths on one host) can serve the same model
/// with different support for optional OpenAI parameters.
static NO_REASONING_CACHE: LazyLock<Mutex<HashSet<(String, String)>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));
static EFFORT_SUPPORT_CACHE: LazyLock<Mutex<HashMap<(String, String), EffortSupport>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NO_STREAM_OPTIONS_CACHE: LazyLock<Mutex<HashSet<(String, String)>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));
static NO_TEMPERATURE_CACHE: LazyLock<Mutex<HashSet<(String, String)>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

#[derive(Debug, Default)]
struct EffortSupport {
    unsupported: HashSet<EffortTier>,
    advertised: Option<Vec<EffortTier>>,
}

/// Ordered reasoning effort tiers from lightest to heaviest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EffortTier {
    Minimal,
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

impl EffortTier {
    pub const ALL: [Self; 6] = [
        Self::Minimal,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::XHigh,
        Self::Max,
    ];

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "minimal" | "min" => Some(Self::Minimal),
            "low" => Some(Self::Low),
            "medium" | "med" => Some(Self::Medium),
            "high" => Some(Self::High),
            "xhigh" | "x-high" | "x_high" | "extra_high" | "extra-high" => Some(Self::XHigh),
            "max" | "maximum" => Some(Self::Max),
            _ => None,
        }
    }

    fn parse_canonical(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "minimal" => Some(Self::Minimal),
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "xhigh" | "x-high" | "x_high" | "extra_high" | "extra-high" => Some(Self::XHigh),
            "max" => Some(Self::Max),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }
}

/// Choose the requested effort tier if allowed; otherwise round UP to the
/// closest higher allowed tier, falling back downward to the closest lower
/// allowed tier only when no higher tier is supported.
pub fn pick_effort_with_fallback(
    requested: EffortTier,
    allowed: &[EffortTier],
) -> Option<EffortTier> {
    if allowed.contains(&requested) {
        return Some(requested);
    }
    allowed
        .iter()
        .copied()
        .filter(|&t| t > requested)
        .min()
        .or_else(|| allowed.iter().copied().filter(|&t| t < requested).max())
}

pub fn mark_model_effort_unsupported(base_url: &str, id: &str, tier: EffortTier) {
    let key = (reasoning_endpoint(base_url), id.trim().to_ascii_lowercase());
    if !key.1.is_empty()
        && let Ok(mut map) = EFFORT_SUPPORT_CACHE.lock()
    {
        map.entry(key).or_default().unsupported.insert(tier);
    }
}

pub fn mark_model_allowed_efforts(base_url: &str, id: &str, allowed: &[EffortTier]) {
    if allowed.is_empty() {
        return;
    }
    let key = (reasoning_endpoint(base_url), id.trim().to_ascii_lowercase());
    if !key.1.is_empty()
        && let Ok(mut map) = EFFORT_SUPPORT_CACHE.lock()
    {
        let entry = map.entry(key).or_default();
        let mut deduped: Vec<EffortTier> = allowed.to_vec();
        deduped.sort();
        deduped.dedup();
        for tier in EffortTier::ALL {
            if !deduped.contains(&tier) {
                entry.unsupported.insert(tier);
            }
        }
        entry.advertised = Some(deduped);
    }
}

/// Resolve the reasoning effort wire value for `(base_url, id)` given the
/// requested effort string and API protocol. Returns `None` when reasoning is
/// disabled, unsupported for the model, or all candidate tiers were rejected.
pub fn resolve_effort_for_model(
    base_url: &str,
    id: &str,
    requested: &str,
    responses_api: bool,
) -> Option<&'static str> {
    if !supports_reasoning_effort(base_url, id) {
        return None;
    }
    let parsed = EffortTier::parse(requested)?;
    let target = if responses_api && parsed == EffortTier::Max {
        EffortTier::XHigh
    } else {
        parsed
    };

    let key = (reasoning_endpoint(base_url), id.trim().to_ascii_lowercase());
    let (unsupported, advertised) = EFFORT_SUPPORT_CACHE
        .lock()
        .ok()
        .and_then(|map| {
            map.get(&key)
                .map(|s| (s.unsupported.clone(), s.advertised.clone()))
        })
        .unwrap_or_default();

    let mut candidates = match advertised {
        Some(list) => list,
        None => {
            let mut ladder = if responses_api {
                vec![
                    EffortTier::Low,
                    EffortTier::Medium,
                    EffortTier::High,
                    EffortTier::XHigh,
                ]
            } else {
                vec![
                    EffortTier::Low,
                    EffortTier::Medium,
                    EffortTier::High,
                    EffortTier::Max,
                ]
            };
            if !ladder.contains(&target) {
                ladder.push(target);
            }
            ladder
        }
    };
    candidates.retain(|t| !unsupported.contains(t));
    pick_effort_with_fallback(target, &candidates).map(EffortTier::as_str)
}

/// Extract explicitly advertised effort tiers from a provider 400/422 error
/// message such as `"Supported values are: 'low' and 'high'."`.
pub fn parse_supported_efforts_from_error(detail: &str) -> Vec<EffortTier> {
    const MARKERS: &[&str] = &[
        "supported values",
        "allowed values",
        "valid values",
        "must be one of",
        "expected one of",
        "one of:",
        "one of [",
        "supported effort",
        "allowed effort",
        "valid effort",
    ];
    let lower = detail.to_ascii_lowercase();
    let Some((pos, marker_len)) = MARKERS
        .iter()
        .filter_map(|m| lower.find(m).map(|idx| (idx, m.len())))
        .min_by_key(|&(idx, _)| idx)
    else {
        return Vec::new();
    };
    let tail = &lower[pos + marker_len..];
    let segment = tail
        .lines()
        .next()
        .unwrap_or(tail)
        .split(". ")
        .next()
        .unwrap_or(tail);
    let mut tiers = Vec::new();
    for token in segment.split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_') {
        if let Some(tier) = EffortTier::parse_canonical(token)
            && !tiers.contains(&tier)
        {
            tiers.push(tier);
        }
    }
    tiers.sort();
    tiers
}

/// True when a 400/422 error rejects the specific effort *value* rather than
/// rejecting the `reasoning_effort` / `reasoning` parameter itself.
pub fn is_unsupported_effort_value(status: u16, detail: &str, current_effort: &str) -> bool {
    if status != 400 && status != 422 {
        return false;
    }
    let lower = detail.to_ascii_lowercase();
    if !lower.contains("effort") && !lower.contains("reasoning") {
        return false;
    }
    // Parameter-level rejections belong to `is_unsupported_reasoning_param`.
    if lower.contains("unknown field")
        || lower.contains("unknown parameter")
        || lower.contains("extra_forbidden")
        || lower.contains("extra inputs are not permitted")
        || lower.contains("unrecognized request argument")
        || lower.contains("unexpected keyword")
        || lower.contains("additional properties are not allowed")
    {
        return false;
    }
    let advertised = parse_supported_efforts_from_error(detail);
    if !advertised.is_empty() {
        return true;
    }
    if lower.contains("unsupported parameter") {
        return false;
    }
    let value_cue = lower.contains("unsupported value")
        || lower.contains("invalid value")
        || lower.contains("invalid_value")
        || lower.contains("invalid enum")
        || lower.contains("must be one of")
        || lower.contains("expected one of")
        || lower.contains("valid values")
        || lower.contains("supported values")
        || lower.contains("allowed values")
        || lower.contains("not a valid")
        || lower.contains("invalid reasoning effort")
        || lower.contains("unsupported reasoning effort")
        || lower.contains("invalid effort")
        || lower.contains("unsupported effort");
    if value_cue {
        return true;
    }
    let effort_lower = current_effort.trim().to_ascii_lowercase();
    if !effort_lower.is_empty() {
        let mentions_value = lower
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
            .any(|tok| tok == effort_lower);
        let rejected = lower.contains("unsupported")
            || lower.contains("not supported")
            || lower.contains("invalid")
            || lower.contains("not allowed")
            || lower.contains("not valid");
        if mentions_value && rejected {
            return true;
        }
    }
    false
}

pub fn mark_model_without_temperature(base_url: &str, id: &str) {
    let key = (reasoning_endpoint(base_url), id.trim().to_ascii_lowercase());
    if !key.1.is_empty()
        && let Ok(mut set) = NO_TEMPERATURE_CACHE.lock()
    {
        set.insert(key);
    }
}

pub fn supports_temperature(base_url: &str, id: &str) -> bool {
    let normalized = id.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return true;
    }
    let key = (reasoning_endpoint(base_url), normalized);
    !NO_TEMPERATURE_CACHE
        .lock()
        .is_ok_and(|set| set.contains(&key))
}

static NO_PROMPT_CACHE_KEY_CACHE: LazyLock<Mutex<HashSet<(String, String)>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));
static NO_NATIVE_WEB_SEARCH_CACHE: LazyLock<Mutex<HashSet<(String, String)>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

pub fn mark_model_without_native_web_search(base_url: &str, id: &str) {
    let key = (reasoning_endpoint(base_url), id.trim().to_ascii_lowercase());
    if !key.1.is_empty()
        && let Ok(mut set) = NO_NATIVE_WEB_SEARCH_CACHE.lock()
    {
        set.insert(key);
    }
}

pub fn supports_native_web_search(base_url: &str, id: &str) -> bool {
    let normalized = id.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return true;
    }
    let key = (reasoning_endpoint(base_url), normalized);
    !NO_NATIVE_WEB_SEARCH_CACHE
        .lock()
        .is_ok_and(|set| set.contains(&key))
}

pub fn is_unsupported_web_search_tool_param(status: u16, detail: &str) -> bool {
    if status != 400 && status != 422 {
        return false;
    }
    let lower = detail.to_ascii_lowercase();
    lower.contains("web_search")
        && (lower.contains("unsupported")
            || lower.contains("not supported")
            || lower.contains("unknown")
            || lower.contains("invalid")
            || lower.contains("not available")
            || lower.contains("not allowed"))
}

fn reasoning_endpoint(base_url: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    match reqwest::Url::parse(base) {
        Ok(url) => url.into(),
        Err(_) => base.to_owned(),
    }
}

pub fn mark_model_without_reasoning(base_url: &str, id: &str) {
    let key = (reasoning_endpoint(base_url), id.trim().to_ascii_lowercase());
    if !key.1.is_empty()
        && let Ok(mut set) = NO_REASONING_CACHE.lock()
    {
        set.insert(key);
    }
}

pub fn mark_model_without_stream_options(base_url: &str, id: &str) {
    let key = (reasoning_endpoint(base_url), id.trim().to_ascii_lowercase());
    if !key.1.is_empty()
        && let Ok(mut set) = NO_STREAM_OPTIONS_CACHE.lock()
    {
        set.insert(key);
    }
}

pub fn supports_stream_options(base_url: &str, id: &str) -> bool {
    let normalized = id.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return true;
    }
    let key = (reasoning_endpoint(base_url), normalized);
    !NO_STREAM_OPTIONS_CACHE
        .lock()
        .is_ok_and(|set| set.contains(&key))
}

pub fn mark_model_without_prompt_cache_key(base_url: &str, id: &str) {
    let key = (reasoning_endpoint(base_url), id.trim().to_ascii_lowercase());
    if !key.1.is_empty()
        && let Ok(mut set) = NO_PROMPT_CACHE_KEY_CACHE.lock()
    {
        set.insert(key);
    }
}

pub fn supports_prompt_cache_key(base_url: &str, id: &str) -> bool {
    let normalized = id.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return true;
    }
    let key = (reasoning_endpoint(base_url), normalized);
    !NO_PROMPT_CACHE_KEY_CACHE
        .lock()
        .is_ok_and(|set| set.contains(&key))
}

pub fn is_allowed_picker_model(id: &str) -> bool {
    let normalized = id.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return false;
    }
    if ALLOWED_EXACT_MODELS.contains(&normalized.as_str()) {
        return true;
    }
    normalized.contains("deepseek") || is_subq_savant_model(&normalized)
}

/// True when `base_url` targets OpenAI's official API (`api.openai.com` or `*.openai.com`).
pub fn is_openai_base_url(base_url: &str) -> bool {
    reqwest::Url::parse(base_url.trim())
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
        .is_some_and(|h| h == "api.openai.com" || h.ends_with(".openai.com"))
}

/// True for `gpt-5` and its suffixed variants (`gpt-5-mini`, `gpt-5.x`, etc.),
/// which are intentionally excluded from the model picker and defaults.
pub fn is_removed_gpt5_model(id: &str) -> bool {
    let n = id.trim().to_ascii_lowercase();
    n == "gpt-5" || n.starts_with("gpt-5-") || n.starts_with("gpt-5.") || n.starts_with("gpt-5_")
}

/// Permissive chat-model filter used for Bring-Your-Own-Model providers
/// (OpenAI, Mistral, Ollama, OpenRouter, etc.) that rejects non-chat models
/// like embeddings, TTS, Whisper, image generation, and moderation endpoints.
pub fn is_chat_capable_model(id: &str) -> bool {
    let n = id.trim().to_ascii_lowercase();
    if n.is_empty() || is_removed_gpt5_model(&n) {
        return false;
    }
    !n.contains("embed")
        && !n.contains("whisper")
        && !n.contains("tts")
        && !n.contains("dall-e")
        && !n.contains("moderation")
        && !n.contains("rerank")
        && !n.contains("transcribe")
        && !n.contains("speech")
        && !n.contains("image-gen")
        && !is_subq_snap_model(&n)
        && !n.starts_with("babbage")
        && !n.starts_with("davinci")
}

pub fn known_non_reasoning_model(id: &str) -> bool {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^codestral(?:$|[-_:])").unwrap());
    RE.is_match(id.trim())
}

pub fn supports_reasoning_effort(base_url: &str, id: &str) -> bool {
    let normalized = id.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return true;
    }
    if known_non_reasoning_model(&normalized) {
        return false;
    }
    let key = (reasoning_endpoint(base_url), normalized);
    !NO_REASONING_CACHE
        .lock()
        .is_ok_and(|set| set.contains(&key))
}

pub fn is_unsupported_temperature_param(status: u16, detail: &str) -> bool {
    if status != 400 && status != 422 {
        return false;
    }
    let lower = detail.to_ascii_lowercase();
    lower.contains("temperature")
        && (lower.contains("unsupported")
            || lower.contains("not supported")
            || lower.contains("unknown")
            || lower.contains("invalid")
            || lower.contains("only the default"))
}

pub fn is_unsupported_reasoning_param(status: u16, detail: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"(?i)reasoning_effort|unknown (?:field|parameter)[^.\n]*reasoning|extra_forbidden[^.\n]*reasoning|unrecognized[^.\n]*reasoning").unwrap()
    });
    if status != 400 && status != 422 {
        return false;
    }
    re.is_match(detail)
}

pub fn fallback_chatgpt_models(default_model: &str) -> Vec<String> {
    let candidates = [
        default_model.trim(),
        crate::chatgpt_auth::DEFAULT_CHATGPT_MODEL,
    ];
    let mut seen = HashSet::new();
    let mut list = Vec::with_capacity(candidates.len());
    for item in candidates {
        if !item.is_empty()
            && !is_removed_gpt5_model(item)
            && seen.insert(item.to_ascii_lowercase())
        {
            list.push(item.to_string());
        }
    }
    list
}

pub fn fallback_picker_models(default_model: &str) -> Vec<String> {
    let candidates = [
        default_model.trim(),
        "zai-glm-5-3-flash",
        "zai-glm-5-3",
        "zai-glm-5-4",
        "codestral-latest",
    ];
    let mut seen = HashSet::new();
    let mut list = Vec::with_capacity(candidates.len());
    for item in candidates {
        if !item.is_empty() && seen.insert(item.to_ascii_lowercase()) {
            list.push(item.to_string());
        }
    }
    list
}

#[cfg(test)]
mod tests {
    use super::{
        EffortTier, effective_temperature, is_unsupported_effort_value,
        is_unsupported_reasoning_param, mark_model_allowed_efforts, mark_model_effort_unsupported,
        parse_supported_efforts_from_error, pick_effort_with_fallback, resolve_effort_for_model,
    };

    #[test]
    fn temperature_is_finite_and_bounded_for_every_provider() {
        assert_eq!(effective_temperature("other", f64::NAN), 0.7);
        assert_eq!(effective_temperature("other", f64::INFINITY), 0.7);
        assert_eq!(effective_temperature("other", -1.0), 0.0);
        assert_eq!(effective_temperature("other", 3.0), 2.0);
        assert_eq!(effective_temperature("subq-savant-large", f64::NAN), 1.0);
    }

    #[test]
    fn effort_fallback_rounds_up_to_closest_higher_tier_then_downward() {
        // Medium unsupported -> rounds UP to high (closest higher tier).
        assert_eq!(
            pick_effort_with_fallback(EffortTier::Medium, &[EffortTier::Low, EffortTier::High]),
            Some(EffortTier::High)
        );
        // Low unsupported -> rounds UP to medium.
        assert_eq!(
            pick_effort_with_fallback(EffortTier::Low, &[EffortTier::Medium, EffortTier::High]),
            Some(EffortTier::Medium)
        );
        // Max unsupported and no higher tier -> falls back down to high.
        assert_eq!(
            pick_effort_with_fallback(
                EffortTier::Max,
                &[EffortTier::Low, EffortTier::Medium, EffortTier::High]
            ),
            Some(EffortTier::High)
        );
        // Exact match preserved.
        assert_eq!(
            pick_effort_with_fallback(EffortTier::Medium, &[EffortTier::Medium, EffortTier::High]),
            Some(EffortTier::Medium)
        );
        assert_eq!(pick_effort_with_fallback(EffortTier::High, &[]), None);
    }

    #[test]
    fn parses_advertised_supported_efforts_from_provider_error() {
        let msg = "Unsupported value: 'medium' for reasoning.effort. Supported values are: 'low' and 'high'.";
        assert_eq!(
            parse_supported_efforts_from_error(msg),
            vec![EffortTier::Low, EffortTier::High]
        );
        let msg2 = "Invalid value for reasoning_effort: must be one of [minimal, high, xhigh]";
        assert_eq!(
            parse_supported_efforts_from_error(msg2),
            vec![EffortTier::Minimal, EffortTier::High, EffortTier::XHigh]
        );
    }

    #[test]
    fn distinguishes_effort_value_errors_from_unknown_parameter_errors() {
        assert!(is_unsupported_effort_value(
            400,
            "Unsupported value: 'medium' for reasoning.effort. Supported values are: 'low' and 'high'.",
            "medium"
        ));
        assert!(is_unsupported_effort_value(
            422,
            "reasoning.effort 'medium' is not supported for this model",
            "medium"
        ));
        assert!(!is_unsupported_effort_value(
            400,
            "Unknown parameter: 'reasoning_effort'.",
            "medium"
        ));
        assert!(is_unsupported_reasoning_param(
            400,
            "Unknown parameter: 'reasoning_effort'."
        ));
        assert!(!is_unsupported_effort_value(
            400,
            "Unsupported parameter: 'reasoning_effort' is not supported with this model.",
            "medium"
        ));
        assert!(!is_unsupported_effort_value(
            400,
            "extra_forbidden: reasoning_effort",
            "medium"
        ));
    }

    #[test]
    fn resolve_effort_caches_unsupported_and_advertised_tiers() {
        let base = "https://effort-cache-unit.invalid/v1";
        let model = "unit-model-tier-fallback";
        assert_eq!(
            resolve_effort_for_model(base, model, "medium", true),
            Some("medium")
        );
        assert_eq!(
            resolve_effort_for_model(base, model, "max", true),
            Some("xhigh")
        );
        assert_eq!(
            resolve_effort_for_model(base, model, "max", false),
            Some("max")
        );

        // Rejecting medium on this model rounds medium up to high.
        mark_model_effort_unsupported(base, model, EffortTier::Medium);
        assert_eq!(
            resolve_effort_for_model(base, model, "medium", true),
            Some("high")
        );

        // Explicitly advertising only low + high clamps xhigh/max down to high,
        // and still rounds medium up to high.
        mark_model_allowed_efforts(base, model, &[EffortTier::Low, EffortTier::High]);
        assert_eq!(
            resolve_effort_for_model(base, model, "medium", true),
            Some("high")
        );
        assert_eq!(
            resolve_effort_for_model(base, model, "max", true),
            Some("high")
        );
        assert_eq!(
            resolve_effort_for_model(base, model, "low", true),
            Some("low")
        );
    }
}
