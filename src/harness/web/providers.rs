//! Multi-provider web search engine.
//!
//! Supports 15 search backends under one unified `web_search` contract:
//! - Dedicated Search APIs: Tavily, Exa, Brave, Perplexity, Kagi, Firecrawl,
//!   Jina, SearXNG (self-hosted), Ollama Web Search
//! - Cross-provider LLM-backed grounded search side-calls: OpenAI/ChatGPT
//!   Responses (`web_search`), Anthropic (`web_search_20250305`), Google Gemini
//!   (`google_search`)
//! - Keyless zero-config fallbacks: DuckDuckGo (HTML + Lite), Bing RSS, Wikipedia
//!
//! Features automatic credential-based provider chaining (`auto`), custom
//! priority ordering & exclusions, per-provider hard timeouts, and circuit-
//! breaker cooldowns for rate-limited or misconfigured backends.

use crate::harness::registry::ToolContext;
use crate::harness::web::html::{decode_html_entities, strip_html_text};
use crate::harness::web::{
    FetchPolicy, WebRuntimeConfig, http_get_safe, http_post_form_safe, http_post_json_safe,
    normalize_web_url, percent_decode,
};
use quick_xml::Reader;
use quick_xml::events::Event;
use reqwest::Url;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const SEARCH_PROVIDER_TIMEOUT: Duration = Duration::from_secs(12);
const COOLDOWN_RATE_LIMIT: Duration = Duration::from_secs(60);
const COOLDOWN_AUTH_ERROR: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SearchProviderId {
    Tavily,
    Exa,
    Brave,
    Perplexity,
    Kagi,
    Firecrawl,
    Jina,
    Searxng,
    Ollama,
    OpenAi,
    Anthropic,
    Gemini,
    DuckDuckGo,
    Bing,
    Wikipedia,
}

impl SearchProviderId {
    pub const DEFAULT_ORDER: &'static [Self] = &[
        Self::Tavily,
        Self::Exa,
        Self::Brave,
        Self::Perplexity,
        Self::Kagi,
        Self::Firecrawl,
        Self::Jina,
        Self::Searxng,
        Self::Ollama,
        Self::OpenAi,
        Self::Anthropic,
        Self::Gemini,
        Self::DuckDuckGo,
        Self::Bing,
        Self::Wikipedia,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tavily => "tavily",
            Self::Exa => "exa",
            Self::Brave => "brave",
            Self::Perplexity => "perplexity",
            Self::Kagi => "kagi",
            Self::Firecrawl => "firecrawl",
            Self::Jina => "jina",
            Self::Searxng => "searxng",
            Self::Ollama => "ollama",
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
            Self::DuckDuckGo => "duckduckgo",
            Self::Bing => "bing",
            Self::Wikipedia => "wikipedia",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Tavily => "Tavily",
            Self::Exa => "Exa",
            Self::Brave => "Brave",
            Self::Perplexity => "Perplexity",
            Self::Kagi => "Kagi",
            Self::Firecrawl => "Firecrawl",
            Self::Jina => "Jina",
            Self::Searxng => "SearXNG",
            Self::Ollama => "Ollama",
            Self::OpenAi => "OpenAI",
            Self::Anthropic => "Anthropic",
            Self::Gemini => "Gemini",
            Self::DuckDuckGo => "DuckDuckGo",
            Self::Bing => "Bing",
            Self::Wikipedia => "Wikipedia",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "tavily" => Some(Self::Tavily),
            "exa" => Some(Self::Exa),
            "brave" => Some(Self::Brave),
            "perplexity" | "pplx" => Some(Self::Perplexity),
            "kagi" => Some(Self::Kagi),
            "firecrawl" => Some(Self::Firecrawl),
            "jina" => Some(Self::Jina),
            "searxng" | "searx" => Some(Self::Searxng),
            "ollama" => Some(Self::Ollama),
            "openai" | "codex" | "chatgpt" => Some(Self::OpenAi),
            "anthropic" | "claude" => Some(Self::Anthropic),
            "gemini" | "google" => Some(Self::Gemini),
            "duckduckgo" | "ddg" => Some(Self::DuckDuckGo),
            "bing" => Some(Self::Bing),
            "wikipedia" | "wiki" => Some(Self::Wikipedia),
            _ => None,
        }
    }

    /// Whether credentials/configuration exist for this provider in `cfg`.
    pub fn is_available(self, cfg: &WebRuntimeConfig) -> bool {
        match self {
            Self::Tavily => !cfg.tavily_api_key.trim().is_empty(),
            Self::Exa => !cfg.exa_api_key.trim().is_empty(),
            Self::Brave => !cfg.brave_api_key.trim().is_empty(),
            Self::Perplexity => !cfg.perplexity_api_key.trim().is_empty(),
            Self::Kagi => !cfg.kagi_api_key.trim().is_empty(),
            Self::Firecrawl => !cfg.firecrawl_api_key.trim().is_empty(),
            Self::Jina => !cfg.jina_api_key.trim().is_empty(),
            Self::Searxng => !cfg.searxng_endpoint.trim().is_empty(),
            Self::Ollama => !cfg.ollama_api_key.trim().is_empty(),
            Self::OpenAi => !cfg.openai_search_token.trim().is_empty(),
            Self::Anthropic => !cfg.anthropic_api_key.trim().is_empty(),
            Self::Gemini => !cfg.gemini_api_key.trim().is_empty(),
            Self::DuckDuckGo | Self::Bing | Self::Wikipedia => true,
        }
    }

    pub fn is_keyless(self) -> bool {
        matches!(self, Self::DuckDuckGo | Self::Bing | Self::Wikipedia)
    }
}

/// Lists every provider that currently has credentials/config active (plus keyless).
pub fn configured_provider_summary(cfg: &WebRuntimeConfig) -> Vec<SearchProviderId> {
    SearchProviderId::DEFAULT_ORDER
        .iter()
        .copied()
        .filter(|p| !p.is_keyless() && p.is_available(cfg))
        .collect()
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub title: String,
    pub url: String,
    pub snippet: String,
    pub published: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SearchOutcome {
    pub provider: SearchProviderId,
    pub answer: Option<String>,
    pub hits: Vec<SearchHit>,
}

#[derive(Debug, Clone)]
pub struct SearchQuery<'a> {
    pub query: &'a str,
    pub domains: &'a [String],
    pub exclude_domains: &'a [String],
    pub max_results: usize,
    pub recency: Option<&'a str>,
    pub provider_override: Option<SearchProviderId>,
}

#[derive(Debug)]
struct ProviderFailure {
    message: String,
    cooldown: Option<Duration>,
}

impl ProviderFailure {
    fn plain(msg: impl Into<String>) -> Self {
        Self {
            message: msg.into(),
            cooldown: None,
        }
    }

    fn status(provider: &str, status: u16) -> Self {
        let cooldown = match status {
            401 | 403 => Some(COOLDOWN_AUTH_ERROR),
            429 | 202 => Some(COOLDOWN_RATE_LIMIT),
            _ => None,
        };
        Self {
            message: format!("{provider} returned HTTP {status}"),
            cooldown,
        }
    }
}

fn provider_cooldowns() -> &'static Mutex<HashMap<SearchProviderId, Instant>> {
    static MAP: OnceLock<Mutex<HashMap<SearchProviderId, Instant>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn is_in_cooldown(id: SearchProviderId) -> bool {
    let mut map = provider_cooldowns()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    map.retain(|_, until| *until > now);
    map.get(&id).is_some_and(|until| *until > now)
}

fn record_cooldown(id: SearchProviderId, duration: Duration) {
    let mut map = provider_cooldowns()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    map.insert(id, Instant::now() + duration);
}

