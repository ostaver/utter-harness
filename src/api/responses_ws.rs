//! Codex / OpenAI Responses WebSocket transport with `previous_response_id`
//! delta continuation and automatic HTTP SSE fallback.

use super::{Completion, RequestRouting, StreamBudget, StreamEvent, chatgpt_plan_error_notice};
use crate::providers::auth::chatgpt::codex_header_pairs;
use base64::Engine as _;
use rustls_pki_types::ServerName;
use rustls_platform_verifier::BuilderVerifierExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::pin::Pin;
use std::sync::{Arc, LazyLock, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use uuid::Uuid;

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_HANDSHAKE_HEADER_BYTES: usize = 32 * 1024;
const MAX_WS_MESSAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_WS_POOL_ENTRIES: usize = 16;
const WS_IDLE_TTL: Duration = Duration::from_secs(5 * 60);
const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

static NO_RESPONSES_WS_ENDPOINTS: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

static WS_POOL: LazyLock<tokio::sync::Mutex<HashMap<WsPoolKey, PooledWsSession>>> =
    LazyLock::new(|| tokio::sync::Mutex::new(HashMap::new()));

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct WsPoolKey {
    ws_url: String,
    session_key: String,
}

#[derive(Debug, Clone, Default)]
struct CompletedOutputSignature {
    text: String,
    call_ids: Vec<String>,
}

struct PooledWsSession {
    conn: WsConnection,
    last_used: Instant,
    last_response_id: Option<String>,
    last_config_fingerprint: String,
    last_input: Vec<Value>,
    last_output: CompletedOutputSignature,
}

pub(super) enum WsAttempt {
    Completed(Option<String>),
    AuthUnauthorized,
    FallbackToHttp,
    Fatal(StreamEvent),
}

fn normalized_endpoint_key(url: &str) -> String {
    url.trim().trim_end_matches('/').to_ascii_lowercase()
}

pub(crate) fn mark_endpoint_without_ws(url: &str) {
    if let Ok(mut set) = NO_RESPONSES_WS_ENDPOINTS.lock() {
        set.insert(normalized_endpoint_key(url));
    }
}

pub(crate) fn supports_responses_ws(url: &str) -> bool {
    !NO_RESPONSES_WS_ENDPOINTS
        .lock()
        .is_ok_and(|set| set.contains(&normalized_endpoint_key(url)))
}

/// Convert a Responses endpoint URL into its WebSocket URL when eligible.
///
/// Eligible endpoints:
/// - ChatGPT Codex endpoints (`https://chatgpt.com/...` -> `wss://chatgpt.com/...`)
/// - Explicit `ws://` / `wss://` Responses URLs (including loopback tests)
///
/// Non-Codex `http://` / `https://` endpoints return `None` so standard SSE
/// providers (and loopback HTTP SSE tests) go straight to HTTP POST.
pub(crate) fn responses_ws_url(url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(url.trim()).ok()?;
    match parsed.scheme() {
        "ws" | "wss" => Some(parsed.into()),
        "https" => {
            let host = parsed.host_str()?.to_ascii_lowercase();
            if host == "chatgpt.com" || host.ends_with(".chatgpt.com") {
                let mut ws = parsed;
                ws.set_scheme("wss").ok()?;
                Some(ws.into())
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Convert an explicit `ws://`/`wss://` URL to its `http://`/`https://` SSE fallback.
pub(crate) fn responses_http_fallback_url(url: &str) -> String {
    let Ok(mut parsed) = reqwest::Url::parse(url.trim()) else {
        return url.to_string();
    };
    match parsed.scheme() {
        "ws" => {
            let _ = parsed.set_scheme("http");
            parsed.into()
        }
        "wss" => {
            let _ = parsed.set_scheme("https");
            parsed.into()
        }
        _ => url.to_string(),
    }
}

/// Drop any pooled WebSocket session for a chat (e.g. after compaction).
pub(crate) fn invalidate_session(session_key: &str) {
    let key = session_key.trim();
    if key.is_empty() {
        return;
    }
    if let Ok(mut pool) = WS_POOL.try_lock() {
        pool.retain(|k, _| k.session_key != key);
    }
}

/// SHA-1 digest used exclusively for RFC 6455 `Sec-WebSocket-Accept` verification.
fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (i, &word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(word);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (i, h) in [h0, h1, h2, h3, h4].into_iter().enumerate() {
        out[i * 4..(i + 1) * 4].copy_from_slice(&h.to_be_bytes());
    }
    out
}

fn expected_ws_accept(client_key: &str) -> String {
    let mut input = String::with_capacity(client_key.len() + WS_GUID.len());
    input.push_str(client_key);
    input.push_str(WS_GUID);
    base64::engine::general_purpose::STANDARD.encode(sha1_digest(input.as_bytes()))
}

#[cfg(test)]
pub(super) fn expected_ws_accept_for_test(client_key: &str) -> String {
    expected_ws_accept(client_key)
}

enum WsStream {
    Plain(TcpStream),
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
}

impl AsyncRead for WsStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for WsStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_flush(cx),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

struct WsConnection {
    stream: WsStream,
    read_buf: Vec<u8>,
    read_pos: usize,
}

enum ConnectError {
    Unauthorized,
    Unsupported,
    Transient,
}

struct HandshakeMeta {
    headers: reqwest::header::HeaderMap,
}

fn tls_client_config() -> Result<Arc<rustls::ClientConfig>, ConnectError> {
    static CONFIG: LazyLock<Result<Arc<rustls::ClientConfig>, String>> = LazyLock::new(|| {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let cfg = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .with_platform_verifier()
            .map_err(|e| e.to_string())?
            .with_no_client_auth();
        Ok(Arc::new(cfg))
    });
    CONFIG
        .as_ref()
        .map(Arc::clone)
        .map_err(|_| ConnectError::Transient)
}

impl WsConnection {
    async fn connect(
        ws_url: &str,
        base_url: &str,
        api_key: &str,
        model: &str,
        routing: Option<RequestRouting<'_>>,
    ) -> Result<(Self, HandshakeMeta), ConnectError> {
        let parsed = reqwest::Url::parse(ws_url).map_err(|_| ConnectError::Unsupported)?;
        let use_tls = match parsed.scheme() {
            "wss" => true,
            "ws" => false,
            _ => return Err(ConnectError::Unsupported),
        };
        let host = parsed.host_str().ok_or(ConnectError::Unsupported)?;
        let port = parsed
            .port_or_known_default()
            .ok_or(ConnectError::Unsupported)?;
        let addr = format!("{host}:{port}");
        let tcp = tokio::time::timeout(WS_CONNECT_TIMEOUT, TcpStream::connect(&addr))
            .await
            .map_err(|_| ConnectError::Transient)?
            .map_err(|_| ConnectError::Transient)?;
        let _ = tcp.set_nodelay(true);

        let mut stream = if use_tls {
            let cfg = tls_client_config()?;
            let server_name =
                ServerName::try_from(host.to_string()).map_err(|_| ConnectError::Unsupported)?;
            let connector = TlsConnector::from(cfg);
            let tls = tokio::time::timeout(WS_CONNECT_TIMEOUT, connector.connect(server_name, tcp))
                .await
                .map_err(|_| ConnectError::Transient)?
                .map_err(|_| ConnectError::Transient)?;
            WsStream::Tls(Box::new(tls))
        } else {
            WsStream::Plain(tcp)
        };

        let mut path_and_query = parsed.path().to_string();
        if path_and_query.is_empty() {
            path_and_query.push('/');
        }
        if let Some(q) = parsed.query() {
            path_and_query.push('?');
            path_and_query.push_str(q);
        }
        let host_header = match parsed.port() {
            Some(p) => format!("{host}:{p}"),
            None => host.to_string(),
        };
        let ws_key = base64::engine::general_purpose::STANDARD.encode(Uuid::new_v4().as_bytes());

        let mut req = format!(
            "GET {path_and_query} HTTP/1.1\r\n\
             Host: {host_header}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {ws_key}\r\n\
             Sec-WebSocket-Version: 13\r\n\
             OpenAI-Beta: responses_websockets=2026-02-06\r\n"
        );
        if !api_key.trim().is_empty() {
            req.push_str(&format!("Authorization: Bearer {}\r\n", api_key.trim()));
        }
        for (name, value) in codex_header_pairs(base_url, api_key, Some(model)) {
            if !value.contains('\r') && !value.contains('\n') {
                req.push_str(&format!("{name}: {value}\r\n"));
            }
        }
        if let Some(r) = routing {
            if let Some(session_id) = r.session_id.filter(|s| !s.contains(['\r', '\n'])) {
                req.push_str(&format!("session_id: {session_id}\r\n"));
                req.push_str(&format!("conversation_id: {session_id}\r\n"));
            }
            if let Some(turn_state) = r.turn_state.filter(|s| !s.contains(['\r', '\n'])) {
                req.push_str(&format!("x-codex-turn-state: {turn_state}\r\n"));
            }
        }
        req.push_str("\r\n");

        tokio::time::timeout(WS_CONNECT_TIMEOUT, stream.write_all(req.as_bytes()))
            .await
            .map_err(|_| ConnectError::Transient)?
            .map_err(|_| ConnectError::Transient)?;
        tokio::time::timeout(WS_CONNECT_TIMEOUT, stream.flush())
            .await
            .map_err(|_| ConnectError::Transient)?
            .map_err(|_| ConnectError::Transient)?;

        let mut buf = Vec::with_capacity(2048);
        let mut tmp = [0u8; 2048];
        let header_end = loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
            if buf.len() >= MAX_HANDSHAKE_HEADER_BYTES {
                return Err(ConnectError::Transient);
            }
            let n = tokio::time::timeout(WS_CONNECT_TIMEOUT, stream.read(&mut tmp))
                .await
                .map_err(|_| ConnectError::Transient)?
                .map_err(|_| ConnectError::Transient)?;
            if n == 0 {
                return Err(ConnectError::Transient);
            }
            buf.extend_from_slice(&tmp[..n]);
        };

        let header_str =
            std::str::from_utf8(&buf[..header_end]).map_err(|_| ConnectError::Transient)?;
        let mut lines = header_str.split("\r\n");
        let status_line = lines.next().ok_or(ConnectError::Transient)?;
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or(ConnectError::Transient)?;

        if status == 401 {
            return Err(ConnectError::Unauthorized);
        }
        if matches!(status, 404 | 405 | 426 | 501) {
            return Err(ConnectError::Unsupported);
        }
        if status != 101 {
            return Err(ConnectError::Transient);
        }

        let mut accept_header: Option<String> = None;
        let mut headers = reqwest::header::HeaderMap::new();
        for line in lines {
            if line.is_empty() {
                continue;
            }
            if let Some((name, val)) = line.split_once(':') {
                let val_trimmed = val.trim();
                if name.eq_ignore_ascii_case("sec-websocket-accept") {
                    accept_header = Some(val_trimmed.to_string());
                }
                if let (Ok(hn), Ok(hv)) = (
                    reqwest::header::HeaderName::from_bytes(name.trim().as_bytes()),
                    reqwest::header::HeaderValue::from_str(val_trimmed),
                ) {
                    headers.append(hn, hv);
                }
            }
        }
        if accept_header.as_deref() != Some(expected_ws_accept(&ws_key).as_str()) {
            return Err(ConnectError::Transient);
        }

        let leftover = buf.split_off(header_end);
        Ok((
            Self {
                stream,
                read_buf: leftover,
                read_pos: 0,
            },
            HandshakeMeta { headers },
        ))
    }

    async fn read_exact_buffered(&mut self, dst: &mut [u8]) -> std::io::Result<()> {
        let mut filled = 0;
        while filled < dst.len() {
            let avail = self.read_buf.len().saturating_sub(self.read_pos);
            if avail > 0 {
                let take = avail.min(dst.len() - filled);
                dst[filled..filled + take]
                    .copy_from_slice(&self.read_buf[self.read_pos..self.read_pos + take]);
                self.read_pos += take;
                filled += take;
                if self.read_pos == self.read_buf.len() {
                    self.read_buf.clear();
                    self.read_pos = 0;
                }
                continue;
            }
            let n = self.stream.read(&mut dst[filled..]).await?;
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "websocket closed",
                ));
            }
            filled += n;
        }
        Ok(())
    }

    async fn write_frame(&mut self, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
        let mask = *Uuid::new_v4().as_bytes();
        let mask_key = [mask[0], mask[1], mask[2], mask[3]];
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x80 | (opcode & 0x0F));
        let len = payload.len();
        if len < 126 {
            frame.push(0x80 | (len as u8));
        } else if len <= u16::MAX as usize {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask_key);
        for (i, &b) in payload.iter().enumerate() {
            frame.push(b ^ mask_key[i % 4]);
        }
        self.stream.write_all(&frame).await?;
        self.stream.flush().await
    }

    async fn send_text(&mut self, text: &str) -> std::io::Result<()> {
        self.write_frame(0x1, text.as_bytes()).await
    }

    async fn read_text_message(&mut self) -> std::io::Result<Option<String>> {
        let mut message_bytes: Vec<u8> = Vec::new();
        let mut in_text_fragment = false;

        loop {
            let mut hdr = [0u8; 2];
            self.read_exact_buffered(&mut hdr).await?;
            let fin = (hdr[0] & 0x80) != 0;
            let opcode = hdr[0] & 0x0F;
            let masked = (hdr[1] & 0x80) != 0;
            let len7 = (hdr[1] & 0x7F) as u64;
            let payload_len: usize = if len7 < 126 {
                len7 as usize
            } else if len7 == 126 {
                let mut ext = [0u8; 2];
                self.read_exact_buffered(&mut ext).await?;
                u16::from_be_bytes(ext) as usize
            } else {
                let mut ext = [0u8; 8];
                self.read_exact_buffered(&mut ext).await?;
                let raw = u64::from_be_bytes(ext);
                usize::try_from(raw).map_err(|_| {
                    std::io::Error::new(std::io::ErrorKind::InvalidData, "ws frame too large")
                })?
            };

            if payload_len > MAX_WS_MESSAGE_BYTES
                || message_bytes.len().saturating_add(payload_len) > MAX_WS_MESSAGE_BYTES
            {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "ws message exceeds cap",
                ));
            }

            let mask_key = if masked {
                let mut key = [0u8; 4];
                self.read_exact_buffered(&mut key).await?;
                Some(key)
            } else {
                None
            };

            let mut payload = vec![0u8; payload_len];
            if payload_len > 0 {
                self.read_exact_buffered(&mut payload).await?;
                if let Some(key) = mask_key {
                    for (i, b) in payload.iter_mut().enumerate() {
                        *b ^= key[i % 4];
                    }
                }
            }

            match opcode {
                // Ping -> reply with Pong
                0x9 => {
                    let pong_payload = if payload.len() <= 125 {
                        &payload[..]
                    } else {
                        &payload[..125]
                    };
                    let _ = self.write_frame(0xA, pong_payload).await;
                }
                // Pong -> ignore
                0xA => {}
                // Close -> acknowledge and return EOF
                0x8 => {
                    let _ = self.write_frame(0x8, &[]).await;
                    return Ok(None);
                }
                // Text frame
                0x1 => {
                    message_bytes.clear();
                    message_bytes.extend_from_slice(&payload);
                    if fin {
                        let text = String::from_utf8(message_bytes).map_err(|_| {
                            std::io::Error::new(
                                std::io::ErrorKind::InvalidData,
                                "invalid utf8 in ws text frame",
                            )
                        })?;
                        return Ok(Some(text));
                    }
                    in_text_fragment = true;
                }
                // Continuation frame
                0x0 if in_text_fragment => {
                    message_bytes.extend_from_slice(&payload);
                    if fin {
                        let text = String::from_utf8(message_bytes).map_err(|_| {
                            std::io::Error::new(
                                std::io::ErrorKind::InvalidData,
                                "invalid utf8 in ws text frame",
                            )
                        })?;
                        return Ok(Some(text));
                    }
                }
                // Binary or unexpected frame -> ignore cleanly
                _ => {
                    in_text_fragment = false;
                    message_bytes.clear();
                }
            }
        }
    }
}

