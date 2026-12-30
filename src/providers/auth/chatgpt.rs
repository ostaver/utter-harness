//! OpenAI Codex ChatGPT-plan OAuth 2.0 + PKCE flow matching oh-my-pi and the
//! Codex CLI: fixed Codex OAuth client ID and allowlisted loopback callback.

use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub const AUTH_AUTHORIZE_URL: &str = "https://auth.openai.com/oauth/authorize";
pub const AUTH_TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
use crate::providers::registry::OPENAI_CODEX;
pub const CHATGPT_API_BASE_URL: &str = OPENAI_CODEX.base_url;
pub const CODEX_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
pub const CODEX_ORIGINATOR: &str = "omp";
pub const CODEX_CLIENT_VERSION: &str = "0.172.0";
pub const CODEX_CALLBACK_PATH: &str = "/auth/callback";
pub const DEFAULT_CHATGPT_MODEL: &str = OPENAI_CODEX.default_model;
pub const DEFAULT_CHATGPT_REASONING_EFFORT: &str = OPENAI_CODEX.reasoning_effort.unwrap();
pub const REQUIRED_PLAN_SCOPE: &str = "api.connectors.invoke";
pub const REQUESTED_SCOPES: &str =
    "openid profile email offline_access api.connectors.read api.connectors.invoke";
const CODEX_CALLBACK_PORTS: [u16; 2] = [1455, 1457];

/// Refresh access tokens before they expire so turns never fail mid-stream.
const REFRESH_SKEW_SECS: i64 = 120;
const SIGN_IN_TIMEOUT_SECS: u64 = 300;
const MAX_CALLBACK_REQUEST_BYTES: usize = 16 * 1024;
const MAX_TOKEN_BODY_BYTES: usize = 512 * 1024;

#[derive(Clone, Debug)]
pub struct OAuthEndpoints {
    pub authorize_url: String,
    pub token_url: String,
}

impl Default for OAuthEndpoints {
    fn default() -> Self {
        Self {
            authorize_url: AUTH_AUTHORIZE_URL.to_string(),
            token_url: AUTH_TOKEN_URL.to_string(),
        }
    }
}

/// Persisted inside encrypted `StoredSecrets` (never `state.json` or exports).
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatGptAuth {
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    #[serde(default)]
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    #[serde(default)]
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl ChatGptAuth {
    pub fn is_empty(&self) -> bool {
        self.access_token.trim().is_empty()
            && self.refresh_token.trim().is_empty()
            && self.client_id.trim().is_empty()
    }

    pub fn is_signed_in(&self) -> bool {
        !self.access_token.trim().is_empty() || !self.refresh_token.trim().is_empty()
    }

    pub fn has_plan_scope(&self) -> bool {
        self.scope
            .split_whitespace()
            .any(|s| s == REQUIRED_PLAN_SCOPE)
    }

    pub fn can_refresh(&self) -> bool {
        !self.refresh_token.trim().is_empty()
    }

    pub fn needs_refresh(&self, now_unix: i64) -> bool {
        if self.access_token.trim().is_empty() {
            return self.can_refresh();
        }
        let Some(exp) = self.expires_at else {
            return false;
        };
        now_unix.saturating_add(REFRESH_SKEW_SECS) >= exp
    }

    /// Human-readable account label for the UI (email preferred, then display name).
    pub fn account_label(&self) -> Option<&str> {
        self.email
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

impl std::fmt::Debug for ChatGptAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redact = |s: &str| {
            if s.trim().is_empty() {
                "unset"
            } else {
                "set(redacted)"
            }
        };
        f.debug_struct("ChatGptAuth")
            .field("access_token", &redact(&self.access_token))
            .field("refresh_token", &redact(&self.refresh_token))
            .field("client_id", &redact(&self.client_id))
            .field("expires_at", &self.expires_at)
            .field("has_plan_scope", &self.has_plan_scope())
            .field("account", &self.account_label().map(|_| "set(redacted)"))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatGptAuthError {
    Cancelled,
    Timeout,
    AccessDenied(String),
    InvalidCallback(String),
    TokenExchange(String),
    ListenerFailed(String),
}

impl std::fmt::Display for ChatGptAuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("Sign-in cancelled."),
            Self::Timeout => f.write_str("Sign-in timed out before completing in the browser."),
            Self::AccessDenied(detail) if !detail.is_empty() => {
                write!(f, "ChatGPT sign-in was declined: {detail}")
            }
            Self::AccessDenied(_) => f.write_str("ChatGPT sign-in was declined."),
            Self::InvalidCallback(detail) => write!(f, "Invalid sign-in callback: {detail}"),
            Self::TokenExchange(detail) => {
                write!(f, "Could not complete ChatGPT sign-in: {detail}")
            }
            Self::ListenerFailed(detail) => {
                write!(f, "Could not start local sign-in listener: {detail}")
            }
        }
    }
}

