//! Unified quota probing entry point and shared bounded HTTP JSON helper.

use super::{
    CHATGPT_USAGE_URL, ProviderQuotaSnapshot, accounts, extract_chatgpt_account_id,
    parse_wham_usage_json,
};
use crate::api::{MAX_RESPONSE_BODY_BYTES, read_body_capped};
use crate::models::ProviderMode;
use crate::providers::auth::chatgpt::{ChatGptAuth, OAuthEndpoints, refresh_tokens};
use chrono::Utc;
use serde_json::Value;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaError {
    Auth,
    Forbidden,
    Network,
    RateLimited,
    Unavailable,
    MissingKey,
    HeadersOnly,
    Local,
}

#[derive(Debug, Clone)]
pub(crate) struct ProbeOutcome {
    pub snapshot: ProviderQuotaSnapshot,
    pub refreshed_auth: Option<ChatGptAuth>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ProbeFailure {
    pub error: QuotaError,
    pub retry_after_secs: Option<u64>,
}

impl From<QuotaError> for ProbeFailure {
    fn from(error: QuotaError) -> Self {
        Self {
            error,
            retry_after_secs: None,
        }
    }
}

pub(crate) fn supports_probe(mode: ProviderMode, base_url: &str) -> bool {
    match mode {
        ProviderMode::Local => false,
        ProviderMode::ChatGpt => true,
        ProviderMode::ApiKey => accounts::supports_api_key_probe(base_url),
    }
}

fn parse_retry_after_secs(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    let raw = headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    if let Ok(secs) = raw.parse::<u64>() {
        return Some(secs);
    }
    chrono::DateTime::parse_from_rfc2822(raw)
        .ok()
        .map(|dt| dt.timestamp().saturating_sub(Utc::now().timestamp()).max(0) as u64)
}

pub(super) async fn fetch_json(
    client: &reqwest::Client,
    url: &str,
    auth_header: &str,
    account_id: Option<&str>,
) -> Result<Value, ProbeFailure> {
    let mut req = client
        .get(url)
        .header(reqwest::header::AUTHORIZATION, auth_header)
        .header(reqwest::header::ACCEPT, "application/json")
        .timeout(Duration::from_secs(8));
    if let Some(id) = account_id {
        req = req.header("ChatGPT-Account-Id", id);
    }
    let resp = req
        .send()
        .await
        .map_err(|_| ProbeFailure::from(QuotaError::Network))?;

    let status = resp.status();
    if !status.is_success() {
        let code = status.as_u16();
        let error = match code {
            401 => QuotaError::Auth,
            403 => QuotaError::Forbidden,
            429 => QuotaError::RateLimited,
            _ => QuotaError::Unavailable,
        };
        let retry_after_secs = (code == 429)
            .then(|| parse_retry_after_secs(resp.headers()))
            .flatten();
        return Err(ProbeFailure {
            error,
            retry_after_secs,
        });
    }
    if resp
        .content_length()
        .is_some_and(|n| n as usize > MAX_RESPONSE_BODY_BYTES)
    {
        return Err(ProbeFailure::from(QuotaError::Unavailable));
    }
    let bytes = read_body_capped(resp)
        .await
        .map_err(|_| ProbeFailure::from(QuotaError::Unavailable))?;
    serde_json::from_slice(&bytes).map_err(|_| ProbeFailure::from(QuotaError::Unavailable))
}

pub(super) async fn request(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    account_id: Option<&str>,
) -> Result<Value, ProbeFailure> {
    fetch_json(client, url, &format!("Bearer {token}"), account_id).await
}

async fn probe_chatgpt(
    client: &reqwest::Client,
    auth: &ChatGptAuth,
    url_override: Option<&str>,
) -> Result<ProbeOutcome, ProbeFailure> {
    if !super::targets::valid_auth(auth) {
        return Err(ProbeFailure::from(QuotaError::Auth));
    }
    let now_unix = Utc::now().timestamp();
    let mut refreshed_auth = if auth.needs_refresh(now_unix) && auth.can_refresh() {
        Some(
            refresh_tokens(client, &OAuthEndpoints::default(), auth)
                .await
                .map_err(|_| ProbeFailure::from(QuotaError::Auth))?,
        )
    } else {
        None
    };

    let url = url_override.unwrap_or(CHATGPT_USAGE_URL);
    let started = Instant::now();
    let mut auth_retried = false;
    let val = loop {
        let active_auth = refreshed_auth.as_ref().unwrap_or(auth);
        if !super::targets::valid_token(&active_auth.access_token)
            || active_auth
                .expires_at
                .is_some_and(|exp| exp <= Utc::now().timestamp())
        {
            return Err(ProbeFailure::from(QuotaError::Auth));
        }
        let account_id = extract_chatgpt_account_id(&active_auth.access_token);
        match request(
            client,
            url,
            &active_auth.access_token,
            account_id.as_deref(),
        )
        .await
        {
            Ok(v) => break v,
            Err(failure)
                if failure.error == QuotaError::Auth
                    && !auth_retried
                    && active_auth.can_refresh() =>
            {
                auth_retried = true;
                match crate::providers::auth::chatgpt::refresh_tokens_with_reason(
                    client,
                    &OAuthEndpoints::default(),
                    active_auth,
                    "unauthorized_recovery",
                )
                .await
                {
                    Ok(refreshed) => {
                        refreshed_auth = Some(refreshed);
                    }
                    Err(_) => return Err(failure),
                }
            }
            Err(failure) => return Err(failure),
        }
    };
    let latency_ms = started.elapsed().as_millis() as u64;
    let now_unix_ms = Utc::now().timestamp_millis();
    let snapshot = parse_wham_usage_json(&val, "OpenAI Codex", now_unix_ms, Some(latency_ms))
        .ok_or_else(|| ProbeFailure::from(QuotaError::Unavailable))?;
    Ok(ProbeOutcome {
        snapshot,
        refreshed_auth,
    })
}

pub(crate) async fn probe(
    client: &reqwest::Client,
    mode: ProviderMode,
    base_url: &str,
    api_key: &str,
    chatgpt_auth: Option<&ChatGptAuth>,
) -> Result<ProbeOutcome, ProbeFailure> {
    match mode {
        ProviderMode::Local => Err(ProbeFailure::from(QuotaError::Local)),
        ProviderMode::ChatGpt => {
            let auth = chatgpt_auth.ok_or_else(|| ProbeFailure::from(QuotaError::Auth))?;
            probe_chatgpt(client, auth, None).await
        }
        ProviderMode::ApiKey => {
            if !accounts::supports_api_key_probe(base_url) {
                return Err(ProbeFailure::from(QuotaError::HeadersOnly));
            }
            if api_key.trim().is_empty() {
                return Err(ProbeFailure::from(QuotaError::MissingKey));
            }
            if !super::targets::valid_token(api_key) {
                return Err(ProbeFailure::from(QuotaError::Auth));
            }
            let snapshot = accounts::probe_api_key(client, base_url, api_key).await?;
            Ok(ProbeOutcome {
                snapshot,
                refreshed_auth: None,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supports_probe_matches_mode_and_official_endpoints() {
        assert!(!supports_probe(
            ProviderMode::Local,
            "http://localhost:11434/v1"
        ));
        assert!(supports_probe(
            ProviderMode::ChatGpt,
            "https://api.openai.com/v1"
        ));
        assert!(supports_probe(
            ProviderMode::ApiKey,
            "https://openrouter.ai/api/v1"
        ));
        assert!(!supports_probe(
            ProviderMode::ApiKey,
            "https://api.openai.com/v1"
        ));
        assert!(!supports_probe(
            ProviderMode::ApiKey,
            "https://example.test/v1"
        ));
    }

    async fn serve_status(
        status: &'static str,
        extra_headers: &'static str,
        body: &'static str,
    ) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/status", listener.local_addr().unwrap());
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let resp = format!(
                "HTTP/1.1 {status}\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });
        url
    }

    #[tokio::test]
    async fn maps_401_403_and_429_retry_after() {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let u401 = serve_status("401 Unauthorized", "", "{}").await;
        let auth = ChatGptAuth {
            access_token: "tok".into(),
            ..Default::default()
        };
        let err = probe_chatgpt(&client, &auth, Some(&u401))
            .await
            .unwrap_err();
        assert_eq!(err.error, QuotaError::Auth);

        let u403 = serve_status("403 Forbidden", "", "{}").await;
        let err = probe_chatgpt(&client, &auth, Some(&u403))
            .await
            .unwrap_err();
        assert_eq!(err.error, QuotaError::Forbidden);

        let u429 = serve_status("429 Too Many Requests", "Retry-After: 45\r\n", "{}").await;
        let err = probe_chatgpt(&client, &auth, Some(&u429))
            .await
            .unwrap_err();
        assert_eq!(err.error, QuotaError::RateLimited);
        assert_eq!(err.retry_after_secs, Some(45));
    }

    #[tokio::test]
    async fn api_key_probe_checks_support_and_missing_key() {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let err = probe(
            &client,
            ProviderMode::ApiKey,
            "https://api.openai.com/v1",
            "k",
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(err.error, QuotaError::HeadersOnly);

        let err = probe(
            &client,
            ProviderMode::ApiKey,
            "https://openrouter.ai/api/v1",
            "  ",
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(err.error, QuotaError::MissingKey);

        let err = probe(
            &client,
            ProviderMode::Local,
            "http://localhost:11434/v1",
            "",
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(err.error, QuotaError::Local);
    }
}
