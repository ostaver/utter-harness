//! Official API-key quota and balance probes for supported providers.
//! Only compiled official endpoints from `crate::providers::registry` are probed.

use super::probe::{ProbeFailure, fetch_json};
use super::{
    ProviderQuotaSnapshot, QuotaError, QuotaSource, QuotaWindow, format_window_label,
    parse_reset_timestamp,
};
use crate::providers::registry;
use chrono::Utc;
use serde_json::Value;
use std::time::Instant;

const OPENROUTER_KEY_URL: &str = "https://openrouter.ai/api/v1/key";
const DEEPSEEK_BALANCE_URL: &str = "https://api.deepseek.com/user/balance";
const MOONSHOT_AI_BALANCE_URL: &str = "https://api.moonshot.ai/v1/users/me/balance";
const MOONSHOT_CN_BALANCE_URL: &str = "https://api.moonshot.cn/v1/users/me/balance";
const ZAI_QUOTA_URL: &str = "https://api.z.ai/api/monitor/usage/quota/limit";
const MINIMAX_IO_QUOTA_URL: &str = "https://api.minimax.io/v1/token_plan/remains";
const MINIMAX_COM_QUOTA_URL: &str = "https://api.minimaxi.com/v1/token_plan/remains";

pub(super) fn supports_api_key_probe(base_url: &str) -> bool {
    registry::resolve(base_url).is_some_and(|p| {
        matches!(
            p.id,
            "openrouter" | "deepseek" | "moonshot" | "zai" | "minimax"
        )
    })
}

fn target_for_provider(
    provider_id: &str,
    base_url: &str,
    api_key: &str,
) -> Option<(&'static str, &'static str, String)> {
    let trimmed_base = base_url.trim().to_ascii_lowercase();
    let key = api_key.trim();
    match provider_id {
        "openrouter" => Some(("openrouter", OPENROUTER_KEY_URL, format!("Bearer {key}"))),
        "deepseek" => Some(("deepseek", DEEPSEEK_BALANCE_URL, format!("Bearer {key}"))),
        "moonshot" => {
            let url = if trimmed_base.contains("api.moonshot.cn") {
                MOONSHOT_CN_BALANCE_URL
            } else {
                MOONSHOT_AI_BALANCE_URL
            };
            Some(("moonshot", url, format!("Bearer {key}")))
        }
        // Z.ai monitor quota endpoint expects the raw API key directly, NO "Bearer " prefix.
        "zai" => Some(("zai", ZAI_QUOTA_URL, key.to_string())),
        "minimax" => {
            let url = if trimmed_base.contains("api.minimaxi.com") {
                MINIMAX_COM_QUOTA_URL
            } else {
                MINIMAX_IO_QUOTA_URL
            };
            Some(("minimax", url, format!("Bearer {key}")))
        }
        _ => None,
    }
}

pub(super) async fn probe_api_key(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
) -> Result<ProviderQuotaSnapshot, ProbeFailure> {
    let Some(provider) = registry::resolve(base_url) else {
        return Err(ProbeFailure::from(QuotaError::HeadersOnly));
    };
    let Some((id, url, auth_header)) = target_for_provider(provider.id, base_url, api_key) else {
        return Err(ProbeFailure::from(QuotaError::HeadersOnly));
    };
    let is_cn = url.contains(".cn/") || url.contains("minimaxi.com/");
    probe_api_key_with_url(
        client,
        id,
        provider.label,
        url,
        &auth_header,
        is_cn,
        Utc::now().timestamp_millis(),
    )
    .await
}

pub(super) async fn probe_api_key_with_url(
    client: &reqwest::Client,
    provider_id: &str,
    provider_label: &str,
    url: &str,
    auth_header: &str,
    is_cn_host: bool,
    now_unix_ms: i64,
) -> Result<ProviderQuotaSnapshot, ProbeFailure> {
    let started = Instant::now();
    let val = fetch_json(client, url, auth_header, None).await?;
    let latency_ms = started.elapsed().as_millis() as u64;
    parse_provider_json(
        provider_id,
        provider_label,
        &val,
        is_cn_host,
        now_unix_ms,
        Some(latency_ms),
    )
}