#[cfg(test)]
pub(crate) fn clear_cooldowns_for_test() {
    provider_cooldowns()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// Computes the ordered provider chain for a search call, honoring per-call
/// override, configured preferred provider, custom `WEB_SEARCH_ORDER`,
/// `WEB_SEARCH_EXCLUDE`, credential availability, and circuit-breaker cooldowns.
pub fn resolve_provider_chain(
    cfg: &WebRuntimeConfig,
    override_provider: Option<SearchProviderId>,
    domains: &[String],
) -> Vec<SearchProviderId> {
    let excluded: HashSet<SearchProviderId> = cfg
        .exclude
        .iter()
        .filter_map(|s| SearchProviderId::parse(s))
        .collect();

    let mut ordered: Vec<SearchProviderId> = Vec::new();
    let mut push_unique = |id: SearchProviderId, force: bool| {
        if ordered.contains(&id) {
            return;
        }
        if !force && excluded.contains(&id) {
            return;
        }
        if !id.is_available(cfg) {
            return;
        }
        if !force && is_in_cooldown(id) {
            return;
        }
        if id == SearchProviderId::Wikipedia
            && !force
            && !domains.is_empty()
            && !domains
                .iter()
                .any(|d| d.to_ascii_lowercase().contains("wikipedia.org"))
        {
            return;
        }
        ordered.push(id);
    };

    if let Some(p) = override_provider {
        push_unique(p, true);
    }
    if let Some(pref) = SearchProviderId::parse(&cfg.preferred_provider) {
        push_unique(pref, false);
    }
    for custom in &cfg.order {
        if let Some(id) = SearchProviderId::parse(custom) {
            push_unique(id, false);
        }
    }
    for &id in SearchProviderId::DEFAULT_ORDER {
        push_unique(id, false);
    }

    // If every keyless fallback happened to be in cooldown, keep DuckDuckGo + Bing
    // as a final safety net so search never silently has an empty chain.
    if ordered.is_empty() {
        for fallback in [SearchProviderId::DuckDuckGo, SearchProviderId::Bing] {
            if !excluded.contains(&fallback) {
                ordered.push(fallback);
            }
        }
    }
    ordered
}

fn clean_domain(raw: &str) -> Option<String> {
    let d = raw
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    (!d.is_empty() && !d.contains(char::is_whitespace)).then_some(d)
}

pub(crate) fn build_scoped_query(
    query: &str,
    domains: &[String],
    exclude_domains: &[String],
) -> String {
    let mut parts = vec![query.trim().to_string()];
    let inc: Vec<String> = domains
        .iter()
        .filter_map(|d| clean_domain(d))
        .take(5)
        .collect();
    if inc.len() == 1 {
        parts.push(format!("site:{}", inc[0]));
    } else if inc.len() > 1 {
        let joined = inc
            .iter()
            .map(|d| format!("site:{d}"))
            .collect::<Vec<_>>()
            .join(" OR ");
        parts.push(format!("({joined})"));
    }
    for exc in exclude_domains
        .iter()
        .filter_map(|d| clean_domain(d))
        .take(5)
    {
        parts.push(format!("-site:{exc}"));
    }
    parts.join(" ")
}

pub(crate) fn dedupe_hits(hits: Vec<SearchHit>, limit: usize) -> Vec<SearchHit> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for hit in hits {
        let norm = hit.url.trim().trim_end_matches('/').to_ascii_lowercase();
        if norm.is_empty() || !seen.insert(norm) {
            continue;
        }
        out.push(hit);
        if out.len() >= limit {
            break;
        }
    }
    out
}

/// Runs the multi-provider search fallback chain with hard per-provider timeouts
/// and circuit-breaker cooldowns.
pub(super) async fn execute_search_chain(
    q: &SearchQuery<'_>,
    ctx: &ToolContext,
) -> Result<SearchOutcome, String> {
    let chain = resolve_provider_chain(&ctx.web, q.provider_override, q.domains);
    let mut errors: Vec<String> = Vec::new();

    for provider in chain {
        if let Err(e) = ctx.ensure_active("web_search") {
            return Err(e.to_string());
        }
        let mut scoped_ctx = ctx.clone();
        let cap = Instant::now() + SEARCH_PROVIDER_TIMEOUT;
        if cap < scoped_ctx.deadline {
            scoped_ctx.deadline = cap;
        }
        match run_single_provider(provider, q, &scoped_ctx, FetchPolicy::production()).await {
            Ok(outcome) if !outcome.hits.is_empty() || outcome.answer.is_some() => {
                return Ok(outcome);
            }
            Ok(_) => {
                errors.push(format!("{}: no results", provider.as_str()));
            }
            Err(fail) => {
                if let Err(e) = ctx.ensure_active("web_search") {
                    return Err(e.to_string());
                }
                if let Some(cd) = fail.cooldown {
                    record_cooldown(provider, cd);
                }
                errors.push(format!("{}: {}", provider.as_str(), fail.message));
            }
        }
    }

    Err(format!(
        "web_search could not retrieve results for {:?} ({})",
        q.query,
        errors.join("; ")
    ))
}

async fn run_single_provider(
    provider: SearchProviderId,
    q: &SearchQuery<'_>,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Result<SearchOutcome, ProviderFailure> {
    let cfg = &ctx.web;
    match provider {
        SearchProviderId::Tavily => search_tavily(cfg.tavily_api_key.trim(), q, ctx, policy).await,
        SearchProviderId::Exa => search_exa(cfg.exa_api_key.trim(), q, ctx, policy).await,
        SearchProviderId::Brave => search_brave(cfg.brave_api_key.trim(), q, ctx, policy).await,
        SearchProviderId::Perplexity => {
            search_perplexity(cfg.perplexity_api_key.trim(), q, ctx, policy).await
        }
        SearchProviderId::Kagi => search_kagi(cfg.kagi_api_key.trim(), q, ctx, policy).await,
        SearchProviderId::Firecrawl => {
            search_firecrawl(cfg.firecrawl_api_key.trim(), q, ctx, policy).await
        }
        SearchProviderId::Jina => search_jina(cfg.jina_api_key.trim(), q, ctx, policy).await,
        SearchProviderId::Searxng => {
            search_searxng(cfg.searxng_endpoint.trim(), q, ctx, policy).await
        }
        SearchProviderId::Ollama => search_ollama(cfg.ollama_api_key.trim(), q, ctx, policy).await,
        SearchProviderId::OpenAi => {
            search_openai_responses(
                &cfg.openai_search_base_url,
                cfg.openai_search_token.trim(),
                &cfg.openai_search_model,
                q,
                ctx,
                policy,
            )
            .await
        }
        SearchProviderId::Anthropic => {
            search_anthropic(cfg.anthropic_api_key.trim(), q, ctx, policy).await
        }
        SearchProviderId::Gemini => search_gemini(cfg.gemini_api_key.trim(), q, ctx, policy).await,
        SearchProviderId::DuckDuckGo => search_duckduckgo(q, ctx, policy).await,
        SearchProviderId::Bing => search_bing_rss(q, ctx, policy).await,
        SearchProviderId::Wikipedia => search_wikipedia(q, ctx, policy).await,
    }
}

// ===== Individual Provider Adapters =====

async fn search_tavily(
    api_key: &str,
    q: &SearchQuery<'_>,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Result<SearchOutcome, ProviderFailure> {
    let url = Url::parse("https://api.tavily.com/search")
        .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    let mut payload = json!({
        "api_key": api_key,
        "query": q.query,
        "search_depth": "basic",
        "max_results": q.max_results,
        "include_answer": true,
    });
    if !q.domains.is_empty() {
        payload["include_domains"] = json!(q.domains);
    }
    if !q.exclude_domains.is_empty() {
        payload["exclude_domains"] = json!(q.exclude_domains);
    }
    if let Some(r) = q.recency {
        payload["time_range"] = json!(r);
    }
    let resp = http_post_json_safe(&url, &payload, &[], ctx, policy)
        .await
        .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    if resp.status != 200 {
        return Err(ProviderFailure::status("tavily", resp.status));
    }
    let val: Value =
        serde_json::from_slice(&resp.body).map_err(|e| ProviderFailure::plain(e.to_string()))?;
    Ok(parse_tavily_response(&val, q.max_results))
}

