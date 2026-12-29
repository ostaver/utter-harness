//! Usage quota tracking (ChatGPT/Codex WHAM + HTTP rate-limit headers) and
//! 53-week local activity aggregation for the `/usage` dashboard.

use crate::api::{MAX_RESPONSE_BODY_BYTES, read_body_capped};
use crate::models::{ActivityUsageEvent, Conversation, RequestCost, Role, Usage};
use crate::providers::auth::chatgpt::{
    ChatGptAuth, OAuthEndpoints, base64url_decode, refresh_tokens,
};
use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, TimeZone, Utc};
use reqwest::header::HeaderMap;
use serde_json::Value;
use std::sync::Arc;
use std::time::Instant;

pub const CHATGPT_USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
pub const CHATGPT_SETTINGS_USAGE_URL: &str = "https://chatgpt.com/#settings/Usage";
pub const ACTIVITY_WEEKS: usize = 53;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaSource {
    WhamEndpoint,
    CodexHeaders,
    ResponseHeaders,
}

#[derive(Debug, Clone, PartialEq)]
pub struct QuotaWindow {
    pub label: String,
    /// Percentage of the quota window already consumed (`0.0..=100.0`).
    pub used_percent: f32,
    pub reset_at_unix: Option<i64>,
    pub window_secs: Option<u64>,
}

impl QuotaWindow {
    /// Percentage of the quota window still available (`0..=100`).
    pub fn remaining_percent(&self) -> u8 {
        (100.0 - self.used_percent).clamp(0.0, 100.0).round() as u8
    }

    /// Consumed fraction (`0.0..=1.0`) for the filled portion of the bar.
    pub fn used_fraction(&self) -> f32 {
        (self.used_percent / 100.0).clamp(0.0, 1.0)
    }

    /// Compact reset countdown matching `2h10m` / `3d13h` / `45m`.
    pub fn format_reset(&self, now_unix: i64) -> Option<String> {
        let reset_at = self.reset_at_unix?;
        let secs = reset_at.saturating_sub(now_unix).max(0) as u64;
        Some(format_countdown_secs(secs))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProviderQuotaSnapshot {
    pub provider_label: String,
    pub plan_type: Option<String>,
    pub windows: Vec<QuotaWindow>,
    pub checked_at_unix_ms: i64,
    pub latency_ms: Option<u64>,
    pub source: QuotaSource,
}

pub fn format_countdown_secs(secs: u64) -> String {
    if secs >= 86_400 {
        let days = secs / 86_400;
        let hours = (secs % 86_400) / 3_600;
        format!("{days}d{hours}h")
    } else if secs >= 3_600 {
        let hours = secs / 3_600;
        let mins = (secs % 3_600) / 60;
        format!("{hours}h{mins}m")
    } else if secs >= 60 {
        format!("{}m", secs / 60)
    } else if secs > 0 {
        format!("{secs}s")
    } else {
        "now".to_string()
    }
}

pub fn format_window_label(secs: u64) -> String {
    if secs >= 86_400 && secs.is_multiple_of(86_400) {
        let d = secs / 86_400;
        if d == 1 {
            "1 day".to_string()
        } else {
            format!("{d} days")
        }
    } else if secs >= 3_600 && secs.is_multiple_of(3_600) {
        let h = secs / 3_600;
        if h == 1 {
            "1 hour".to_string()
        } else {
            format!("{h} hours")
        }
    } else if secs >= 60 {
        let m = secs / 60;
        if m == 1 {
            "1 min".to_string()
        } else {
            format!("{m} mins")
        }
    } else {
        format!("{secs}s")
    }
}

pub fn format_checked_ago(elapsed_ms: u64) -> String {
    if elapsed_ms < 1_000 {
        format!("{elapsed_ms}ms ago")
    } else if elapsed_ms < 60_000 {
        format!("{}s ago", elapsed_ms / 1_000)
    } else if elapsed_ms < 3_600_000 {
        format!("{}m ago", elapsed_ms / 60_000)
    } else {
        format!("{}h ago", elapsed_ms / 3_600_000)
    }
}

fn parse_reset_timestamp(val: &Value, now_unix: i64) -> Option<i64> {
    if let Some(secs) = val.as_i64() {
        return Some(if secs > 10_000_000_000 {
            secs / 1_000
        } else {
            secs
        });
    }
    if let Some(secs) = val.as_f64() {
        let secs = secs.round() as i64;
        return Some(if secs > 10_000_000_000 {
            secs / 1_000
        } else {
            secs
        });
    }
    if let Some(s) = val.as_str() {
        let trimmed = s.trim();
        if let Ok(secs) = trimmed.parse::<i64>() {
            return Some(if secs > 10_000_000_000 {
                secs / 1_000
            } else {
                secs
            });
        }
        if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
            return Some(dt.timestamp());
        }
        if let Some(rel) = parse_duration_string_secs(trimmed) {
            return Some(now_unix.saturating_add(rel as i64));
        }
    }
    None
}

fn parse_duration_string_secs(raw: &str) -> Option<u64> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<f64>() {
        return Some(n.max(0.0).round() as u64);
    }
    let mut total_secs = 0.0f64;
    let mut matched = false;
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let num_start = i;
        while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
            i += 1;
        }
        if num_start == i {
            return None;
        }
        let val: f64 = s[num_start..i].parse().ok()?;
        let unit_start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
            i += 1;
        }
        let unit = &s[unit_start..i];
        let mult = match unit {
            "d" | "day" | "days" => 86_400.0,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3_600.0,
            "m" | "min" | "mins" => 60.0,
            "s" | "sec" | "secs" | "" => 1.0,
            "ms" => 0.001,
            _ => return None,
        };
        total_secs += val * mult;
        matched = true;
    }
    matched.then(|| total_secs.max(0.0).ceil() as u64)
}