fn parse_provider_json(
    provider_id: &str,
    provider_label: &str,
    val: &Value,
    is_cn_host: bool,
    now_unix_ms: i64,
    latency_ms: Option<u64>,
) -> Result<ProviderQuotaSnapshot, ProbeFailure> {
    match provider_id {
        "openrouter" => parse_openrouter(val, provider_label, now_unix_ms, latency_ms)
            .ok_or_else(|| ProbeFailure::from(QuotaError::Unavailable)),
        "deepseek" => parse_deepseek(val, provider_label, now_unix_ms, latency_ms)
            .ok_or_else(|| ProbeFailure::from(QuotaError::Unavailable)),
        "moonshot" => parse_moonshot(val, provider_label, is_cn_host, now_unix_ms, latency_ms),
        "zai" => parse_zai(val, provider_label, now_unix_ms, latency_ms),
        "minimax" => parse_minimax(val, provider_label, now_unix_ms, latency_ms),
        _ => Err(ProbeFailure::from(QuotaError::HeadersOnly)),
    }
}

fn json_finite_f64(val: &Value) -> Option<f64> {
    if let Some(n) = val.as_f64() {
        return n.is_finite().then_some(n);
    }
    val.as_str()
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|n| n.is_finite())
}

fn currency_symbol(currency: &str) -> &'static str {
    match currency.trim().to_ascii_uppercase().as_str() {
        "CNY" | "RMB" | "JPY" => "¥",
        "EUR" => "€",
        "GBP" => "£",
        _ => "$",
    }
}

fn parse_openrouter(
    val: &Value,
    provider_label: &str,
    now_unix_ms: i64,
    latency_ms: Option<u64>,
) -> Option<ProviderQuotaSnapshot> {
    let data = val.get("data").unwrap_or(val);
    let usage = data
        .get("usage")
        .and_then(json_finite_f64)
        .filter(|&u| u >= 0.0);
    let limit = data
        .get("limit")
        .and_then(json_finite_f64)
        .filter(|&l| l > 0.0);
    let limit_remaining = data
        .get("limit_remaining")
        .and_then(json_finite_f64)
        .map(|r| r.max(0.0));
    let is_free_tier = data
        .get("is_free_tier")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if let Some(limit_val) = limit {
        let remaining = limit_remaining
            .unwrap_or_else(|| (limit_val - usage.unwrap_or(0.0)).max(0.0))
            .min(limit_val);
        let used_percent = (((limit_val - remaining) / limit_val) * 100.0).clamp(0.0, 100.0) as f32;
        let label = match data
            .get("limit_reset")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("daily") => "Daily limit",
            Some("weekly") => "Weekly limit",
            Some("monthly") => "Monthly limit",
            _ => "Key limit",
        };
        return Some(ProviderQuotaSnapshot {
            provider_label: provider_label.to_string(),
            plan_type: Some(format!("${remaining:.2} / ${limit_val:.2} left")),
            windows: vec![QuotaWindow {
                label: label.to_string(),
                used_percent,
                reset_at_unix: None,
                window_secs: None,
            }],
            checked_at_unix_ms: now_unix_ms,
            latency_ms,
            source: QuotaSource::Account,
        });
    }

    let plan_type = match (is_free_tier, usage) {
        (true, Some(u)) if u > 0.0 => format!("Free tier · ${u:.2} used"),
        (true, _) => "Free tier".to_string(),
        (false, Some(u)) => format!("${u:.2} used"),
        (false, None) => return None,
    };

    Some(ProviderQuotaSnapshot {
        provider_label: provider_label.to_string(),
        plan_type: Some(plan_type),
        windows: Vec::new(),
        checked_at_unix_ms: now_unix_ms,
        latency_ms,
        source: QuotaSource::Balance,
    })
}

