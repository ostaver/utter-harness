//! Web search and browsing subsystem (`web_search` and `web_fetch`), tailored
//! for native Rust/Tokio.
//!
//! Modules:
//! - [`providers`]: 15-provider search registry (`auto` chain, custom order,
//!   exclusions, cross-provider OpenAI/Anthropic/Gemini search side-calls,
//!   per-provider hard timeouts, and circuit-breaker cooldowns).
//! - [`sites`]: Site-specific structured extractors (GitHub, Reddit, Wikipedia,
//!   arXiv, Crates.io, npm, PyPI, Hacker News, Stack Exchange, YouTube),
//!   `llms.txt` discovery, and optional Jina/Firecrawl SPA reader fallbacks.
//! - [`html`]: HTML-to-Markdown, JSON-LD, RSS/Atom, link extraction,
//!   anti-bot/SPA classification, query-focused excerpts, and paging.

pub mod html;
pub mod providers;
pub mod sites;

use crate::harness::registry::{PermLevel, Tool, ToolContext, ToolResult};
use crate::harness::web::html::{
    PageBlockKind, detect_challenge_or_spa, feed_xml_to_markdown, focus_content_for_query,
    format_extracted_links, html_to_markdown, slice_chars, strip_html_text,
};
use crate::harness::web::providers::{
    SearchHit, SearchProviderId, SearchQuery, execute_search_chain,
};
use crate::harness::web::sites::{probe_llms_txt, try_spa_reader_fallback, try_special_site_fetch};
use flate2::read::{DeflateDecoder, GzDecoder, ZlibDecoder};
use futures_util::StreamExt;
use reqwest::{Client, Url, header};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const USER_AGENT: &str = concat!(
    "Mozilla/5.0 (compatible; UtterHarness/",
    env!("CARGO_PKG_VERSION"),
    "; +https://github.com/ostaver/utter-harness)"
);
const MAX_REDIRECTS: usize = 5;
const MAX_DOWNLOAD_BYTES: usize = 3 * 1024 * 1024;
const MAX_DECOMPRESSED_BYTES: usize = 4 * 1024 * 1024;
const DEFAULT_FETCH_MAX_CHARS: usize = 16_000;
const MAX_FETCH_CHARS: usize = 24_000;
const DEFAULT_SEARCH_MAX_RESULTS: usize = 8;
const MAX_SEARCH_RESULTS: usize = 15;
const PER_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const CACHE_TTL: Duration = Duration::from_secs(300);
const MAX_CACHED_PAGES: usize = 32;
const MAX_CACHED_PAGE_BYTES: usize = 6 * 1024 * 1024;
const MAX_CACHED_SEARCHES: usize = 64;

/// Runtime web-search and reader configuration passed into every tool run via
/// [`ToolContext`]. Implements redacted [`std::fmt::Debug`] so credentials
/// never appear in logs or diagnostics.
#[derive(Clone, Default)]
pub struct WebRuntimeConfig {
    /// Preferred provider (`"auto"` or a [`SearchProviderId`] slug).
    pub preferred_provider: String,
    /// Optional custom priority order (`WEB_SEARCH_ORDER`).
    pub order: Vec<String>,
    /// Optional excluded provider slugs (`WEB_SEARCH_EXCLUDE`).
    pub exclude: Vec<String>,
    /// Optional self-hosted SearXNG base URL.
    pub searxng_endpoint: String,
    // Dedicated search API keys
    pub tavily_api_key: String,
    pub exa_api_key: String,
    pub brave_api_key: String,
    pub perplexity_api_key: String,
    pub kagi_api_key: String,
    pub firecrawl_api_key: String,
    pub jina_api_key: String,
    pub ollama_api_key: String,
    // Cross-provider LLM-backed search credentials
    pub openai_search_token: String,
    pub openai_search_base_url: String,
    pub openai_search_model: String,
    pub anthropic_api_key: String,
    pub gemini_api_key: String,
}

impl std::fmt::Debug for WebRuntimeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mark = |s: &str| {
            if s.trim().is_empty() {
                "<unset>"
            } else {
                "<redacted>"
            }
        };
        f.debug_struct("WebRuntimeConfig")
            .field("preferred_provider", &self.preferred_provider)
            .field("order", &self.order)
            .field("exclude", &self.exclude)
            .field("searxng_endpoint", &self.searxng_endpoint)
            .field("tavily_api_key", &mark(&self.tavily_api_key))
            .field("exa_api_key", &mark(&self.exa_api_key))
            .field("brave_api_key", &mark(&self.brave_api_key))
            .field("perplexity_api_key", &mark(&self.perplexity_api_key))
            .field("kagi_api_key", &mark(&self.kagi_api_key))
            .field("firecrawl_api_key", &mark(&self.firecrawl_api_key))
            .field("jina_api_key", &mark(&self.jina_api_key))
            .field("ollama_api_key", &mark(&self.ollama_api_key))
            .field("openai_search_token", &mark(&self.openai_search_token))
            .field("openai_search_base_url", &self.openai_search_base_url)
            .field("openai_search_model", &self.openai_search_model)
            .field("anthropic_api_key", &mark(&self.anthropic_api_key))
            .field("gemini_api_key", &mark(&self.gemini_api_key))
            .finish()
    }
}

/// Returns true for built-in web tools (`web_search`, `web_fetch`).
pub fn is_web_tool(name: &str) -> bool {
    matches!(name, "web_search" | "web_fetch")
}

/// Validates and normalizes an external HTTP(S) URL (including auto-upgrading
/// bare `www.` URLs to `https://www.`). Rejects non-HTTP(S) schemes, control
/// characters, and embedded credentials.
pub fn normalize_web_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    let candidate = if trimmed.len() > 4
        && trimmed[..4].eq_ignore_ascii_case("www.")
        && !trimmed.contains("://")
    {
        format!("https://{trimmed}")
    } else {
        trimmed.to_string()
    };
    let url = Url::parse(&candidate).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let host = url.host_str()?;
    if host.is_empty() {
        return None;
    }
    Some(url.to_string())
}