pub(crate) fn parse_tavily_response(val: &Value, max_results: usize) -> SearchOutcome {
    let answer = val.get("answer").and_then(Value::as_str).map(str::to_owned);
    let mut hits = Vec::new();
    if let Some(results) = val.get("results").and_then(Value::as_array) {
        for item in results {
            let Some(u) = item
                .get("url")
                .and_then(Value::as_str)
                .and_then(normalize_web_url)
            else {
                continue;
            };
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .map(strip_html_text)
                .unwrap_or_default();
            let snippet = item
                .get("content")
                .and_then(Value::as_str)
                .map(strip_html_text)
                .unwrap_or_default();
            let published = item
                .get("published_date")
                .and_then(Value::as_str)
                .map(str::to_owned);
            hits.push(SearchHit {
                title,
                url: u,
                snippet,
                published,
            });
        }
    }
    SearchOutcome {
        provider: SearchProviderId::Tavily,
        answer,
        hits: dedupe_hits(hits, max_results),
    }
}

async fn search_exa(
    api_key: &str,
    q: &SearchQuery<'_>,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Result<SearchOutcome, ProviderFailure> {
    let url = Url::parse("https://api.exa.ai/search")
        .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    let mut payload = json!({
        "query": q.query,
        "type": "auto",
        "numResults": q.max_results,
        "contents": {
            "highlights": { "numSentences": 3, "highlightsPerUrl": 2 }
        }
    });
    if !q.domains.is_empty() {
        payload["includeDomains"] = json!(q.domains);
    }
    if !q.exclude_domains.is_empty() {
        payload["excludeDomains"] = json!(q.exclude_domains);
    }
    if let Some(days) = match q.recency {
        Some("day") => Some(1),
        Some("week") => Some(7),
        Some("month") => Some(30),
        Some("year") => Some(365),
        _ => None,
    } {
        let since = (chrono::Utc::now() - chrono::Duration::days(days))
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string();
        payload["startPublishedDate"] = json!(since);
    }
    let resp = http_post_json_safe(&url, &payload, &[("x-api-key", api_key)], ctx, policy)
        .await
        .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    if resp.status != 200 {
        return Err(ProviderFailure::status("exa", resp.status));
    }
    let val: Value =
        serde_json::from_slice(&resp.body).map_err(|e| ProviderFailure::plain(e.to_string()))?;
    Ok(parse_exa_response(&val, q.max_results))
}

pub(crate) fn parse_exa_response(val: &Value, max_results: usize) -> SearchOutcome {
    let mut hits = Vec::new();
    if let Some(results) = val.get("results").and_then(Value::as_array) {
        for item in results {
            let Some(u) = item
                .get("url")
                .and_then(Value::as_str)
                .and_then(normalize_web_url)
            else {
                continue;
            };
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .map(strip_html_text)
                .unwrap_or_default();
            let snippet = item
                .get("highlights")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(strip_html_text)
                        .collect::<Vec<_>>()
                        .join(" … ")
                })
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    item.get("text")
                        .and_then(Value::as_str)
                        .map(|s| strip_html_text(&s.chars().take(400).collect::<String>()))
                })
                .unwrap_or_default();
            let published = item
                .get("publishedDate")
                .and_then(Value::as_str)
                .map(str::to_owned);
            hits.push(SearchHit {
                title,
                url: u,
                snippet,
                published,
            });
        }
    }
    SearchOutcome {
        provider: SearchProviderId::Exa,
        answer: None,
        hits: dedupe_hits(hits, max_results),
    }
}

async fn search_brave(
    api_key: &str,
    q: &SearchQuery<'_>,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Result<SearchOutcome, ProviderFailure> {
    let scoped = build_scoped_query(q.query, q.domains, q.exclude_domains);
    let mut url = Url::parse("https://api.search.brave.com/res/v1/web/search")
        .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("q", &scoped);
        qp.append_pair("count", &q.max_results.to_string());
        if let Some(freshness) = match q.recency {
            Some("day") => Some("pd"),
            Some("week") => Some("pw"),
            Some("month") => Some("pm"),
            Some("year") => Some("py"),
            _ => None,
        } {
            qp.append_pair("freshness", freshness);
        }
    }
    let resp = http_get_safe(
        &url,
        "application/json",
        &[("X-Subscription-Token", api_key)],
        ctx,
        policy,
    )
    .await
    .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    if resp.status != 200 {
        return Err(ProviderFailure::status("brave", resp.status));
    }
    let val: Value =
        serde_json::from_slice(&resp.body).map_err(|e| ProviderFailure::plain(e.to_string()))?;
    let mut hits = Vec::new();
    if let Some(results) = val
        .get("web")
        .and_then(|w| w.get("results"))
        .and_then(Value::as_array)
    {
        for item in results {
            let Some(u) = item
                .get("url")
                .and_then(Value::as_str)
                .and_then(normalize_web_url)
            else {
                continue;
            };
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .map(strip_html_text)
                .unwrap_or_default();
            let snippet = item
                .get("description")
                .and_then(Value::as_str)
                .map(strip_html_text)
                .unwrap_or_default();
            let published = item.get("age").and_then(Value::as_str).map(str::to_owned);
            hits.push(SearchHit {
                title,
                url: u,
                snippet,
                published,
            });
        }
    }
    Ok(SearchOutcome {
        provider: SearchProviderId::Brave,
        answer: None,
        hits: dedupe_hits(hits, q.max_results),
    })
}

async fn search_perplexity(
    api_key: &str,
    q: &SearchQuery<'_>,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Result<SearchOutcome, ProviderFailure> {
    let url = Url::parse("https://api.perplexity.ai/search")
        .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    let auth = format!("Bearer {api_key}");
    let mut payload = json!({
        "query": q.query,
        "max_results": q.max_results,
    });
    if !q.domains.is_empty() {
        payload["search_domain_filter"] = json!(q.domains);
    }
    if let Some(r) = q.recency {
        payload["search_recency_filter"] = json!(r);
    }
    let resp = http_post_json_safe(
        &url,
        &payload,
        &[("Authorization", auth.as_str())],
        ctx,
        policy,
    )
    .await
    .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    if resp.status != 200 {
        return Err(ProviderFailure::status("perplexity", resp.status));
    }
    let val: Value =
        serde_json::from_slice(&resp.body).map_err(|e| ProviderFailure::plain(e.to_string()))?;
    Ok(parse_perplexity_response(&val, q.max_results))
}

pub(crate) fn parse_perplexity_response(val: &Value, max_results: usize) -> SearchOutcome {
    let mut hits = Vec::new();
    if let Some(results) = val.get("results").and_then(Value::as_array) {
        for item in results {
            let Some(u) = item
                .get("url")
                .and_then(Value::as_str)
                .and_then(normalize_web_url)
            else {
                continue;
            };
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .map(strip_html_text)
                .unwrap_or_default();
            let snippet = item
                .get("snippet")
                .and_then(Value::as_str)
                .map(strip_html_text)
                .unwrap_or_default();
            let published = item.get("date").and_then(Value::as_str).map(str::to_owned);
            hits.push(SearchHit {
                title,
                url: u,
                snippet,
                published,
            });
        }
    }
    SearchOutcome {
        provider: SearchProviderId::Perplexity,
        answer: None,
        hits: dedupe_hits(hits, max_results),
    }
}