fn parse_deepseek(
    val: &Value,
    provider_label: &str,
    now_unix_ms: i64,
    latency_ms: Option<u64>,
) -> Option<ProviderQuotaSnapshot> {
    let is_available = val
        .get("is_available")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let infos = val.get("balance_infos").and_then(Value::as_array)?;
    let mut parts = Vec::new();
    for info in infos {
        let currency = info
            .get("currency")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("USD");
        let Some(total) = info.get("total_balance").and_then(json_finite_f64) else {
            continue;
        };
        let sym = currency_symbol(currency);
        parts.push(format!("{sym}{total:.2} {}", currency.to_ascii_uppercase()));
    }
    if parts.is_empty() {
        return None;
    }
    let mut summary = parts.join(" · ");
    if !is_available {
        summary.push_str(" (depleted)");
    }
    Some(ProviderQuotaSnapshot {
        provider_label: provider_label.to_string(),
        plan_type: Some(summary),
        windows: Vec::new(),
        checked_at_unix_ms: now_unix_ms,
        latency_ms,
        source: QuotaSource::Balance,
    })
}

fn parse_moonshot(
    val: &Value,
    provider_label: &str,
    is_cn_host: bool,
    now_unix_ms: i64,
    latency_ms: Option<u64>,
) -> Result<ProviderQuotaSnapshot, ProbeFailure> {
    if val.get("status").and_then(Value::as_bool) == Some(false) {
        return Err(ProbeFailure::from(
            match val.get("code").and_then(Value::as_i64) {
                Some(401) => QuotaError::Auth,
                Some(403) => QuotaError::Forbidden,
                Some(429) => QuotaError::RateLimited,
                _ => QuotaError::Unavailable,
            },
        ));
    }
    let data = val.get("data").unwrap_or(val);
    let balance = data
        .get("available_balance")
        .or_else(|| data.get("balance"))
        .and_then(json_finite_f64)
        .ok_or_else(|| ProbeFailure::from(QuotaError::Unavailable))?;
    let sym = if is_cn_host { "¥" } else { "$" };
    Ok(ProviderQuotaSnapshot {
        provider_label: provider_label.to_string(),
        plan_type: Some(format!("{sym}{balance:.2}")),
        windows: Vec::new(),
        checked_at_unix_ms: now_unix_ms,
        latency_ms,
        source: QuotaSource::Balance,
    })
}

fn parse_zai(
    val: &Value,
    provider_label: &str,
    now_unix_ms: i64,
    latency_ms: Option<u64>,
) -> Result<ProviderQuotaSnapshot, ProbeFailure> {
    if let Some(code) = val.get("code").and_then(Value::as_i64)
        && code != 200
        && code != 0
    {
        return Err(ProbeFailure::from(match code {
            401 => QuotaError::Auth,
            403 => QuotaError::Forbidden,
            429 => QuotaError::RateLimited,
            _ => QuotaError::Unavailable,
        }));
    }
    let data = val.get("data").unwrap_or(val);
    let limits = data
        .get("limits")
        .and_then(Value::as_array)
        .ok_or_else(|| ProbeFailure::from(QuotaError::Unavailable))?;
    let now_unix = now_unix_ms / 1_000;
    let mut windows = Vec::new();
    for item in limits {
        let Some(pct) = item.get("percentage").and_then(json_finite_f64) else {
            continue;
        };
        let unit = item.get("unit").and_then(Value::as_u64);
        let kind = item
            .get("type")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let (label, window_secs) = match unit {
            Some(3) => ("5 hours", Some(5 * 3_600)),
            Some(6) => ("7 days", Some(7 * 86_400)),
            Some(5) => ("Monthly", Some(30 * 86_400)),
            _ => match kind {
                "TOKENS_LIMIT" => ("Tokens", None),
                "TIME_LIMIT" => ("Usage limit", None),
                _ => ("Quota", None),
            },
        };
        let reset_at_unix = item
            .get("nextResetTime")
            .or_else(|| item.get("next_reset_time"))
            .and_then(|v| parse_reset_timestamp(v, now_unix));
        windows.push(QuotaWindow {
            label: label.to_string(),
            used_percent: pct.clamp(0.0, 100.0) as f32,
            reset_at_unix,
            window_secs,
        });
    }
    if windows.is_empty() {
        return Err(ProbeFailure::from(QuotaError::Unavailable));
    }
    let plan_type = data
        .get("level")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 40)
        .map(str::to_owned);
    Ok(ProviderQuotaSnapshot {
        provider_label: provider_label.to_string(),
        plan_type,
        windows,
        checked_at_unix_ms: now_unix_ms,
        latency_ms,
        source: QuotaSource::Account,
    })
}