impl std::error::Error for ChatGptAuthError {}

pub fn generate_host_id() -> String {
    format!("urn:uuid:{}", uuid::Uuid::new_v4())
}

pub fn base64url_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    let mut i = 0;
    while i + 3 <= bytes.len() {
        let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8) | (bytes[i + 2] as u32);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(n & 0x3f) as usize] as char);
        i += 3;
    }
    match bytes.len() - i {
        1 => {
            let n = (bytes[i] as u32) << 16;
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        }
        2 => {
            let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8);
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        }
        _ => {}
    }
    out
}

pub fn base64url_decode(input: &str) -> Option<Vec<u8>> {
    let trimmed = input.trim_end_matches('=');
    let mut out = Vec::with_capacity(trimmed.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for b in trimmed.bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        };
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

fn random_token(uuid_count: usize) -> String {
    let mut bytes = Vec::with_capacity(uuid_count * 16);
    for _ in 0..uuid_count {
        bytes.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    base64url_encode(&bytes)
}

/// Generates an RFC 7636 PKCE `(verifier, S256 challenge)` pair.
pub fn generate_pkce() -> (String, String) {
    let verifier = random_token(3); // 48 bytes -> 64 base64url chars
    let challenge = pkce_challenge(&verifier);
    (verifier, challenge)
}

pub fn pkce_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    base64url_encode(&digest)
}

pub struct AuthorizeParams<'a> {
    pub redirect_uri: &'a str,
    pub code_challenge: &'a str,
    pub state: &'a str,
}

pub fn build_authorize_url(
    endpoints: &OAuthEndpoints,
    params: &AuthorizeParams<'_>,
) -> Result<String, ChatGptAuthError> {
    let mut url = reqwest::Url::parse(&endpoints.authorize_url)
        .map_err(|e| ChatGptAuthError::InvalidCallback(e.to_string()))?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("response_type", "code");
        pairs.append_pair("client_id", CODEX_CLIENT_ID);
        pairs.append_pair("redirect_uri", params.redirect_uri);
        pairs.append_pair("scope", REQUESTED_SCOPES);
        pairs.append_pair("code_challenge", params.code_challenge);
        pairs.append_pair("code_challenge_method", "S256");
        pairs.append_pair("state", params.state);
        pairs.append_pair("id_token_add_organizations", "true");
        pairs.append_pair("codex_cli_simplified_flow", "true");
        pairs.append_pair("originator", CODEX_ORIGINATOR);
    }
    Ok(url.into())
}

