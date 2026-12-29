//! Parse provider-specific and standard HTTP rate-limit response headers into
//! normalized `QuotaWindow` entries without duplicating alias buckets.

use super::{QuotaWindow, header_str, parse_duration_string_secs};
use chrono::DateTime;
use reqwest::header::HeaderMap;

const EPOCH_MS_THRESHOLD: f64 = 10_000_000_000.0;
const EPOCH_SECS_THRESHOLD: f64 = 1_000_000_000.0;
const MONTH_SECS: u64 = 30 * 86_400;

fn parse_limit(raw: &str) -> Option<f64> {
    let n = raw.trim().parse::<f64>().ok()?;
    (n.is_finite() && n > 0.0).then_some(n)
}

fn parse_remaining(raw: &str) -> Option<f64> {
    let n = raw.trim().parse::<f64>().ok()?;
    (n.is_finite() && n >= 0.0).then_some(n)
}

/// Parse IETF `RateLimit-Limit` values including optional policy parameters
/// (e.g. `"100"` or `"100, 100;w=60"`).
fn parse_ietf_limit(raw: &str) -> Option<(f64, Option<u64>)> {
    let mut parts = raw.split(',');
    let first = parts.next()?.trim();
    let limit = parse_limit(first.split(';').next()?.trim())?;
    let mut window_secs = None;
    for part in std::iter::once(first).chain(parts) {
        for param in part.split(';').skip(1) {
            let trimmed = param.trim();
            if let Some(val) = trimmed
                .strip_prefix("w=")
                .or_else(|| trimmed.strip_prefix("W="))
                && let Ok(secs) = val.trim().parse::<u64>()
                && secs > 0
            {
                window_secs = Some(secs);
                break;
            }
        }
        if window_secs.is_some() {
            break;
        }
    }
    Some((limit, window_secs))
}

fn parse_header_reset(raw: &str, now_unix: i64) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.timestamp());
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(trimmed) {
        return Some(dt.timestamp());
    }
    if let Ok(n) = trimmed.parse::<f64>() {
        if !n.is_finite() || n < 0.0 {
            return None;
        }
        return if n >= EPOCH_MS_THRESHOLD {
            Some((n / 1_000.0).round() as i64)
        } else if n >= EPOCH_SECS_THRESHOLD {
            Some(n.round() as i64)
        } else {
            Some(now_unix.saturating_add(n.ceil() as i64))
        };
    }
    parse_duration_string_secs(trimmed).map(|secs| now_unix.saturating_add(secs as i64))
}

fn used_percent(limit: f64, remaining: f64) -> f32 {
    (((limit - remaining) / limit) * 100.0).clamp(0.0, 100.0) as f32
}

struct ParsedPair {
    limit: f64,
    remaining: f64,
    window: QuotaWindow,
}

fn parse_pair(
    headers: &HeaderMap,
    limit_name: &str,
    remaining_name: &str,
    reset_name: &str,
    label: &str,
    window_secs: Option<u64>,
    now_unix: i64,
) -> Option<ParsedPair> {
    let limit = header_str(headers, limit_name).and_then(parse_limit)?;
    let remaining = header_str(headers, remaining_name).and_then(parse_remaining)?;
    let reset_at_unix =
        header_str(headers, reset_name).and_then(|raw| parse_header_reset(raw, now_unix));
    Some(ParsedPair {
        limit,
        remaining,
        window: QuotaWindow {
            label: label.to_string(),
            used_percent: used_percent(limit, remaining),
            reset_at_unix,
            window_secs,
        },
    })
}

fn has_label(windows: &[QuotaWindow], label: &str) -> bool {
    windows.iter().any(|w| w.label.eq_ignore_ascii_case(label))
}

fn push_unique(windows: &mut Vec<QuotaWindow>, window: QuotaWindow) {
    if !has_label(windows, &window.label) {
        windows.push(window);
    }
}

fn approx_eq(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-6_f64.max(a.abs().max(b.abs()) * 1e-9)
}