struct MinimaxWindowKeys {
    remaining_pct: &'static str,
    usage_count: &'static str,
    total_count: &'static str,
    start: &'static str,
    end: &'static str,
    remains_ms: &'static str,
    default_label: &'static str,
    default_secs: u64,
}

fn minimax_window(item: &Value, keys: &MinimaxWindowKeys, now_unix: i64) -> Option<QuotaWindow> {
    let used_percent = item
        .get(keys.remaining_pct)
        .and_then(json_finite_f64)
        .map(|rem| (100.0 - rem).clamp(0.0, 100.0) as f32)
        .or_else(|| {
            let total = item
                .get(keys.total_count)
                .and_then(json_finite_f64)
                .filter(|&t| t > 0.0)?;
            let usage = item
                .get(keys.usage_count)
                .and_then(json_finite_f64)
                .filter(|&u| u >= 0.0)?;
            Some(((usage / total) * 100.0).clamp(0.0, 100.0) as f32)
        })?;
    let start_ts = item
        .get(keys.start)
        .and_then(|v| parse_reset_timestamp(v, now_unix));
    let end_ts = item
        .get(keys.end)
        .and_then(|v| parse_reset_timestamp(v, now_unix));
    let reset_at_unix = end_ts.or_else(|| {
        item.get(keys.remains_ms)
            .and_then(json_finite_f64)
            .filter(|&ms| ms >= 0.0)
            .map(|ms| now_unix.saturating_add((ms / 1_000.0).round() as i64))
    });
    let window_secs = match (start_ts, end_ts) {
        (Some(s), Some(e)) if e > s => Some((e - s) as u64),
        _ => Some(keys.default_secs),
    };
    let label = window_secs
        .filter(|&secs| secs > 0)
        .map(format_window_label)
        .unwrap_or_else(|| keys.default_label.to_string());
    Some(QuotaWindow {
        label,
        used_percent,
        reset_at_unix,
        window_secs,
    })
}

const MINIMAX_INTERVAL_KEYS: MinimaxWindowKeys = MinimaxWindowKeys {
    remaining_pct: "current_interval_remaining_percent",
    usage_count: "current_interval_usage_count",
    total_count: "current_interval_total_count",
    start: "start_time",
    end: "end_time",
    remains_ms: "remains_time",
    default_label: "5 hours",
    default_secs: 5 * 3_600,
};

const MINIMAX_WEEKLY_KEYS: MinimaxWindowKeys = MinimaxWindowKeys {
    remaining_pct: "current_weekly_remaining_percent",
    usage_count: "current_weekly_usage_count",
    total_count: "current_weekly_total_count",
    start: "weekly_start_time",
    end: "weekly_end_time",
    remains_ms: "weekly_remains_time",
    default_label: "7 days",
    default_secs: 7 * 86_400,
};