pub(crate) fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Checks whether an IP address is unsafe for outbound web fetching (loopback,
/// RFC1918 private, link-local / cloud metadata, CGNAT, multicast, reserved).
pub fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_blocked_ipv4(v4),
        IpAddr::V6(v6) => is_blocked_ipv6(v6),
    }
}

fn is_blocked_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        || ip.is_unspecified()
        || octets[0] == 0
        || (octets[0] == 100 && (octets[1] & 0b1100_0000) == 64)
        || (octets[0] == 192 && octets[1] == 0 && octets[2] == 0)
        || (octets[0] == 198 && (octets[1] == 18 || octets[1] == 19))
        || octets[0] >= 240
}

fn is_blocked_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_blocked_ipv4(v4);
    }
    let segs = ip.segments();
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (segs[0] & 0xfe00) == 0xfc00
        || (segs[0] & 0xffc0) == 0xfe80
        || (segs[0] & 0xffc0) == 0xfec0
        || (segs[0] == 0x2001 && segs[1] == 0x0db8)
}

fn is_blocked_hostname(host: &str) -> bool {
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    lower.is_empty()
        || lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
        || lower.ends_with(".home.arpa")
        || lower == "metadata.google.internal"
        || lower == "metadata"
}

#[derive(Clone, Copy)]
pub(crate) struct FetchPolicy {
    pub(crate) allow_loopback: bool,
}

impl FetchPolicy {
    pub(crate) fn production() -> Self {
        Self {
            allow_loopback: false,
        }
    }

    /// Only used for explicitly user-configured self-hosted SearXNG endpoints
    /// (never for model-supplied URLs).
    pub(crate) fn allow_user_configured_endpoint() -> Self {
        Self {
            allow_loopback: true,
        }
    }

    fn allows_loopback(self) -> bool {
        self.allow_loopback
    }
}

/// Validates URL syntax, scheme, credentials, hostname, and resolves DNS so
/// every target IP is checked before connecting (preventing SSRF and DNS
/// rebinding when pinned via `ClientBuilder::resolve_to_addrs`).
fn validate_and_resolve_url(url: &Url, policy: FetchPolicy) -> anyhow::Result<Vec<SocketAddr>> {
    if !matches!(url.scheme(), "http" | "https") {
        anyhow::bail!(
            "unsupported URL scheme '{}': only http and https are allowed",
            url.scheme()
        );
    }
    if !url.username().is_empty() || url.password().is_some() {
        anyhow::bail!("URLs with embedded credentials are not allowed");
    }
    let host = url
        .host_str()
        .ok_or_else(|| anyhow::anyhow!("URL is missing a host"))?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| anyhow::anyhow!("URL has no valid port"))?;

    if !policy.allows_loopback() && is_blocked_hostname(host) {
        anyhow::bail!("refusing to connect to local or internal host '{host}'");
    }

    let unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = unbracketed.parse::<IpAddr>() {
        if !policy.allows_loopback() && is_blocked_ip(ip) {
            anyhow::bail!("refusing to connect to private or loopback IP '{ip}'");
        }
        return Ok(vec![SocketAddr::new(ip, port)]);
    }

    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|e| anyhow::anyhow!("DNS resolution failed for '{host}': {e}"))?
        .collect();
    if addrs.is_empty() {
        anyhow::bail!("DNS resolution returned no addresses for '{host}'");
    }
    if !policy.allows_loopback() {
        for addr in &addrs {
            if is_blocked_ip(addr.ip()) {
                anyhow::bail!(
                    "refusing to connect to '{host}': resolved to blocked IP {}",
                    addr.ip()
                );
            }
        }
    }
    Ok(addrs)
}

fn build_pinned_client(
    url: &Url,
    addrs: &[SocketAddr],
    timeout: Duration,
    policy: FetchPolicy,
) -> anyhow::Result<Client> {
    let mut builder = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(USER_AGENT)
        .connect_timeout(timeout.min(Duration::from_secs(10)))
        .timeout(timeout);
    if policy.allows_loopback() {
        builder = builder.no_proxy();
    }
    if let Some(host) = url.host_str()
        && host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .is_err()
    {
        builder = builder.resolve_to_addrs(host, addrs);
    }
    builder
        .build()
        .map_err(|e| anyhow::anyhow!("failed to build HTTP client: {e}"))
}

fn remaining_timeout(ctx: &ToolContext) -> anyhow::Result<Duration> {
    ctx.ensure_active("web request")?;
    let now = Instant::now();
    let rem = ctx.deadline.saturating_duration_since(now);
    if rem.is_zero() {
        anyhow::bail!("web request timed out");
    }
    Ok(rem.min(PER_REQUEST_TIMEOUT))
}

fn decode_body_bytes(raw: &[u8], content_encoding: Option<&str>) -> anyhow::Result<Vec<u8>> {
    let enc = content_encoding.unwrap_or("").trim().to_ascii_lowercase();
    if enc.is_empty() || enc == "identity" {
        return Ok(raw.to_vec());
    }
    let limit = (MAX_DECOMPRESSED_BYTES + 1) as u64;
    let mut out = Vec::new();
    match enc.as_str() {
        "gzip" | "x-gzip" => {
            GzDecoder::new(raw)
                .take(limit)
                .read_to_end(&mut out)
                .map_err(|e| anyhow::anyhow!("gzip decompression failed: {e}"))?;
        }
        "deflate" => {
            if ZlibDecoder::new(raw)
                .take(limit)
                .read_to_end(&mut out)
                .is_err()
            {
                out.clear();
                DeflateDecoder::new(raw)
                    .take(limit)
                    .read_to_end(&mut out)
                    .map_err(|e| anyhow::anyhow!("deflate decompression failed: {e}"))?;
            }
        }
        other => {
            anyhow::bail!("unsupported Content-Encoding '{other}'");
        }
    }
    if out.len() > MAX_DECOMPRESSED_BYTES {
        anyhow::bail!("decompressed response exceeded {MAX_DECOMPRESSED_BYTES} byte limit");
    }
    Ok(out)
}