fn parse_wham_window(obj: &Value, default_window_secs: u64, now_unix: i64) -> Option<QuotaWindow> {
    let used_percent = obj
        .get("used_percent")
        .or_else(|| obj.get("usedPercent"))
        .and_then(Value::as_f64)
        .map(|v| v.clamp(0.0, 100.0) as f32)
        .or_else(|| {
            obj.get("remaining_percent")
                .or_else(|| obj.get("remainingPercent"))
                .and_then(Value::as_f64)
                .map(|rem| (100.0 - rem).clamp(0.0, 100.0) as f32)
        })?;
    let window_secs = obj
        .get("limit_window_seconds")
        .or_else(|| obj.get("limitWindowSeconds"))
        .and_then(Value::as_u64)
        .or_else(|| {
            obj.get("window_minutes")
                .or_else(|| obj.get("windowMinutes"))
                .and_then(Value::as_u64)
                .map(|m| m.saturating_mul(60))
        })
        .unwrap_or(default_window_secs);
    let reset_at_unix = obj
        .get("reset_at")
        .or_else(|| obj.get("resetAt"))
        .and_then(|v| parse_reset_timestamp(v, now_unix))
        .or_else(|| {
            obj.get("reset_after_seconds")
                .or_else(|| obj.get("resetAfterSeconds"))
                .and_then(Value::as_i64)
                .map(|after| now_unix.saturating_add(after.max(0)))
        });
    Some(QuotaWindow {
        label: format_window_label(window_secs),
        used_percent,
        reset_at_unix,
        window_secs: Some(window_secs),
    })
}