#[derive(Debug, PartialEq, Eq)]
pub struct CallbackParams {
    pub code: Option<String>,
    pub state: Option<String>,
    pub client_id: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

/// Parses the first HTTP request line from the loopback callback server.
pub fn parse_callback_request_line(request_line: &str) -> Result<CallbackParams, ChatGptAuthError> {
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    if method != "GET" {
        return Err(ChatGptAuthError::InvalidCallback(
            "expected GET callback".into(),
        ));
    }
    let dummy = format!("http://127.0.0.1{target}");
    let url = reqwest::Url::parse(&dummy)
        .map_err(|_| ChatGptAuthError::InvalidCallback("malformed callback URL".into()))?;
    if url.path() != CODEX_CALLBACK_PATH {
        return Err(ChatGptAuthError::InvalidCallback(
            "unexpected callback path".into(),
        ));
    }
    let mut map: HashMap<String, String> = HashMap::new();
    for (k, v) in url.query_pairs() {
        map.entry(k.into_owned()).or_insert_with(|| v.into_owned());
    }
    Ok(CallbackParams {
        code: map.remove("code").filter(|s| !s.trim().is_empty()),
        state: map.remove("state").filter(|s| !s.trim().is_empty()),
        client_id: map.remove("client_id").filter(|s| !s.trim().is_empty()),
        error: map.remove("error").filter(|s| !s.trim().is_empty()),
        error_description: map
            .remove("error_description")
            .filter(|s| !s.trim().is_empty()),
    })
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct IdTokenClaims {
    pub email: Option<String>,
    pub name: Option<String>,
    pub nonce: Option<String>,
}

fn jwt_payload(token: &str) -> Option<serde_json::Value> {
    let payload_b64 = token.split('.').nth(1)?;
    let bytes = base64url_decode(payload_b64)?;
    serde_json::from_slice(&bytes).ok()
}

fn claim_string(val: &serde_json::Value, path: &[&str]) -> Option<String> {
    let mut cur = val;
    for key in path {
        cur = cur.get(*key)?;
    }
    cur.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Decodes unverified JWT payload claims from an OIDC token. Trust is anchored
/// by the direct HTTPS exchange with OpenAI's token endpoint.
pub fn parse_id_token_claims(id_token: &str) -> Option<IdTokenClaims> {
    let val = jwt_payload(id_token)?;
    let str_field = |k: &str| claim_string(&val, &[k]);
    Some(IdTokenClaims {
        email: str_field("email")
            .or_else(|| claim_string(&val, &["https://api.openai.com/profile", "email"])),
        name: str_field("name")
            .or_else(|| str_field("preferred_username"))
            .or_else(|| claim_string(&val, &["https://api.openai.com/profile", "name"])),
        nonce: str_field("nonce"),
    })
}

/// ChatGPT workspace/account ID carried by the Codex access token.
pub fn codex_account_id(access_token: &str) -> Option<String> {
    let val = jwt_payload(access_token)?;
    claim_string(&val, &["https://api.openai.com/auth", "chatgpt_account_id"])
        .or_else(|| claim_string(&val, &["chatgpt_account_id"]))
}

/// Region-pinned workspace residency claim, omitted for unconstrained accounts.
pub fn codex_residency(access_token: &str) -> Option<String> {
    let val = jwt_payload(access_token)?;
    for key in ["chatgpt_data_residency", "chatgpt_compute_residency"] {
        if let Some(claim) = claim_string(&val, &["https://api.openai.com/auth", key]) {
            return (!claim.eq_ignore_ascii_case("no_constraint")).then_some(claim);
        }
    }
    None
}

pub fn is_codex_base(base_url: &str) -> bool {
    base_url.trim().trim_end_matches('/') == CHATGPT_API_BASE_URL.trim_end_matches('/')
}

/// Applies the Codex backend headers shared by chat, discovery and web search.
pub fn codex_header_pairs(
    base_url: &str,
    access_token: &str,
    model: Option<&str>,
) -> Vec<(&'static str, String)> {
    if !is_codex_base(base_url) {
        return Vec::new();
    }
    let mut headers = vec![
        ("originator", CODEX_ORIGINATOR.to_string()),
        ("version", CODEX_CLIENT_VERSION.to_string()),
    ];
    if let Some(account_id) = codex_account_id(access_token) {
        headers.push(("chatgpt-account-id", account_id));
    }
    if let Some(residency) = codex_residency(access_token) {
        headers.push(("x-openai-internal-codex-residency", residency));
    }
    if let Some(model) = model.map(str::trim).filter(|m| !m.is_empty()) {
        headers.push(("x-codex-routing-hint", format!("model={model}")));
    }
    headers
}

pub fn apply_codex_headers(
    mut request: reqwest::RequestBuilder,
    base_url: &str,
    access_token: &str,
    model: Option<&str>,
) -> reqwest::RequestBuilder {
    for (name, value) in codex_header_pairs(base_url, access_token, model) {
        request = request.header(name, value);
    }
    request
}

#[derive(Deserialize)]
struct TokenEndpointResponse {
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    id_token: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
    #[serde(default)]
    scope: Option<String>,
}

fn extract_oauth_error(body: &[u8]) -> String {
    if let Ok(val) = serde_json::from_slice::<serde_json::Value>(body) {
        let desc = val
            .get("error_description")
            .and_then(|v| v.as_str())
            .or_else(|| {
                val.get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(|v| v.as_str())
            })
            .or_else(|| val.get("error").and_then(|v| v.as_str()));
        if let Some(msg) = desc.map(str::trim).filter(|s| !s.is_empty()) {
            return msg.chars().take(240).collect();
        }
    }
    String::from_utf8_lossy(body)
        .trim()
        .chars()
        .take(240)
        .collect()
}

async fn read_token_body(resp: reqwest::Response) -> Result<Vec<u8>, ChatGptAuthError> {
    if let Some(len) = resp.content_length()
        && len as usize > MAX_TOKEN_BODY_BYTES
    {
        return Err(ChatGptAuthError::TokenExchange(
            "token response exceeded size limit".into(),
        ));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| ChatGptAuthError::TokenExchange(e.to_string()))?;
    if bytes.len() > MAX_TOKEN_BODY_BYTES {
        return Err(ChatGptAuthError::TokenExchange(
            "token response exceeded size limit".into(),
        ));
    }
    Ok(bytes.to_vec())
}

pub async fn exchange_code(
    client: &reqwest::Client,
    endpoints: &OAuthEndpoints,
    code: &str,
    redirect_uri: &str,
    code_verifier: &str,
) -> Result<ChatGptAuth, ChatGptAuthError> {
    let form = [
        ("grant_type", "authorization_code"),
        ("client_id", CODEX_CLIENT_ID),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("code_verifier", code_verifier),
    ];
    let resp = client
        .post(&endpoints.token_url)
        .form(&form)
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| ChatGptAuthError::TokenExchange(e.to_string()))?;
    let status = resp.status();
    let body = read_token_body(resp).await?;
    if !status.is_success() {
        let detail = extract_oauth_error(&body);
        return Err(ChatGptAuthError::TokenExchange(format!(
            "HTTP {}: {}",
            status.as_u16(),
            detail
        )));
    }
    let parsed: TokenEndpointResponse = serde_json::from_slice(&body)
        .map_err(|_| ChatGptAuthError::TokenExchange("invalid JSON from token endpoint".into()))?;
    let access_token = parsed.access_token.trim().to_string();
    if access_token.is_empty() {
        return Err(ChatGptAuthError::TokenExchange(
            "token endpoint did not return an access token".into(),
        ));
    }
    let refresh_token = parsed
        .refresh_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            ChatGptAuthError::TokenExchange("token endpoint did not return a refresh token".into())
        })?;
    let claims = parsed
        .id_token
        .as_deref()
        .and_then(parse_id_token_claims)
        .or_else(|| parse_id_token_claims(&access_token))
        .unwrap_or_default();
    let scope = parsed.scope.unwrap_or_else(|| REQUESTED_SCOPES.to_string());
    let expires_at = parsed
        .expires_in
        .filter(|&secs| secs > 0)
        .map(|secs| Utc::now().timestamp().saturating_add(secs));
    Ok(ChatGptAuth {
        access_token,
        refresh_token,
        client_id: CODEX_CLIENT_ID.to_string(),
        expires_at,
        scope,
        email: claims.email,
        name: claims.name,
    })
}