#[derive(Debug)]
pub(crate) struct HttpResponseData {
    pub(crate) final_url: Url,
    pub(crate) status: u16,
    pub(crate) content_type: String,
    pub(crate) body: Vec<u8>,
    pub(crate) truncated_download: bool,
}

async fn send_request_cancellable(
    req: reqwest::RequestBuilder,
    ctx: &ToolContext,
) -> anyhow::Result<reqwest::Response> {
    let cancel = ctx.cancel.clone();
    let deadline = ctx.deadline;
    let cancel_fut = async move {
        loop {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(anyhow::anyhow!("web request cancelled by user"));
            }
            if Instant::now() >= deadline {
                return Err(anyhow::anyhow!("web request timed out"));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::select! {
        biased;
        err = cancel_fut => err,
        resp = req.send() => resp.map_err(|e| anyhow::anyhow!("HTTP request failed: {e}")),
    }
}

async fn read_response_bounded(
    resp: reqwest::Response,
    ctx: &ToolContext,
) -> anyhow::Result<(Vec<u8>, bool)> {
    let mut stream = resp.bytes_stream();
    let mut buf = Vec::new();
    let mut truncated = false;
    loop {
        ctx.ensure_active("web fetch")?;
        let cancel = ctx.cancel.clone();
        let deadline = ctx.deadline;
        let cancel_fut = async move {
            loop {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err(anyhow::anyhow!("web fetch cancelled by user"));
                }
                if Instant::now() >= deadline {
                    return Err(anyhow::anyhow!("web fetch timed out"));
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let next = tokio::select! {
            biased;
            err = cancel_fut => return err,
            chunk = stream.next() => chunk,
        };
        match next {
            None => break,
            Some(Err(e)) => anyhow::bail!("failed reading response body: {e}"),
            Some(Ok(chunk)) => {
                let remaining = MAX_DOWNLOAD_BYTES.saturating_sub(buf.len());
                if chunk.len() > remaining {
                    buf.extend_from_slice(&chunk[..remaining]);
                    truncated = true;
                    break;
                }
                buf.extend_from_slice(&chunk);
            }
        }
    }
    Ok((buf, truncated))
}

pub(crate) async fn http_get_safe(
    start_url: &Url,
    accept: &str,
    extra_headers: &[(&str, &str)],
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> anyhow::Result<HttpResponseData> {
    let mut current = start_url.clone();
    for hop in 0..=MAX_REDIRECTS {
        let timeout = remaining_timeout(ctx)?;
        let addrs = validate_and_resolve_url(&current, policy)?;
        let client = build_pinned_client(&current, &addrs, timeout, policy)?;
        let mut req = client
            .get(current.clone())
            .header(header::ACCEPT, accept)
            .header(header::ACCEPT_ENCODING, "gzip, deflate")
            .header(header::ACCEPT_LANGUAGE, "en-US,en;q=0.9");
        // Never forward custom auth headers across redirects.
        if hop == 0 {
            for (k, v) in extra_headers {
                req = req.header(*k, *v);
            }
        }
        let resp = send_request_cancellable(req, ctx).await?;
        let status = resp.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if hop == MAX_REDIRECTS {
                anyhow::bail!("too many redirects (max {MAX_REDIRECTS})");
            }
            let loc = resp
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| anyhow::anyhow!("redirect HTTP {status} missing Location header"))?;
            current = current
                .join(loc.trim())
                .map_err(|e| anyhow::anyhow!("invalid redirect URL '{loc}': {e}"))?;
            continue;
        }

        let content_type = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let content_encoding = resp
            .headers()
            .get(header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);

        if status == 204 {
            return Ok(HttpResponseData {
                final_url: current,
                status,
                content_type,
                body: Vec::new(),
                truncated_download: false,
            });
        }

        let (raw, truncated_download) = read_response_bounded(resp, ctx).await?;
        let body = if truncated_download && content_encoding.is_some() {
            decode_body_bytes(&raw, content_encoding.as_deref()).unwrap_or(raw)
        } else {
            decode_body_bytes(&raw, content_encoding.as_deref())?
        };
        return Ok(HttpResponseData {
            final_url: current,
            status,
            content_type,
            body,
            truncated_download,
        });
    }
    anyhow::bail!("too many redirects")
}

pub(crate) async fn http_post_form_safe(
    url: &Url,
    form: &[(&str, &str)],
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> anyhow::Result<HttpResponseData> {
    let timeout = remaining_timeout(ctx)?;
    let addrs = validate_and_resolve_url(url, policy)?;
    let client = build_pinned_client(url, &addrs, timeout, policy)?;
    let req = client
        .post(url.clone())
        .header(
            header::ACCEPT,
            "text/html,application/xhtml+xml;q=0.9,*/*;q=0.8",
        )
        .header(header::ACCEPT_ENCODING, "gzip, deflate")
        .header(header::ACCEPT_LANGUAGE, "en-US,en;q=0.9")
        .form(form);
    let resp = send_request_cancellable(req, ctx).await?;
    let status = resp.status().as_u16();
    let content_type = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let content_encoding = resp
        .headers()
        .get(header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let (raw, truncated_download) = read_response_bounded(resp, ctx).await?;
    let body = decode_body_bytes(&raw, content_encoding.as_deref())?;
    Ok(HttpResponseData {
        final_url: url.clone(),
        status,
        content_type,
        body,
        truncated_download,
    })
}

pub(crate) async fn http_post_json_safe(
    url: &Url,
    payload: &Value,
    extra_headers: &[(&str, &str)],
    ctx: &ToolContext,
    policy: FetchPolicy,
) -> anyhow::Result<HttpResponseData> {
    let timeout = remaining_timeout(ctx)?;
    let addrs = validate_and_resolve_url(url, policy)?;
    let client = build_pinned_client(url, &addrs, timeout, policy)?;
    let mut req = client
        .post(url.clone())
        .header(header::ACCEPT_ENCODING, "gzip, deflate")
        .json(payload);
    let mut has_accept = false;
    for (k, v) in extra_headers {
        if k.eq_ignore_ascii_case("accept") {
            has_accept = true;
        }
        req = req.header(*k, *v);
    }
    if !has_accept {
        req = req.header(header::ACCEPT, "application/json");
    }
    let resp = send_request_cancellable(req, ctx).await?;
    let status = resp.status().as_u16();
    let content_type = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let content_encoding = resp
        .headers()
        .get(header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let (raw, truncated_download) = read_response_bounded(resp, ctx).await?;
    let body = decode_body_bytes(&raw, content_encoding.as_deref())?;
    Ok(HttpResponseData {
        final_url: url.clone(),
        status,
        content_type,
        body,
        truncated_download,
    })
}

// ===== In-session TTL cache =====

#[derive(Clone)]
struct CachedPage {
    fetched_at: Instant,
    final_url: String,
    content: String,
    links: Vec<(String, String)>,
    source_tag: Option<String>,
    raw_mode: bool,
}

#[derive(Clone)]
struct CachedSearch {
    fetched_at: Instant,
    provider: String,
    count: usize,
    formatted: String,
}

#[derive(Default)]
struct WebCache {
    pages: HashMap<String, CachedPage>,
    searches: HashMap<String, CachedSearch>,
}

impl WebCache {
    fn get_page(&mut self, key: &str, raw_mode: bool) -> Option<CachedPage> {
        let entry = self.pages.get(key)?;
        if entry.fetched_at.elapsed() > CACHE_TTL || entry.raw_mode != raw_mode {
            return None;
        }
        Some(entry.clone())
    }

    fn insert_page(&mut self, key: String, page: CachedPage) {
        self.pages
            .retain(|_, v| v.fetched_at.elapsed() <= CACHE_TTL);
        while self.pages.len() >= MAX_CACHED_PAGES
            || self.total_page_bytes() + page.content.len() > MAX_CACHED_PAGE_BYTES
        {
            let Some(oldest) = self
                .pages
                .iter()
                .min_by_key(|(_, v)| v.fetched_at)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.pages.remove(&oldest);
        }
        if page.content.len() <= MAX_CACHED_PAGE_BYTES {
            self.pages.insert(key, page);
        }
    }

    fn total_page_bytes(&self) -> usize {
        self.pages.values().map(|p| p.content.len()).sum()
    }

    fn get_search(&mut self, key: &str) -> Option<CachedSearch> {
        let entry = self.searches.get(key)?;
        if entry.fetched_at.elapsed() > CACHE_TTL {
            return None;
        }
        Some(entry.clone())
    }

    fn insert_search(&mut self, key: String, search: CachedSearch) {
        self.searches
            .retain(|_, v| v.fetched_at.elapsed() <= CACHE_TTL);
        while self.searches.len() >= MAX_CACHED_SEARCHES {
            let Some(oldest) = self
                .searches
                .iter()
                .min_by_key(|(_, v)| v.fetched_at)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.searches.remove(&oldest);
        }
        self.searches.insert(key, search);
    }
}

fn shared_web_cache() -> &'static Mutex<WebCache> {
    static CACHE: OnceLock<Mutex<WebCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(WebCache::default()))
}

// ===== Web Fetch =====

pub(crate) fn is_probably_binary(content_type: &str, body: &[u8]) -> bool {
    let ct = content_type.to_ascii_lowercase();
    if ct.starts_with("image/")
        || ct.starts_with("audio/")
        || ct.starts_with("video/")
        || ct.starts_with("font/")
        || ct.contains("application/pdf")
        || ct.contains("application/zip")
        || ct.contains("application/octet-stream")
        || ct.contains("application/gzip")
        || ct.contains("application/wasm")
    {
        return true;
    }
    let sample = &body[..body.len().min(4096)];
    sample.contains(&0)
}

struct FormattedBody {
    title: Option<String>,
    content: String,
    markdown_alternate: Option<String>,
    links: Vec<(String, String)>,
    body_text_len: usize,
    is_html: bool,
}

fn format_fetched_body(resp: &HttpResponseData, raw_mode: bool) -> FormattedBody {
    if resp.body.is_empty() {
        return FormattedBody {
            title: None,
            content: String::new(),
            markdown_alternate: None,
            links: Vec::new(),
            body_text_len: 0,
            is_html: false,
        };
    }
    let text = String::from_utf8_lossy(&resp.body);
    let ct = resp.content_type.to_ascii_lowercase();

    if raw_mode {
        let len = text.len();
        return FormattedBody {
            title: None,
            content: text.into_owned(),
            markdown_alternate: None,
            links: Vec::new(),
            body_text_len: len,
            is_html: false,
        };
    }

    if ct.contains("application/json") || ct.contains("+json") {
        let content = if let Ok(val) = serde_json::from_str::<Value>(&text)
            && let Ok(pretty) = serde_json::to_string_pretty(&val)
        {
            format!(
                "URL: {}\nContent-Type: application/json\n\n```json\n{pretty}\n```",
                resp.final_url
            )
        } else {
            text.into_owned()
        };
        let len = content.len();
        return FormattedBody {
            title: None,
            content,
            markdown_alternate: None,
            links: Vec::new(),
            body_text_len: len,
            is_html: false,
        };
    }

    if (ct.contains("rss+xml")
        || ct.contains("atom+xml")
        || ct.contains("application/xml")
        || ct.contains("text/xml"))
        && let Some(feed_md) = feed_xml_to_markdown(&text, 25)
    {
        let content = format!("URL: {}\n\n{feed_md}", resp.final_url);
        let len = content.len();
        return FormattedBody {
            title: None,
            content,
            markdown_alternate: None,
            links: Vec::new(),
            body_text_len: len,
            is_html: false,
        };
    }

    if ct.contains("text/markdown") || ct.contains("text/plain") {
        let content = format!("URL: {}\n\n{}", resp.final_url, text.trim());
        let len = content.len();
        return FormattedBody {
            title: None,
            content,
            markdown_alternate: None,
            links: Vec::new(),
            body_text_len: len,
            is_html: false,
        };
    }

    let looks_html = ct.contains("html") || ct.is_empty() || text.trim_start().starts_with('<');
    if looks_html {
        let extracted = html_to_markdown(&text, Some(&resp.final_url));
        return FormattedBody {
            title: extracted.title,
            content: extracted.markdown,
            markdown_alternate: extracted.markdown_alternate,
            links: extracted.links,
            body_text_len: extracted.body_text_len,
            is_html: true,
        };
    }

    let content = format!("URL: {}\n\n{}", resp.final_url, text.trim());
    let len = content.len();
    FormattedBody {
        title: None,
        content,
        markdown_alternate: None,
        links: Vec::new(),
        body_text_len: len,
        is_html: false,
    }
}

fn run_async<F: std::future::Future<Output = T>, T>(fut: F) -> anyhow::Result<T> {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        Ok(tokio::task::block_in_place(|| handle.block_on(fut)))
    } else {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        Ok(rt.block_on(fut))
    }
}

struct FetchRequest<'a> {
    raw_url: &'a str,
    query: Option<&'a str>,
    raw_mode: bool,
    extract_links: bool,
    max_chars: usize,
    offset: usize,
    policy: FetchPolicy,
    use_cache: bool,
}

async fn fetch_url_impl(req: FetchRequest<'_>, ctx: &ToolContext) -> anyhow::Result<ToolResult> {
    let FetchRequest {
        raw_url,
        query,
        raw_mode,
        extract_links,
        max_chars,
        offset,
        policy,
        use_cache,
    } = req;
    let normalized = normalize_web_url(raw_url).ok_or_else(|| {
        anyhow::anyhow!("invalid URL: expected http:// or https:// without credentials")
    })?;
    let parsed = Url::parse(&normalized)?;

    let cached = if use_cache {
        shared_web_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_page(&normalized, raw_mode)
    } else {
        None
    };

    let (page, from_cache) = if let Some(hit) = cached {
        (hit, true)
    } else {
        // 1. Site-specific structured handler (GitHub, Reddit, Wikipedia, arXiv,
        //    Crates.io, npm, PyPI, Hacker News, Stack Exchange, YouTube).
        let special = if !raw_mode {
            try_special_site_fetch(&parsed, ctx, policy).await
        } else {
            None
        };

        let page = if let Some(site_out) = special {
            CachedPage {
                fetched_at: Instant::now(),
                final_url: site_out.final_url,
                content: site_out.content,
                links: Vec::new(),
                source_tag: Some(site_out.source_tag.to_string()),
                raw_mode,
            }
        } else {
            let accept = if raw_mode {
                "*/*"
            } else {
                "text/markdown, text/html;q=0.9, application/xhtml+xml;q=0.8, application/json;q=0.7, text/plain;q=0.6, */*;q=0.1"
            };
            let resp = http_get_safe(&parsed, accept, &[], ctx, policy).await?;
            let raw_text_lossy = String::from_utf8_lossy(&resp.body);

            if resp.status >= 400 {
                if let Some(PageBlockKind::AntiBotChallenge(kind)) =
                    detect_challenge_or_spa(resp.status, &raw_text_lossy, 0)
                {
                    return Ok(ToolResult::err(format!(
                        "blocked by {kind} anti-bot verification (HTTP {}) on {} — cannot fetch automatically; try another source or open the URL in a browser",
                        resp.status, resp.final_url
                    ))
                    .with_summary(format!("blocked ({kind})")));
                }
                let snippet = strip_html_text(&raw_text_lossy);
                let short: String = snippet.chars().take(240).collect();
                let detail = if short.is_empty() {
                    format!("HTTP {} fetching {}", resp.status, resp.final_url)
                } else {
                    format!(
                        "HTTP {} fetching {}: {}",
                        resp.status, resp.final_url, short
                    )
                };
                return Ok(ToolResult::err(detail).with_summary(format!("HTTP {}", resp.status)));
            }
            if resp.status == 204 || resp.body.is_empty() {
                return Ok(ToolResult::ok(format!(
                    "URL: {}\n\n(empty response body, HTTP {})",
                    resp.final_url, resp.status
                ))
                .with_summary(format!("HTTP {} (empty)", resp.status)));
            }
            if is_probably_binary(&resp.content_type, &resp.body) {
                return Ok(ToolResult::err(format!(
                    "refusing to display binary content (Content-Type: {}, {} bytes) from {}",
                    if resp.content_type.is_empty() {
                        "unknown"
                    } else {
                        &resp.content_type
                    },
                    resp.body.len(),
                    resp.final_url
                ))
                .with_summary("binary content"));
            }

            let mut formatted = format_fetched_body(&resp, raw_mode);
            let mut source_tag: Option<String> = None;

            if !raw_mode && formatted.is_html {
                // Classify anti-bot challenges (never bypass) vs empty JS SPA shells.
                if let Some(block) =
                    detect_challenge_or_spa(resp.status, &raw_text_lossy, formatted.body_text_len)
                {
                    match block {
                        PageBlockKind::AntiBotChallenge(kind) => {
                            return Ok(ToolResult::err(format!(
                                "blocked by {kind} anti-bot verification on {} — cannot fetch automatically; try another source or open the URL in a browser",
                                resp.final_url
                            ))
                            .with_summary(format!("blocked ({kind})")));
                        }
                        PageBlockKind::JsRequiredShell => {
                            if let Some((tag, md)) =
                                try_spa_reader_fallback(&resp.final_url, &ctx.web, ctx, policy)
                                    .await
                            {
                                formatted.content = format!("URL: {}\n\n{md}", resp.final_url);
                                source_tag = Some(tag.to_string());
                            } else {
                                formatted.content.push_str(
                                    "\n\n[note: this page appears to require client-side JavaScript to render its full content]",
                                );
                            }
                        }
                    }
                }

                // Prefer same-origin `<link rel="alternate" type="text/markdown">` when available.
                if source_tag.is_none()
                    && let Some(alt_str) = formatted.markdown_alternate.take()
                    && let Ok(alt_url) = Url::parse(&alt_str)
                    && alt_url.origin() == resp.final_url.origin()
                    && alt_url != resp.final_url
                    && let Ok(alt_resp) = http_get_safe(
                        &alt_url,
                        "text/markdown, text/plain;q=0.9",
                        &[],
                        ctx,
                        policy,
                    )
                    .await
                    && alt_resp.status == 200
                    && !alt_resp.body.is_empty()
                    && !is_probably_binary(&alt_resp.content_type, &alt_resp.body)
                {
                    let alt_text = String::from_utf8_lossy(&alt_resp.body).trim().to_string();
                    if alt_text.len() >= 100 {
                        let mut combined = String::new();
                        if let Some(t) = &formatted.title {
                            combined.push_str(&format!("# {t}\n"));
                        }
                        combined.push_str(&format!(
                            "URL: {} (markdown: {})\n\n{}",
                            resp.final_url, alt_url, alt_text
                        ));
                        formatted.content = combined;
                        source_tag = Some("md-alt".into());
                    }
                }

                // Probe same-origin `llms.txt` on thin root/docs pages.
                if source_tag.is_none()
                    && formatted.body_text_len < 500
                    && let Some((llms_url, llms_md)) =
                        probe_llms_txt(&resp.final_url, ctx, policy).await
                {
                    formatted.content = format!(
                        "{}\n\n## llms.txt ({llms_url})\n\n{llms_md}",
                        formatted.content.trim()
                    );
                    source_tag = Some("llms.txt".into());
                }
            }

            if resp.truncated_download {
                formatted
                    .content
                    .push_str("\n\n[note: download capped at 3 MiB]");
            }

            CachedPage {
                fetched_at: Instant::now(),
                final_url: resp.final_url.to_string(),
                content: formatted.content,
                links: formatted.links,
                source_tag,
                raw_mode,
            }
        };

        if use_cache {
            let mut cache = shared_web_cache().lock().unwrap_or_else(|e| e.into_inner());
            cache.insert_page(normalized.clone(), page.clone());
            if page.final_url != normalized {
                cache.insert_page(page.final_url.clone(), page.clone());
            }
        }
        (page, false)
    };

    let mut full_text = page.content.clone();
    if extract_links && let Some(links_md) = format_extracted_links(&page.links, 60) {
        full_text.push_str("\n\n");
        full_text.push_str(&links_md);
    }

    let output = if let Some(q) = query.map(str::trim).filter(|s| !s.is_empty()) {
        focus_content_for_query(&full_text, q, max_chars)
    } else {
        let (mut slice, end, total) = slice_chars(&full_text, offset, max_chars);
        if end < total {
            slice.push_str(&format!(
                "\n\n[showing chars {offset}..{end} of {total} — pass offset={end} or a query to inspect more]"
            ));
        } else if offset > 0 {
            slice.push_str(&format!(
                "\n\n[end of page: chars {offset}..{total} of {total}]"
            ));
        }
        slice
    };

    let char_count = output.chars().count();
    let host = Url::parse(&page.final_url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_default();
    let mut tags: Vec<&str> = Vec::new();
    if let Some(tag) = page.source_tag.as_deref() {
        tags.push(tag);
    }
    if from_cache {
        tags.push("cached");
    }
    let suffix = if tags.is_empty() {
        String::new()
    } else {
        format!(" ({})", tags.join(", "))
    };
    let summary = if host.is_empty() {
        format!("{char_count} chars{suffix}")
    } else {
        format!("{host} · {char_count} chars{suffix}")
    };
    Ok(ToolResult::ok(output).with_summary(summary))
}

pub struct WebFetchTool;

impl Tool for WebFetchTool {
    fn name(&self) -> &'static str {
        "web_fetch"
    }

    fn description(&self) -> &'static str {
        "Fetch a public http(s) web page, JSON API, RSS/Atom feed, or developer/community URL (with native structured handlers for GitHub, Reddit, Wikipedia, arXiv, Crates.io, npm, PyPI, Hacker News, Stack Exchange, YouTube, and `llms.txt`) and return clean, token-efficient Markdown including titles, links, tables, and schema.org JSON-LD product/article data. Use `query` on large pages to focus matching sections, `offset` to paginate cached pages, or `extract_links` to list resolved links."
    }

    fn perm(&self) -> PermLevel {
        PermLevel::Read
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "url": {
                    "type": "string",
                    "description": "Public http:// or https:// URL (or bare www. URL) to fetch."
                },
                "query": {
                    "type": "string",
                    "description": "Optional keywords to focus/filter relevant sections on long pages."
                },
                "max_chars": {
                    "type": "integer",
                    "minimum": 500,
                    "maximum": 24000,
                    "description": "Maximum characters to return (default 16000, max 24000)."
                },
                "offset": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Character offset for paging through long pages (default 0)."
                },
                "extract_links": {
                    "type": "boolean",
                    "description": "Append a numbered list of resolved links found on the page (default false)."
                },
                "raw": {
                    "type": "boolean",
                    "description": "Return raw response text without HTML-to-Markdown or site-specific conversion (default false)."
                }
            },
            "required": ["url"]
        })
    }

    fn execute(&self, args: &Value, ctx: &ToolContext) -> anyhow::Result<ToolResult> {
        if let Some(interrupted) = ctx.interruption_result("web_fetch") {
            return Ok(interrupted);
        }
        let Some(url) = args
            .get("url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(ToolResult::err(
                "web_fetch requires a non-empty 'url' argument",
            ));
        };
        let query = args.get("query").and_then(Value::as_str);
        let raw_mode = args.get("raw").and_then(Value::as_bool).unwrap_or(false);
        let extract_links = args
            .get("extract_links")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let max_chars = args
            .get("max_chars")
            .and_then(Value::as_u64)
            .map(|n| (n as usize).clamp(500, MAX_FETCH_CHARS))
            .unwrap_or(DEFAULT_FETCH_MAX_CHARS);
        let offset = args
            .get("offset")
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .unwrap_or(0);

        match run_async(fetch_url_impl(
            FetchRequest {
                raw_url: url,
                query,
                raw_mode,
                extract_links,
                max_chars,
                offset,
                policy: FetchPolicy::production(),
                use_cache: true,
            },
            ctx,
        )) {
            Ok(Ok(res)) => Ok(res),
            Ok(Err(e)) => {
                if let Some(interrupted) = ctx.interruption_result("web_fetch") {
                    return Ok(interrupted);
                }
                Ok(ToolResult::err(format!("web_fetch failed: {e}")).with_summary("fetch failed"))
            }
            Err(e) => {
                Ok(ToolResult::err(format!("web_fetch runtime error: {e}")).with_summary("error"))
            }
        }
    }
}