fn parse_minimax(
    val: &Value,
    provider_label: &str,
    now_unix_ms: i64,
    latency_ms: Option<u64>,
) -> Result<ProviderQuotaSnapshot, ProbeFailure> {
    if let Some(code) = val
        .get("base_resp")
        .and_then(|b| b.get("status_code"))
        .and_then(Value::as_i64)
        && code != 0
    {
        return Err(ProbeFailure::from(match code {
            1004 | 401 => QuotaError::Auth,
            403 => QuotaError::Forbidden,
            429 => QuotaError::RateLimited,
            _ => QuotaError::Unavailable,
        }));
    }
    let models = val
        .get("model_remains")
        .and_then(Value::as_array)
        .ok_or_else(|| ProbeFailure::from(QuotaError::Unavailable))?;
    let item = models
        .iter()
        .find(|m| {
            m.get("model_name")
                .and_then(Value::as_str)
                .is_some_and(|n| n.eq_ignore_ascii_case("general"))
        })
        .or_else(|| models.first())
        .ok_or_else(|| ProbeFailure::from(QuotaError::Unavailable))?;

    let now_unix = now_unix_ms / 1_000;
    let mut windows = Vec::new();
    if let Some(interval) = minimax_window(item, &MINIMAX_INTERVAL_KEYS, now_unix) {
        windows.push(interval);
    }
    if let Some(weekly) = minimax_window(item, &MINIMAX_WEEKLY_KEYS, now_unix) {
        windows.push(weekly);
    }
    if windows.is_empty() {
        return Err(ProbeFailure::from(QuotaError::Unavailable));
    }
    Ok(ProviderQuotaSnapshot {
        provider_label: provider_label.to_string(),
        plan_type: None,
        windows,
        checked_at_unix_ms: now_unix_ms,
        latency_ms,
        source: QuotaSource::Account,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn serve_once(body: &'static str) -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/probe", listener.local_addr().unwrap());
        let handle = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            req
        });
        (url, handle)
    }

    #[test]
    fn only_supported_official_providers_are_probed() {
        for url in [
            "https://openrouter.ai/api/v1",
            "https://api.deepseek.com",
            "https://api.deepseek.com/v1",
            "https://api.moonshot.ai/v1",
            "https://api.moonshot.cn/v1",
            "https://api.z.ai/api/anthropic",
            "https://api.minimax.io/anthropic",
        ] {
            assert!(
                supports_api_key_probe(url),
                "expected probe support for {url}"
            );
        }
        for url in [
            "https://api.openai.com/v1",
            "https://api.anthropic.com/v1",
            "https://example.test/v1",
            "https://api.z.ai/custom-proxy",
        ] {
            assert!(
                !supports_api_key_probe(url),
                "unexpected probe support for {url}"
            );
        }
        assert_eq!(
            target_for_provider("moonshot", "https://api.moonshot.cn/v1", "k")
                .unwrap()
                .1,
            MOONSHOT_CN_BALANCE_URL
        );
        assert_eq!(
            target_for_provider("moonshot", "https://api.moonshot.ai/v1", "k")
                .unwrap()
                .1,
            MOONSHOT_AI_BALANCE_URL
        );
        // Z.ai must send the raw key directly without Bearer prefix.
        assert_eq!(
            target_for_provider("zai", "https://api.z.ai/api/anthropic", "raw-key")
                .unwrap()
                .2,
            "raw-key"
        );
    }

    #[tokio::test]
    async fn probes_all_supported_providers_over_loopback() {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let now_ms = 1_798_000_000_000i64;

        // OpenRouter with limit
        let (url, h) = serve_once(
            r#"{"data":{"usage":4.5,"limit":50.0,"limit_remaining":45.5,"limit_reset":"monthly","is_free_tier":false}}"#,
        )
        .await;
        let snap = probe_api_key_with_url(
            &client,
            "openrouter",
            "OpenRouter",
            &url,
            "Bearer or-k",
            false,
            now_ms,
        )
        .await
        .unwrap();
        assert!(
            h.await
                .unwrap()
                .to_ascii_lowercase()
                .contains("authorization: bearer or-k")
        );
        assert_eq!(snap.source, QuotaSource::Account);
        assert_eq!(snap.windows.len(), 1);
        assert_eq!(snap.windows[0].label, "Monthly limit");
        assert!((snap.windows[0].used_percent - 9.0).abs() < 0.01);
        assert_eq!(snap.plan_type.as_deref(), Some("$45.50 / $50.00 left"));

        // DeepSeek balance
        let (url, h) = serve_once(
            r#"{"is_available":true,"balance_infos":[{"currency":"USD","total_balance":"12.34"}]}"#,
        )
        .await;
        let snap = probe_api_key_with_url(
            &client,
            "deepseek",
            "DeepSeek",
            &url,
            "Bearer ds-k",
            false,
            now_ms,
        )
        .await
        .unwrap();
        h.await.unwrap();
        assert_eq!(snap.source, QuotaSource::Balance);
        assert_eq!(snap.plan_type.as_deref(), Some("$12.34 USD"));

        // Moonshot .cn host
        let (url, h) = serve_once(
            r#"{"code":0,"status":true,"data":{"available_balance":10.5,"balance":10.5}}"#,
        )
        .await;
        let snap = probe_api_key_with_url(
            &client,
            "moonshot",
            "Moonshot",
            &url,
            "Bearer ms-k",
            true,
            now_ms,
        )
        .await
        .unwrap();
        h.await.unwrap();
        assert_eq!(snap.source, QuotaSource::Balance);
        assert_eq!(snap.plan_type.as_deref(), Some("¥10.50"));

        // Z.ai MUST send raw API key without Bearer prefix
        let (url, h) = serve_once(
            r#"{"code":200,"data":{"level":"lite","limits":[{"type":"TOKENS_LIMIT","unit":3,"percentage":16,"nextResetTime":1798018000000},{"type":"TOKENS_LIMIT","unit":6,"percentage":4,"nextResetTime":1798600000000},{"type":"TIME_LIMIT","unit":5,"percentage":0,"nextResetTime":1800000000000}]}}"#,
        )
        .await;
        let snap = probe_api_key_with_url(
            &client,
            "zai",
            "Z.ai",
            &url,
            "zai-raw-secret",
            false,
            now_ms,
        )
        .await
        .unwrap();
        let req = h.await.unwrap();
        assert!(
            req.contains("Authorization: zai-raw-secret\r\n")
                || req.contains("authorization: zai-raw-secret\r\n")
        );
        assert!(!req.to_ascii_lowercase().contains("authorization: bearer"));
        assert_eq!(snap.source, QuotaSource::Account);
        assert_eq!(snap.plan_type.as_deref(), Some("lite"));
        assert_eq!(snap.windows.len(), 3);
        assert_eq!(snap.windows[0].label, "5 hours");
        assert_eq!(snap.windows[0].used_percent, 16.0);
        assert_eq!(snap.windows[1].label, "7 days");
        assert_eq!(snap.windows[2].label, "Monthly");

        // MiniMax token plan
        let (url, h) = serve_once(
            r#"{"base_resp":{"status_code":0,"status_msg":"success"},"model_remains":[{"model_name":"general","start_time":1798000000000,"end_time":1798018000000,"remains_time":5000000,"current_interval_remaining_percent":97,"weekly_start_time":1797900000000,"weekly_end_time":1798504800000,"weekly_remains_time":100000000,"current_weekly_remaining_percent":88}]}"#,
        )
        .await;
        let snap = probe_api_key_with_url(
            &client,
            "minimax",
            "MiniMax",
            &url,
            "Bearer mm-k",
            false,
            now_ms,
        )
        .await
        .unwrap();
        h.await.unwrap();
        assert_eq!(snap.source, QuotaSource::Account);
        assert_eq!(snap.windows.len(), 2);
        assert_eq!(snap.windows[0].label, "5 hours");
        assert_eq!(snap.windows[0].used_percent, 3.0);
        assert_eq!(snap.windows[1].label, "7 days");
        assert_eq!(snap.windows[1].used_percent, 12.0);
    }

    #[tokio::test]
    async fn custom_host_is_rejected_without_network() {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let err = probe_api_key(&client, "https://example.test/v1", "secret")
            .await
            .unwrap_err();
        assert_eq!(err.error, QuotaError::HeadersOnly);
    }
}