pub async fn refresh_tokens(
    client: &reqwest::Client,
    endpoints: &OAuthEndpoints,
    current: &ChatGptAuth,
) -> Result<ChatGptAuth, ChatGptAuthError> {
    refresh_tokens_with_reason(client, endpoints, current, "proactive_expiry").await
}

pub async fn refresh_tokens_with_reason(
    client: &reqwest::Client,
    endpoints: &OAuthEndpoints,
    current: &ChatGptAuth,
    refresh_reason: &str,
) -> Result<ChatGptAuth, ChatGptAuthError> {
    if !current.can_refresh() {
        return Err(ChatGptAuthError::TokenExchange(
            "missing refresh token".into(),
        ));
    }
    let form = [
        ("grant_type", "refresh_token"),
        ("client_id", CODEX_CLIENT_ID),
        ("refresh_token", current.refresh_token.trim()),
        ("scope", REQUESTED_SCOPES),
        ("refresh_reason", refresh_reason),
    ];
    let resp = client
        .post(&endpoints.token_url)
        .form(&form)
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| ChatGptAuthError::TokenExchange(e.to_string()))?;
    let status = resp.status();
    let body = read_token_body(resp).await?;
    if !status.is_success() {
        let detail = extract_oauth_error(&body);
        return Err(ChatGptAuthError::TokenExchange(format!(
            "HTTP {}: {}",
            status.as_u16(),
            detail
        )));
    }
    let parsed: TokenEndpointResponse = serde_json::from_slice(&body)
        .map_err(|_| ChatGptAuthError::TokenExchange("invalid JSON from token endpoint".into()))?;
    if parsed.access_token.trim().is_empty() {
        return Err(ChatGptAuthError::TokenExchange(
            "refresh did not return an access token".into(),
        ));
    }
    let access_token = parsed.access_token.trim().to_string();
    let claims = parsed
        .id_token
        .as_deref()
        .and_then(parse_id_token_claims)
        .or_else(|| parse_id_token_claims(&access_token))
        .unwrap_or_default();
    let expires_at = parsed
        .expires_in
        .filter(|&secs| secs > 0)
        .map(|secs| Utc::now().timestamp().saturating_add(secs));
    let scope = parsed
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| current.scope.clone());
    let refresh_token = parsed
        .refresh_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| current.refresh_token.clone());
    Ok(ChatGptAuth {
        access_token,
        refresh_token,
        client_id: CODEX_CLIENT_ID.to_string(),
        expires_at,
        scope,
        email: claims.email.or_else(|| current.email.clone()),
        name: claims.name.or_else(|| current.name.clone()),
    })
}