// ===== Web Search =====

fn format_search_results(
    query: &str,
    provider: &str,
    answer: Option<&str>,
    hits: &[SearchHit],
) -> String {
    let mut out = format!("Search results for {:?} (via {provider}):\n", query);
    if let Some(ans) = answer.map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!("\nSummary: {ans}\n"));
    }
    if hits.is_empty() {
        if answer.is_none() {
            out.push_str("\nNo results found.");
        }
        return out.trim_end().to_string();
    }
    out.push('\n');
    for (idx, hit) in hits.iter().enumerate() {
        let title = if hit.title.is_empty() {
            hit.url.as_str()
        } else {
            hit.title.as_str()
        };
        out.push_str(&format!("{}. [{}]({})", idx + 1, title, hit.url));
        if let Some(pub_date) = &hit.published {
            out.push_str(&format!(" ({pub_date})"));
        }
        out.push('\n');
        if !hit.snippet.is_empty() {
            let short: String = hit.snippet.chars().take(340).collect();
            out.push_str(&format!("   {short}\n"));
        }
    }
    out.trim_end().to_string()
}

pub struct WebSearchTool;

impl Tool for WebSearchTool {
    fn name(&self) -> &'static str {
        "web_search"
    }

    fn description(&self) -> &'static str {
        "Search the public web through Utter's multi-provider search chain (configured search APIs, cross-provider grounded search, and keyless fallbacks) and return ranked titles, clean URLs, and snippets. Supports `domains`, `exclude_domains`, `recency`, `max_results`, and optional `provider` override. Pair with `web_fetch` to read full pages or product details."
    }

    fn perm(&self) -> PermLevel {
        PermLevel::Read
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Search query (supports operators like site:example.com)."
                },
                "domains": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional list of domains to restrict results to (e.g. [\"anhoch.com\", \"setec.mk\"])."
                },
                "exclude_domains": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional list of domains to exclude from results."
                },
                "max_results": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 15,
                    "description": "Maximum number of results to return (default 8, max 15)."
                },
                "recency": {
                    "type": "string",
                    "enum": ["day", "week", "month", "year"],
                    "description": "Optional freshness filter."
                },
                "provider": {
                    "type": "string",
                    "description": "Optional preferred backend override (e.g. 'tavily', 'exa', 'brave', 'perplexity', 'kagi', 'searxng', 'openai', 'anthropic', 'gemini', 'duckduckgo', 'bing', 'wikipedia')."
                }
            },
            "required": ["query"]
        })
    }

    fn execute(&self, args: &Value, ctx: &ToolContext) -> anyhow::Result<ToolResult> {
        if let Some(interrupted) = ctx.interruption_result("web_search") {
            return Ok(interrupted);
        }
        let Some(query) = args
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(ToolResult::err(
                "web_search requires a non-empty 'query' argument",
            ));
        };
        let str_list = |key: &str| -> Vec<String> {
            args.get(key)
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default()
        };
        let domains = str_list("domains");
        let exclude_domains = str_list("exclude_domains");
        let max_results = args
            .get("max_results")
            .and_then(Value::as_u64)
            .map(|n| (n as usize).clamp(1, MAX_SEARCH_RESULTS))
            .unwrap_or(DEFAULT_SEARCH_MAX_RESULTS);
        let recency = args
            .get("recency")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| matches!(*s, "day" | "week" | "month" | "year"));
        let provider_override = args
            .get("provider")
            .and_then(Value::as_str)
            .and_then(SearchProviderId::parse);

        let cache_key = format!(
            "{}|{}|{}|{}|{}|{}|{}",
            query.to_ascii_lowercase(),
            domains.join(",").to_ascii_lowercase(),
            exclude_domains.join(",").to_ascii_lowercase(),
            max_results,
            recency.unwrap_or(""),
            provider_override
                .map(SearchProviderId::as_str)
                .unwrap_or(""),
            ctx.web.preferred_provider.to_ascii_lowercase()
        );
        if let Some(hit) = shared_web_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_search(&cache_key)
        {
            return Ok(ToolResult::ok(hit.formatted)
                .with_summary(format!("{} results ({}, cached)", hit.count, hit.provider)));
        }

        let search_req = SearchQuery {
            query,
            domains: &domains,
            exclude_domains: &exclude_domains,
            max_results,
            recency,
            provider_override,
        };

        match run_async(execute_search_chain(&search_req, ctx)) {
            Ok(Ok(outcome)) => {
                let prov = outcome.provider.as_str();
                let formatted =
                    format_search_results(query, prov, outcome.answer.as_deref(), &outcome.hits);
                let count = outcome.hits.len();
                shared_web_cache()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert_search(
                        cache_key,
                        CachedSearch {
                            fetched_at: Instant::now(),
                            provider: prov.to_string(),
                            count,
                            formatted: formatted.clone(),
                        },
                    );
                let summary = if count > 0 {
                    format!("{count} results ({prov})")
                } else {
                    format!("grounded answer ({prov})")
                };
                Ok(ToolResult::ok(formatted).with_summary(summary))
            }
            Ok(Err(e)) => {
                if let Some(interrupted) = ctx.interruption_result("web_search") {
                    return Ok(interrupted);
                }
                Ok(ToolResult::err(e).with_summary("search failed"))
            }
            Err(e) => {
                Ok(ToolResult::err(format!("web_search runtime error: {e}")).with_summary("error"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn test_ctx() -> ToolContext {
        ToolContext {
            roots: Vec::new(),
            cancel: Arc::new(AtomicBool::new(false)),
            deadline: Instant::now() + Duration::from_secs(10),
            shell_timeout: Duration::from_secs(10),
            web: WebRuntimeConfig::default(),
        }
    }

    #[test]
    fn normalize_url_upgrades_bare_www_and_rejects_bad_schemes() {
        assert_eq!(
            normalize_web_url("www.anhoch.com/laptops").as_deref(),
            Some("https://www.anhoch.com/laptops")
        );
        assert!(normalize_web_url("file:///etc/passwd").is_none());
        assert!(normalize_web_url("http://user:pass@example.com").is_none());
    }

    #[test]
    fn web_runtime_config_debug_redacts_every_secret() {
        let cfg = WebRuntimeConfig {
            preferred_provider: "auto".into(),
            tavily_api_key: "tvly-secret".into(),
            exa_api_key: "exa-secret".into(),
            openai_search_token: "oauth-secret".into(),
            anthropic_api_key: "sk-ant-secret".into(),
            gemini_api_key: "AIza-secret".into(),
            ..Default::default()
        };
        let dbg = format!("{cfg:?}");
        for secret in [
            "tvly-secret",
            "exa-secret",
            "oauth-secret",
            "sk-ant-secret",
            "AIza-secret",
        ] {
            assert!(!dbg.contains(secret), "secret leaked in Debug: {secret}");
        }
    }

    #[test]
    fn ssrf_blocks_loopback_private_metadata_and_credentials() {
        for bad in [
            "http://127.0.0.1/secret",
            "http://localhost:8080/admin",
            "http://169.254.169.254/latest/meta-data/",
            "http://10.0.0.1/",
            "http://192.168.1.1/",
            "http://172.16.0.5/",
            "http://100.64.0.1/",
            "http://[::1]/",
            "http://[::ffff:127.0.0.1]/",
            "http://[::ffff:169.254.169.254]/",
            "http://user:pass@example.com/",
            "file:///etc/passwd",
            "http://printer.local/",
            "http://metadata.google.internal/",
        ] {
            let parsed = Url::parse(bad).unwrap();
            assert!(
                validate_and_resolve_url(&parsed, FetchPolicy::production()).is_err(),
                "expected SSRF block for {bad}"
            );
        }
        assert!(!is_blocked_ip(IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))));
        assert!(is_blocked_ip(IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))));
    }

    #[tokio::test]
    async fn web_fetch_handles_redirect_gzip_json_ld_llms_txt_and_extract_links() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut req_buf = [0u8; 4096];
                let n = sock.read(&mut req_buf).await.unwrap();
                let req_str = String::from_utf8_lossy(&req_buf[..n]);
                if req_str.starts_with("GET /old ") {
                    let resp = "HTTP/1.1 302 Found\r\nLocation: /\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    sock.write_all(resp.as_bytes()).await.unwrap();
                } else if req_str.starts_with("GET /llms.txt ") {
                    let llms = "# Docs Index\n\n- [API Guide](https://docs.example/api): Complete API reference for fast integration and deployment details.";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/markdown; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{llms}",
                        llms.len()
                    );
                    sock.write_all(resp.as_bytes()).await.unwrap();
                } else {
                    let html = r#"<html><head><title>Skopje Laptops</title>
                        <script type="application/ld+json">{"@type":"Product","name":"ThinkPad E14","offers":{"price":"48990","priceCurrency":"MKD"}}</script>
                        </head><body><main><h1>Laptops</h1><p>Lenovo ThinkPad E14 <a href="/specs">Specs</a>.</p></main></body></html>"#;
                    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
                    gz.write_all(html.as_bytes()).unwrap();
                    let body = gz.finish().unwrap();
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    sock.write_all(head.as_bytes()).await.unwrap();
                    sock.write_all(&body).await.unwrap();
                }
            }
        });

        let ctx = test_ctx();
        let url = format!("http://{addr}/old");
        let res = fetch_url_impl(
            FetchRequest {
                raw_url: &url,
                query: None,
                raw_mode: false,
                extract_links: true,
                max_chars: 8000,
                offset: 0,
                policy: FetchPolicy {
                    allow_loopback: true,
                },
                use_cache: false,
            },
            &ctx,
        )
        .await
        .unwrap();
        server.await.unwrap();

        assert!(!res.is_error, "unexpected error: {}", res.content);
        assert!(res.content.contains("# Skopje Laptops"));
        assert!(res.content.contains("ThinkPad E14"));
        assert!(res.content.contains("48990 MKD"));
        assert!(res.content.contains("## llms.txt"));
        assert!(res.content.contains("API Guide"));
        assert!(res.content.contains("## Extracted Links"));
        assert!(res.content.contains("/specs"));
    }

    #[tokio::test]
    async fn web_fetch_classifies_cloudflare_challenge_without_bypassing() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req_buf = [0u8; 2048];
            let _ = sock.read(&mut req_buf).await;
            let body = "<html><head><title>Just a moment...</title></head><body><script src='/cdn-cgi/challenge-platform/h/b'></script>Cloudflare</body></html>";
            let resp = format!(
                "HTTP/1.1 403 Forbidden\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        });

        let ctx = test_ctx();
        let url = format!("http://{addr}/protected");
        let res = fetch_url_impl(
            FetchRequest {
                raw_url: &url,
                query: None,
                raw_mode: false,
                extract_links: false,
                max_chars: 8000,
                offset: 0,
                policy: FetchPolicy {
                    allow_loopback: true,
                },
                use_cache: false,
            },
            &ctx,
        )
        .await
        .unwrap();
        server.await.unwrap();

        assert!(res.is_error);
        assert!(res.content.contains("Cloudflare"));
        assert_eq!(res.summary.as_deref(), Some("blocked (Cloudflare)"));
    }

    #[test]
    fn web_fetch_rejects_cancelled_context_immediately() {
        let ctx = test_ctx();
        ctx.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let res = WebFetchTool
            .execute(&json!({"url": "https://example.com"}), &ctx)
            .unwrap();
        assert!(res.is_error);
        assert_eq!(res.summary.as_deref(), Some("cancelled"));
    }
}