async fn search_kagi(
    api_key: &str,
    q: &SearchQuery<'_>,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Result<SearchOutcome, ProviderFailure> {
    let scoped = build_scoped_query(q.query, q.domains, q.exclude_domains);
    let mut url = Url::parse("https://kagi.com/api/v0/search")
        .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("q", &scoped);
        qp.append_pair("limit", &q.max_results.to_string());
    }
    let auth = format!("Bot {api_key}");
    let resp = http_get_safe(
        &url,
        "application/json",
        &[("Authorization", auth.as_str())],
        ctx,
        policy,
    )
    .await
    .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    if resp.status != 200 {
        return Err(ProviderFailure::status("kagi", resp.status));
    }
    let val: Value =
        serde_json::from_slice(&resp.body).map_err(|e| ProviderFailure::plain(e.to_string()))?;
    Ok(parse_kagi_response(&val, q.max_results))
}

pub(crate) fn parse_kagi_response(val: &Value, max_results: usize) -> SearchOutcome {
    let mut hits = Vec::new();
    if let Some(arr) = val.get("data").and_then(Value::as_array) {
        for item in arr {
            if item.get("t").and_then(Value::as_u64) != Some(0) {
                continue;
            }
            let Some(u) = item
                .get("url")
                .and_then(Value::as_str)
                .and_then(normalize_web_url)
            else {
                continue;
            };
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .map(strip_html_text)
                .unwrap_or_default();
            let snippet = item
                .get("snippet")
                .and_then(Value::as_str)
                .map(strip_html_text)
                .unwrap_or_default();
            let published = item
                .get("published")
                .and_then(Value::as_str)
                .map(str::to_owned);
            hits.push(SearchHit {
                title,
                url: u,
                snippet,
                published,
            });
        }
    }
    SearchOutcome {
        provider: SearchProviderId::Kagi,
        answer: None,
        hits: dedupe_hits(hits, max_results),
    }
}

async fn search_firecrawl(
    api_key: &str,
    q: &SearchQuery<'_>,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Result<SearchOutcome, ProviderFailure> {
    let scoped = build_scoped_query(q.query, q.domains, q.exclude_domains);
    let url = Url::parse("https://api.firecrawl.dev/v1/search")
        .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    let auth = format!("Bearer {api_key}");
    let payload = json!({
        "query": scoped,
        "limit": q.max_results,
    });
    let resp = http_post_json_safe(
        &url,
        &payload,
        &[("Authorization", auth.as_str())],
        ctx,
        policy,
    )
    .await
    .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    if resp.status != 200 {
        return Err(ProviderFailure::status("firecrawl", resp.status));
    }
    let val: Value =
        serde_json::from_slice(&resp.body).map_err(|e| ProviderFailure::plain(e.to_string()))?;
    let mut hits = Vec::new();
    if let Some(arr) = val.get("data").and_then(Value::as_array) {
        for item in arr {
            let Some(u) = item
                .get("url")
                .and_then(Value::as_str)
                .and_then(normalize_web_url)
            else {
                continue;
            };
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .map(strip_html_text)
                .unwrap_or_default();
            let snippet = item
                .get("description")
                .or_else(|| item.get("markdown"))
                .and_then(Value::as_str)
                .map(|s| strip_html_text(&s.chars().take(400).collect::<String>()))
                .unwrap_or_default();
            hits.push(SearchHit {
                title,
                url: u,
                snippet,
                published: None,
            });
        }
    }
    Ok(SearchOutcome {
        provider: SearchProviderId::Firecrawl,
        answer: None,
        hits: dedupe_hits(hits, q.max_results),
    })
}

async fn search_jina(
    api_key: &str,
    q: &SearchQuery<'_>,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Result<SearchOutcome, ProviderFailure> {
    let scoped = build_scoped_query(q.query, q.domains, q.exclude_domains);
    let mut url =
        Url::parse("https://s.jina.ai/").map_err(|e| ProviderFailure::plain(e.to_string()))?;
    url.query_pairs_mut().append_pair("q", &scoped);
    let auth = format!("Bearer {api_key}");
    let resp = http_get_safe(
        &url,
        "application/json",
        &[("Authorization", auth.as_str())],
        ctx,
        policy,
    )
    .await
    .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    if resp.status != 200 {
        return Err(ProviderFailure::status("jina", resp.status));
    }
    let val: Value =
        serde_json::from_slice(&resp.body).map_err(|e| ProviderFailure::plain(e.to_string()))?;
    let mut hits = Vec::new();
    if let Some(arr) = val.get("data").and_then(Value::as_array) {
        for item in arr {
            let Some(u) = item
                .get("url")
                .and_then(Value::as_str)
                .and_then(normalize_web_url)
            else {
                continue;
            };
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .map(strip_html_text)
                .unwrap_or_default();
            let snippet = item
                .get("description")
                .or_else(|| item.get("content"))
                .and_then(Value::as_str)
                .map(|s| strip_html_text(&s.chars().take(400).collect::<String>()))
                .unwrap_or_default();
            hits.push(SearchHit {
                title,
                url: u,
                snippet,
                published: None,
            });
        }
    }
    Ok(SearchOutcome {
        provider: SearchProviderId::Jina,
        answer: None,
        hits: dedupe_hits(hits, q.max_results),
    })
}

async fn search_searxng(
    endpoint: &str,
    q: &SearchQuery<'_>,
    ctx: &ToolContext,
    _policy: FetchPolicy,
) -> Result<SearchOutcome, ProviderFailure> {
    let base = endpoint.trim().trim_end_matches('/');
    let mut url = Url::parse(&format!("{base}/search"))
        .map_err(|e| ProviderFailure::plain(format!("invalid SearXNG endpoint: {e}")))?;
    let scoped = build_scoped_query(q.query, q.domains, q.exclude_domains);
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("format", "json");
        qp.append_pair("q", &scoped);
        if let Some(range) = q.recency {
            qp.append_pair("time_range", range);
        }
    }
    // User-configured self-hosted SearXNG may live on localhost or LAN.
    let resp = http_get_safe(
        &url,
        "application/json",
        &[],
        ctx,
        FetchPolicy::allow_user_configured_endpoint(),
    )
    .await
    .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    if resp.status != 200 {
        return Err(ProviderFailure::status("searxng", resp.status));
    }
    let val: Value =
        serde_json::from_slice(&resp.body).map_err(|e| ProviderFailure::plain(e.to_string()))?;
    Ok(parse_searxng_response(&val, q.max_results))
}

pub(crate) fn parse_searxng_response(val: &Value, max_results: usize) -> SearchOutcome {
    let mut hits = Vec::new();
    if let Some(arr) = val.get("results").and_then(Value::as_array) {
        for item in arr {
            let Some(u) = item
                .get("url")
                .and_then(Value::as_str)
                .and_then(normalize_web_url)
            else {
                continue;
            };
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .map(strip_html_text)
                .unwrap_or_default();
            let snippet = item
                .get("content")
                .and_then(Value::as_str)
                .map(strip_html_text)
                .unwrap_or_default();
            let published = item
                .get("publishedDate")
                .and_then(Value::as_str)
                .map(str::to_owned);
            hits.push(SearchHit {
                title,
                url: u,
                snippet,
                published,
            });
        }
    }
    SearchOutcome {
        provider: SearchProviderId::Searxng,
        answer: None,
        hits: dedupe_hits(hits, max_results),
    }
}