/// Ensures an active ChatGPT OAuth session has a fresh access token.
/// Returns `Ok(Some(updated))` when tokens were refreshed, `Ok(None)` when still fresh.
pub async fn ensure_fresh_auth(
    client: &reqwest::Client,
    endpoints: &OAuthEndpoints,
    current: &ChatGptAuth,
) -> Result<Option<ChatGptAuth>, ChatGptAuthError> {
    if !current.needs_refresh(Utc::now().timestamp()) {
        return Ok(None);
    }
    refresh_tokens(client, endpoints, current).await.map(Some)
}

pub struct PendingSignIn {
    pub authorize_url: String,
    listener: TcpListener,
    endpoints: OAuthEndpoints,
    redirect_uri: String,
    code_verifier: String,
    expected_state: String,
}

impl PendingSignIn {
    pub async fn start(endpoints: OAuthEndpoints) -> Result<Self, ChatGptAuthError> {
        let mut last_error = String::new();
        let mut listener = None;
        for port in CODEX_CALLBACK_PORTS {
            match TcpListener::bind(("127.0.0.1", port)).await {
                Ok(bound) => {
                    listener = Some(bound);
                    break;
                }
                Err(error) => last_error = error.to_string(),
            }
        }
        let listener = listener.ok_or_else(|| {
            ChatGptAuthError::ListenerFailed(format!(
                "Codex callback ports 1455 and 1457 are unavailable: {last_error}"
            ))
        })?;
        let port = listener
            .local_addr()
            .map_err(|e| ChatGptAuthError::ListenerFailed(e.to_string()))?
            .port();
        let redirect_uri = format!("http://localhost:{port}{CODEX_CALLBACK_PATH}");
        let (code_verifier, code_challenge) = generate_pkce();
        let expected_state = random_token(2);
        let authorize_url = build_authorize_url(
            &endpoints,
            &AuthorizeParams {
                redirect_uri: &redirect_uri,
                code_challenge: &code_challenge,
                state: &expected_state,
            },
        )?;
        Ok(Self {
            authorize_url,
            listener,
            endpoints,
            redirect_uri,
            code_verifier,
            expected_state,
        })
    }