fn config_fingerprint(payload: &Value) -> String {
    let mut hasher = Sha256::new();
    for key in [
        "model",
        "instructions",
        "tools",
        "tool_choice",
        "reasoning",
        "prompt_cache_key",
        "include",
        "parallel_tool_calls",
        "store",
    ] {
        hasher.update(key.as_bytes());
        hasher.update(b"=");
        if let Some(val) = payload.get(key) {
            let serialized = serde_json::to_string(val).unwrap_or_default();
            hasher.update(serialized.as_bytes());
        }
        hasher.update(b"\n");
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Compute the delta `input` items when `full_input` strictly extends
/// `prev_input` followed by `prev_output`'s assistant items.
/// Returns `None` if history diverged (edit, compaction, or mismatch).
fn compute_delta_input(
    prev_input: &[Value],
    prev_output: &CompletedOutputSignature,
    full_input: &[Value],
) -> Option<Vec<Value>> {
    if full_input.len() <= prev_input.len() {
        return None;
    }
    if &full_input[..prev_input.len()] != prev_input {
        return None;
    }
    let mut idx = prev_input.len();
    let mut matched_text = String::new();
    let mut matched_calls: Vec<String> = Vec::new();
    while idx < full_input.len() {
        let item = &full_input[idx];
        let kind = item.get("type").and_then(Value::as_str);
        let role = item.get("role").and_then(Value::as_str);
        if kind == Some("reasoning") {
            idx += 1;
            continue;
        }
        if role == Some("assistant") {
            if let Some(arr) = item.get("content").and_then(Value::as_array) {
                for part in arr {
                    if let Some(t) = part.get("text").and_then(Value::as_str) {
                        matched_text.push_str(t);
                    }
                }
            } else if let Some(t) = item.get("content").and_then(Value::as_str) {
                matched_text.push_str(t);
            }
            idx += 1;
            continue;
        }
        if kind == Some("function_call") {
            if let Some(cid) = item.get("call_id").and_then(Value::as_str) {
                matched_calls.push(cid.to_string());
            }
            idx += 1;
            continue;
        }
        break;
    }
    if matched_text != prev_output.text || matched_calls != prev_output.call_ids {
        return None;
    }
    let delta = &full_input[idx..];
    if delta.is_empty() {
        return None;
    }
    Some(delta.to_vec())
}

fn build_ws_create_frame(
    payload: &Value,
    previous_response_id: Option<&str>,
    delta_input: Option<&[Value]>,
) -> Value {
    let mut obj = payload.as_object().cloned().unwrap_or_default();
    obj.remove("stream");
    obj.insert("type".into(), json!("response.create"));
    if let (Some(prev_id), Some(delta)) = (previous_response_id, delta_input) {
        obj.insert("previous_response_id".into(), json!(prev_id));
        obj.insert("input".into(), Value::Array(delta.to_vec()));
    }
    Value::Object(obj)
}

fn is_previous_response_error(val: &Value) -> bool {
    let text = val.to_string().to_ascii_lowercase();
    text.contains("previous_response")
        || text.contains("previous response")
        || text.contains("response_not_found")
        || text.contains("item_reference")
}

async fn take_pooled_session(key: &WsPoolKey) -> Option<PooledWsSession> {
    let mut pool = WS_POOL.lock().await;
    let now = Instant::now();
    pool.retain(|_, s| now.duration_since(s.last_used) < WS_IDLE_TTL);
    pool.remove(key)
}

async fn put_pooled_session(key: WsPoolKey, mut session: PooledWsSession) {
    let mut pool = WS_POOL.lock().await;
    let now = Instant::now();
    pool.retain(|_, s| now.duration_since(s.last_used) < WS_IDLE_TTL);
    if pool.len() >= MAX_WS_POOL_ENTRIES
        && let Some(oldest_key) = pool
            .iter()
            .min_by_key(|(_, s)| s.last_used)
            .map(|(k, _)| k.clone())
    {
        pool.remove(&oldest_key);
    }
    session.last_used = now;
    pool.insert(key, session);
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn stream_over_ws(
    completion: &mut Completion<'_>,
    ws_url: &str,
    base_url: &str,
    api_key: &str,
    model: &str,
    payload: &Value,
    routing: Option<RequestRouting<'_>>,
    timeout: Duration,
    quota_label: &str,
) -> WsAttempt {
    let Some(session_key) = routing.and_then(|r| r.session_id) else {
        return WsAttempt::FallbackToHttp;
    };
    let Some(full_input) = payload.get("input").and_then(Value::as_array) else {
        return WsAttempt::FallbackToHttp;
    };
    let pool_key = WsPoolKey {
        ws_url: ws_url.to_string(),
        session_key: session_key.to_string(),
    };
    let fingerprint = config_fingerprint(payload);
    let mut handshake_turn_state: Option<String> = None;

    let mut session = if let Some(existing) = take_pooled_session(&pool_key).await {
        existing
    } else {
        match WsConnection::connect(ws_url, base_url, api_key, model, routing).await {
            Ok((conn, meta)) => {
                if let Some(quota) = crate::usage::parse_rate_limit_headers(
                    &meta.headers,
                    quota_label,
                    chrono::Utc::now().timestamp_millis(),
                ) {
                    completion
                        .output
                        .emit(StreamEvent::Quota(Box::new(quota)))
                        .await;
                }
                if let Some(state) = meta
                    .headers
                    .get("x-codex-turn-state")
                    .and_then(|v| v.to_str().ok())
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && s.len() <= 2048)
                {
                    handshake_turn_state = Some(state.to_string());
                    completion
                        .output
                        .emit(StreamEvent::CodexTurnState(state.to_string()))
                        .await;
                }
                PooledWsSession {
                    conn,
                    last_used: Instant::now(),
                    last_response_id: None,
                    last_config_fingerprint: String::new(),
                    last_input: Vec::new(),
                    last_output: CompletedOutputSignature::default(),
                }
            }
            Err(ConnectError::Unauthorized) => return WsAttempt::AuthUnauthorized,
            Err(ConnectError::Unsupported) => {
                mark_endpoint_without_ws(ws_url);
                return WsAttempt::FallbackToHttp;
            }
            Err(ConnectError::Transient) => return WsAttempt::FallbackToHttp,
        }
    };

    let delta =
        if session.last_config_fingerprint == fingerprint && session.last_response_id.is_some() {
            compute_delta_input(&session.last_input, &session.last_output, full_input)
        } else {
            None
        };

    let mut used_previous_id = delta.is_some();
    let frame = build_ws_create_frame(
        payload,
        if used_previous_id {
            session.last_response_id.as_deref()
        } else {
            None
        },
        delta.as_deref(),
    );
    let Ok(frame_text) = serde_json::to_string(&frame) else {
        return WsAttempt::FallbackToHttp;
    };

    if session.conn.send_text(&frame_text).await.is_err() {
        // Pooled socket may have gone stale; fall back cleanly without failing the turn.
        return WsAttempt::FallbackToHttp;
    }

    let mut budget = StreamBudget::default();
    let mut response_id: Option<String> = None;
    let mut completed_call_ids: Vec<String> = Vec::new();
    let mut retried_full_input = false;

    loop {
        let msg = match tokio::time::timeout(timeout, session.conn.read_text_message()).await {
            Ok(Ok(Some(text))) => text,
            Ok(Ok(None)) => {
                if completion.has_output {
                    if let Err(err) = completion.validate_finish(true) {
                        return WsAttempt::Fatal(err);
                    }
                    return WsAttempt::Completed(handshake_turn_state);
                }
                return WsAttempt::FallbackToHttp;
            }
            Ok(Err(_)) => {
                if !completion.has_output {
                    return WsAttempt::FallbackToHttp;
                }
                return WsAttempt::Fatal(
                    completion.failure(crate::app_text::Notice::ResponseUnreadable),
                );
            }
            Err(_) => {
                if !completion.has_output {
                    return WsAttempt::FallbackToHttp;
                }
                return WsAttempt::Fatal(
                    completion.failure(crate::app_text::Notice::StreamIdleTimeout),
                );
            }
        };

        if !budget.accept(msg.len()) {
            return WsAttempt::Fatal(StreamEvent::Error(
                crate::app_text::Notice::ResponseTooLarge,
            ));
        }

        let Ok(val) = serde_json::from_str::<Value>(&msg) else {
            continue;
        };

        let kind = val.get("type").and_then(Value::as_str).unwrap_or("");
        if let Some(id) = val
            .get("response")
            .and_then(|r| r.get("id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            response_id = Some(id.to_string());
        }
        if kind == "response.output_item.done"
            && let Some(item) = val.get("item")
            && item.get("type").and_then(Value::as_str) == Some("function_call")
            && let Some(cid) = item
                .get("call_id")
                .or_else(|| item.get("id"))
                .and_then(Value::as_str)
        {
            completed_call_ids.push(cid.to_string());
        }

        // Handle upstream error / response.failed before partial output:
        // if we sent `previous_response_id`, retry once with full input!
        if matches!(kind, "error" | "response.failed") {
            if let Some(notice) = chatgpt_plan_error_notice(Some(&val), &msg) {
                return WsAttempt::Fatal(StreamEvent::Error(notice));
            }
            if !completion.has_output
                && used_previous_id
                && !retried_full_input
                && is_previous_response_error(&val)
            {
                retried_full_input = true;
                used_previous_id = false;
                session.last_response_id = None;
                response_id = None;
                completed_call_ids.clear();
                let full_frame = build_ws_create_frame(payload, None, None);
                let Ok(full_text) = serde_json::to_string(&full_frame) else {
                    return WsAttempt::FallbackToHttp;
                };
                if session.conn.send_text(&full_text).await.is_err() {
                    return WsAttempt::FallbackToHttp;
                }
                continue;
            }
            if !completion.has_output {
                return WsAttempt::FallbackToHttp;
            }
        }

        if let Err(err) = completion.receive_protocol(&val, true).await {
            if !completion.has_output {
                return WsAttempt::FallbackToHttp;
            }
            return WsAttempt::Fatal(err);
        }

        if matches!(kind, "response.completed" | "response.incomplete") {
            if let Err(err) = completion.validate_finish(true) {
                return WsAttempt::Fatal(err);
            }
            if kind == "response.completed" && response_id.is_some() {
                session.last_response_id = response_id;
                session.last_config_fingerprint = fingerprint;
                session.last_input = full_input.clone();
                session.last_output = CompletedOutputSignature {
                    text: completion.streamed_text.clone(),
                    call_ids: completed_call_ids,
                };
                put_pooled_session(pool_key, session).await;
            }
            return WsAttempt::Completed(handshake_turn_state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_matches_rfc6455_test_vector() {
        // RFC 6455 Section 1.3 test vector
        assert_eq!(
            expected_ws_accept("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn responses_ws_url_targets_codex_and_explicit_ws_only() {
        assert_eq!(
            responses_ws_url("https://chatgpt.com/backend-api/codex/responses").as_deref(),
            Some("wss://chatgpt.com/backend-api/codex/responses")
        );
        assert_eq!(
            responses_ws_url("ws://127.0.0.1:9999/responses").as_deref(),
            Some("ws://127.0.0.1:9999/responses")
        );
        assert_eq!(responses_ws_url("http://127.0.0.1:9999/responses"), None);
        assert_eq!(
            responses_ws_url("https://api.openai.com/v1/responses"),
            None
        );
        assert_eq!(
            responses_http_fallback_url("ws://127.0.0.1:9999/responses"),
            "http://127.0.0.1:9999/responses"
        );
    }

    #[test]
    fn compute_delta_input_extracts_new_turn_and_tool_outputs_only() {
        let u1 = json!({"role": "user", "content": "hi"});
        let a1 = json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "hello"}]});
        let u2 = json!({"role": "user", "content": "next"});

        let prev_out = CompletedOutputSignature {
            text: "hello".into(),
            call_ids: Vec::new(),
        };
        let delta = compute_delta_input(
            std::slice::from_ref(&u1),
            &prev_out,
            &[u1.clone(), a1.clone(), u2.clone()],
        )
        .unwrap();
        assert_eq!(delta, vec![u2.clone()]);

        // Tool loop continuation: reasoning + function_call skipped, function_call_output sent as delta.
        let r1 =
            json!({"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "enc"});
        let fc1 = json!({"type": "function_call", "call_id": "call_1", "name": "read", "arguments": "{}"});
        let fco1 = json!({"type": "function_call_output", "call_id": "call_1", "output": "ok"});
        let tool_out = CompletedOutputSignature {
            text: String::new(),
            call_ids: vec!["call_1".into()],
        };
        let tool_delta = compute_delta_input(
            std::slice::from_ref(&u1),
            &tool_out,
            &[u1.clone(), r1, fc1, fco1.clone()],
        )
        .unwrap();
        assert_eq!(tool_delta, vec![fco1]);

        // Edited history invalidates delta chaining.
        let edited_u1 = json!({"role": "user", "content": "edited"});
        assert!(compute_delta_input(&[u1], &prev_out, &[edited_u1, a1, u2]).is_none());
    }
}
