use regex::Regex;
use std::collections::HashSet;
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
static NO_STREAM_OPTIONS_CACHE: LazyLock<Mutex<HashSet<(String, String)>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));
static NO_TEMPERATURE_CACHE: LazyLock<Mutex<HashSet<(String, String)>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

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
    use super::effective_temperature;

    #[test]
    fn temperature_is_finite_and_bounded_for_every_provider() {
        assert_eq!(effective_temperature("other", f64::NAN), 0.7);
        assert_eq!(effective_temperature("other", f64::INFINITY), 0.7);
        assert_eq!(effective_temperature("other", -1.0), 0.0);
        assert_eq!(effective_temperature("other", 3.0), 2.0);
        assert_eq!(effective_temperature("subq-savant-large", f64::NAN), 1.0);
    }
}