fn parse_anthropic_windows(headers: &HeaderMap, now_unix: i64, out: &mut Vec<QuotaWindow>) {
    if let Some(pair) = parse_pair(
        headers,
        "anthropic-ratelimit-requests-limit",
        "anthropic-ratelimit-requests-remaining",
        "anthropic-ratelimit-requests-reset",
        "Requests",
        Some(60),
        now_unix,
    ) {
        push_unique(out, pair.window);
    }

    let input = parse_pair(
        headers,
        "anthropic-ratelimit-input-tokens-limit",
        "anthropic-ratelimit-input-tokens-remaining",
        "anthropic-ratelimit-input-tokens-reset",
        "Input tokens",
        Some(60),
        now_unix,
    );
    let output = parse_pair(
        headers,
        "anthropic-ratelimit-output-tokens-limit",
        "anthropic-ratelimit-output-tokens-remaining",
        "anthropic-ratelimit-output-tokens-reset",
        "Output tokens",
        Some(60),
        now_unix,
    );
    let combined = parse_pair(
        headers,
        "anthropic-ratelimit-tokens-limit",
        "anthropic-ratelimit-tokens-remaining",
        "anthropic-ratelimit-tokens-reset",
        "Tokens",
        Some(60),
        now_unix,
    );

    let input_nums = input.as_ref().map(|p| (p.limit, p.remaining));
    let output_nums = output.as_ref().map(|p| (p.limit, p.remaining));

    if let Some(pair) = input {
        push_unique(out, pair.window);
    }
    if let Some(pair) = output {
        push_unique(out, pair.window);
    }
    if let Some(pair) = combined {
        let is_redundant = match (input_nums, output_nums) {
            (None, None) => false,
            (Some((il, ir)), Some((ol, or_))) => {
                (approx_eq(pair.limit, il + ol) && approx_eq(pair.remaining, ir + or_))
                    || (approx_eq(pair.limit, il) && approx_eq(pair.remaining, ir))
                    || (approx_eq(pair.limit, ol) && approx_eq(pair.remaining, or_))
            }
            (Some((l, r)), None) | (None, Some((l, r))) => {
                approx_eq(pair.limit, l) && approx_eq(pair.remaining, r)
            }
        };
        if !is_redundant {
            push_unique(out, pair.window);
        }
    }
}

fn parse_period_windows(headers: &HeaderMap, now_unix: i64, out: &mut Vec<QuotaWindow>) {
    const REQUEST_PERIODS: &[(&str, &str, &str, u64)] = &[
        ("requests-second", "requests-second", "Requests / sec", 1),
        ("requests-minute", "requests-minute", "Requests / min", 60),
        ("req-minute", "req-minute", "Requests / min", 60),
        ("requests-hour", "requests-hour", "Requests / hr", 3_600),
        ("requests-day", "requests-day", "Requests / day", 86_400),
        (
            "requests-month",
            "requests-month",
            "Requests / month",
            MONTH_SECS,
        ),
    ];
    const TOKEN_PERIODS: &[(&str, &str, &str, u64)] = &[
        ("tokens-minute", "tokens-minute", "Tokens / min", 60),
        ("tokens-5-minute", "tokens-5-minute", "Tokens / 5 mins", 300),
        ("tokens-hour", "tokens-hour", "Tokens / hr", 3_600),
        ("tokens-day", "tokens-day", "Tokens / day", 86_400),
        ("tokens-month", "tokens-month", "Tokens / month", MONTH_SECS),
    ];

    for &(suffix, reset_suffix, label, window_secs) in REQUEST_PERIODS.iter().chain(TOKEN_PERIODS) {
        if has_label(out, label) {
            continue;
        }
        let limit_name = format!("x-ratelimit-limit-{suffix}");
        let remaining_name = format!("x-ratelimit-remaining-{suffix}");
        let reset_name = format!("x-ratelimit-reset-{reset_suffix}");
        if let Some(pair) = parse_pair(
            headers,
            &limit_name,
            &remaining_name,
            &reset_name,
            label,
            Some(window_secs),
            now_unix,
        ) {
            push_unique(out, pair.window);
        }
    }
}

fn parse_fireworks_token_splits(headers: &HeaderMap, now_unix: i64, out: &mut Vec<QuotaWindow>) {
    const SPLITS: &[(&str, &str)] = &[
        ("tokens-prompt", "Prompt tokens"),
        ("tokens-uncached-prompt", "Uncached prompt tokens"),
        ("tokens-generated", "Generated tokens"),
    ];
    for &(suffix, label) in SPLITS {
        let limit_name = format!("x-ratelimit-limit-{suffix}");
        let remaining_name = format!("x-ratelimit-remaining-{suffix}");
        let reset_name = format!("x-ratelimit-reset-{suffix}");
        if let Some(pair) = parse_pair(
            headers,
            &limit_name,
            &remaining_name,
            &reset_name,
            label,
            None,
            now_unix,
        ) {
            push_unique(out, pair.window);
        }
    }
}