    pub async fn wait_and_exchange(
        self,
        client: &reqwest::Client,
        cancel: Arc<AtomicBool>,
    ) -> Result<ChatGptAuth, ChatGptAuthError> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(SIGN_IN_TIMEOUT_SECS);
        let callback = loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(ChatGptAuthError::Timeout);
            }
            let remaining = deadline - now;
            let cancel_ref = cancel.clone();
            let wait_cancel = async move {
                while !cancel_ref.load(Ordering::Relaxed) {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            };
            let accepted = tokio::select! {
                biased;
                _ = wait_cancel => return Err(ChatGptAuthError::Cancelled),
                _ = tokio::time::sleep(remaining) => return Err(ChatGptAuthError::Timeout),
                res = self.listener.accept() => res,
            };
            let (mut stream, _) =
                accepted.map_err(|e| ChatGptAuthError::ListenerFailed(e.to_string()))?;
            let mut buf = vec![0u8; MAX_CALLBACK_REQUEST_BYTES];
            let n = match tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf)).await
            {
                Ok(Ok(n)) if n > 0 => n,
                _ => continue,
            };
            let req_text = String::from_utf8_lossy(&buf[..n]);
            let first_line = req_text.lines().next().unwrap_or("");
            // Ignore browser favicon/preflight hits on the loopback port.
            if !first_line.contains(CODEX_CALLBACK_PATH) {
                let _ = write_http_response(&mut stream, "404 Not Found", "Not found").await;
                continue;
            }
            match parse_callback_request_line(first_line) {
                Ok(cb) => {
                    if let Some(err) = cb.error {
                        let detail = cb.error_description.unwrap_or(err);
                        let _ = write_http_response(
                            &mut stream,
                            "200 OK",
                            callback_html(
                                "Sign-in not completed",
                                "You can close this tab and return to Utter Harness.",
                            ),
                        )
                        .await;
                        return Err(ChatGptAuthError::AccessDenied(detail));
                    }
                    if cb.state.as_deref() != Some(self.expected_state.as_str()) {
                        let _ = write_http_response(
                            &mut stream,
                            "400 Bad Request",
                            callback_html(
                                "Invalid sign-in session",
                                "State check failed. Please restart sign-in from Utter Harness.",
                            ),
                        )
                        .await;
                        return Err(ChatGptAuthError::InvalidCallback("state mismatch".into()));
                    }
                    let _ = write_http_response(
                        &mut stream,
                        "200 OK",
                        callback_html(
                            "Signed in to Utter Harness",
                            "You can close this tab and return to Utter Harness.",
                        ),
                    )
                    .await;
                    break cb;
                }
                Err(err) => {
                    let _ =
                        write_http_response(&mut stream, "400 Bad Request", "Bad request").await;
                    return Err(err);
                }
            }
        };

        let code = callback.code.ok_or_else(|| {
            ChatGptAuthError::InvalidCallback("missing authorization code".into())
        })?;
        exchange_code(
            client,
            &self.endpoints,
            &code,
            &self.redirect_uri,
            &self.code_verifier,
        )
        .await
    }
}

fn callback_html(title: &str, body: &str) -> &'static str {
    // Keep callback responses strictly static/constant HTML so untrusted query
    // parameters can never be reflected into the browser.
    match (title, body) {
        ("Signed in to Utter Harness", _) => {
            "<!doctype html><html><head><meta charset=\"utf-8\"><title>Utter Harness</title>\
             <style>body{font-family:system-ui,-apple-system,sans-serif;background:#f6f9fc;color:#0a2540;\
             display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0}\
             .card{background:#fff;padding:28px 32px;border-radius:12px;box-shadow:0 8px 30px rgba(10,37,64,.08);\
             max-width:400px;text-align:center}h1{font-size:18px;margin:0 0 8px}p{font-size:14px;color:#465d75;margin:0}</style>\
             </head><body><div class=\"card\"><h1>Signed in to Utter Harness</h1>\
             <p>You can close this tab and return to Utter Harness.</p></div></body></html>"
        }
        ("Invalid sign-in session", _) => {
            "<!doctype html><html><head><meta charset=\"utf-8\"><title>Utter Harness</title></head>\
             <body><h1>Invalid sign-in session</h1><p>Please restart sign-in from Utter Harness.</p></body></html>"
        }
        _ => {
            "<!doctype html><html><head><meta charset=\"utf-8\"><title>Utter Harness</title></head>\
             <body><h1>Sign-in not completed</h1><p>You can close this tab and return to Utter Harness.</p></body></html>"
        }
    }
}