async fn search_ollama(
    api_key: &str,
    q: &SearchQuery<'_>,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Result<SearchOutcome, ProviderFailure> {
    let scoped = build_scoped_query(q.query, q.domains, q.exclude_domains);
    let url = Url::parse("https://ollama.com/api/web_search")
        .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    let auth = format!("Bearer {api_key}");
    let payload = json!({
        "query": scoped,
        "max_results": q.max_results,
    });
    let resp = http_post_json_safe(
        &url,
        &payload,
        &[("Authorization", auth.as_str())],
        ctx,
        policy,
    )
    .await
    .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    if resp.status != 200 {
        return Err(ProviderFailure::status("ollama", resp.status));
    }
    let val: Value =
        serde_json::from_slice(&resp.body).map_err(|e| ProviderFailure::plain(e.to_string()))?;
    let mut hits = Vec::new();
    if let Some(arr) = val.get("results").and_then(Value::as_array) {
        for item in arr {
            let Some(u) = item
                .get("url")
                .and_then(Value::as_str)
                .and_then(normalize_web_url)
            else {
                continue;
            };
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .map(strip_html_text)
                .unwrap_or_default();
            let snippet = item
                .get("content")
                .and_then(Value::as_str)
                .map(strip_html_text)
                .unwrap_or_default();
            hits.push(SearchHit {
                title,
                url: u,
                snippet,
                published: None,
            });
        }
    }
    Ok(SearchOutcome {
        provider: SearchProviderId::Ollama,
        answer: None,
        hits: dedupe_hits(hits, q.max_results),
    })
}

// ===== Cross-Provider LLM-Backed Grounded Search Side-Calls =====

async fn search_openai_responses(
    base_url: &str,
    token: &str,
    model: &str,
    q: &SearchQuery<'_>,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Result<SearchOutcome, ProviderFailure> {
    let base = if base_url.trim().is_empty() {
        crate::providers::auth::chatgpt::CHATGPT_API_BASE_URL
    } else {
        base_url.trim().trim_end_matches('/')
    };
    let url = Url::parse(&format!("{base}/responses"))
        .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    let effective_model = if model.trim().is_empty() {
        crate::providers::auth::chatgpt::DEFAULT_CHATGPT_MODEL
    } else {
        model.trim()
    };
    let scoped = build_scoped_query(q.query, q.domains, q.exclude_domains);
    let prompt = format!(
        "Search the web for: {scoped}\nReturn a concise factual summary with the most relevant facts, numbers, and source citations."
    );
    let codex = crate::providers::auth::chatgpt::is_codex_base(base);
    let payload = if codex {
        json!({
            "model": effective_model,
            "store": false,
            "stream": true,
            "include": ["web_search_call.action.sources"],
            "parallel_tool_calls": true,
            "tools": [{ "type": "web_search", "search_context_size": "high" }],
            "tool_choice": { "type": "web_search" },
            "instructions": "You are a helpful assistant with web search capabilities. Search the web to answer the user's question accurately and cite your sources.",
            "input": [{
                "type": "message",
                "role": "user",
                "content": [{ "type": "input_text", "text": prompt }],
            }],
        })
    } else {
        json!({
            "model": effective_model,
            "store": false,
            "stream": false,
            "tools": [{ "type": "web_search" }],
            "input": prompt,
        })
    };
    let auth = format!("Bearer {token}");
    let mut extra_headers: Vec<(&str, String)> = vec![("Authorization", auth.clone())];
    if codex {
        extra_headers.push(("Accept", "text/event-stream".to_string()));
        extra_headers.push((
            "originator",
            crate::providers::auth::chatgpt::CODEX_ORIGINATOR.to_string(),
        ));
        extra_headers.push((
            "version",
            crate::providers::auth::chatgpt::CODEX_CLIENT_VERSION.to_string(),
        ));
        if let Some(account_id) = crate::providers::auth::chatgpt::codex_account_id(token) {
            extra_headers.push(("chatgpt-account-id", account_id));
        }
        if let Some(residency) = crate::providers::auth::chatgpt::codex_residency(token) {
            extra_headers.push(("x-openai-internal-codex-residency", residency));
        }
        extra_headers.push(("x-codex-routing-hint", format!("model={effective_model}")));
    }
    let header_refs: Vec<(&str, &str)> = extra_headers
        .iter()
        .map(|(k, v)| (*k, v.as_str()))
        .collect();
    let resp = http_post_json_safe(&url, &payload, &header_refs, ctx, policy)
        .await
        .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    if resp.status != 200 {
        return Err(ProviderFailure::status("openai", resp.status));
    }
    let val: Value = if codex {
        parse_codex_search_sse(&resp.body).unwrap_or_else(|| {
            serde_json::from_slice(&resp.body).unwrap_or_else(|_| json!({ "output": [] }))
        })
    } else {
        serde_json::from_slice(&resp.body).map_err(|e| ProviderFailure::plain(e.to_string()))?
    };
    Ok(parse_openai_responses_search(&val, q.max_results))
}

/// Folds Codex Responses SSE events into the non-streaming shape parsed by
/// `parse_openai_responses_search`.
fn parse_codex_search_sse(body: &[u8]) -> Option<Value> {
    let text = std::str::from_utf8(body).ok()?;
    let mut output: Vec<Value> = Vec::new();
    for line in text.lines() {
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(event) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        match event.get("type").and_then(Value::as_str) {
            Some("response.output_item.done") => {
                if let Some(item) = event.get("item") {
                    output.push(item.clone());
                }
            }
            Some("response.completed" | "response.done") => {
                if let Some(items) = event["response"]["output"].as_array()
                    && !items.is_empty()
                {
                    output = items.clone();
                }
            }
            _ => {}
        }
    }
    (!output.is_empty()).then(|| json!({ "output": output }))
}