pub(super) fn api_windows(headers: &HeaderMap, now_unix: i64) -> Vec<QuotaWindow> {
    let mut windows = Vec::new();

    // 1. Anthropic (`anthropic-ratelimit-*`).
    parse_anthropic_windows(headers, now_unix, &mut windows);

    // 2. Period-qualified `x-ratelimit-*` (Cerebras, Mistral, compatible gateways).
    parse_period_windows(headers, now_unix, &mut windows);

    // 3. Fireworks token-split headers.
    parse_fireworks_token_splits(headers, now_unix, &mut windows);

    // 4. Standard OpenAI-compatible headers (OpenAI, Groq, xAI, Fireworks requests, etc.).
    let has_any_requests = windows
        .iter()
        .any(|w| w.label.to_ascii_lowercase().starts_with("requests"));
    if !has_any_requests
        && let Some(pair) = parse_pair(
            headers,
            "x-ratelimit-limit-requests",
            "x-ratelimit-remaining-requests",
            "x-ratelimit-reset-requests",
            "Requests",
            None,
            now_unix,
        )
    {
        push_unique(&mut windows, pair.window);
    }

    let has_any_tokens = windows
        .iter()
        .any(|w| w.label.to_ascii_lowercase().contains("tokens"));
    if !has_any_tokens
        && let Some(pair) = parse_pair(
            headers,
            "x-ratelimit-limit-tokens",
            "x-ratelimit-remaining-tokens",
            "x-ratelimit-reset-tokens",
            "Tokens",
            None,
            now_unix,
        )
    {
        push_unique(&mut windows, pair.window);
    }

    // 5. Together AI / generic `x-ratelimit-*` and `x-tokenlimit-*`.
    let has_any_requests = windows
        .iter()
        .any(|w| w.label.to_ascii_lowercase().starts_with("requests"));
    if !has_any_requests
        && let Some(pair) = parse_pair(
            headers,
            "x-ratelimit-limit",
            "x-ratelimit-remaining",
            "x-ratelimit-reset",
            "Requests",
            None,
            now_unix,
        )
    {
        push_unique(&mut windows, pair.window);
    }

    let has_any_tokens = windows
        .iter()
        .any(|w| w.label.to_ascii_lowercase().contains("tokens"));
    if !has_any_tokens
        && let Some(pair) = parse_pair(
            headers,
            "x-tokenlimit-limit",
            "x-tokenlimit-remaining",
            "x-tokenlimit-reset",
            "Tokens",
            None,
            now_unix,
        )
    {
        push_unique(&mut windows, pair.window);
    }

    // 6. IETF draft `ratelimit-*` fallback.
    if windows.is_empty()
        && let (Some((limit, window_secs)), Some(remaining)) = (
            header_str(headers, "ratelimit-limit").and_then(parse_ietf_limit),
            header_str(headers, "ratelimit-remaining").and_then(parse_remaining),
        )
    {
        let reset_at_unix = header_str(headers, "ratelimit-reset")
            .and_then(|raw| parse_header_reset(raw, now_unix));
        windows.push(QuotaWindow {
            label: "Requests".to_string(),
            used_percent: used_percent(limit, remaining),
            reset_at_unix,
            window_secs,
        });
    }

    windows
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderName, HeaderValue};

    fn hdrs(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for &(k, v) in pairs {
            map.insert(HeaderName::from_static(k), HeaderValue::from_static(v));
        }
        map
    }

    #[test]
    fn parses_openai_groq_fractional_duration_resets() {
        let now = 1_798_000_000;
        let map = hdrs(&[
            ("x-ratelimit-limit-requests", "14400"),
            ("x-ratelimit-remaining-requests", "10800"),
            ("x-ratelimit-reset-requests", "2m59.56s"),
            ("x-ratelimit-limit-tokens", "18000"),
            ("x-ratelimit-remaining-tokens", "9000"),
            ("x-ratelimit-reset-tokens", "7.66s"),
        ]);
        let windows = api_windows(&map, now);
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].label, "Requests");
        assert!((windows[0].used_percent - 25.0).abs() < 0.01);
        assert_eq!(windows[0].reset_at_unix, Some(now + 180));
        assert_eq!(windows[1].label, "Tokens");
        assert!((windows[1].used_percent - 50.0).abs() < 0.01);
        assert_eq!(windows[1].reset_at_unix, Some(now + 8));
    }

    #[test]
    fn anthropic_skips_redundant_sum_and_keeps_restrictive_combined_limit() {
        let now = 1_798_000_000;
        let reset_iso = "2026-12-29T12:00:00Z";
        let reset_ts = DateTime::parse_from_rfc3339(reset_iso).unwrap().timestamp();

        let redundant = hdrs(&[
            ("anthropic-ratelimit-requests-limit", "100"),
            ("anthropic-ratelimit-requests-remaining", "80"),
            ("anthropic-ratelimit-requests-reset", reset_iso),
            ("anthropic-ratelimit-input-tokens-limit", "40000"),
            ("anthropic-ratelimit-input-tokens-remaining", "30000"),
            ("anthropic-ratelimit-input-tokens-reset", reset_iso),
            ("anthropic-ratelimit-output-tokens-limit", "10000"),
            ("anthropic-ratelimit-output-tokens-remaining", "8000"),
            ("anthropic-ratelimit-output-tokens-reset", reset_iso),
            ("anthropic-ratelimit-tokens-limit", "50000"),
            ("anthropic-ratelimit-tokens-remaining", "38000"),
            ("anthropic-ratelimit-tokens-reset", reset_iso),
        ]);
        let w = api_windows(&redundant, now);
        assert_eq!(w.len(), 3);
        assert_eq!(w[0].label, "Requests");
        assert_eq!(w[0].reset_at_unix, Some(reset_ts));
        assert_eq!(w[0].window_secs, Some(60));
        assert_eq!(w[1].label, "Input tokens");
        assert_eq!(w[2].label, "Output tokens");

        let restrictive = hdrs(&[
            ("anthropic-ratelimit-input-tokens-limit", "40000"),
            ("anthropic-ratelimit-input-tokens-remaining", "30000"),
            ("anthropic-ratelimit-output-tokens-limit", "10000"),
            ("anthropic-ratelimit-output-tokens-remaining", "8000"),
            ("anthropic-ratelimit-tokens-limit", "20000"),
            ("anthropic-ratelimit-tokens-remaining", "1000"),
        ]);
        let w2 = api_windows(&restrictive, now);
        assert_eq!(w2.len(), 3);
        assert_eq!(w2[2].label, "Tokens");
        assert!((w2[2].used_percent - 95.0).abs() < 0.01);
    }

    #[test]
    fn parses_cerebras_mistral_fireworks_and_together_formats() {
        let now = 1_798_000_000;

        let cerebras = hdrs(&[
            ("x-ratelimit-limit-requests-day", "1000"),
            ("x-ratelimit-remaining-requests-day", "750"),
            ("x-ratelimit-reset-requests-day", "3600"),
            ("x-ratelimit-limit-tokens-minute", "60000"),
            ("x-ratelimit-remaining-tokens-minute", "30000"),
            ("x-ratelimit-reset-tokens-minute", "45"),
            // Should be skipped because period-qualified windows already exist.
            ("x-ratelimit-limit-requests", "1000"),
            ("x-ratelimit-remaining-requests", "750"),
            ("x-ratelimit-limit-tokens", "60000"),
            ("x-ratelimit-remaining-tokens", "30000"),
        ]);
        let cw = api_windows(&cerebras, now);
        assert_eq!(cw.len(), 2);
        assert_eq!(cw[0].label, "Requests / day");
        assert_eq!(cw[0].window_secs, Some(86_400));
        assert_eq!(cw[0].reset_at_unix, Some(now + 3600));
        assert_eq!(cw[1].label, "Tokens / min");
        assert_eq!(cw[1].window_secs, Some(60));
        assert_eq!(cw[1].reset_at_unix, Some(now + 45));

        let mistral = hdrs(&[
            ("x-ratelimit-limit-req-minute", "60"),
            ("x-ratelimit-remaining-req-minute", "30"),
            ("x-ratelimit-limit-tokens-minute", "500000"),
            ("x-ratelimit-remaining-tokens-minute", "400000"),
            ("x-ratelimit-limit-tokens-month", "1000000000"),
            ("x-ratelimit-remaining-tokens-month", "900000000"),
        ]);
        let mw = api_windows(&mistral, now);
        assert_eq!(mw.len(), 3);
        assert_eq!(mw[0].label, "Requests / min");
        assert_eq!(mw[1].label, "Tokens / min");
        assert_eq!(mw[2].label, "Tokens / month");
        assert_eq!(mw[2].window_secs, Some(MONTH_SECS));

        let fireworks = hdrs(&[
            ("x-ratelimit-limit-requests", "600"),
            ("x-ratelimit-remaining-requests", "540"),
            ("x-ratelimit-limit-tokens-prompt", "100000"),
            ("x-ratelimit-remaining-tokens-prompt", "80000"),
            ("x-ratelimit-limit-tokens-uncached-prompt", "50000"),
            ("x-ratelimit-remaining-tokens-uncached-prompt", "25000"),
            ("x-ratelimit-limit-tokens-generated", "20000"),
            ("x-ratelimit-remaining-tokens-generated", "10000"),
        ]);
        let fw = api_windows(&fireworks, now);
        assert_eq!(fw.len(), 4);
        assert_eq!(fw[0].label, "Prompt tokens");
        assert_eq!(fw[1].label, "Uncached prompt tokens");
        assert_eq!(fw[2].label, "Generated tokens");
        assert_eq!(fw[3].label, "Requests");

        let together = hdrs(&[
            ("x-ratelimit-limit", "10"),
            ("x-ratelimit-remaining", "4"),
            ("x-ratelimit-reset", "12"),
            ("x-tokenlimit-limit", "100000"),
            ("x-tokenlimit-remaining", "60000"),
            ("x-tokenlimit-reset", "1798000060"),
        ]);
        let tw = api_windows(&together, now);
        assert_eq!(tw.len(), 2);
        assert_eq!(tw[0].label, "Requests");
        assert!((tw[0].used_percent - 60.0).abs() < 0.01);
        assert_eq!(tw[0].reset_at_unix, Some(now + 12));
        assert_eq!(tw[1].label, "Tokens");
        assert!((tw[1].used_percent - 40.0).abs() < 0.01);
        assert_eq!(tw[1].reset_at_unix, Some(1_798_000_060));
    }

    #[test]
    fn parses_ietf_policy_http_date_and_epoch_ms_resets() {
        let now = 1_798_000_000;
        let http_date = "Tue, 29 Dec 2026 12:00:00 GMT";
        let expected_ts = DateTime::parse_from_rfc2822(http_date).unwrap().timestamp();

        let ietf = hdrs(&[
            ("ratelimit-limit", "100, 100;w=60"),
            ("ratelimit-remaining", "25"),
            ("ratelimit-reset", http_date),
        ]);
        let iw = api_windows(&ietf, now);
        assert_eq!(iw.len(), 1);
        assert_eq!(iw[0].label, "Requests");
        assert_eq!(iw[0].window_secs, Some(60));
        assert!((iw[0].used_percent - 75.0).abs() < 0.01);
        assert_eq!(iw[0].reset_at_unix, Some(expected_ts));

        let ms = hdrs(&[
            ("x-ratelimit-limit-requests", "50"),
            ("x-ratelimit-remaining-requests", "10"),
            ("x-ratelimit-reset-requests", "1798000120000"),
        ]);
        let mw = api_windows(&ms, now);
        assert_eq!(mw.len(), 1);
        assert_eq!(mw[0].reset_at_unix, Some(1_798_000_120));
    }

    #[test]
    fn rejects_invalid_numbers_and_resets() {
        let now = 1_798_000_000;
        let bad = hdrs(&[
            ("x-ratelimit-limit-requests", "NaN"),
            ("x-ratelimit-remaining-requests", "10"),
            ("x-ratelimit-limit-tokens", "0"),
            ("x-ratelimit-remaining-tokens", "0"),
            ("x-ratelimit-limit", "inf"),
            ("x-ratelimit-remaining", "1"),
            ("x-tokenlimit-limit", "-5"),
            ("x-tokenlimit-remaining", "1"),
            ("ratelimit-limit", "abc"),
            ("ratelimit-remaining", "1"),
        ]);
        assert!(api_windows(&bad, now).is_empty());

        let bad_reset = hdrs(&[
            ("x-ratelimit-limit-requests", "10"),
            ("x-ratelimit-remaining-requests", "-2"),
            ("x-ratelimit-limit-tokens", "100"),
            ("x-ratelimit-remaining-tokens", "50"),
            ("x-ratelimit-reset-tokens", "not-a-date"),
        ]);
        let w = api_windows(&bad_reset, now);
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].label, "Tokens");
        assert_eq!(w[0].reset_at_unix, None);

        assert_eq!(parse_header_reset("-5", now), None);
        assert_eq!(parse_header_reset("NaN", now), None);
        assert_eq!(parse_header_reset("inf", now), None);
    }
}