/// Parse OpenAI/ChatGPT WHAM quota JSON (`rate_limit`, `wham.usage`, or top-level windows).
pub fn parse_wham_usage_json(
    val: &Value,
    provider_label: &str,
    now_unix_ms: i64,
    latency_ms: Option<u64>,
) -> Option<ProviderQuotaSnapshot> {
    let now_unix = now_unix_ms / 1_000;
    let container = val
        .get("rate_limit")
        .or_else(|| val.get("rateLimit"))
        .or_else(|| val.get("wham").and_then(|w| w.get("usage")))
        .or_else(|| val.get("usage"))
        .unwrap_or(val);

    let mut windows = Vec::new();
    if let Some(primary) = container
        .get("primary_window")
        .or_else(|| container.get("primaryWindow"))
        && let Some(w) = parse_wham_window(primary, 5 * 3_600, now_unix)
    {
        windows.push(w);
    }
    if let Some(secondary) = container
        .get("secondary_window")
        .or_else(|| container.get("secondaryWindow"))
        && let Some(w) = parse_wham_window(secondary, 7 * 86_400, now_unix)
    {
        windows.push(w);
    }
    if windows.is_empty() {
        return None;
    }
    let plan_type = val
        .get("plan_type")
        .or_else(|| val.get("planType"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Some(ProviderQuotaSnapshot {
        provider_label: provider_label.to_string(),
        plan_type,
        windows,
        checked_at_unix_ms: now_unix_ms,
        latency_ms,
        source: QuotaSource::WhamEndpoint,
    })
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn parse_codex_header_window(
    headers: &HeaderMap,
    prefix: &str,
    default_window_mins: u64,
    now_unix: i64,
) -> Option<QuotaWindow> {
    let used_str = header_str(headers, &format!("x-codex-{prefix}-used-percent"))?;
    let used_percent = used_str.parse::<f64>().ok()?.clamp(0.0, 100.0) as f32;
    let window_mins = header_str(headers, &format!("x-codex-{prefix}-window-minutes"))
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&m| m > 0)
        .unwrap_or(default_window_mins);
    let window_secs = window_mins.saturating_mul(60);
    let reset_at_unix = header_str(headers, &format!("x-codex-{prefix}-reset-at"))
        .and_then(|s| parse_reset_timestamp(&Value::String(s.to_owned()), now_unix))
        .or_else(|| {
            header_str(headers, &format!("x-codex-{prefix}-reset-after-seconds"))
                .and_then(|s| s.parse::<i64>().ok())
                .map(|after| now_unix.saturating_add(after.max(0)))
        });
    Some(QuotaWindow {
        label: format_window_label(window_secs),
        used_percent,
        reset_at_unix,
        window_secs: Some(window_secs),
    })
}

/// Extract quota windows from OpenAI Codex (`x-codex-*`) or standard API
/// (`x-ratelimit-*`) HTTP response headers.
pub fn parse_rate_limit_headers(
    headers: &HeaderMap,
    provider_label: &str,
    now_unix_ms: i64,
) -> Option<ProviderQuotaSnapshot> {
    let now_unix = now_unix_ms / 1_000;
    let mut windows = Vec::new();

    if let Some(w) = parse_codex_header_window(headers, "primary", 300, now_unix) {
        windows.push(w);
    }
    if let Some(w) = parse_codex_header_window(headers, "secondary", 10_080, now_unix) {
        windows.push(w);
    }
    let source = if windows.is_empty() {
        QuotaSource::ResponseHeaders
    } else {
        QuotaSource::CodexHeaders
    };
    let plan_type = header_str(headers, "x-codex-plan-type").map(str::to_owned);

    if windows.is_empty() {
        // Fallback to standard OpenAI-compatible `x-ratelimit-*` headers.
        if let (Some(limit), Some(rem)) = (
            header_str(headers, "x-ratelimit-limit-requests")
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|&n| n > 0.0),
            header_str(headers, "x-ratelimit-remaining-requests")
                .and_then(|s| s.parse::<f64>().ok()),
        ) {
            let used_pct = (((limit - rem) / limit) * 100.0).clamp(0.0, 100.0) as f32;
            let reset_at = header_str(headers, "x-ratelimit-reset-requests")
                .and_then(parse_duration_string_secs)
                .map(|secs| now_unix.saturating_add(secs as i64));
            windows.push(QuotaWindow {
                label: "Requests".to_string(),
                used_percent: used_pct,
                reset_at_unix: reset_at,
                window_secs: None,
            });
        }
        if let (Some(limit), Some(rem)) = (
            header_str(headers, "x-ratelimit-limit-tokens")
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|&n| n > 0.0),
            header_str(headers, "x-ratelimit-remaining-tokens").and_then(|s| s.parse::<f64>().ok()),
        ) {
            let used_pct = (((limit - rem) / limit) * 100.0).clamp(0.0, 100.0) as f32;
            let reset_at = header_str(headers, "x-ratelimit-reset-tokens")
                .and_then(parse_duration_string_secs)
                .map(|secs| now_unix.saturating_add(secs as i64));
            windows.push(QuotaWindow {
                label: "Tokens".to_string(),
                used_percent: used_pct,
                reset_at_unix: reset_at,
                window_secs: None,
            });
        }
    }

    if windows.is_empty() {
        return None;
    }

    Some(ProviderQuotaSnapshot {
        provider_label: provider_label.to_string(),
        plan_type,
        windows,
        checked_at_unix_ms: now_unix_ms,
        latency_ms: None,
        source,
    })
}