pub(crate) fn parse_openai_responses_search(val: &Value, max_results: usize) -> SearchOutcome {
    let mut answer_parts: Vec<String> = Vec::new();
    let mut hits: Vec<SearchHit> = Vec::new();

    if let Some(output) = val.get("output").and_then(Value::as_array) {
        for item in output {
            match item.get("type").and_then(Value::as_str) {
                Some("message") => {
                    if let Some(parts) = item.get("content").and_then(Value::as_array) {
                        for part in parts {
                            if let Some(t) = part.get("text").and_then(Value::as_str)
                                && !t.trim().is_empty()
                            {
                                answer_parts.push(t.trim().to_string());
                            }
                            if let Some(anns) = part.get("annotations").and_then(Value::as_array) {
                                for ann in anns {
                                    if ann.get("type").and_then(Value::as_str)
                                        == Some("url_citation")
                                        && let Some(u) = ann
                                            .get("url")
                                            .and_then(Value::as_str)
                                            .and_then(normalize_web_url)
                                    {
                                        let title = ann
                                            .get("title")
                                            .and_then(Value::as_str)
                                            .map(strip_html_text)
                                            .unwrap_or_default();
                                        hits.push(SearchHit {
                                            title,
                                            url: u,
                                            snippet: String::new(),
                                            published: None,
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
                Some("web_search_call") => {
                    if let Some(sources) = item
                        .get("action")
                        .and_then(|a| a.get("sources"))
                        .and_then(Value::as_array)
                    {
                        for src in sources {
                            if let Some(u) = src
                                .get("url")
                                .and_then(Value::as_str)
                                .and_then(normalize_web_url)
                            {
                                let title = src
                                    .get("title")
                                    .and_then(Value::as_str)
                                    .map(strip_html_text)
                                    .unwrap_or_default();
                                hits.push(SearchHit {
                                    title,
                                    url: u,
                                    snippet: String::new(),
                                    published: None,
                                });
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let answer = (!answer_parts.is_empty()).then(|| answer_parts.join("\n"));
    SearchOutcome {
        provider: SearchProviderId::OpenAi,
        answer,
        hits: dedupe_hits(hits, max_results),
    }
}

async fn search_anthropic(
    api_key: &str,
    q: &SearchQuery<'_>,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Result<SearchOutcome, ProviderFailure> {
    let url = Url::parse("https://api.anthropic.com/v1/messages")
        .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    let mut tool = json!({
        "type": "web_search_20250305",
        "name": "web_search",
        "max_uses": 3,
    });
    if !q.domains.is_empty() {
        tool["allowed_domains"] = json!(q.domains);
    } else if !q.exclude_domains.is_empty() {
        tool["blocked_domains"] = json!(q.exclude_domains);
    }
    let payload = json!({
        "model": "claude-haiku-4-5",
        "max_tokens": 1024,
        "tools": [tool],
        "messages": [{
            "role": "user",
            "content": format!("Search the web for: {}. Summarize key facts concisely.", q.query)
        }]
    });
    let resp = http_post_json_safe(
        &url,
        &payload,
        &[("x-api-key", api_key), ("anthropic-version", "2023-06-01")],
        ctx,
        policy,
    )
    .await
    .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    if resp.status != 200 {
        return Err(ProviderFailure::status("anthropic", resp.status));
    }
    let val: Value =
        serde_json::from_slice(&resp.body).map_err(|e| ProviderFailure::plain(e.to_string()))?;
    Ok(parse_anthropic_search(&val, q.max_results))
}

pub(crate) fn parse_anthropic_search(val: &Value, max_results: usize) -> SearchOutcome {
    let mut answer_parts: Vec<String> = Vec::new();
    let mut hits: Vec<SearchHit> = Vec::new();
    if let Some(content) = val.get("content").and_then(Value::as_array) {
        for block in content {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(t) = block.get("text").and_then(Value::as_str)
                        && !t.trim().is_empty()
                    {
                        answer_parts.push(t.trim().to_string());
                    }
                    if let Some(cits) = block.get("citations").and_then(Value::as_array) {
                        for c in cits {
                            if let Some(u) = c
                                .get("url")
                                .and_then(Value::as_str)
                                .and_then(normalize_web_url)
                            {
                                hits.push(SearchHit {
                                    title: c
                                        .get("title")
                                        .and_then(Value::as_str)
                                        .map(strip_html_text)
                                        .unwrap_or_default(),
                                    url: u,
                                    snippet: c
                                        .get("cited_text")
                                        .and_then(Value::as_str)
                                        .map(strip_html_text)
                                        .unwrap_or_default(),
                                    published: None,
                                });
                            }
                        }
                    }
                }
                Some("web_search_tool_result") => {
                    if let Some(items) = block.get("content").and_then(Value::as_array) {
                        for item in items {
                            if let Some(u) = item
                                .get("url")
                                .and_then(Value::as_str)
                                .and_then(normalize_web_url)
                            {
                                hits.push(SearchHit {
                                    title: item
                                        .get("title")
                                        .and_then(Value::as_str)
                                        .map(strip_html_text)
                                        .unwrap_or_default(),
                                    url: u,
                                    snippet: String::new(),
                                    published: item
                                        .get("page_age")
                                        .and_then(Value::as_str)
                                        .map(str::to_owned),
                                });
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let answer = (!answer_parts.is_empty()).then(|| answer_parts.join("\n"));
    SearchOutcome {
        provider: SearchProviderId::Anthropic,
        answer,
        hits: dedupe_hits(hits, max_results),
    }
}

async fn search_gemini(
    api_key: &str,
    q: &SearchQuery<'_>,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Result<SearchOutcome, ProviderFailure> {
    let scoped = build_scoped_query(q.query, q.domains, q.exclude_domains);
    let url = Url::parse(
        "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:generateContent",
    )
    .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    let payload = json!({
        "contents": [{
            "parts": [{
                "text": format!("Search the web for: {scoped}. Provide a concise factual summary.")
            }]
        }],
        "tools": [{ "google_search": {} }]
    });
    let resp = http_post_json_safe(&url, &payload, &[("x-goog-api-key", api_key)], ctx, policy)
        .await
        .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    if resp.status != 200 {
        return Err(ProviderFailure::status("gemini", resp.status));
    }
    let val: Value =
        serde_json::from_slice(&resp.body).map_err(|e| ProviderFailure::plain(e.to_string()))?;
    Ok(parse_gemini_search(&val, q.max_results))
}

pub(crate) fn parse_gemini_search(val: &Value, max_results: usize) -> SearchOutcome {
    let mut answer_parts: Vec<String> = Vec::new();
    let mut hits: Vec<SearchHit> = Vec::new();
    if let Some(cand) = val
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
    {
        if let Some(parts) = cand
            .get("content")
            .and_then(|c| c.get("parts"))
            .and_then(Value::as_array)
        {
            for p in parts {
                if let Some(t) = p.get("text").and_then(Value::as_str)
                    && !t.trim().is_empty()
                {
                    answer_parts.push(t.trim().to_string());
                }
            }
        }
        if let Some(chunks) = cand
            .get("groundingMetadata")
            .and_then(|g| g.get("groundingChunks"))
            .and_then(Value::as_array)
        {
            for chunk in chunks {
                if let Some(web) = chunk.get("web")
                    && let Some(u) = web
                        .get("uri")
                        .and_then(Value::as_str)
                        .and_then(normalize_web_url)
                {
                    hits.push(SearchHit {
                        title: web
                            .get("title")
                            .and_then(Value::as_str)
                            .map(strip_html_text)
                            .unwrap_or_default(),
                        url: u,
                        snippet: String::new(),
                        published: None,
                    });
                }
            }
        }
    }
    let answer = (!answer_parts.is_empty()).then(|| answer_parts.join("\n"));
    SearchOutcome {
        provider: SearchProviderId::Gemini,
        answer,
        hits: dedupe_hits(hits, max_results),
    }
}

// ===== Zero-Config Keyless Providers =====

/// Unwraps DuckDuckGo `/l/?uddg=...` redirect URLs into clean destination URLs.
pub(crate) fn unwrap_ddg_url(raw: &str) -> Option<String> {
    let decoded = decode_html_entities(raw.trim());
    let candidate = if decoded.starts_with("//") {
        format!("https:{decoded}")
    } else if decoded.starts_with('/') {
        format!("https://duckduckgo.com{decoded}")
    } else {
        decoded
    };
    let parsed = Url::parse(&candidate).ok()?;
    if parsed
        .host_str()
        .is_some_and(|h| h.ends_with("duckduckgo.com"))
        && parsed.path().starts_with("/l/")
    {
        for (k, v) in parsed.query_pairs() {
            if k == "uddg" {
                let target = if v.contains('%') {
                    percent_decode(&v)
                } else {
                    v.into_owned()
                };
                return normalize_web_url(&target);
            }
        }
        return None;
    }
    normalize_web_url(parsed.as_str())
}

fn extract_attr_from_tag(tag: &str, attr: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let needle = format!("{attr}=");
    let start = lower.find(&needle)? + needle.len();
    let rest = tag[start..].trim_start();
    if let Some(q) = rest.as_bytes().first().copied()
        && (q == b'"' || q == b'\'')
    {
        let end = rest[1..].find(q as char)?;
        return Some(rest[1..1 + end].to_string());
    }
    let end = rest
        .find(|c: char| c.is_whitespace() || c == '>')
        .unwrap_or(rest.len());
    Some(rest[..end].to_string())
}

/// Parses organic results from DuckDuckGo's HTML or Lite endpoints.
pub(crate) fn parse_ddg_html_results(html: &str, max_results: usize) -> Vec<SearchHit> {
    let mut hits = Vec::new();
    let lower = html.to_ascii_lowercase();
    let marker_class = if lower.contains("result__a") {
        "result__a"
    } else if lower.contains("result-link") {
        "result-link"
    } else {
        return hits;
    };
    let snippet_class = if marker_class == "result__a" {
        "result__snippet"
    } else {
        "result-snippet"
    };

    let mut pos = 0;
    while hits.len() < max_results {
        let Some(anchor_rel) = lower[pos..].find(marker_class) else {
            break;
        };
        let marker = pos + anchor_rel;
        let tag_start = html[..marker].rfind("<a").unwrap_or(marker);
        let Some(tag_end_rel) = html[tag_start..].find('>') else {
            break;
        };
        let open_tag = &html[tag_start..tag_start + tag_end_rel + 1];
        let content_start = tag_start + tag_end_rel + 1;
        let Some(close_rel) = lower[content_start..].find("</a>") else {
            break;
        };
        let title_raw = &html[content_start..content_start + close_rel];
        let after_anchor = content_start + close_rel + 4;

        let href = extract_attr_from_tag(open_tag, "href");
        let title = strip_html_text(title_raw);

        let next_result = lower[after_anchor..]
            .find(marker_class)
            .map(|r| after_anchor + r)
            .unwrap_or_else(|| (after_anchor + 2400).min(html.len()));
        let card_window = &html[after_anchor..next_result];
        let card_lower = &lower[after_anchor..next_result];
        let snippet = if let Some(snip_rel) = card_lower.find(snippet_class) {
            let snip_tag_start = card_window[..snip_rel].rfind('<').unwrap_or(snip_rel);
            if let Some(gt) = card_window[snip_tag_start..].find('>') {
                let s_start = snip_tag_start + gt + 1;
                let s_end = card_lower[s_start..]
                    .find("</a>")
                    .or_else(|| card_lower[s_start..].find("</td>"))
                    .or_else(|| card_lower[s_start..].find("</div>"))
                    .or_else(|| card_lower[s_start..].find("</span>"))
                    .map(|e| s_start + e)
                    .unwrap_or_else(|| (s_start + 500).min(card_window.len()));
                strip_html_text(&card_window[s_start..s_end])
            } else {
                String::new()
            }
        } else {
            String::new()
        };

        if let Some(href) = href
            && let Some(url) = unwrap_ddg_url(&href)
            && !title.is_empty()
        {
            hits.push(SearchHit {
                title,
                url,
                snippet,
                published: None,
            });
        }
        pos = after_anchor;
    }

    dedupe_hits(hits, max_results)
}

async fn search_duckduckgo(
    q: &SearchQuery<'_>,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Result<SearchOutcome, ProviderFailure> {
    let scoped = build_scoped_query(q.query, q.domains, q.exclude_domains);
    let df = match q.recency {
        Some("day") => Some("d"),
        Some("week") => Some("w"),
        Some("month") => Some("m"),
        Some("year") => Some("y"),
        _ => None,
    };
    let mut form: Vec<(&str, &str)> = vec![("q", scoped.as_str())];
    if let Some(df) = df {
        form.push(("df", df));
    }

    let mut last_err = ProviderFailure::plain("no organic results");
    for endpoint in [
        "https://html.duckduckgo.com/html/",
        "https://lite.duckduckgo.com/lite/",
    ] {
        let Ok(url) = Url::parse(endpoint) else {
            continue;
        };
        match http_post_form_safe(&url, &form, ctx, policy).await {
            Ok(resp) if resp.status == 200 => {
                let html = String::from_utf8_lossy(&resp.body);
                let hits = parse_ddg_html_results(&html, q.max_results);
                if !hits.is_empty() {
                    return Ok(SearchOutcome {
                        provider: SearchProviderId::DuckDuckGo,
                        answer: None,
                        hits,
                    });
                }
                last_err = ProviderFailure::plain("DuckDuckGo returned no organic results");
            }
            Ok(resp) => {
                last_err = ProviderFailure::status("duckduckgo", resp.status);
                if matches!(resp.status, 202 | 403 | 429) {
                    // Challenge/rate-limit: do not hammer the mirror endpoint.
                    break;
                }
            }
            Err(e) => {
                last_err = ProviderFailure::plain(e.to_string());
            }
        }
    }
    Err(last_err)
}

/// Parses Bing RSS search XML (`https://www.bing.com/search?format=rss&q=...`).
pub(crate) fn parse_bing_rss_results(xml: &str, max_results: usize) -> Vec<SearchHit> {
    let mut reader = Reader::from_str(xml);
    let mut hits = Vec::new();
    let mut in_item = false;
    let mut cur_tag = String::new();
    let mut title = String::new();
    let mut link = String::new();
    let mut desc = String::new();
    let mut pub_date = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = e.local_name().as_ref().to_ascii_lowercase();
                if name == "item" {
                    in_item = true;
                    title.clear();
                    link.clear();
                    desc.clear();
                    pub_date.clear();
                } else if in_item {
                    cur_tag = name;
                }
            }
            Ok(Event::Text(e)) if in_item => {
                let t = e.as_ref();
                match cur_tag.as_str() {
                    "title" => title.push_str(t),
                    "link" => link.push_str(t),
                    "description" => desc.push_str(t),
                    "pubdate" => pub_date.push_str(t),
                    _ => {}
                }
            }
            Ok(Event::GeneralRef(e)) if in_item => {
                let entity = format!("&{};", e.as_ref());
                let decoded = decode_html_entities(&entity);
                match cur_tag.as_str() {
                    "title" => title.push_str(&decoded),
                    "link" => link.push_str(&decoded),
                    "description" => desc.push_str(&decoded),
                    _ => {}
                }
            }
            Ok(Event::CData(e)) if in_item => {
                let t = e.as_ref();
                match cur_tag.as_str() {
                    "title" => title.push_str(t),
                    "description" => desc.push_str(t),
                    _ => {}
                }
            }
            Ok(Event::End(e)) => {
                let name = e.local_name().as_ref().to_ascii_lowercase();
                if name == "item" && in_item {
                    in_item = false;
                    let t = strip_html_text(&title);
                    let d = strip_html_text(&desc);
                    let dt = pub_date.trim();
                    if let Some(url) = normalize_web_url(&link)
                        && !t.is_empty()
                    {
                        hits.push(SearchHit {
                            title: t,
                            url,
                            snippet: d,
                            published: (!dt.is_empty()).then(|| dt.to_string()),
                        });
                        if hits.len() >= max_results {
                            break;
                        }
                    }
                }
                cur_tag.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    dedupe_hits(hits, max_results)
}

async fn search_bing_rss(
    q: &SearchQuery<'_>,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Result<SearchOutcome, ProviderFailure> {
    let scoped = build_scoped_query(q.query, q.domains, q.exclude_domains);
    let mut url = Url::parse("https://www.bing.com/search")
        .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("format", "rss");
        qp.append_pair("q", &scoped);
    }
    let resp = http_get_safe(
        &url,
        "application/rss+xml, application/xml, text/xml",
        &[],
        ctx,
        policy,
    )
    .await
    .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    if resp.status != 200 {
        return Err(ProviderFailure::status("bing", resp.status));
    }
    let xml = String::from_utf8_lossy(&resp.body);
    let hits = parse_bing_rss_results(&xml, q.max_results);
    Ok(SearchOutcome {
        provider: SearchProviderId::Bing,
        answer: None,
        hits,
    })
}

async fn search_wikipedia(
    q: &SearchQuery<'_>,
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> Result<SearchOutcome, ProviderFailure> {
    let mut url = Url::parse("https://en.wikipedia.org/w/api.php")
        .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("action", "query");
        qp.append_pair("list", "search");
        qp.append_pair("format", "json");
        qp.append_pair("utf8", "1");
        qp.append_pair("srlimit", &q.max_results.min(10).to_string());
        qp.append_pair("srsearch", q.query);
    }
    let resp = http_get_safe(&url, "application/json", &[], ctx, policy)
        .await
        .map_err(|e| ProviderFailure::plain(e.to_string()))?;
    if resp.status != 200 {
        return Err(ProviderFailure::status("wikipedia", resp.status));
    }
    let val: Value =
        serde_json::from_slice(&resp.body).map_err(|e| ProviderFailure::plain(e.to_string()))?;
    let mut hits = Vec::new();
    if let Some(arr) = val
        .get("query")
        .and_then(|q| q.get("search"))
        .and_then(Value::as_array)
    {
        for item in arr {
            let Some(title) = item.get("title").and_then(Value::as_str) else {
                continue;
            };
            let slug = title.replace(' ', "_");
            let Ok(mut page_url) = Url::parse("https://en.wikipedia.org/wiki/") else {
                continue;
            };
            if let Ok(mut segs) = page_url.path_segments_mut() {
                segs.pop_if_empty().push(&slug);
            }
            let snippet = item
                .get("snippet")
                .and_then(Value::as_str)
                .map(strip_html_text)
                .unwrap_or_default();
            hits.push(SearchHit {
                title: title.to_string(),
                url: page_url.to_string(),
                snippet,
                published: item
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            });
        }
    }
    Ok(SearchOutcome {
        provider: SearchProviderId::Wikipedia,
        answer: None,
        hits: dedupe_hits(hits, q.max_results),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn provider_chain_respects_credentials_preference_order_and_exclusions() {
        clear_cooldowns_for_test();
        let cfg = WebRuntimeConfig {
            preferred_provider: "exa".into(),
            order: vec!["brave".into(), "openai".into()],
            exclude: vec!["bing".into()],
            exa_api_key: "exa-k".into(),
            brave_api_key: "brave-k".into(),
            openai_search_token: "oauth-tok".into(),
            ..Default::default()
        };
        let chain = resolve_provider_chain(&cfg, None, &[]);
        assert_eq!(chain[0], SearchProviderId::Exa);
        assert_eq!(chain[1], SearchProviderId::Brave);
        assert_eq!(chain[2], SearchProviderId::OpenAi);
        assert!(!chain.contains(&SearchProviderId::Bing));
        assert!(chain.contains(&SearchProviderId::DuckDuckGo));

        // Explicit per-call override moves to front even when excluded.
        let forced = resolve_provider_chain(&cfg, Some(SearchProviderId::Bing), &[]);
        assert_eq!(forced[0], SearchProviderId::Bing);
    }

    #[test]
    fn scoped_query_supports_include_and_exclude_domains() {
        let q = build_scoped_query(
            "thinkpad laptops",
            &["https://anhoch.com/shop".into(), "setec.mk".into()],
            &["pinterest.com".into()],
        );
        assert_eq!(
            q,
            "thinkpad laptops (site:anhoch.com OR site:setec.mk) -site:pinterest.com"
        );
    }

    #[test]
    fn parsers_normalize_exa_perplexity_kagi_searxng_openai_anthropic_and_gemini() {
        let exa = parse_exa_response(
            &json!({"results":[{"title":"Exa Doc","url":"https://exa.ai/docs","highlights":["Neural search."],"publishedDate":"2026-01-01"}]}),
            5,
        );
        assert_eq!(exa.hits.len(), 1);
        assert_eq!(exa.hits[0].snippet, "Neural search.");

        let pplx = parse_perplexity_response(
            &json!({"results":[{"title":"Pplx","url":"https://perplexity.ai/a","snippet":"Fast search","date":"2026-02-02"}]}),
            5,
        );
        assert_eq!(pplx.hits[0].published.as_deref(), Some("2026-02-02"));

        let kagi = parse_kagi_response(
            &json!({"data":[{"t":0,"title":"Kagi","url":"https://kagi.com/r","snippet":"Clean"},{"t":1,"list":["related"]}]}),
            5,
        );
        assert_eq!(kagi.hits.len(), 1);

        let searx = parse_searxng_response(
            &json!({"results":[{"title":"SearX","url":"https://example.org/s","content":"Self-hosted"}]}),
            5,
        );
        assert_eq!(searx.hits[0].snippet, "Self-hosted");

        let openai = parse_openai_responses_search(
            &json!({
                "output": [
                    {"type":"web_search_call","action":{"sources":[{"title":"Anhoch","url":"https://anhoch.com/laptops"}]}},
                    {"type":"message","content":[{"type":"output_text","text":"Lenovo laptops start around 22,000 MKD.","annotations":[{"type":"url_citation","title":"Setec","url":"https://setec.mk/laptops"}]}]}
                ]
            }),
            5,
        );
        assert!(openai.answer.unwrap().contains("22,000 MKD"));
        assert_eq!(openai.hits.len(), 2);

        let anth = parse_anthropic_search(
            &json!({
                "content": [
                    {"type":"web_search_tool_result","content":[{"title":"Rust","url":"https://rust-lang.org"}]},
                    {"type":"text","text":"Rust 2024 edition is stable.","citations":[{"title":"Blog","url":"https://blog.rust-lang.org/2024","cited_text":"Edition 2024"}]}
                ]
            }),
            5,
        );
        assert!(anth.answer.unwrap().contains("Rust 2024"));
        assert_eq!(anth.hits.len(), 2);

        let gem = parse_gemini_search(
            &json!({
                "candidates": [{
                    "content": {"parts": [{"text": "Skopje is the capital of North Macedonia."}]},
                    "groundingMetadata": {"groundingChunks": [{"web": {"title": "Wikipedia", "uri": "https://en.wikipedia.org/wiki/Skopje"}}]}
                }]
            }),
            5,
        );
        assert!(gem.answer.unwrap().contains("Skopje"));
        assert_eq!(gem.hits[0].url, "https://en.wikipedia.org/wiki/Skopje");
    }

    #[tokio::test]
    async fn cross_provider_openai_search_side_call_works_over_loopback() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            assert!(req.starts_with("POST /v1/responses "));
            assert!(
                req.to_ascii_lowercase()
                    .contains("authorization: bearer oauth-tok")
            );
            let body = r#"{"output":[{"type":"message","content":[{"type":"output_text","text":"ThinkPads are available at Anhoch.","annotations":[{"type":"url_citation","title":"Anhoch","url":"https://anhoch.com"}]}]}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        });

        let ctx = ToolContext {
            roots: Vec::new(),
            cancel: Arc::new(AtomicBool::new(false)),
            deadline: Instant::now() + Duration::from_secs(10),
            shell_timeout: Duration::from_secs(10),
            web: WebRuntimeConfig::default(),
        };
        let q = SearchQuery {
            query: "ThinkPad Macedonia",
            domains: &[],
            exclude_domains: &[],
            max_results: 5,
            recency: None,
            provider_override: None,
        };
        let outcome = search_openai_responses(
            &base,
            "oauth-tok",
            "luna-6",
            &q,
            &ctx,
            FetchPolicy {
                allow_loopback: true,
            },
        )
        .await
        .unwrap();
        server.await.unwrap();

        assert_eq!(outcome.provider, SearchProviderId::OpenAi);
        assert!(outcome.answer.unwrap().contains("Anhoch"));
        assert_eq!(outcome.hits[0].url, "https://anhoch.com/");
    }

    #[test]
    fn ddg_html_and_lite_parsers_unwrap_redirects() {
        let html = r#"
        <div class="result">
          <a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fanhoch.com%2Flaptops&amp;rut=abc">Anhoch Laptops &amp; Deals</a>
          <a class="result__snippet">Best laptops in <b>Macedonia</b> starting at 21,980 MKD.</a>
        </div>"#;
        let hits = parse_ddg_html_results(html, 5);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].url, "https://anhoch.com/laptops");

        let lite = r#"
        <tr><td><a class="result-link" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fsetec.mk%2Flaptops">Setec Store</a></td></tr>
        <tr><td class="result-snippet">Laptops in Skopje.</td></tr>"#;
        let lite_hits = parse_ddg_html_results(lite, 5);
        assert_eq!(lite_hits.len(), 1);
        assert_eq!(lite_hits[0].url, "https://setec.mk/laptops");
        assert_eq!(lite_hits[0].snippet, "Laptops in Skopje.");
    }
}