async fn write_http_response(
    stream: &mut tokio::net::TcpStream,
    status: &str,
    body: &str,
) -> std::io::Result<()> {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn pkce_and_base64url_round_trip() {
        let (verifier, challenge) = generate_pkce();
        assert!(verifier.len() >= 43 && verifier.len() <= 128);
        assert_eq!(challenge, pkce_challenge(&verifier));
        assert!(!challenge.contains('='));
        assert!(!challenge.contains('+'));
        assert!(!challenge.contains('/'));

        let raw = b"hello world\x00\xff\xfe";
        let encoded = base64url_encode(raw);
        assert_eq!(base64url_decode(&encoded).unwrap(), raw);
    }

    #[test]
    fn authorize_url_matches_codex_client_and_allowlisted_callback() {
        let endpoints = OAuthEndpoints::default();
        let url = build_authorize_url(
            &endpoints,
            &AuthorizeParams {
                redirect_uri: "http://localhost:1455/auth/callback",
                code_challenge: "chal",
                state: "st",
            },
        )
        .unwrap();
        let parsed = reqwest::Url::parse(&url).unwrap();
        assert_eq!(
            parsed.host_str(),
            Some("auth.openai.com"),
            "authorize endpoint"
        );
        assert_eq!(parsed.path(), "/oauth/authorize");
        let q: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
        assert_eq!(
            q.get("client_id").map(String::as_str),
            Some(CODEX_CLIENT_ID)
        );
        assert_eq!(
            q.get("redirect_uri").map(String::as_str),
            Some("http://localhost:1455/auth/callback")
        );
        assert_eq!(q.get("scope").map(String::as_str), Some(REQUESTED_SCOPES));
        assert_eq!(
            q.get("code_challenge_method").map(String::as_str),
            Some("S256")
        );
        assert_eq!(
            q.get("id_token_add_organizations").map(String::as_str),
            Some("true")
        );
        assert_eq!(
            q.get("codex_cli_simplified_flow").map(String::as_str),
            Some("true")
        );
        assert_eq!(
            q.get("originator").map(String::as_str),
            Some(CODEX_ORIGINATOR)
        );
        assert!(!q.contains_key("nonce"));
        assert!(!q.contains_key("resource"));
        assert!(!q.contains_key("agent_name_hint"));
        assert!(!q.contains_key("ext_agent_host_id"));
        assert!(q.get("scope").unwrap().contains(REQUIRED_PLAN_SCOPE));
    }

    #[test]
    fn debug_redacts_tokens_and_account() {
        let auth = ChatGptAuth {
            access_token: "at_super_secret".into(),
            refresh_token: "rt_super_secret".into(),
            client_id: "oaiapp_secret".into(),
            expires_at: Some(9_999_999_999),
            scope: REQUESTED_SCOPES.into(),
            email: Some("user@example.com".into()),
            name: Some("Example User".into()),
        };
        let dbg = format!("{auth:?}");
        assert!(!dbg.contains("at_super_secret"));
        assert!(!dbg.contains("rt_super_secret"));
        assert!(!dbg.contains("oaiapp_secret"));
        assert!(!dbg.contains("user@example.com"));
        assert!(dbg.contains("has_plan_scope: true"));
    }

    #[test]
    fn codex_headers_carry_account_residency_and_routing_hint() {
        let payload = base64url_encode(
            br#"{"https://api.openai.com/auth":{"chatgpt_account_id":"acct_9","chatgpt_data_residency":"eu","chatgpt_compute_residency":"us"},"https://api.openai.com/profile":{"email":"user@example.com"}}"#,
        );
        let token = format!("eyJhbGciOiJub25lIn0.{payload}.sig");
        let req = apply_codex_headers(
            reqwest::Client::new().get(CHATGPT_API_BASE_URL),
            CHATGPT_API_BASE_URL,
            &token,
            Some("gpt-6.1-sol"),
        )
        .build()
        .unwrap();
        assert_eq!(codex_account_id(&token).as_deref(), Some("acct_9"));
        assert_eq!(codex_residency(&token).as_deref(), Some("eu"));
        assert_eq!(req.headers().get("originator").unwrap(), CODEX_ORIGINATOR);
        assert_eq!(req.headers().get("version").unwrap(), "0.172.0");
        assert_eq!(req.headers().get("chatgpt-account-id").unwrap(), "acct_9");
        assert_eq!(
            req.headers()
                .get("x-openai-internal-codex-residency")
                .unwrap(),
            "eu"
        );
        assert_eq!(
            req.headers().get("x-codex-routing-hint").unwrap(),
            "model=gpt-6.1-sol"
        );
        let other = apply_codex_headers(
            reqwest::Client::new().get("https://api.openai.com/v1/responses"),
            "https://api.openai.com/v1",
            &token,
            Some("gpt-6.1-sol"),
        )
        .build()
        .unwrap();
        assert!(other.headers().get("originator").is_none());
    }

    #[tokio::test]
    async fn loopback_codex_sign_in_and_refresh_flow() {
        // Start a mock token endpoint on loopback.
        let token_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let token_port = token_listener.local_addr().unwrap().port();
        let token_url = format!("http://127.0.0.1:{token_port}/oauth/token");

        let mock_server = tokio::spawn(async move {
            for turn in 0..2 {
                let (mut sock, _) = token_listener.accept().await.unwrap();
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let body = req.split("\r\n\r\n").nth(1).unwrap_or("");
                let params: HashMap<String, String> =
                    reqwest::Url::parse(&format!("http://x/?{body}"))
                        .unwrap()
                        .query_pairs()
                        .into_owned()
                        .collect();
                let resp_json = if turn == 0 {
                    assert_eq!(
                        params.get("grant_type").map(String::as_str),
                        Some("authorization_code")
                    );
                    assert_eq!(
                        params.get("client_id").map(String::as_str),
                        Some(CODEX_CLIENT_ID)
                    );
                    assert_eq!(params.get("code").map(String::as_str), Some("auth_code_42"));
                    assert!(
                        params
                            .get("redirect_uri")
                            .is_some_and(|u| u.ends_with(CODEX_CALLBACK_PATH))
                    );
                    assert!(
                        params
                            .get("code_verifier")
                            .is_some_and(|v| !v.trim().is_empty())
                    );
                    let payload = base64url_encode(
                        br#"{"https://api.openai.com/auth":{"chatgpt_account_id":"acct_1"},"https://api.openai.com/profile":{"email":"plus@example.com"}}"#,
                    );
                    serde_json::json!({
                        "access_token": format!("eyJhbGciOiJub25lIn0.{payload}.sig"),
                        "refresh_token": "rt_first",
                        "id_token": format!("eyJhbGciOiJub25lIn0.{payload}.sig"),
                        "expires_in": 3600,
                        "scope": REQUESTED_SCOPES,
                    })
                    .to_string()
                } else {
                    assert_eq!(
                        params.get("grant_type").map(String::as_str),
                        Some("refresh_token")
                    );
                    assert_eq!(
                        params.get("client_id").map(String::as_str),
                        Some(CODEX_CLIENT_ID)
                    );
                    assert_eq!(
                        params.get("refresh_token").map(String::as_str),
                        Some("rt_first")
                    );
                    assert_eq!(
                        params.get("scope").map(String::as_str),
                        Some(REQUESTED_SCOPES)
                    );
                    assert_eq!(
                        params.get("refresh_reason").map(String::as_str),
                        Some("proactive_expiry")
                    );
                    let payload = base64url_encode(
                        br#"{"https://api.openai.com/auth":{"chatgpt_account_id":"acct_1"},"https://api.openai.com/profile":{"email":"plus@example.com"}}"#,
                    );
                    serde_json::json!({
                        "access_token": format!("eyJhbGciOiJub25lIn0.{payload}.sig"),
                        "refresh_token": "rt_second",
                        "expires_in": 3600,
                        "scope": REQUESTED_SCOPES,
                    })
                    .to_string()
                };
                let http = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_json}",
                    resp_json.len()
                );
                sock.write_all(http.as_bytes()).await.unwrap();
                let _ = sock.shutdown().await;
            }
        });

        let endpoints = OAuthEndpoints {
            authorize_url: "https://auth.example/oauth/authorize".into(),
            token_url,
        };
        let pending = PendingSignIn::start(endpoints.clone()).await.unwrap();
        let parsed = reqwest::Url::parse(&pending.authorize_url).unwrap();
        let q: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
        let redirect_uri = q.get("redirect_uri").unwrap().clone();
        assert!(
            redirect_uri == "http://localhost:1455/auth/callback"
                || redirect_uri == "http://localhost:1457/auth/callback"
        );
        let state = q.get("state").unwrap().clone();

        let client = crate::api::build_http_client();
        let cancel = Arc::new(AtomicBool::new(false));
        let wait_task = {
            let client = client.clone();
            tokio::spawn(async move { pending.wait_and_exchange(&client, cancel).await })
        };

        // Simulate browser redirect back to the allowlisted loopback callback.
        let cb_url = format!(
            "{}?code=auth_code_42&state={state}",
            redirect_uri.replace("localhost", "127.0.0.1")
        );
        let cb_resp = client.get(&cb_url).send().await.unwrap();
        assert!(cb_resp.status().is_success());

        let auth = wait_task.await.unwrap().unwrap();
        assert_eq!(auth.refresh_token, "rt_first");
        assert_eq!(auth.client_id, CODEX_CLIENT_ID);
        assert_eq!(auth.email.as_deref(), Some("plus@example.com"));
        assert_eq!(
            codex_account_id(&auth.access_token).as_deref(),
            Some("acct_1")
        );
        assert!(auth.has_plan_scope());

        let refreshed = refresh_tokens(&client, &endpoints, &auth).await.unwrap();
        assert_eq!(refreshed.refresh_token, "rt_second");
        assert_eq!(refreshed.email.as_deref(), Some("plus@example.com"));
        assert_eq!(
            codex_account_id(&refreshed.access_token).as_deref(),
            Some("acct_1")
        );

        mock_server.await.unwrap();
    }
}