fn extract_chatgpt_account_id(access_token: &str) -> Option<String> {
    let payload_b64 = access_token.split('.').nth(1)?;
    let bytes = base64url_decode(payload_b64)?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    claims
        .get("https://api.openai.com/auth")
        .and_then(|v| v.get("chatgpt_account_id"))
        .or_else(|| claims.get("chatgpt_account_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Actively fetch ChatGPT/Codex quota windows from `wham/usage` using the
/// signed-in OAuth session. Never logs tokens or contacts untrusted hosts.
pub async fn fetch_chatgpt_usage_quota(
    client: &reqwest::Client,
    auth: &ChatGptAuth,
    endpoint_override: Option<&str>,
) -> Result<(ProviderQuotaSnapshot, Option<ChatGptAuth>), String> {
    let mut active_auth = auth.clone();
    let mut refreshed_auth: Option<ChatGptAuth> = None;

    if active_auth.needs_refresh(Utc::now().timestamp())
        && active_auth.can_refresh()
        && let Ok(refreshed) =
            refresh_tokens(client, &OAuthEndpoints::default(), &active_auth).await
    {
        active_auth = refreshed.clone();
        refreshed_auth = Some(refreshed);
    }

    if active_auth.access_token.trim().is_empty() {
        return Err("Sign in with ChatGPT to check live quota.".to_string());
    }

    let url = endpoint_override.unwrap_or(CHATGPT_USAGE_URL);
    let started = Instant::now();
    let mut auth_retried = false;

    let bytes = loop {
        let mut req = client
            .get(url)
            .bearer_auth(&active_auth.access_token)
            .header(reqwest::header::ACCEPT, "application/json")
            .timeout(std::time::Duration::from_secs(8));
        if let Some(account_id) = extract_chatgpt_account_id(&active_auth.access_token) {
            req = req.header("ChatGPT-Account-Id", account_id);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("Usage check failed: {e}"))?;

        let status = resp.status();
        if status.as_u16() == 401 && !auth_retried && active_auth.can_refresh() {
            auth_retried = true;
            if let Ok(refreshed) =
                refresh_tokens(client, &OAuthEndpoints::default(), &active_auth).await
            {
                active_auth = refreshed.clone();
                refreshed_auth = Some(refreshed);
                continue;
            }
        }
        if !status.is_success() {
            return Err(format!("Quota endpoint returned HTTP {}", status.as_u16()));
        }
        if resp
            .content_length()
            .is_some_and(|n| n as usize > MAX_RESPONSE_BODY_BYTES)
        {
            return Err("Quota response exceeded size limit.".to_string());
        }
        break read_body_capped(resp)
            .await
            .map_err(|e| format!("Could not read quota response: {e}"))?;
    };

    let latency_ms = started.elapsed().as_millis() as u64;
    let val: Value = serde_json::from_slice(&bytes)
        .map_err(|_| "Quota response was not valid JSON.".to_string())?;
    let now_unix_ms = Utc::now().timestamp_millis();
    let snapshot = parse_wham_usage_json(&val, "OpenAI Codex", now_unix_ms, Some(latency_ms))
        .ok_or_else(|| "Quota response contained no active limit windows.".to_string())?;
    Ok((snapshot, refreshed_auth))
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ActivityCosts {
    pub reported_usd: Option<f64>,
    pub estimated_usd: Option<f64>,
    pub unpriced_requests: u64,
}

impl ActivityCosts {
    fn record(&mut self, cost: RequestCost) {
        match cost {
            RequestCost::Reported(usd) => *self.reported_usd.get_or_insert(0.0) += usd,
            RequestCost::Estimated(usd) => *self.estimated_usd.get_or_insert(0.0) += usd,
            RequestCost::Unknown => self.unpriced_requests += 1,
        }
    }

    fn merge(&mut self, other: &Self) {
        if let Some(usd) = other.reported_usd {
            self.record(RequestCost::Reported(usd));
        }
        if let Some(usd) = other.estimated_usd {
            self.record(RequestCost::Estimated(usd));
        }
        self.unpriced_requests += other.unpriced_requests;
    }
}

#[derive(Debug, Clone)]
pub struct ActivityDay {
    pub date: NaiveDate,
    pub requests: u32,
    pub tokens: u64,
    pub costs: ActivityCosts,
    /// Visual intensity bucket `0..=4`.
    pub level: u8,
}

#[derive(Debug, Clone, Default)]
pub struct RollingWindowStats {
    pub requests: u64,
    pub tokens: u64,
}

#[derive(Debug, Clone)]
pub struct ActivitySummary {
    pub weeks: usize,
    pub total_requests: u64,
    pub total_tokens: u64,
    pub costs: ActivityCosts,
    pub rolling_5h: RollingWindowStats,
    pub rolling_7d: RollingWindowStats,
    /// `(week_column_index, "Jan" | ...)` positioned above the heatmap.
    pub month_labels: Vec<(usize, &'static str)>,
    /// `weeks * 7` cells indexed by `week * 7 + weekday_from_monday`.
    /// `None` marks future days after `today` in the final column.
    pub days: Vec<Option<ActivityDay>>,
}

const MONTH_ABBR: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

pub fn estimate_usage_cost_usd(model: Option<&str>, usage: &Usage) -> Option<f64> {
    match request_cost(model, Some(usage)) {
        RequestCost::Reported(usd) | RequestCost::Estimated(usd) => Some(usd),
        RequestCost::Unknown => None,
    }
}

fn request_cost(model: Option<&str>, usage: Option<&Usage>) -> RequestCost {
    let Some(usage) = usage else {
        return RequestCost::Unknown;
    };
    if let Some(cost) = usage
        .reported_cost_usd
        .filter(|cost| cost.is_finite() && *cost >= 0.0)
    {
        return RequestCost::Reported(cost);
    }
    catalog_usage_cost(model, usage).map_or(RequestCost::Unknown, RequestCost::Estimated)
}

fn catalog_usage_cost(model: Option<&str>, usage: &Usage) -> Option<f64> {
    // Only pre-snapshot records may use today's catalog. A pinned unknown
    // price must never inherit another provider's rate for the same model ID.
    let pricing = usage
        .pricing
        .as_deref()
        .or_else(|| crate::catalog::legacy(model?)?.pricing.as_ref())?;
    if !pricing.known() {
        return None;
    }
    let prompt = crate::prediction_usage::prompt_tokens(usage)?;
    let output = usage
        .completion_tokens
        .or_else(|| usage.total_tokens?.checked_sub(prompt))?;
    let cached = usage.cached_tokens.unwrap_or(0);
    let writes = usage.cache_write_tokens.unwrap_or(0);
    if cached.checked_add(writes)? > prompt {
        return None;
    }
    Some(pricing.estimate(prompt, cached, writes, output))
}

pub fn format_activity_cost(usd: Option<f64>) -> String {
    match usd {
        Some(usd) if usd >= 1.0 => format!("${usd:.2}"),
        Some(usd) => format_cost_compact(usd),
        None => "—".into(),
    }
}

pub fn format_cost_compact(usd: f64) -> String {
    if !usd.is_finite() || usd <= 0.0 {
        "$0".to_string()
    } else if usd < 0.01 {
        "<$0.01".to_string()
    } else if usd < 1.0 {
        format!("${usd:.2}")
    } else {
        format!("${}", usd.round() as u64)
    }
}

pub fn format_compact_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{:.1}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{:.1}k", tokens as f64 / 1_000.0)
    } else {
        tokens.to_string()
    }
}

fn timestamp_ms_to_local_date(ts_ms: i64) -> Option<NaiveDate> {
    Local
        .timestamp_millis_opt(ts_ms)
        .single()
        .map(|dt| dt.date_naive())
        .or_else(|| {
            Utc.timestamp_millis_opt(ts_ms)
                .single()
                .map(|dt| dt.date_naive())
        })
}

pub(crate) fn usage_total_tokens(usage: &Usage) -> u64 {
    crate::prediction_usage::reported_tokens(usage).unwrap_or(0)
}

/// Computes activity heatmap events identically for loaded conversations,
/// unloaded stubs, and streaming disk metadata summaries.
pub(crate) fn collect_activity_events_from_messages<'a>(
    created_at: i64,
    updated_at: i64,
    messages: impl IntoIterator<Item = (Role, bool, Option<i64>, Option<&'a str>, Option<&'a Usage>)>,
    predictions: impl IntoIterator<Item = (&'a str, Option<&'a Usage>)>,
) -> Vec<ActivityUsageEvent> {
    let assistants: Vec<(Option<i64>, Option<&'a str>, Option<&'a Usage>)> = messages
        .into_iter()
        .filter_map(|(role, is_error, msg_ts, model, usage)| {
            (role == Role::Assistant && (!is_error || usage.is_some()))
                .then_some((msg_ts, model, usage))
        })
        .collect();
    let n_assistant = assistants.len();
    let span_start = created_at.min(updated_at);
    let span_end = created_at.max(updated_at);
    let mut events = Vec::with_capacity(n_assistant);

    for (rank, (msg_ts, model, usage)) in assistants.into_iter().enumerate() {
        let ts_ms = msg_ts.unwrap_or_else(|| {
            if n_assistant <= 1 || span_end <= span_start {
                span_end
            } else {
                let frac = rank as f64 / (n_assistant - 1) as f64;
                span_start + ((span_end - span_start) as f64 * frac).round() as i64
            }
        });
        events.push(ActivityUsageEvent {
            ts_ms,
            tokens: usage.map_or(0, usage_total_tokens),
            cost: request_cost(model, usage),
        });
    }

    for (raw_model, usage) in predictions {
        events.push(ActivityUsageEvent {
            ts_ms: updated_at,
            tokens: usage.map_or(0, usage_total_tokens),
            cost: request_cost(Some(raw_model), usage),
        });
    }

    events
}

/// Aggregate local conversations into a Monday-aligned 53-week activity heatmap
/// ending on `today`, plus rolling 5-hour and 7-day local usage windows.
pub fn build_activity_summary(chats: &[Arc<Conversation>], today: NaiveDate) -> ActivitySummary {
    build_activity_summary_at(chats, today, Utc::now().timestamp_millis())
}

pub fn build_activity_summary_at(
    chats: &[Arc<Conversation>],
    today: NaiveDate,
    now_unix_ms: i64,
) -> ActivitySummary {
    let dow_today = today.weekday().num_days_from_monday() as i64;
    let current_week_monday = today - Duration::days(dow_today);
    let start_monday = current_week_monday - Duration::weeks((ACTIVITY_WEEKS - 1) as i64);
    let total_slots = ACTIVITY_WEEKS * 7;
    let cutoff_5h = now_unix_ms.saturating_sub(5 * 3_600 * 1_000);
    let cutoff_7d = now_unix_ms.saturating_sub(7 * 86_400 * 1_000);
    let mut rolling_5h = RollingWindowStats::default();
    let mut rolling_7d = RollingWindowStats::default();

    let mut days: Vec<Option<ActivityDay>> = (0..total_slots)
        .map(|slot| {
            let date = start_monday + Duration::days(slot as i64);
            (date <= today).then_some(ActivityDay {
                date,
                requests: 0,
                tokens: 0,
                costs: ActivityCosts::default(),
                level: 0,
            })
        })
        .collect();

    let mut record = |ev: ActivityUsageEvent| {
        let Some(date) = timestamp_ms_to_local_date(ev.ts_ms) else {
            return;
        };
        if ev.ts_ms >= cutoff_5h {
            rolling_5h.requests = rolling_5h.requests.saturating_add(1);
            rolling_5h.tokens = rolling_5h.tokens.saturating_add(ev.tokens);
        }
        if ev.ts_ms >= cutoff_7d {
            rolling_7d.requests = rolling_7d.requests.saturating_add(1);
            rolling_7d.tokens = rolling_7d.tokens.saturating_add(ev.tokens);
        }
        let offset = (date - start_monday).num_days();
        if offset >= 0
            && let Some(Some(cell)) = days.get_mut(offset as usize)
        {
            cell.requests = cell.requests.saturating_add(1);
            cell.tokens = cell.tokens.saturating_add(ev.tokens);
            cell.costs.record(ev.cost);
        }
    };

    for chat in chats {
        if let Some(meta) = &chat.unloaded_meta {
            meta.activity_events.iter().copied().for_each(&mut record);
            continue;
        }
        let events = collect_activity_events_from_messages(
            chat.created_at,
            chat.updated_at,
            chat.messages.iter().map(|m| {
                (
                    m.role,
                    m.error.unwrap_or(false),
                    m.created_at,
                    m.model.as_deref(),
                    m.usage.as_ref(),
                )
            }),
            chat.prediction_usage
                .iter()
                .map(|p| (p.model.as_str(), p.usage.as_ref())),
        );
        events.into_iter().for_each(&mut record);
    }

    let mut total_requests = 0u64;
    let mut total_tokens = 0u64;
    let mut costs = ActivityCosts::default();
    let mut max_daily_requests = 0u32;

    for cell in days.iter().flatten() {
        total_requests = total_requests.saturating_add(u64::from(cell.requests));
        total_tokens = total_tokens.saturating_add(cell.tokens);
        costs.merge(&cell.costs);
        max_daily_requests = max_daily_requests.max(cell.requests);
    }

    if max_daily_requests > 0 {
        for cell in days.iter_mut().flatten() {
            cell.level = if cell.requests == 0 {
                0
            } else {
                let ratio = cell.requests as f32 / max_daily_requests as f32;
                if ratio <= 0.25 {
                    1
                } else if ratio <= 0.50 {
                    2
                } else if ratio <= 0.75 {
                    3
                } else {
                    4
                }
            };
        }
    }

    // Build month labels aligned to the first week whose Monday falls in each month
    // (updating `last_month` only when emitted so adjacent months like Dec -> Jan
    // are never skipped).
    let mut month_labels: Vec<(usize, &'static str)> = Vec::new();
    let mut last_month: Option<u32> = None;
    let mut last_col: Option<usize> = None;
    for week in 0..ACTIVITY_WEEKS {
        let week_start = start_monday + Duration::weeks(week as i64);
        let month_for_col = week_start.month();
        if Some(month_for_col) != last_month {
            let far_enough = last_col.is_none_or(|prev| week >= prev + 2);
            if far_enough {
                let idx = (month_for_col.saturating_sub(1) as usize).min(11);
                month_labels.push((week, MONTH_ABBR[idx]));
                last_col = Some(week);
                last_month = Some(month_for_col);
            }
        }
    }

    ActivitySummary {
        weeks: ACTIVITY_WEEKS,
        total_requests,
        total_tokens,
        costs,
        rolling_5h,
        rolling_7d,
        month_labels,
        days,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Message;
    use reqwest::header::{HeaderName, HeaderValue};
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn parses_wham_usage_primary_and_secondary_windows() {
        let now_ms = 1_798_000_000_000i64;
        let now_s = now_ms / 1_000;
        let payload = json!({
            "plan_type": "plus",
            "rate_limit": {
                "primary_window": {
                    "used_percent": 23.0,
                    "limit_window_seconds": 18000,
                    "reset_at": now_s + 2 * 3600 + 10 * 60
                },
                "secondary_window": {
                    "used_percent": 69.0,
                    "limit_window_seconds": 604800,
                    "reset_at": now_s + 3 * 86400 + 13 * 3600
                }
            }
        });
        let snap = parse_wham_usage_json(&payload, "OpenAI Codex", now_ms, Some(480)).unwrap();
        assert_eq!(snap.plan_type.as_deref(), Some("plus"));
        assert_eq!(snap.windows.len(), 2);
        assert_eq!(snap.windows[0].label, "5 hours");
        assert_eq!(snap.windows[0].remaining_percent(), 77);
        assert_eq!(
            snap.windows[0].format_reset(now_s).as_deref(),
            Some("2h10m")
        );
        assert_eq!(snap.windows[1].label, "7 days");
        assert_eq!(snap.windows[1].remaining_percent(), 31);
        assert_eq!(
            snap.windows[1].format_reset(now_s).as_deref(),
            Some("3d13h")
        );
    }

    #[test]
    fn parses_codex_and_standard_rate_limit_headers() {
        let now_ms = 1_798_000_000_000i64;
        let now_s = now_ms / 1_000;
        let mut codex = HeaderMap::new();
        codex.insert(
            HeaderName::from_static("x-codex-primary-used-percent"),
            HeaderValue::from_static("23"),
        );
        codex.insert(
            HeaderName::from_static("x-codex-primary-window-minutes"),
            HeaderValue::from_static("300"),
        );
        codex.insert(
            HeaderName::from_static("x-codex-primary-reset-after-seconds"),
            HeaderValue::from_static("7800"),
        );
        codex.insert(
            HeaderName::from_static("x-codex-secondary-used-percent"),
            HeaderValue::from_static("69"),
        );
        codex.insert(
            HeaderName::from_static("x-codex-secondary-window-minutes"),
            HeaderValue::from_static("10080"),
        );
        codex.insert(
            HeaderName::from_static("x-codex-plan-type"),
            HeaderValue::from_static("pro"),
        );
        let snap = parse_rate_limit_headers(&codex, "OpenAI Codex", now_ms).unwrap();
        assert_eq!(snap.source, QuotaSource::CodexHeaders);
        assert_eq!(snap.plan_type.as_deref(), Some("pro"));
        assert_eq!(snap.windows.len(), 2);
        assert_eq!(snap.windows[0].label, "5 hours");
        assert_eq!(snap.windows[0].remaining_percent(), 77);
        assert_eq!(
            snap.windows[0].format_reset(now_s).as_deref(),
            Some("2h10m")
        );
        assert_eq!(snap.windows[1].label, "7 days");
        assert_eq!(snap.windows[1].remaining_percent(), 31);

        let mut std_hdrs = HeaderMap::new();
        std_hdrs.insert(
            HeaderName::from_static("x-ratelimit-limit-requests"),
            HeaderValue::from_static("100"),
        );
        std_hdrs.insert(
            HeaderName::from_static("x-ratelimit-remaining-requests"),
            HeaderValue::from_static("80"),
        );
        std_hdrs.insert(
            HeaderName::from_static("x-ratelimit-reset-requests"),
            HeaderValue::from_static("12m30s"),
        );
        let std_snap = parse_rate_limit_headers(&std_hdrs, "OpenAI", now_ms).unwrap();
        assert_eq!(std_snap.source, QuotaSource::ResponseHeaders);
        assert_eq!(std_snap.windows.len(), 1);
        assert_eq!(std_snap.windows[0].label, "Requests");
        assert_eq!(std_snap.windows[0].remaining_percent(), 80);
        assert_eq!(
            std_snap.windows[0].format_reset(now_s).as_deref(),
            Some("12m")
        );
    }

    #[tokio::test]
    async fn fetches_wham_usage_over_loopback() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/wham/usage", listener.local_addr().unwrap());
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let auth = ChatGptAuth {
            access_token: "test-token".into(),
            ..Default::default()
        };

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 2048];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
            assert!(req.contains("authorization: bearer test-token"));
            let body = r#"{"plan_type":"plus","rate_limit":{"primary_window":{"used_percent":23,"limit_window_seconds":18000,"reset_after_seconds":7800},"secondary_window":{"used_percent":69,"limit_window_seconds":604800,"reset_after_seconds":306000}}}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        });

        let (snap, refreshed) = fetch_chatgpt_usage_quota(&client, &auth, Some(&url))
            .await
            .unwrap();
        server.await.unwrap();
        assert!(refreshed.is_none());
        assert_eq!(snap.windows.len(), 2);
        assert_eq!(snap.windows[0].remaining_percent(), 77);
        assert_eq!(snap.windows[1].remaining_percent(), 31);
    }

    #[test]
    fn reported_cost_wins_and_pinned_unknown_does_not_fall_back() {
        let mut usage = Usage {
            prompt_tokens: Some(1_000_000),
            completion_tokens: Some(0),
            reported_cost_usd: Some(0.0),
            pricing: Some(Default::default()),
            ..Default::default()
        };
        assert_eq!(estimate_usage_cost_usd(Some("gpt-4o"), &usage), Some(0.0));
        usage.reported_cost_usd = None;
        assert_eq!(estimate_usage_cost_usd(Some("gpt-4o"), &usage), None);
        usage.pricing = None;
        assert_eq!(
            estimate_usage_cost_usd(Some("private-gpt-4o-mini-copy"), &usage),
            None
        );
    }

    #[test]
    fn pricing_recovers_either_split_and_counts_cache_once() {
        let mut usage = Usage {
            total_tokens: Some(2_000_000),
            completion_tokens: Some(1_000_000),
            cached_tokens: Some(500_000),
            cache_write_tokens: Some(250_000),
            pricing: Some(crate::catalog::Pricing::new(2.0, 8.0, Some(1.0), Some(4.0)).into()),
            ..Default::default()
        };
        assert_eq!(estimate_usage_cost_usd(None, &usage), Some(10.0));
        usage.completion_tokens = None;
        assert_eq!(estimate_usage_cost_usd(None, &usage), None);
        usage.prompt_tokens = Some(1_000_000);
        assert_eq!(estimate_usage_cost_usd(None, &usage), Some(10.0));
        usage.cached_tokens = Some(1_000_000);
        assert_eq!(estimate_usage_cost_usd(None, &usage), None);
    }

    #[test]
    fn activity_separates_reported_estimated_and_unknown_costs() {
        let mut chat: Conversation = serde_json::from_value(json!({
            "id":"chat", "title":"example", "createdAt":0, "updatedAt":0,
            "messages":[{"id":"answer", "role":"assistant", "content":"Done"},
                {"id":"estimated", "role":"assistant", "content":"Done"},
                {"id":"zero", "role":"assistant", "content":"Done"}]
        }))
        .unwrap();
        let priced_usage = Usage {
            prompt_tokens: Some(1_000_000),
            completion_tokens: Some(0),
            pricing: Some(crate::catalog::Pricing::new(2.0, 8.0, None, None).into()),
            ..Default::default()
        };
        chat.messages[1].usage = Some(priced_usage.clone());
        chat.messages[2].usage = Some(Usage {
            reported_cost_usd: Some(0.0),
            ..priced_usage.clone()
        });
        chat.prediction_usage
            .push(crate::prediction_usage::PredictionUsage {
                usage: Some(Usage {
                    reported_cost_usd: Some(0.25),
                    ..priced_usage
                }),
                ..Default::default()
            });
        let today = timestamp_ms_to_local_date(0).unwrap();
        let summary = build_activity_summary_at(&[Arc::new(chat)], today, 0);
        assert_eq!(summary.total_requests, 4);
        let expected = ActivityCosts {
            reported_usd: Some(0.25),
            estimated_usd: Some(2.0),
            unpriced_requests: 1,
        };
        assert_eq!(summary.costs, expected);
        let day = summary
            .days
            .iter()
            .flatten()
            .find(|d| d.date == today)
            .unwrap();
        assert_eq!(day.costs, expected);
        assert_eq!(format_activity_cost(None), "—");
        assert_eq!(format_activity_cost(Some(0.0)), "$0");
    }

    #[test]
    fn builds_53_week_activity_heatmap_and_masks_future_days() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 23).unwrap(); // Wednesday
        let tuesday_ts = Local
            .with_ymd_and_hms(2026, 12, 22, 14, 0, 0)
            .single()
            .unwrap()
            .timestamp_millis();
        let wednesday_ts = Local
            .with_ymd_and_hms(2026, 12, 23, 10, 0, 0)
            .single()
            .unwrap()
            .timestamp_millis();

        let chat = Arc::new(Conversation {
            id: "c1".into(),
            title: "Test".into(),
            created_at: tuesday_ts,
            updated_at: wednesday_ts,
            skill: None,
            compaction: None,
            goal: None,
            prediction_usage: Vec::new(),
            pinned: false,
            folder: None,
            tags: Vec::new(),
            forked_from: None,
            unloaded_meta: None,
            messages: vec![
                Message {
                    id: "m1".into(),
                    role: Role::Assistant,
                    content: "ok".into(),
                    created_at: Some(tuesday_ts),
                    error: None,
                    interruption: None,
                    notice: None,
                    thinking: None,
                    thought_ms: None,
                    work_ms: None,
                    model: Some("luna-6".into()),
                    usage: Some(Usage {
                        prompt_tokens: Some(100_000),
                        cached_tokens: Some(50_000),
                        completion_tokens: Some(10_000),
                        total_tokens: Some(110_000),
                        reported_cost_usd: Some(0.25),
                        ..Default::default()
                    }),
                    tokens_per_second: None,
                    attachments: Vec::new(),
                    tool_calls: None,
                    tool_call_id: None,
                    tool_info: None,
                },
                Message {
                    id: "m2".into(),
                    role: Role::Assistant,
                    content: "ok 2".into(),
                    created_at: Some(wednesday_ts),
                    error: None,
                    interruption: None,
                    notice: None,
                    thinking: None,
                    thought_ms: None,
                    work_ms: None,
                    model: Some("luna-6".into()),
                    usage: Some(Usage {
                        prompt_tokens: Some(200_000),
                        cached_tokens: None,
                        completion_tokens: Some(20_000),
                        total_tokens: Some(220_000),
                        reported_cost_usd: Some(0.50),
                        ..Default::default()
                    }),
                    tokens_per_second: None,
                    attachments: Vec::new(),
                    tool_calls: None,
                    tool_call_id: None,
                    tool_info: None,
                },
            ],
        });

        let summary = build_activity_summary_at(&[chat], today, wednesday_ts + 3_600_000);
        assert_eq!(summary.weeks, 53);
        assert_eq!(summary.days.len(), 53 * 7);
        assert_eq!(summary.total_requests, 2);
        assert_eq!(summary.total_tokens, 330_000);
        assert_eq!(summary.costs.reported_usd, Some(0.75));
        assert_eq!(summary.costs.estimated_usd, None);
        assert_eq!(summary.costs.unpriced_requests, 0);
        assert_eq!(summary.rolling_5h.requests, 1);
        assert_eq!(summary.rolling_7d.requests, 2);

        // Final week (col 52): Mon=0, Tue=1 (1 req), Wed=2 (1 req), Thu=3..Sun=6 are None (future).
        let base = 52 * 7;
        assert_eq!(summary.days[base].as_ref().unwrap().requests, 0);
        assert_eq!(summary.days[base + 1].as_ref().unwrap().requests, 1);
        assert_eq!(summary.days[base + 1].as_ref().unwrap().level, 4);
        assert_eq!(summary.days[base + 2].as_ref().unwrap().requests, 1);
        assert!(summary.days[base + 3].is_none());
        assert!(summary.days[base + 6].is_none());
        let months: Vec<&str> = summary.month_labels.iter().map(|(_, m)| *m).collect();
        assert_eq!(months[0], "Dec");
        assert_eq!(months[1], "Jan");
        assert!(months.len() >= 13);
    }
}
