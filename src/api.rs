use crate::app_text::Notice;
use crate::book::{BOOK_SCOUT_SYSTEM_PROMPT, BookScoutResult, parse_book_scout_response};
use crate::compaction::{
    COMPACTION_SYSTEM_PROMPT, MAX_COMPACT_INPUT_CHARS, ModelMessage, ReasoningItems,
    format_transcript_for_compaction, strip_inline_thinking,
};
use crate::model_filter::{
    EffortTier, effective_temperature, is_subq_savant_model, is_unsupported_effort_value,
    is_unsupported_reasoning_param, is_unsupported_temperature_param,
    is_unsupported_web_search_tool_param, mark_model_allowed_efforts,
    mark_model_effort_unsupported, mark_model_without_anthropic_prompt_cache,
    mark_model_without_encrypted_reasoning, mark_model_without_native_web_search,
    mark_model_without_prompt_cache_key, mark_model_without_reasoning,
    mark_model_without_stream_options, mark_model_without_temperature,
    parse_supported_efforts_from_error, resolve_effort_for_model, supports_encrypted_reasoning,
    supports_native_web_search, supports_prompt_cache_key, supports_stream_options,
    supports_temperature,
};
use crate::models::{CompletionTokensDetails, ProviderModel, Role, ToolCallData, Usage};
use crate::provider::ApiProtocol;
use crate::providers::auth::chatgpt::{
    ChatGptAuth, OAuthEndpoints, apply_codex_headers, refresh_tokens_with_reason,
};
use crate::sse::SseParser;
use anyhow::{Result, bail};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::mpsc::Sender;
use tokio::sync::oneshot;

#[path = "providers/protocols/anthropic.rs"]
mod anthropic;
#[path = "providers/protocols/chat_completions.rs"]
mod chat_completions;
#[path = "providers/protocols/gemini.rs"]
mod gemini;
mod prediction;
#[path = "providers/protocols/responses.rs"]
mod responses;
mod responses_ws;
pub(crate) use prediction::{PredictionPrefix, PredictionResult, run_ephemeral_turn};

pub(crate) fn invalidate_responses_ws_session(session_key: &str) {
    responses_ws::invalidate_session(session_key);
}

#[derive(Debug, Clone)]
pub enum StreamEvent {
    Model(String),
    Thinking(String),
    Delta(String),
    Usage(Usage),
    Quota(Box<crate::usage::ProviderQuotaSnapshot>),
    ToolCall(ToolCallData),
    ReasoningItems(ReasoningItems),
    CodexTurnState(String),
    AuthRefreshed(Box<ChatGptAuth>),
    Error(Notice),
    Incomplete(Notice),
    ResponseTooLarge,
    Done,
}

/// Upper bound for buffered (non-streaming) response bodies. The SSE path is
/// bounded per line by the parser; these one-shot reads must be bounded too,
/// or a misbehaving endpoint can OOM the process with an arbitrarily large body.
pub const MAX_RESPONSE_BODY_BYTES: usize = 8 * 1024 * 1024;
/// Hard ceiling for the complete serialized outgoing JSON request. This
/// includes historical image data URLs, tool payloads, prompts, and schemas.
pub const MAX_REQUEST_BODY_BYTES: usize = 48 * 1024 * 1024;

#[cfg(test)]
pub(crate) fn request_body_exceeds_budget(payload: &Value, max_bytes: usize) -> bool {
    serde_json::to_vec(payload).map_or(true, |bytes| bytes.len() > max_bytes)
}

// The first byte may take the full generation budget (e.g. Book Study).
// Once data starts arriving, an idle connection must not hang indefinitely.
async fn next_chunk<S: futures_util::Stream + Unpin>(
    stream: &mut S,
    started: bool,
) -> Result<Option<S::Item>, tokio::time::error::Elapsed> {
    if started {
        tokio::time::timeout(Duration::from_secs(120), stream.next()).await
    } else {
        Ok(stream.next().await)
    }
}

/// Reads a response body up to [`MAX_RESPONSE_BODY_BYTES`], failing when the
/// body exceeds the cap (checked via `Content-Length` when present, then again
/// while streaming the chunks).
pub async fn read_body_capped(resp: reqwest::Response) -> Result<Vec<u8>> {
    if let Some(len) = resp.content_length()
        && len as usize > MAX_RESPONSE_BODY_BYTES
    {
        bail!(
            "response body exceeds {} MiB cap",
            MAX_RESPONSE_BODY_BYTES / (1024 * 1024)
        );
    }
    let mut buf: Vec<u8> = Vec::with_capacity(8 * 1024);
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = next_chunk(&mut stream, !buf.is_empty()).await? {
        let chunk = chunk?;
        if buf.len() + chunk.len() > MAX_RESPONSE_BODY_BYTES {
            bail!(
                "response body exceeds {} MiB cap",
                MAX_RESPONSE_BODY_BYTES / (1024 * 1024)
            );
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

/// Capped text read for error details — never buffers an unbounded body.
async fn error_detail(resp: reqwest::Response) -> String {
    match read_body_capped(resp).await {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) => format!("<unreadable body: {e}>"),
    }
}

#[derive(Clone)]
pub struct ChatRequestParams {
    pub api_key: String,
    pub base_url: String,
    pub model: String,
    pub messages: Vec<ModelMessage>,
    pub system_prompt: String,
    pub temperature: f64,
    pub reasoning_effort: String,
    pub stream_include_usage: bool,
    /// One total generation budget, including the reasoning fallback and body.
    pub timeout_ms: u64,
    pub tools: Option<Vec<serde_json::Value>>,
    pub tool_choice: Option<String>,
    pub protocol: ApiProtocol,
    pub chatgpt_auth: Option<ChatGptAuth>,
    /// Conversation-scoped prompt-cache & sticky-routing key (independent of
    /// whether Predictive Typing is enabled).
    pub cache_key: Option<String>,
    /// Same-turn Codex sticky-routing token (`x-codex-turn-state`) captured
    /// from an earlier round in this turn.
    pub codex_turn_state: Option<String>,
}

pub(crate) fn http_client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("Utter-Harness/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
}

pub fn build_http_client() -> reqwest::Client {
    http_client_builder()
        .build()
        .expect("build HTTP client with redirects disabled")
}

pub fn build_local_http_client() -> reqwest::Client {
    http_client_builder()
        .no_proxy()
        .build()
        .expect("build local HTTP client without proxy")
}

async fn wait_for_cancel(cancel: &AtomicBool) {
    while !cancel.load(Ordering::Relaxed) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn allows_keyless_chat(base_url: &str, protocol: ApiProtocol) -> bool {
    protocol == ApiProtocol::ChatCompletions && crate::models::is_loopback_provider(base_url)
}

pub async fn fetch_models(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    default_model: &str,
    protocol: ApiProtocol,
) -> Vec<ProviderModel> {
    let fallback = || crate::catalog::fallback(base_url, protocol, default_model);
    let key = api_key.trim();
    if key.is_empty() && !allows_keyless_chat(base_url, protocol) {
        return fallback();
    }

    let mut url = format!("{}/models", base_url.trim_end_matches('/'));
    if crate::providers::auth::chatgpt::is_codex_base(base_url) {
        url.push_str("?client_version=");
        url.push_str(crate::providers::auth::chatgpt::CODEX_CLIENT_VERSION);
    }
    let request = crate::providers::auth::api_key::authorize(client.get(&url), protocol, key);
    let request = apply_codex_headers(request, base_url, key, None);
    let resp = request.timeout(Duration::from_secs(10)).send().await;

    if let Ok(r) = resp
        && r.status().is_success()
        && let Ok(body) = read_body_capped(r).await
        && let Ok(val) = serde_json::from_slice::<Value>(&body)
        && (val["models"].is_array() || val["data"].is_array())
    {
        return crate::catalog::discovered(base_url, protocol, &val);
    }
    fallback()
}

fn reported_cost(val: &Value) -> Option<f64> {
    crate::catalog::dollars(&val["cost_usd"]).or_else(|| crate::catalog::dollars(&val["cost"]))
}

fn parse_responses_usage(val: &Value) -> Option<Usage> {
    let obj = val.as_object()?;
    let prompt_tokens = obj.get("input_tokens").and_then(|v| v.as_u64());
    let cached_tokens = val["input_tokens_details"]["cached_tokens"].as_u64();
    let completion_tokens = obj.get("output_tokens").and_then(|v| v.as_u64());
    let total_tokens = obj.get("total_tokens").and_then(|v| v.as_u64());
    let reasoning_tokens = val["output_tokens_details"]["reasoning_tokens"].as_u64();
    let reported_cost_usd = reported_cost(val);
    if reported_cost_usd.is_none()
        && prompt_tokens.is_none()
        && cached_tokens.is_none()
        && completion_tokens.is_none()
        && total_tokens.is_none()
        && reasoning_tokens.is_none()
    {
        return None;
    }
    Some(Usage {
        reported_cost_usd,
        pricing: None,
        cache_write_tokens: val["prompt_tokens_details"]["cache_write_tokens"]
            .as_u64()
            .or_else(|| val["input_tokens_details"]["cache_write_tokens"].as_u64())
            .or_else(|| val["cache_creation_input_tokens"].as_u64()),
        prompt_tokens,
        cached_tokens,
        completion_tokens,
        total_tokens,
        completion_tokens_details: reasoning_tokens.map(|r| CompletionTokensDetails {
            reasoning_tokens: Some(r),
        }),
    })
}

fn parse_usage(val: &Value) -> Option<Usage> {
    let obj = val.as_object()?;
    let cached = val["prompt_tokens_details"]["cached_tokens"]
        .as_u64()
        .or_else(|| val["prompt_cache_hit_tokens"].as_u64());
    let missed = val["prompt_cache_miss_tokens"].as_u64();
    let prompt_tokens = val["prompt_tokens"]
        .as_u64()
        .or_else(|| cached?.checked_add(missed?));
    let cached_tokens = cached.or_else(|| prompt_tokens?.checked_sub(missed?));
    let completion_tokens = obj.get("completion_tokens").and_then(|v| v.as_u64());
    let total_tokens = obj.get("total_tokens").and_then(|v| v.as_u64());
    let reasoning_tokens = obj
        .get("completion_tokens_details")
        .and_then(|d| d.get("reasoning_tokens"))
        .and_then(|v| v.as_u64());
    let reported_cost_usd = reported_cost(val);
    if reported_cost_usd.is_none()
        && prompt_tokens.is_none()
        && cached_tokens.is_none()
        && completion_tokens.is_none()
        && total_tokens.is_none()
        && reasoning_tokens.is_none()
    {
        return None;
    }
    Some(Usage {
        reported_cost_usd,
        pricing: None,
        cache_write_tokens: val["prompt_tokens_details"]["cache_write_tokens"]
            .as_u64()
            .or_else(|| val["input_tokens_details"]["cache_write_tokens"].as_u64())
            .or_else(|| val["cache_creation_input_tokens"].as_u64()),
        prompt_tokens,
        cached_tokens,
        completion_tokens,
        total_tokens,
        completion_tokens_details: reasoning_tokens.map(|r| CompletionTokensDetails {
            reasoning_tokens: Some(r),
        }),
    })
}

fn extract_delta_parts(content: &Value) -> (String, String) {
    if let Some(s) = content.as_str() {
        return (s.to_string(), String::new());
    }
    let Some(arr) = content.as_array() else {
        return (String::new(), String::new());
    };
    let mut text = String::new();
    let mut thinking = String::new();
    for part in arr {
        let Some(kind) = part.get("type").and_then(|v| v.as_str()) else {
            continue;
        };
        if kind == "text" {
            if let Some(t) = part.get("text").and_then(|v| v.as_str()) {
                text.push_str(t);
            }
        } else if kind == "thinking"
            && let Some(pieces) = part.get("thinking").and_then(|v| v.as_array())
        {
            for piece in pieces {
                if piece.get("type").and_then(|v| v.as_str()) == Some("text")
                    && let Some(t) = piece.get("text").and_then(|v| v.as_str())
                {
                    thinking.push_str(t);
                }
            }
        }
    }
    (text, thinking)
}

async fn send_completion_bytes(
    client: &reqwest::Client,
    base_url: &str,
    url: &str,
    api_key: &str,
    model: &str,
    body: Vec<u8>,
    timeout_ms: Option<u64>,
) -> reqwest::Result<reqwest::Response> {
    let req = client
        .post(url)
        .bearer_auth(api_key.trim())
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body);
    let mut req = apply_codex_headers(req, base_url, api_key, Some(model));
    if let Some(ms) = timeout_ms {
        req = req.timeout(Duration::from_millis(ms));
    }
    req.send().await
}

/// Per-index accumulator for streamed tool-call deltas (OpenAI wire format:
/// `id`/`name` arrive on the first fragment, `arguments` in many fragments
/// that must be concatenated).
#[derive(Debug, Default, Clone)]
pub struct ToolCallAccumulator {
    pub id: String,
    pub name: String,
    pub args: String,
}

/// Defensive ceiling for auto-allocated (index-less) tool-call slots: a stream
/// with more distinct pending calls than this is non-conforming.
const MAX_PENDING_TOOL_CALLS: usize = 4096;

/// Finds the first free accumulator slot at or after `start`. Returns `None`
/// when the u16 key space is exhausted — the caller must drop the fragment
/// (a saturating probe loop here used to spin forever with no await point,
/// wedging the stream task beyond cancellation).
fn next_free_tool_call_slot(accum: &HashMap<u16, ToolCallAccumulator>, start: u16) -> Option<u16> {
    let mut next = start;
    loop {
        if !accum.contains_key(&next) {
            return Some(next);
        }
        if next == u16::MAX {
            return None;
        }
        next += 1;
    }
}

/// False invalidates the entire batch: a dropped fragment must never leave an
/// apparently executable subset of the provider's calls.
pub fn apply_tool_call_delta(
    accum: &mut HashMap<u16, ToolCallAccumulator>,
    delta: &serde_json::Value,
) -> bool {
    let Some(calls) = delta.get("tool_calls").filter(|v| !v.is_null()) else {
        return true;
    };
    let Some(fragments) = calls.as_array() else {
        return false;
    };
    for (pos, frag) in fragments.iter().enumerate() {
        if !frag.is_object()
            || frag
                .get("type")
                .is_some_and(|t| !t.is_null() && t != "function")
            || frag
                .get("id")
                .is_some_and(|id| !id.is_null() && !id.is_string())
        {
            return false;
        }
        let frag_id = frag
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        let index: Option<u16> = if let Some(idx) = frag.get("index").filter(|v| !v.is_null()) {
            // Reject out-of-range indexes instead of wrapping: `65536 as u16`
            // truncates to 0 and silently merges two different calls.
            idx.as_u64().and_then(|idx| u16::try_from(idx).ok())
        } else if let Some(id) = frag_id {
            // Providers that omit `index`: match existing slot by `id` or allocate next free slot.
            if let Some((&existing_idx, _)) = accum.iter().find(|(_, a)| a.id == id) {
                Some(existing_idx)
            } else if accum.len() >= MAX_PENDING_TOOL_CALLS {
                return false;
            } else {
                next_free_tool_call_slot(accum, pos as u16)
            }
        } else {
            // Neither index nor id. When exactly one call is pending, these
            // are its continuation fragments (providers that omit `index`
            // send id+name once, then bare `arguments` chunks): append to the
            // sole slot — allocating fresh slots here used to strand the
            // continuation args in name-less entries that `flush_tool_calls`
            // silently dropped.
            if accum.len() == 1 && fragments.len() == 1 {
                accum.keys().next().copied()
            } else if accum.len() >= MAX_PENDING_TOOL_CALLS {
                return false;
            } else {
                let start = u16::try_from(pos).unwrap_or(0);
                next_free_tool_call_slot(accum, start)
            }
        };
        let Some(index) = index else {
            return false;
        };
        // Enforce the defensive cap on the explicit-index path too: without
        // this, a nonconforming endpoint could grow the accumulator to the
        // whole u16 key space (65536 entries of unbounded args), far past the
        // documented ceiling. Continuation fragments for existing slots are
        // unaffected.
        if !accum.contains_key(&index) && accum.len() >= MAX_PENDING_TOOL_CALLS {
            return false;
        }
        let entry = accum.entry(index).or_default();
        if let Some(id) = frag_id {
            if entry.id.is_empty() {
                entry.id = id.to_string();
            } else if entry.id != id {
                return false;
            }
        }
        if let Some(f) = frag.get("function").filter(|v| !v.is_null()) {
            if !f.is_object()
                || f.get("name")
                    .is_some_and(|v| !v.is_null() && !v.is_string())
                || f.get("arguments")
                    .is_some_and(|v| !v.is_null() && !v.is_string() && !v.is_object())
            {
                return false;
            }
            if let Some(name) = f.get("name").and_then(|v| v.as_str())
                && !name.is_empty()
            {
                // Providers use either delta fragments (`read_` + `file`) or
                // cumulative prefixes (`read` + `read_file`). A cumulative
                // fragment replaces the assembly; a repeated full name thus
                // remains idempotent instead of being duplicated.
                if name.starts_with(&entry.name) {
                    entry.name = name.to_string();
                } else {
                    entry.name.push_str(name);
                }
            }
            if let Some(args_val) = f.get("arguments").filter(|v| !v.is_null()) {
                if let Some(args) = args_val.as_str() {
                    entry.args.push_str(args);
                } else if args_val.is_object()
                    && let Ok(serialized) = serde_json::to_string(args_val)
                {
                    entry.args = serialized;
                }
            }
        }
    }
    true
}

pub fn flush_tool_calls(accum: &mut HashMap<u16, ToolCallAccumulator>) -> Vec<ToolCallData> {
    let mut indexes: Vec<u16> = accum.keys().copied().collect();
    indexes.sort_unstable();
    // Synthetic ids must be unique across rounds: providers that omit `id`
    // used to get `call_1`, `call_2` in EVERY round, and strict
    // OpenAI-compatible validators reject duplicate tool_call ids in one
    // request (HTTP 400). A per-flush nonce keeps them globally unique.
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let nonce = &nonce[..8];
    indexes
        .into_iter()
        .filter_map(|idx| accum.remove(&idx))
        .filter(|a| !a.name.trim().is_empty())
        .enumerate()
        .map(|(n, a)| ToolCallData {
            id: if a.id.trim().is_empty() {
                format!("call_{nonce}_{n}")
            } else {
                a.id
            },
            call_type: "function".into(),
            name: a.name,
            arguments: if a.args.trim().is_empty() {
                "{}".into()
            } else {
                a.args
            },
        })
        .collect()
}

pub fn build_api_messages(system_prompt: &str, messages: &[ModelMessage]) -> Value {
    let mut api_messages: Vec<Value> = Vec::with_capacity(messages.len() + 1);
    if !system_prompt.trim().is_empty() {
        api_messages.push(json!({
            "role": "system",
            "content": system_prompt,
        }));
    }
    for m in messages {
        let role = match m.role {
            Role::User => "user",
            Role::Assistant => "assistant",
            // Only the explicitly constructed system prompt has this authority.
            // Older versions accepted imported system messages.
            Role::System => continue,
            Role::Tool => "tool",
        };
        if m.role == Role::Tool {
            if let Some(id) = m
                .tool_call_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                api_messages.push(json!({
                    "role": "tool",
                    "tool_call_id": id,
                    "content": m.content,
                }));
            }
            // Drop tool messages without a tool_call_id (providers reject them with HTTP 400).
            continue;
        }
        let content_val = if m.role == Role::User && !m.images.is_empty() {
            let mut parts: Vec<Value> = Vec::with_capacity(m.images.len() + 1);
            let text = m.content.trim();
            if !text.is_empty() {
                parts.push(json!({ "type": "text", "text": text }));
            }
            for url in &m.images {
                if crate::attachments::is_valid_image_data_url(url) {
                    parts.push(json!({
                        "type": "image_url",
                        "image_url": { "url": url }
                    }));
                }
            }
            if parts.is_empty() {
                json!(m.content)
            } else {
                Value::Array(parts)
            }
        } else {
            json!(m.content)
        };
        let mut entry = serde_json::Map::with_capacity(3);
        entry.insert("role".into(), json!(role));
        entry.insert("content".into(), content_val);
        if m.role == Role::Assistant
            && let Some(calls) = m.tool_calls.as_ref().filter(|c| !c.is_empty())
        {
            let wire: Vec<Value> = calls
                .iter()
                .filter_map(|c| serde_json::to_value(c).ok())
                .collect();
            entry.insert("tool_calls".into(), Value::Array(wire));
        }
        api_messages.push(Value::Object(entry));
    }
    Value::Array(api_messages)
}

fn is_replayable_reasoning_item(item: &Value) -> bool {
    item.get("type").and_then(Value::as_str) == Some("reasoning")
        && item
            .get("encrypted_content")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
}

fn sanitize_replayable_reasoning_item(item: &Value) -> Option<Value> {
    if item.get("type").and_then(Value::as_str) != Some("reasoning") {
        return None;
    }
    let encrypted = item
        .get("encrypted_content")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let mut obj = serde_json::Map::new();
    obj.insert("type".into(), json!("reasoning"));
    if let Some(id) = item
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        obj.insert("id".into(), json!(id));
    }
    let summary = item
        .get("summary")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    obj.insert("summary".into(), Value::Array(summary));
    obj.insert("encrypted_content".into(), json!(encrypted));
    Some(Value::Object(obj))
}

fn strip_reasoning_input_items(payload: &mut Value) -> bool {
    let Some(input) = payload.get_mut("input").and_then(Value::as_array_mut) else {
        return false;
    };
    let before = input.len();
    input.retain(|item| item.get("type").and_then(Value::as_str) != Some("reasoning"));
    input.len() < before
}

pub fn build_responses_input(messages: &[ModelMessage]) -> Value {
    let mut input: Vec<Value> = Vec::with_capacity(messages.len());
    for m in messages {
        match m.role {
            Role::System => continue,
            Role::Tool => {
                if let Some(id) = m
                    .tool_call_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    input.push(json!({
                        "type": "function_call_output",
                        "call_id": id,
                        "output": m.content,
                    }));
                }
            }
            Role::User => {
                if !m.images.is_empty() {
                    let mut parts: Vec<Value> = Vec::with_capacity(m.images.len() + 1);
                    let text = m.content.trim();
                    if !text.is_empty() {
                        parts.push(json!({ "type": "input_text", "text": text }));
                    }
                    for url in &m.images {
                        if crate::attachments::is_valid_image_data_url(url) {
                            parts.push(json!({
                                "type": "input_image",
                                "image_url": url,
                                "detail": "auto",
                            }));
                        }
                    }
                    let content = if parts.is_empty() {
                        json!(m.content)
                    } else {
                        Value::Array(parts)
                    };
                    input.push(json!({ "role": "user", "content": content }));
                } else {
                    input.push(json!({ "role": "user", "content": m.content }));
                }
            }
            Role::Assistant => {
                let has_calls = m.tool_calls.as_ref().is_some_and(|c| !c.is_empty());
                let has_message = !m.content.is_empty() || !has_calls;
                if (has_message || has_calls)
                    && let Some(items) = m.responses_reasoning.as_ref()
                {
                    for item in &items.0 {
                        if is_replayable_reasoning_item(item) {
                            input.push(item.clone());
                        }
                    }
                }
                if has_message {
                    input.push(json!({
                        "type": "message",
                        "role": "assistant",
                        "content": [{ "type": "output_text", "text": m.content }],
                    }));
                }
                if let Some(calls) = m.tool_calls.as_ref() {
                    for call in calls {
                        input.push(json!({
                            "type": "function_call",
                            "call_id": call.id,
                            "name": call.function.name,
                            "arguments": call.function.arguments,
                        }));
                    }
                }
            }
        }
    }
    Value::Array(input)
}

pub fn convert_tools_for_responses(tools: Vec<Value>) -> Vec<Value> {
    tools
        .into_iter()
        .map(|tool| {
            if tool.get("type").and_then(Value::as_str) == Some("function")
                && let Some(func) = tool.get("function").and_then(Value::as_object)
            {
                let mut flat = serde_json::Map::new();
                flat.insert("type".into(), json!("function"));
                if let Some(name) = func.get("name") {
                    flat.insert("name".into(), name.clone());
                }
                if let Some(desc) = func.get("description") {
                    flat.insert("description".into(), desc.clone());
                }
                if let Some(params) = func.get("parameters") {
                    flat.insert("parameters".into(), params.clone());
                }
                Value::Object(flat)
            } else {
                tool
            }
        })
        .collect()
}

fn current_payload_effort(payload: &Value, protocol: ApiProtocol) -> Option<String> {
    match protocol {
        ApiProtocol::ChatCompletions => payload
            .get("reasoning_effort")
            .and_then(Value::as_str)
            .map(str::to_owned),
        ApiProtocol::OpenAiResponses => payload
            .get("reasoning")
            .and_then(|r| r.get("effort"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        ApiProtocol::Anthropic | ApiProtocol::Gemini => None,
    }
}

fn set_payload_effort(payload: &mut Value, protocol: ApiProtocol, effort: Option<&str>) {
    match protocol {
        ApiProtocol::ChatCompletions => match effort {
            Some(e) => payload["reasoning_effort"] = Value::String(e.to_string()),
            None => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.remove("reasoning_effort");
                }
            }
        },
        ApiProtocol::OpenAiResponses => match effort {
            Some(e) => {
                if let Some(obj) = payload.get_mut("reasoning").and_then(Value::as_object_mut) {
                    obj.insert("effort".into(), Value::String(e.to_string()));
                } else {
                    payload["reasoning"] = json!({
                        "effort": e,
                        "summary": "auto",
                    });
                }
            }
            None => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.remove("reasoning");
                }
            }
        },
        ApiProtocol::Anthropic | ApiProtocol::Gemini => {}
    }
}

fn chatgpt_plan_error_notice(val: Option<&Value>, raw: &str) -> Option<Notice> {
    let code = val
        .and_then(|v| {
            v.get("error")
                .and_then(|e| e.get("code"))
                .or_else(|| {
                    v.get("response")
                        .and_then(|r| r.get("error"))
                        .and_then(|e| e.get("code"))
                })
                .or_else(|| v.get("code"))
                .and_then(Value::as_str)
        })
        .unwrap_or("");
    if matches!(
        code,
        "subscription_sharing_usage_limit_exceeded" | "usage_limit_reached"
    ) || raw.contains("subscription_sharing_usage_limit_exceeded")
        || raw.contains("usage_limit_reached")
    {
        return Some(Notice::ChatGptPlanLimit);
    }
    if matches!(
        code,
        "subscription_sharing_user_not_eligible" | "usage_not_included"
    ) || raw.contains("subscription_sharing_user_not_eligible")
        || raw.contains("usage_not_included")
    {
        return Some(Notice::ChatGptNotEligible);
    }
    None
}

pub(crate) fn extract_error_message(val: &Value) -> Option<&str> {
    let err = val.get("error").or_else(|| {
        val.as_array()
            .and_then(|items| items.first())
            .and_then(|item| item.get("error"))
    })?;
    // Gateways echo error-shaped fields on healthy chunks. Only a non-empty
    // string, or an object with a non-empty `message` string, is fatal.
    err.as_str()
        .or_else(|| err.get("message").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

const MAX_PROVIDER_DETAIL_CHARS: usize = 400;
const MAX_FINISH_REASON_CHARS: usize = 80;

fn diagnostic_prefix(text: &str, max_chars: usize) -> &str {
    text.char_indices()
        .nth(max_chars)
        .map_or(text, |(end, _)| &text[..end])
}

#[derive(Default)]
struct StreamBudget(usize);
impl StreamBudget {
    fn accept(&mut self, len: usize) -> bool {
        self.0 = self.0.saturating_add(len);
        self.0 <= 32 * 1024 * 1024
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Finish {
    Stop,
    Tools,
}

fn is_done_sentinel(data: &str) -> bool {
    // Be tolerant of provider padding after the sentinel, never before it or
    // after additional non-whitespace text.
    data.trim_end() == "[DONE]"
}

enum Output<'a> {
    Chat(&'a Sender<StreamEvent>),
    Prediction(&'a mut PredictionResult, tokio::time::Instant),
}

impl Output<'_> {
    async fn emit(&mut self, event: StreamEvent) {
        match self {
            Self::Chat(tx) => {
                let _ = tx.send(event).await;
            }
            Self::Prediction(result, start) => result.record(event, *start),
        }
    }
}

type Snapshot = (String, oneshot::Sender<PredictionPrefix>);

struct Completion<'a> {
    output: Output<'a>,
    protocol: ApiProtocol,
    drop_reasoning: bool,
    has_output: bool,
    finish: Option<Finish>,
    last_model: Option<String>,
    tools: HashMap<u16, ToolCallAccumulator>,
    responses_slots: HashMap<String, u16>,
    next_responses_slot: u16,
    anthropic: anthropic::State,
    gemini: gemini::State,
    web_citations: Vec<(String, String)>,
    streamed_text: String,
    responses_reasoning_items: Vec<Value>,
    responses_reasoning_bytes: usize,
}

const MAX_REPLAY_REASONING_ITEMS: usize = 16;
const MAX_REPLAY_REASONING_BYTES: usize = 2 * 1024 * 1024;

fn local_web_search_responses_tool() -> Option<Value> {
    let schemas = crate::harness::shared_default_registry()
        .wire_schemas_filtered(|name| name == "web_search");
    convert_tools_for_responses(schemas).into_iter().next()
}

fn replace_native_web_search_with_local(tools: &mut Vec<Value>) -> bool {
    let mut replaced = false;
    let has_local = tools.iter().any(|t| {
        t.get("type").and_then(Value::as_str) == Some("function")
            && t.get("name").and_then(Value::as_str) == Some("web_search")
    });
    let mut out = Vec::with_capacity(tools.len());
    for tool in tools.drain(..) {
        if tool.get("type").and_then(Value::as_str) == Some("web_search") {
            replaced = true;
            if !has_local && let Some(local) = local_web_search_responses_tool() {
                out.push(local);
            }
        } else {
            out.push(tool);
        }
    }
    *tools = out;
    replaced
}

fn collect_url_citation(ann: &Value, out: &mut Vec<(String, String)>) {
    if ann.get("type").and_then(Value::as_str) != Some("url_citation") {
        return;
    }
    let Some(url) = ann
        .get("url")
        .and_then(Value::as_str)
        .and_then(crate::harness::web::normalize_web_url)
    else {
        return;
    };
    if out.iter().any(|(_, existing)| existing == &url) || out.len() >= 12 {
        return;
    }
    let title = ann
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.replace(['[', ']', '\n', '\r'], " "))
        .unwrap_or_else(|| {
            reqwest::Url::parse(&url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned))
                .unwrap_or_else(|| url.clone())
        });
    out.push((title, url));
}

fn collect_url_citations(annotations: &[Value], out: &mut Vec<(String, String)>) {
    for ann in annotations {
        collect_url_citation(ann, out);
    }
}

impl Completion<'_> {
    fn record_responses_reasoning_item(&mut self, item: &Value) {
        if self.drop_reasoning || self.responses_reasoning_items.len() >= MAX_REPLAY_REASONING_ITEMS
        {
            return;
        }
        let Some(clean) = sanitize_replayable_reasoning_item(item) else {
            return;
        };
        let new_id = clean.get("id").and_then(Value::as_str);
        if self.responses_reasoning_items.iter().any(|existing| {
            new_id.is_some() && existing.get("id").and_then(Value::as_str) == new_id
                || existing == &clean
        }) {
            return;
        }
        let approx_bytes = clean
            .get("encrypted_content")
            .and_then(Value::as_str)
            .map_or(0, str::len);
        if self.responses_reasoning_bytes.saturating_add(approx_bytes) > MAX_REPLAY_REASONING_BYTES
        {
            return;
        }
        self.responses_reasoning_bytes =
            self.responses_reasoning_bytes.saturating_add(approx_bytes);
        self.responses_reasoning_items.push(clean);
    }

    fn record_streamed_text(&mut self, chunk: &str) {
        if self.streamed_text.len() < 128 * 1024 {
            let take = (128 * 1024 - self.streamed_text.len()).min(chunk.len());
            let mut end = take;
            while end > 0 && !chunk.is_char_boundary(end) {
                end -= 1;
            }
            self.streamed_text.push_str(&chunk[..end]);
        }
    }

    async fn emit_missing_citations(&mut self) {
        if !self.tools.is_empty() || self.web_citations.is_empty() {
            return;
        }
        let missing: Vec<(String, String)> = self
            .web_citations
            .iter()
            .filter(|(_, url)| !self.streamed_text.contains(url.as_str()))
            .cloned()
            .collect();
        self.web_citations.clear();
        if missing.is_empty() {
            return;
        }
        let mut block = String::from("\n\n**Sources**\n");
        for (title, url) in missing {
            block.push_str(&format!("- [{title}]({url})\n"));
        }
        self.has_output = true;
        self.output.emit(StreamEvent::Delta(block)).await;
    }
    fn alloc_responses_slot(&mut self, key: &str) -> Result<u16, StreamEvent> {
        if let Some(&slot) = self.responses_slots.get(key) {
            return Ok(slot);
        }
        if self.tools.len() >= MAX_PENDING_TOOL_CALLS {
            return Err(self.invalid_tools());
        }
        let Some(slot) = next_free_tool_call_slot(&self.tools, self.next_responses_slot) else {
            return Err(self.invalid_tools());
        };
        self.next_responses_slot = slot.saturating_add(1);
        if !key.is_empty() {
            self.responses_slots.insert(key.to_string(), slot);
        }
        Ok(slot)
    }

    async fn receive_responses(&mut self, val: &Value, streaming: bool) -> Result<(), StreamEvent> {
        if let Some(notice) = chatgpt_plan_error_notice(Some(val), "") {
            return Err(self.failure(notice));
        }
        if !streaming {
            // Non-streaming JSON Response object fallback.
            if let Some(detail) = extract_error_message(val) {
                return Err(self.failure(Notice::Provider {
                    status: None,
                    detail: diagnostic_prefix(detail, MAX_PROVIDER_DETAIL_CHARS).into(),
                }));
            }
            if let Output::Chat(tx) = &self.output
                && let Some(model) = val.get("model").and_then(Value::as_str)
                && self.last_model.as_deref() != Some(model)
            {
                self.last_model = Some(model.to_string());
                let _ = tx.send(StreamEvent::Model(model.into())).await;
            }
            if let Some(usage) = val.get("usage").and_then(parse_responses_usage) {
                self.output.emit(StreamEvent::Usage(usage)).await;
            }
            if let Some(output) = val.get("output").and_then(Value::as_array) {
                for item in output {
                    match item.get("type").and_then(Value::as_str) {
                        Some("message") => {
                            if let Some(parts) = item.get("content").and_then(Value::as_array) {
                                for part in parts {
                                    if matches!(
                                        part.get("type").and_then(Value::as_str),
                                        Some("output_text" | "text")
                                    ) {
                                        if let Some(anns) =
                                            part.get("annotations").and_then(Value::as_array)
                                        {
                                            collect_url_citations(anns, &mut self.web_citations);
                                        }
                                        if let Some(t) = part.get("text").and_then(Value::as_str)
                                            && !t.is_empty()
                                        {
                                            self.has_output |= !t.trim().is_empty();
                                            self.record_streamed_text(t);
                                            self.output.emit(StreamEvent::Delta(t.into())).await;
                                        }
                                    }
                                }
                            }
                        }
                        Some("reasoning") => {
                            self.record_responses_reasoning_item(item);
                        }
                        Some("function_call") => {
                            let key = item
                                .get("id")
                                .or_else(|| item.get("call_id"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            let slot = self.alloc_responses_slot(key)?;
                            let entry = self.tools.entry(slot).or_default();
                            if let Some(cid) = item
                                .get("call_id")
                                .or_else(|| item.get("id"))
                                .and_then(Value::as_str)
                            {
                                entry.id = cid.to_string();
                            }
                            if let Some(name) = item.get("name").and_then(Value::as_str) {
                                entry.name = name.to_string();
                            }
                            if let Some(args) = item.get("arguments").and_then(Value::as_str) {
                                entry.args = args.to_string();
                            }
                        }
                        _ => {}
                    }
                }
            }
            match val.get("status").and_then(Value::as_str) {
                Some("completed") | None => {
                    self.emit_missing_citations().await;
                    self.finish = Some(if self.tools.is_empty() {
                        Finish::Stop
                    } else {
                        Finish::Tools
                    });
                    return Ok(());
                }
                Some("incomplete") => {
                    let reason = val["incomplete_details"]["reason"]
                        .as_str()
                        .unwrap_or("incomplete");
                    return Err(match reason {
                        "max_output_tokens" | "length" => {
                            StreamEvent::Incomplete(Notice::StreamTokenLimit)
                        }
                        "content_filter" => StreamEvent::Incomplete(Notice::StreamFiltered),
                        other => StreamEvent::Incomplete(Notice::UnexpectedFinish {
                            reason: diagnostic_prefix(other, MAX_FINISH_REASON_CHARS).into(),
                        }),
                    });
                }
                Some("failed") => {
                    let detail = val["error"]["message"]
                        .as_str()
                        .unwrap_or("Response failed");
                    return Err(self.failure(Notice::Provider {
                        status: None,
                        detail: diagnostic_prefix(detail, MAX_PROVIDER_DETAIL_CHARS).into(),
                    }));
                }
                Some(other) => {
                    return Err(StreamEvent::Incomplete(Notice::UnexpectedFinish {
                        reason: diagnostic_prefix(other, MAX_FINISH_REASON_CHARS).into(),
                    }));
                }
            }
        }

        let Some(kind) = val.get("type").and_then(Value::as_str) else {
            if let Some(detail) = extract_error_message(val) {
                return Err(self.failure(Notice::Provider {
                    status: None,
                    detail: diagnostic_prefix(detail, MAX_PROVIDER_DETAIL_CHARS).into(),
                }));
            }
            return Ok(());
        };
        match kind {
            "response.created" | "response.in_progress" => {
                if let Output::Chat(tx) = &self.output
                    && let Some(model) = val
                        .get("response")
                        .and_then(|r| r.get("model"))
                        .and_then(Value::as_str)
                    && self.last_model.as_deref() != Some(model)
                {
                    self.last_model = Some(model.to_string());
                    let _ = tx.send(StreamEvent::Model(model.into())).await;
                }
            }
            "response.output_text.delta" => {
                if let Some(delta) = val.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    self.has_output |= !delta.trim().is_empty();
                    self.record_streamed_text(delta);
                    self.output.emit(StreamEvent::Delta(delta.into())).await;
                }
            }
            "response.output_text.annotation.added" => {
                if let Some(ann) = val.get("annotation") {
                    collect_url_citation(ann, &mut self.web_citations);
                }
            }
            "response.content_part.done" => {
                if let Some(anns) = val
                    .get("part")
                    .and_then(|p| p.get("annotations"))
                    .and_then(Value::as_array)
                {
                    collect_url_citations(anns, &mut self.web_citations);
                }
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                if !self.drop_reasoning
                    && let Some(delta) = val.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    self.has_output = true;
                    self.output.emit(StreamEvent::Thinking(delta.into())).await;
                }
            }
            "response.output_item.added" | "response.output_item.done" => {
                if let Some(item) = val.get("item").filter(|i| i.is_object()) {
                    match item.get("type").and_then(Value::as_str) {
                        Some("message") if kind == "response.output_item.done" => {
                            if let Some(parts) = item.get("content").and_then(Value::as_array) {
                                for part in parts {
                                    if let Some(anns) =
                                        part.get("annotations").and_then(Value::as_array)
                                    {
                                        collect_url_citations(anns, &mut self.web_citations);
                                    }
                                }
                            }
                        }
                        Some("reasoning") if kind == "response.output_item.done" => {
                            self.record_responses_reasoning_item(item);
                        }
                        Some("function_call") => {
                            let key = item
                                .get("id")
                                .and_then(Value::as_str)
                                .or_else(|| item.get("call_id").and_then(Value::as_str))
                                .map(str::to_owned)
                                .or_else(|| {
                                    val.get("output_index")
                                        .and_then(Value::as_u64)
                                        .map(|i| format!("idx:{i}"))
                                })
                                .unwrap_or_default();
                            let slot = self.alloc_responses_slot(&key)?;
                            let entry = self.tools.entry(slot).or_default();
                            if let Some(cid) = item
                                .get("call_id")
                                .or_else(|| item.get("id"))
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                            {
                                entry.id = cid.to_string();
                            }
                            if let Some(name) = item
                                .get("name")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                            {
                                entry.name = name.to_string();
                            }
                            if let Some(args) = item
                                .get("arguments")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                && (kind == "response.output_item.done" || entry.args.is_empty())
                            {
                                entry.args = args.to_string();
                            }
                        }
                        _ => {}
                    }
                }
            }
            "response.function_call_arguments.delta" => {
                let key = val
                    .get("item_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| {
                        val.get("output_index")
                            .and_then(Value::as_u64)
                            .map(|i| format!("idx:{i}"))
                    })
                    .unwrap_or_default();
                let slot = self.alloc_responses_slot(&key)?;
                let entry = self.tools.entry(slot).or_default();
                if let Some(delta) = val.get("delta").and_then(Value::as_str) {
                    entry.args.push_str(delta);
                }
            }
            "response.function_call_arguments.done" => {
                let key = val
                    .get("item_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| {
                        val.get("output_index")
                            .and_then(Value::as_u64)
                            .map(|i| format!("idx:{i}"))
                    })
                    .unwrap_or_default();
                let slot = self.alloc_responses_slot(&key)?;
                let entry = self.tools.entry(slot).or_default();
                if let Some(args) = val.get("arguments").and_then(Value::as_str) {
                    entry.args = args.to_string();
                }
            }
            "response.completed" => {
                if let Some(resp_obj) = val.get("response") {
                    if let Output::Chat(tx) = &self.output
                        && let Some(model) = resp_obj.get("model").and_then(Value::as_str)
                        && self.last_model.as_deref() != Some(model)
                    {
                        self.last_model = Some(model.to_string());
                        let _ = tx.send(StreamEvent::Model(model.into())).await;
                    }
                    if let Some(output) = resp_obj.get("output").and_then(Value::as_array) {
                        for item in output {
                            if item.get("type").and_then(Value::as_str) == Some("reasoning") {
                                self.record_responses_reasoning_item(item);
                            }
                        }
                    }
                    if let Some(usage) = resp_obj.get("usage").and_then(parse_responses_usage) {
                        self.output.emit(StreamEvent::Usage(usage)).await;
                    }
                }
                self.emit_missing_citations().await;
                self.finish = Some(if self.tools.is_empty() {
                    Finish::Stop
                } else {
                    Finish::Tools
                });
            }
            "response.incomplete" => {
                let reason = val["response"]["incomplete_details"]["reason"]
                    .as_str()
                    .unwrap_or("incomplete");
                return Err(match reason {
                    "max_output_tokens" | "length" => {
                        StreamEvent::Incomplete(Notice::StreamTokenLimit)
                    }
                    "content_filter" => StreamEvent::Incomplete(Notice::StreamFiltered),
                    other => StreamEvent::Incomplete(Notice::UnexpectedFinish {
                        reason: diagnostic_prefix(other, MAX_FINISH_REASON_CHARS).into(),
                    }),
                });
            }
            "response.failed" => {
                let detail = val["response"]["error"]["message"]
                    .as_str()
                    .or_else(|| extract_error_message(val))
                    .unwrap_or("Response failed");
                return Err(self.failure(Notice::Provider {
                    status: None,
                    detail: diagnostic_prefix(detail, MAX_PROVIDER_DETAIL_CHARS).into(),
                }));
            }
            "error" => {
                let detail = extract_error_message(val)
                    .or_else(|| val.get("message").and_then(Value::as_str))
                    .unwrap_or("Provider stream error");
                return Err(self.failure(Notice::Provider {
                    status: None,
                    detail: diagnostic_prefix(detail, MAX_PROVIDER_DETAIL_CHARS).into(),
                }));
            }
            _ => {}
        }
        Ok(())
    }

    fn failure(&self, notice: Notice) -> StreamEvent {
        if self.has_output || !self.tools.is_empty() {
            StreamEvent::Incomplete(notice)
        } else {
            StreamEvent::Error(notice)
        }
    }

    fn invalid_tools(&self) -> StreamEvent {
        StreamEvent::Incomplete(Notice::StreamUnfinishedTools)
    }

    async fn receive_protocol(&mut self, val: &Value, streaming: bool) -> Result<(), StreamEvent> {
        match self.protocol {
            ApiProtocol::ChatCompletions => self.receive(val, streaming).await,
            ApiProtocol::OpenAiResponses => self.receive_responses(val, streaming).await,
            ApiProtocol::Anthropic => {
                for chunk in anthropic::ingest(&mut self.anthropic, val, streaming)? {
                    self.receive(&chunk, streaming).await?;
                }
                Ok(())
            }
            ApiProtocol::Gemini => {
                for chunk in gemini::ingest(&mut self.gemini, val, streaming)? {
                    self.receive(&chunk, streaming).await?;
                }
                Ok(())
            }
        }
    }

    fn malformed(&self) -> StreamEvent {
        StreamEvent::Incomplete(Notice::StreamMalformed)
    }

    fn body_error(&self, error: anyhow::Error) -> StreamEvent {
        let notice = if error.is::<tokio::time::error::Elapsed>() {
            Notice::StreamIdleTimeout
        } else {
            Notice::ResponseUnreadable
        };
        self.failure(notice)
    }

    async fn receive(&mut self, val: &Value, streaming: bool) -> Result<(), StreamEvent> {
        if let Some(detail) = extract_error_message(val) {
            return Err(self.failure(Notice::Provider {
                status: None,
                detail: diagnostic_prefix(detail, MAX_PROVIDER_DETAIL_CHARS).into(),
            }));
        }
        if let Output::Chat(tx) = &self.output
            && let Some(model) = val.get("model").and_then(Value::as_str)
            && self.last_model.as_deref() != Some(model)
        {
            self.last_model = Some(model.to_string());
            let _ = tx.send(StreamEvent::Model(model.into())).await;
        }
        let usage = val.get("usage").and_then(parse_usage);
        let has_usage = usage.is_some();
        if let Some(usage) = usage {
            self.output.emit(StreamEvent::Usage(usage)).await;
        }

        let choice = match val.get("choices") {
            Some(Value::Array(choices)) if !choices.is_empty() => &choices[0],
            // Usage-only trailers and metadata frames can follow a finish reason.
            Some(Value::Array(_)) if streaming => return Ok(()),
            None if streaming && has_usage => return Ok(()),
            _ => return Err(self.malformed()),
        };
        let reason = choice.get("finish_reason").filter(|v| !v.is_null());
        let part = choice
            .get(if streaming { "delta" } else { "message" })
            .filter(|v| !v.is_null());
        if let Some(delta) = part {
            if !delta.is_object() {
                return Err(self.malformed());
            }
            if self.finish.is_some() {
                let empty_trailer = delta.as_object().is_some_and(|d| {
                    d.iter().all(|(k, v)| {
                        v.is_null()
                            || (k == "role" && v.is_string())
                            || (matches!(k.as_str(), "content" | "reasoning" | "reasoning_content")
                                && v.as_str().is_some_and(str::is_empty))
                    })
                });
                if reason.is_none() && empty_trailer {
                    return Ok(());
                }
                return Err(self.malformed());
            }
            if !self.drop_reasoning
                && let Some(r) = delta
                    .get("reasoning_content")
                    .or_else(|| delta.get("reasoning"))
                    .and_then(Value::as_str)
                    .filter(|r| !r.is_empty())
            {
                self.has_output = true;
                self.output.emit(StreamEvent::Thinking(r.into())).await;
            }
            if let Some(content) = delta.get("content").filter(|v| !v.is_null()) {
                if !content.is_string() && !content.is_array() {
                    return Err(self.malformed());
                }
                let (text, thinking) = extract_delta_parts(content);
                if !self.drop_reasoning && !thinking.is_empty() {
                    self.has_output = true;
                    self.output.emit(StreamEvent::Thinking(thinking)).await;
                }
                if !text.is_empty() {
                    self.has_output |= !text.trim().is_empty();
                    self.output.emit(StreamEvent::Delta(text)).await;
                }
            }
            if let Some(function) = delta.get("function_call").filter(|v| !v.is_null()) {
                let legacy = json!({"tool_calls": [{"index": 0, "function": function}]});
                if delta.get("tool_calls").is_some_and(|v| !v.is_null())
                    || !apply_tool_call_delta(&mut self.tools, &legacy)
                {
                    return Err(self.invalid_tools());
                }
            } else if !apply_tool_call_delta(&mut self.tools, delta) {
                return Err(self.invalid_tools());
            }
        } else if !streaming || reason.is_none() {
            return Err(self.malformed());
        }

        if let Some(reason) = reason {
            let reason = reason.as_str().ok_or_else(|| self.malformed())?;
            let finish = match reason {
                "stop" | "end_turn" | "stop_sequence" | "eos" => Finish::Stop,
                "tool_calls" | "function_call" | "tool_use" => Finish::Tools,
                "length" | "max_tokens" | "model_length" => {
                    return Err(StreamEvent::Incomplete(Notice::StreamTokenLimit));
                }
                "content_filter" | "safety" => {
                    return Err(StreamEvent::Incomplete(Notice::StreamFiltered));
                }
                _ => {
                    return Err(StreamEvent::Incomplete(Notice::UnexpectedFinish {
                        reason: diagnostic_prefix(reason, MAX_FINISH_REASON_CHARS).into(),
                    }));
                }
            };
            if self.finish.replace(finish).is_some() {
                return Err(self.malformed());
            }
        }
        Ok(())
    }

    fn validate_finish(&self, streaming: bool) -> Result<(), StreamEvent> {
        if self.tools.is_empty() {
            if self.finish == Some(Finish::Tools) {
                return Err(self.invalid_tools());
            }
            if !self.has_output {
                return Err(StreamEvent::Error(Notice::NoResponse));
            }
            return Ok(());
        }

        // [DONE] alone terminates text, but doesn't confirm pending tool calls.
        // A complete, non-streaming JSON message needs no separate terminator.
        if self.finish == Some(Finish::Stop) || (streaming && self.finish != Some(Finish::Tools)) {
            return Err(self.invalid_tools());
        }
        let mut ids = HashSet::new();
        for tool in self.tools.values() {
            if tool.name.trim().is_empty()
                || (!tool.id.trim().is_empty() && !ids.insert(&tool.id))
                || serde_json::from_str::<HashMap<String, serde::de::IgnoredAny>>(&tool.args)
                    .is_err()
            {
                return Err(self.invalid_tools());
            }
        }
        Ok(())
    }

    async fn read_stream(&mut self, resp: reqwest::Response) -> Result<(), StreamEvent> {
        let mut parser = SseParser::new();
        let mut stream = resp.bytes_stream();
        let mut budget = StreamBudget::default();
        loop {
            let chunk = next_chunk(&mut stream, budget.0 != 0)
                .await
                .map_err(|_| self.failure(Notice::StreamIdleTimeout))?;
            let events = match &chunk {
                Some(Ok(bytes)) => {
                    if !budget.accept(bytes.len()) {
                        return Err(StreamEvent::ResponseTooLarge);
                    }
                    parser.push(bytes)
                }
                Some(Err(_)) => {
                    return Err(StreamEvent::Incomplete(Notice::StreamInterrupted));
                }
                None => parser.flush(),
            };
            if parser.overflowed() {
                return Err(StreamEvent::Incomplete(Notice::StreamEventTooLarge));
            }
            if parser.malformed() {
                return Err(self.malformed());
            }
            for data in events {
                if is_done_sentinel(&data) {
                    return self.validate_finish(true);
                }
                let val = serde_json::from_str(&data).map_err(|_| self.malformed())?;
                self.receive_protocol(&val, true).await?;
            }
            if chunk.is_none() {
                // Some providers close after a finish reason, without [DONE].
                if self.finish.is_none() {
                    return Err(StreamEvent::Incomplete(Notice::StreamInterrupted));
                }
                return self.validate_finish(true);
            }
        }
    }

    async fn generate(
        &mut self,
        client: &reqwest::Client,
        mut params: ChatRequestParams,
        snapshot: Option<Snapshot>,
    ) -> Result<(), StreamEvent> {
        if params.protocol == ApiProtocol::OpenAiResponses
            && let Some(auth) = params.chatgpt_auth.as_ref()
            && auth.needs_refresh(chrono::Utc::now().timestamp())
            && auth.can_refresh()
            && let Ok(refreshed) = refresh_tokens_with_reason(
                client,
                &OAuthEndpoints::default(),
                auth,
                "unauthorized_recovery",
            )
            .await
        {
            params.api_key = refreshed.access_token.clone();
            params.chatgpt_auth = Some(refreshed.clone());
            self.output
                .emit(StreamEvent::AuthRefreshed(Box::new(refreshed)))
                .await;
        }
        if params.api_key.trim().is_empty()
            && !allows_keyless_chat(&params.base_url, params.protocol)
        {
            return Err(StreamEvent::Error(match params.protocol {
                ApiProtocol::OpenAiResponses => Notice::ChatGptSignInRequired,
                ApiProtocol::ChatCompletions | ApiProtocol::Anthropic | ApiProtocol::Gemini => {
                    Notice::ProviderKeyMissing
                }
            }));
        }

        let (url, mut payload, tools_offered) = match params.protocol {
            ApiProtocol::Anthropic => {
                let (url, payload) = anthropic::request(&params)?;
                (
                    url,
                    payload,
                    params.tools.as_ref().is_some_and(|tools| !tools.is_empty()),
                )
            }
            ApiProtocol::Gemini => {
                let (url, payload) = gemini::request(&params)?;
                (
                    url,
                    payload,
                    params.tools.as_ref().is_some_and(|tools| !tools.is_empty()),
                )
            }
            ApiProtocol::ChatCompletions => chat_completions::request(&mut params),
            ApiProtocol::OpenAiResponses => responses::request(&mut params),
        };
        drop(params.messages);
        let cache_key = params
            .cache_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| snapshot.as_ref().map(|(key, _)| key.as_str()));
        let turn_state = params
            .codex_turn_state
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if matches!(
            params.protocol,
            ApiProtocol::ChatCompletions | ApiProtocol::OpenAiResponses
        ) && let Some(key) = cache_key
            && supports_prompt_cache_key(&params.base_url, &params.model)
        {
            payload["prompt_cache_key"] = Value::String(key.into());
        }

        let mut transient_retries = 0u8;
        let mut auth_retried = false;
        let mut stripped_replay_reasoning = false;
        let routing = (cache_key.is_some() || turn_state.is_some()).then_some(RequestRouting {
            cache_key,
            session_id: cache_key,
            turn_state,
        });
        let quota_label = crate::providers::registry::for_route(&params.base_url, params.protocol)
            .or_else(|| crate::providers::registry::resolve(&params.base_url))
            .map(|p| p.label.to_string())
            .unwrap_or_else(|| {
                if params.protocol == ApiProtocol::OpenAiResponses {
                    "OpenAI Codex".to_string()
                } else {
                    reqwest::Url::parse(&params.base_url)
                        .ok()
                        .and_then(|u| u.host_str().map(str::to_owned))
                        .unwrap_or_else(|| "Provider".to_string())
                }
            });
        let http_url = responses_ws::responses_http_fallback_url(&url);

        if params.protocol == ApiProtocol::OpenAiResponses
            && cache_key.is_some()
            && let Some(ws_url) = responses_ws::responses_ws_url(&url)
            && responses_ws::supports_responses_ws(&ws_url)
        {
            loop {
                match responses_ws::stream_over_ws(
                    self,
                    &ws_url,
                    &params.base_url,
                    &params.api_key,
                    &params.model,
                    &payload,
                    routing,
                    Duration::from_millis(params.timeout_ms),
                    &quota_label,
                )
                .await
                {
                    responses_ws::WsAttempt::Completed(ws_turn_state) => {
                        if !tools_offered && !self.tools.is_empty() {
                            self.tools.clear();
                            return Ok(());
                        }
                        let effective_turn_state = ws_turn_state.or(params.codex_turn_state);
                        if let Some((cache_key, sender)) = snapshot {
                            let _ = sender.send(PredictionPrefix {
                                url: http_url,
                                base_url: responses_ws::responses_http_fallback_url(
                                    &params.base_url,
                                ),
                                api_key: params.api_key,
                                payload,
                                cache_key,
                                turn_state: effective_turn_state,
                                parent_reasoning: self.responses_reasoning_items.clone(),
                                protocol: params.protocol,
                            });
                        }
                        return Ok(());
                    }
                    responses_ws::WsAttempt::AuthUnauthorized
                        if !auth_retried
                            && params
                                .chatgpt_auth
                                .as_ref()
                                .is_some_and(ChatGptAuth::can_refresh) =>
                    {
                        auth_retried = true;
                        let auth = params.chatgpt_auth.as_ref().unwrap();
                        if let Ok(refreshed) = refresh_tokens_with_reason(
                            client,
                            &OAuthEndpoints::default(),
                            auth,
                            "unauthorized_recovery",
                        )
                        .await
                        {
                            params.api_key = refreshed.access_token.clone();
                            params.chatgpt_auth = Some(refreshed.clone());
                            self.output
                                .emit(StreamEvent::AuthRefreshed(Box::new(refreshed)))
                                .await;
                            continue;
                        }
                        break;
                    }
                    responses_ws::WsAttempt::AuthUnauthorized
                    | responses_ws::WsAttempt::FallbackToHttp => break,
                    responses_ws::WsAttempt::Fatal(err) => return Err(err),
                }
            }
        }
        let url = http_url;
        let resp = loop {
            let resp = post_for(
                client,
                &url,
                params.protocol,
                &params.api_key,
                Some(&params.model),
                &payload,
                routing,
            )
            .await?;
            if let Some(quota) = crate::usage::parse_rate_limit_headers(
                resp.headers(),
                &quota_label,
                chrono::Utc::now().timestamp_millis(),
            ) {
                self.output.emit(StreamEvent::Quota(Box::new(quota))).await;
            }
            if resp.status().is_success() {
                break resp;
            }
            let status = resp.status().as_u16();
            let retry_after_s = resp
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok());
            let bytes = read_body_capped(resp)
                .await
                .map_err(|e| self.body_error(e))?;
            let raw_detail = String::from_utf8_lossy(&bytes);
            let parsed_err = serde_json::from_slice::<Value>(&bytes).ok();

            if status == 401
                && params.protocol == ApiProtocol::OpenAiResponses
                && !auth_retried
                && let Some(auth) = params.chatgpt_auth.as_ref()
                && auth.can_refresh()
            {
                auth_retried = true;
                if let Ok(refreshed) = refresh_tokens_with_reason(
                    client,
                    &OAuthEndpoints::default(),
                    auth,
                    "unauthorized_recovery",
                )
                .await
                {
                    params.api_key = refreshed.access_token.clone();
                    params.chatgpt_auth = Some(refreshed.clone());
                    self.output
                        .emit(StreamEvent::AuthRefreshed(Box::new(refreshed)))
                        .await;
                    continue;
                }
            }
            if params.protocol == ApiProtocol::OpenAiResponses
                && let Some(notice) = chatgpt_plan_error_notice(parsed_err.as_ref(), &raw_detail)
            {
                return Err(StreamEvent::Error(notice));
            }
            // Strict Chat Completions gateways may only support routing via
            // headers. Never retry an ambiguous transport failure.
            if matches!(status, 400 | 422)
                && payload.get("prompt_cache_key").is_some()
                && raw_detail.contains("prompt_cache_key")
            {
                mark_model_without_prompt_cache_key(&params.base_url, &params.model);
                payload.as_object_mut().unwrap().remove("prompt_cache_key");
                continue;
            }
            if params.protocol == ApiProtocol::OpenAiResponses
                && matches!(status, 400 | 422)
                && payload.get("include").is_some()
                && {
                    let lower = raw_detail.to_ascii_lowercase();
                    lower.contains("encrypted_content") || lower.contains("include")
                }
            {
                mark_model_without_encrypted_reasoning(&params.base_url, &params.model);
                payload.as_object_mut().unwrap().remove("include");
                continue;
            }
            if params.protocol == ApiProtocol::OpenAiResponses
                && matches!(status, 400 | 422)
                && !stripped_replay_reasoning
                && {
                    let lower = raw_detail.to_ascii_lowercase();
                    lower.contains("reasoning")
                        || lower.contains("encrypted_content")
                        || lower.contains("rs_")
                }
                && strip_reasoning_input_items(&mut payload)
            {
                stripped_replay_reasoning = true;
                continue;
            }
            if matches!(status, 400 | 422)
                && payload.get("stream_options").is_some()
                && (raw_detail.contains("stream_options") || raw_detail.contains("include_usage"))
            {
                mark_model_without_stream_options(&params.base_url, &params.model);
                payload.as_object_mut().unwrap().remove("stream_options");
                continue;
            }
            if params.protocol == ApiProtocol::Anthropic
                && matches!(status, 400 | 422)
                && {
                    let lower = raw_detail.to_ascii_lowercase();
                    lower.contains("cache_control")
                        || (lower.contains("system")
                            && (lower.contains("string") || lower.contains("array")))
                }
                && anthropic::strip_cache_breakpoints(&mut payload)
            {
                mark_model_without_anthropic_prompt_cache(&params.base_url, &params.model);
                continue;
            }
            if matches!(status, 400 | 422)
                && payload.get("thinking").is_some()
                && raw_detail.to_ascii_lowercase().contains("thinking")
            {
                let lower = raw_detail.to_ascii_lowercase();
                let turn_specific = lower.contains("redacted_thinking")
                    || lower.contains("tool_use")
                    || lower.contains("tool_choice")
                    || lower.contains("budget_tokens")
                    || lower.contains("max_tokens")
                    || lower.contains("expected");
                if !turn_specific {
                    mark_model_without_reasoning(&params.base_url, &params.model);
                }
                let obj = payload.as_object_mut().unwrap();
                obj.remove("thinking");
                let cap = anthropic::default_max_tokens(&params.base_url, &params.model);
                if obj
                    .get("max_tokens")
                    .and_then(Value::as_u64)
                    .is_some_and(|n| n > u64::from(cap))
                {
                    obj.insert("max_tokens".into(), json!(cap));
                }
                continue;
            }
            if matches!(status, 400 | 422)
                && payload["generationConfig"].get("thinkingConfig").is_some()
                && {
                    let lower = raw_detail.to_ascii_lowercase();
                    lower.contains("thinking")
                        || lower.contains("includethoughts")
                        || lower.contains("include_thoughts")
                }
            {
                let lower = raw_detail.to_ascii_lowercase();
                if (lower.contains("includethoughts") || lower.contains("include_thoughts"))
                    && payload["generationConfig"]["thinkingConfig"]
                        .get("includeThoughts")
                        .is_some()
                {
                    payload["generationConfig"]["thinkingConfig"]
                        .as_object_mut()
                        .unwrap()
                        .remove("includeThoughts");
                } else {
                    mark_model_without_reasoning(
                        &params.base_url,
                        params.model.trim().trim_start_matches("models/"),
                    );
                    payload["generationConfig"]
                        .as_object_mut()
                        .unwrap()
                        .remove("thinkingConfig");
                }
                continue;
            }
            if matches!(status, 400 | 422) && is_unsupported_temperature_param(status, &raw_detail)
            {
                if payload.get("temperature").is_some() {
                    mark_model_without_temperature(&params.base_url, &params.model);
                    payload.as_object_mut().unwrap().remove("temperature");
                    continue;
                }
                if payload["generationConfig"].get("temperature").is_some() {
                    mark_model_without_temperature(
                        &params.base_url,
                        params.model.trim().trim_start_matches("models/"),
                    );
                    payload["generationConfig"]
                        .as_object_mut()
                        .unwrap()
                        .remove("temperature");
                    continue;
                }
            }
            if params.protocol == ApiProtocol::OpenAiResponses
                && is_unsupported_web_search_tool_param(status, &raw_detail)
                && let Some(tools) = payload.get_mut("tools").and_then(Value::as_array_mut)
                && replace_native_web_search_with_local(tools)
            {
                mark_model_without_native_web_search(&params.base_url, &params.model);
                continue;
            }
            if params.protocol == ApiProtocol::OpenAiResponses
                && matches!(status, 400 | 422)
                && payload
                    .get("reasoning")
                    .and_then(|r| r.get("summary"))
                    .is_some()
                && raw_detail.to_ascii_lowercase().contains("summary")
            {
                if let Some(obj) = payload.get_mut("reasoning").and_then(Value::as_object_mut) {
                    obj.remove("summary");
                }
                continue;
            }
            if let Some(current_effort) = current_payload_effort(&payload, params.protocol)
                && is_unsupported_effort_value(status, &raw_detail, &current_effort)
            {
                if let Some(tier) = EffortTier::parse(&current_effort) {
                    mark_model_effort_unsupported(&params.base_url, &params.model, tier);
                }
                let advertised = parse_supported_efforts_from_error(&raw_detail);
                if !advertised.is_empty() {
                    mark_model_allowed_efforts(&params.base_url, &params.model, &advertised);
                }
                let next_effort = resolve_effort_for_model(
                    &params.base_url,
                    &params.model,
                    &params.reasoning_effort,
                    params.protocol == ApiProtocol::OpenAiResponses,
                );
                if let Some(next) = next_effort
                    && next != current_effort
                {
                    set_payload_effort(&mut payload, params.protocol, Some(next));
                    continue;
                }
                mark_model_without_reasoning(&params.base_url, &params.model);
                set_payload_effort(&mut payload, params.protocol, None);
                if params.protocol == ApiProtocol::OpenAiResponses {
                    payload.as_object_mut().unwrap().remove("include");
                }
                continue;
            }
            if (payload.get("reasoning_effort").is_some() || payload.get("reasoning").is_some())
                && is_unsupported_reasoning_param(status, &raw_detail)
            {
                mark_model_without_reasoning(&params.base_url, &params.model);
                let obj = payload.as_object_mut().unwrap();
                obj.remove("reasoning_effort");
                obj.remove("reasoning");
                if params.protocol == ApiProtocol::OpenAiResponses {
                    obj.remove("include");
                }
                continue;
            }
            let cleaned_detail = parsed_err
                .as_ref()
                .and_then(|v| extract_error_message(v).map(str::to_owned))
                .unwrap_or_else(|| raw_detail.trim().to_string());
            let should_retry_transient = transient_retries < 2
                && (matches!(status, 502 | 503 | 504 | 529)
                    || (status == 429 && retry_after_s.is_some()));
            if should_retry_transient {
                transient_retries += 1;
                let backoff_ms = retry_after_s
                    .map(|s| s.min(5) * 1000)
                    .unwrap_or(500 * u64::from(transient_retries));
                tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                match post_for(
                    client,
                    &url,
                    params.protocol,
                    &params.api_key,
                    Some(&params.model),
                    &payload,
                    routing,
                )
                .await
                {
                    Ok(r2) if r2.status().is_success() => break r2,
                    Ok(_) => continue,
                    Err(_) => {
                        return Err(StreamEvent::Error(Notice::Provider {
                            status: Some(status),
                            detail: diagnostic_prefix(&cleaned_detail, MAX_PROVIDER_DETAIL_CHARS)
                                .into(),
                        }));
                    }
                }
            }
            return Err(StreamEvent::Error(Notice::Provider {
                status: Some(status),
                detail: diagnostic_prefix(&cleaned_detail, MAX_PROVIDER_DETAIL_CHARS).into(),
            }));
        };
        let response_turn_state = if params.protocol == ApiProtocol::OpenAiResponses {
            resp.headers()
                .get("x-codex-turn-state")
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 2048)
                .map(str::to_owned)
        } else {
            None
        };
        if let Some(ref ts) = response_turn_state {
            self.output
                .emit(StreamEvent::CodexTurnState(ts.clone()))
                .await;
        }
        let effective_turn_state = response_turn_state.or(params.codex_turn_state);
        let protocol = params.protocol;
        let base_url = params.base_url;
        let api_key = params.api_key;
        self.read_response(resp).await?;
        // A settings change during streaming cannot authorize an unsolicited
        // batch. Keep any text, but neither dispatch calls nor predict from it.
        if !tools_offered && !self.tools.is_empty() {
            self.tools.clear();
            return Ok(());
        }
        if let Some((cache_key, sender)) = snapshot {
            let _ = sender.send(PredictionPrefix {
                url,
                base_url,
                api_key,
                payload,
                cache_key,
                turn_state: effective_turn_state,
                parent_reasoning: self.responses_reasoning_items.clone(),
                protocol,
            });
        }
        Ok(())
    }

    async fn read_response(&mut self, resp: reqwest::Response) -> Result<(), StreamEvent> {
        // Some proxies return a complete JSON message even with stream=true.
        if resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.to_ascii_lowercase().contains("application/json"))
        {
            let body = read_body_capped(resp)
                .await
                .map_err(|e| self.body_error(e))?;
            let val = serde_json::from_slice(&body)
                .map_err(|_| StreamEvent::Error(Notice::StreamMalformed))?;
            self.receive_protocol(&val, false).await?;
            self.validate_finish(false)
        } else {
            self.read_stream(resp).await
        }
    }

    async fn request(
        &mut self,
        client: &reqwest::Client,
        params: ChatRequestParams,
        snapshot: Option<Snapshot>,
    ) -> Result<(), StreamEvent> {
        if params.api_key.trim().is_empty()
            && !allows_keyless_chat(&params.base_url, params.protocol)
            && !params
                .chatgpt_auth
                .as_ref()
                .is_some_and(ChatGptAuth::can_refresh)
        {
            return Err(StreamEvent::Error(match params.protocol {
                ApiProtocol::OpenAiResponses => Notice::ChatGptSignInRequired,
                ApiProtocol::ChatCompletions | ApiProtocol::Anthropic | ApiProtocol::Gemini => {
                    Notice::ProviderKeyMissing
                }
            }));
        }

        if params.model.trim().is_empty() {
            return Err(StreamEvent::Error(Notice::ProviderModelMissing));
        }

        // Start the generation deadline once, not again on each retry, read, or
        // SSE keepalive.
        tokio::select! {
            biased;
            _ = tokio::time::sleep(Duration::from_millis(params.timeout_ms)) => {
                Err(self.failure(Notice::CompletionTimeout))
            }
            result = self.generate(client, params, snapshot) => result,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct RequestRouting<'a> {
    pub cache_key: Option<&'a str>,
    pub session_id: Option<&'a str>,
    pub turn_state: Option<&'a str>,
}

async fn post_for(
    client: &reqwest::Client,
    url: &str,
    protocol: ApiProtocol,
    api_key: &str,
    model: Option<&str>,
    payload: &Value,
    routing: Option<RequestRouting<'_>>,
) -> Result<reqwest::Response, StreamEvent> {
    let body = serde_json::to_vec(payload)
        .map_err(|_| StreamEvent::Error(Notice::ProviderRequestFailed))?;
    if body.len() > MAX_REQUEST_BODY_BYTES {
        return Err(StreamEvent::Error(Notice::RequestTooLarge));
    }
    let request = client
        .post(url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body);
    let mut req = crate::providers::auth::api_key::authorize(request, protocol, api_key);
    if let Some(model) = model {
        let base_url = url.strip_suffix("/responses").unwrap_or(url);
        req = apply_codex_headers(req, base_url, api_key, Some(model));
    }
    if let Some(routing) = routing {
        if let Some(key) = routing.cache_key.map(str::trim).filter(|s| !s.is_empty()) {
            let session = routing
                .session_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(key);
            if matches!(
                protocol,
                ApiProtocol::ChatCompletions | ApiProtocol::OpenAiResponses
            ) {
                req = req
                    .header("X-Prompt-Cache-Key", key)
                    .header("X-Session-Id", session);
            }
            if protocol == ApiProtocol::OpenAiResponses {
                // Codex and OpenAI Responses backends route prompt-cache affinity by
                // `session_id` and `conversation_id`. Using `key` keeps normal turns,
                // tool rounds, and stateless (`store: false`) side predictions pinned
                // to the same warm KV-cache replica.
                req = req.header("session_id", key).header("conversation_id", key);
            }
        }
        if protocol == ApiProtocol::OpenAiResponses
            && let Some(ts) = routing.turn_state.map(str::trim).filter(|s| !s.is_empty())
        {
            req = req.header("x-codex-turn-state", ts);
        }
        // Re-poll cancellation after serializing a potentially large prefix
        // and before initiating a billed request.
        tokio::task::yield_now().await;
    }
    req.send().await.map_err(|e| {
        let notice = if e.is_timeout() && e.is_connect() {
            Notice::ConnectionTimeout
        } else if e.is_timeout() {
            Notice::StreamIdleTimeout
        } else {
            Notice::ProviderRequestFailed
        };
        StreamEvent::Error(notice)
    })
}

pub(crate) async fn stream_parent(
    client: reqwest::Client,
    mut params: ChatRequestParams,
    cancel: Arc<AtomicBool>,
    tx: Sender<StreamEvent>,
    cache_key: String,
    snapshot: oneshot::Sender<PredictionPrefix>,
) {
    if params.cache_key.is_none() {
        params.cache_key = Some(cache_key.clone());
    }
    stream(client, params, cancel, tx, Some((cache_key, snapshot))).await;
}

pub async fn stream_chat(
    client: reqwest::Client,
    params: ChatRequestParams,
    cancel: Arc<AtomicBool>,
    tx: Sender<StreamEvent>,
) {
    stream(client, params, cancel, tx, None).await;
}

async fn stream(
    client: reqwest::Client,
    params: ChatRequestParams,
    cancel: Arc<AtomicBool>,
    tx: Sender<StreamEvent>,
    snapshot: Option<Snapshot>,
) {
    let mut completion = Completion {
        output: Output::Chat(&tx),
        protocol: params.protocol,
        drop_reasoning: is_subq_savant_model(&params.model),
        has_output: false,
        finish: None,
        last_model: None,
        tools: HashMap::new(),
        responses_slots: HashMap::new(),
        next_responses_slot: 0,
        anthropic: Default::default(),
        gemini: Default::default(),
        web_citations: Vec::new(),
        streamed_text: String::new(),
        responses_reasoning_items: Vec::new(),
        responses_reasoning_bytes: 0,
    };
    let result = tokio::select! {
        biased;
        _ = wait_for_cancel(&cancel) => None,
        _ = tx.closed() => return,
        result = completion.request(&client, params, snapshot) => Some(result),
    };
    if !cancel.load(Ordering::Relaxed) {
        match result {
            Some(Err(error)) => {
                let _ = tx.send(error).await;
            }
            Some(Ok(())) => {
                if !completion.responses_reasoning_items.is_empty() {
                    let items =
                        ReasoningItems(std::mem::take(&mut completion.responses_reasoning_items));
                    let _ = tx.send(StreamEvent::ReasoningItems(items)).await;
                }
                if !completion.tools.is_empty() {
                    // Commit the validated batch only after all data and trailers
                    // have been accepted, outside the network deadline.
                    for call in flush_tool_calls(&mut completion.tools) {
                        if cancel.load(Ordering::Relaxed)
                            || tx.send(StreamEvent::ToolCall(call)).await.is_err()
                        {
                            break;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let _ = tx.send(StreamEvent::Done).await;
}

async fn collect_responses_oneshot(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    model: &str,
    instructions: &str,
    user_content: &str,
    timeout_ms: u64,
) -> Result<(String, Option<Usage>)> {
    let url = format!("{}/responses", base_url.trim_end_matches('/'));
    let mut current_effort = resolve_effort_for_model(base_url, model, "low", true);
    let build_body = |effort: Option<&str>| -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("model".into(), json!(model));
        obj.insert("stream".into(), json!(true));
        obj.insert("store".into(), json!(false));
        if !instructions.trim().is_empty() {
            obj.insert("instructions".into(), json!(instructions));
        }
        if let Some(effort) = effort {
            obj.insert("reasoning".into(), json!({ "effort": effort }));
        }
        obj.insert(
            "input".into(),
            json!([{ "role": "user", "content": user_content }]),
        );
        Value::Object(obj)
    };
    let resp = loop {
        let body = build_body(current_effort);
        let body_bytes = serde_json::to_vec(&body)?;
        if body_bytes.len() > MAX_REQUEST_BODY_BYTES {
            bail!("Request exceeded the 48 MiB safety limit.");
        }
        let resp = send_completion_bytes(
            client,
            base_url,
            &url,
            api_key,
            model,
            body_bytes,
            Some(timeout_ms),
        )
        .await?;
        if resp.status().is_success() {
            break resp;
        }
        let status = resp.status().as_u16();
        let detail = error_detail(resp).await;
        if let Some(effort) = current_effort
            && is_unsupported_effort_value(status, &detail, effort)
        {
            if let Some(tier) = EffortTier::parse(effort) {
                mark_model_effort_unsupported(base_url, model, tier);
            }
            let advertised = parse_supported_efforts_from_error(&detail);
            if !advertised.is_empty() {
                mark_model_allowed_efforts(base_url, model, &advertised);
            }
            let next = resolve_effort_for_model(base_url, model, "low", true);
            if next != current_effort {
                current_effort = next;
                continue;
            }
            mark_model_without_reasoning(base_url, model);
            current_effort = None;
            continue;
        }
        if current_effort.is_some() && is_unsupported_reasoning_param(status, &detail) {
            mark_model_without_reasoning(base_url, model);
            current_effort = None;
            continue;
        }
        bail!(
            "Provider error ({status}): {}",
            detail.chars().take(300).collect::<String>()
        );
    };
    let mut result = PredictionResult::default();
    let start = tokio::time::Instant::now();
    let mut completion = Completion {
        output: Output::Prediction(&mut result, start),
        protocol: ApiProtocol::OpenAiResponses,
        drop_reasoning: true,
        has_output: false,
        finish: None,
        last_model: None,
        tools: HashMap::new(),
        responses_slots: HashMap::new(),
        next_responses_slot: 0,
        anthropic: Default::default(),
        gemini: Default::default(),
        web_citations: Vec::new(),
        streamed_text: String::new(),
        responses_reasoning_items: Vec::new(),
        responses_reasoning_bytes: 0,
    };
    completion
        .read_response(resp)
        .await
        .map_err(|_| anyhow::anyhow!("Provider did not confirm a complete response."))?;
    if completion.finish != Some(Finish::Stop) {
        bail!("Provider did not confirm a complete response.");
    }
    Ok((result.reply, result.usage))
}

async fn collect_protocol_oneshot(
    client: &reqwest::Client,
    params: ChatRequestParams,
) -> Result<(String, Option<Usage>)> {
    let protocol = params.protocol;
    let base_url = params.base_url.clone();
    let api_key = params.api_key.clone();
    let model = params.model.clone();
    let timeout_ms = params.timeout_ms;
    let (url, mut payload) = match protocol {
        ApiProtocol::Anthropic => anthropic::request(&params),
        ApiProtocol::Gemini => gemini::request(&params),
        _ => unreachable!("collect_protocol_oneshot is only for Anthropic and Gemini"),
    }
    .map_err(|_| anyhow::anyhow!("Failed to build provider request."))?;

    tokio::time::timeout(Duration::from_millis(timeout_ms), async {
        let resp = loop {
            let resp = post_for(
                client,
                &url,
                protocol,
                &api_key,
                Some(&model),
                &payload,
                None,
            )
            .await
            .map_err(|_| anyhow::anyhow!("Could not reach the provider."))?;
            if resp.status().is_success() {
                break resp;
            }
            let status = resp.status().as_u16();
            let detail = error_detail(resp).await;
            if protocol == ApiProtocol::Anthropic
                && matches!(status, 400 | 422)
                && {
                    let lower = detail.to_ascii_lowercase();
                    lower.contains("cache_control")
                        || (lower.contains("system")
                            && (lower.contains("string") || lower.contains("array")))
                }
                && anthropic::strip_cache_breakpoints(&mut payload)
            {
                mark_model_without_anthropic_prompt_cache(&base_url, &model);
                continue;
            }
            if matches!(status, 400 | 422)
                && payload.get("thinking").is_some()
                && detail.to_ascii_lowercase().contains("thinking")
            {
                let lower = detail.to_ascii_lowercase();
                let turn_specific = lower.contains("redacted_thinking")
                    || lower.contains("tool_use")
                    || lower.contains("tool_choice")
                    || lower.contains("budget_tokens")
                    || lower.contains("max_tokens")
                    || lower.contains("expected");
                if !turn_specific {
                    mark_model_without_reasoning(&base_url, &model);
                }
                let obj = payload.as_object_mut().unwrap();
                obj.remove("thinking");
                let cap = anthropic::default_max_tokens(&base_url, &model);
                if obj
                    .get("max_tokens")
                    .and_then(Value::as_u64)
                    .is_some_and(|n| n > u64::from(cap))
                {
                    obj.insert("max_tokens".into(), json!(cap));
                }
                continue;
            }
            if matches!(status, 400 | 422)
                && payload["generationConfig"].get("thinkingConfig").is_some()
                && {
                    let lower = detail.to_ascii_lowercase();
                    lower.contains("thinking")
                        || lower.contains("includethoughts")
                        || lower.contains("include_thoughts")
                }
            {
                let lower = detail.to_ascii_lowercase();
                if (lower.contains("includethoughts") || lower.contains("include_thoughts"))
                    && payload["generationConfig"]["thinkingConfig"]
                        .get("includeThoughts")
                        .is_some()
                {
                    payload["generationConfig"]["thinkingConfig"]
                        .as_object_mut()
                        .unwrap()
                        .remove("includeThoughts");
                } else {
                    mark_model_without_reasoning(
                        &base_url,
                        model.trim().trim_start_matches("models/"),
                    );
                    payload["generationConfig"]
                        .as_object_mut()
                        .unwrap()
                        .remove("thinkingConfig");
                }
                continue;
            }
            if matches!(status, 400 | 422) && is_unsupported_temperature_param(status, &detail) {
                if payload.get("temperature").is_some() {
                    mark_model_without_temperature(&base_url, &model);
                    payload.as_object_mut().unwrap().remove("temperature");
                    continue;
                }
                if payload["generationConfig"].get("temperature").is_some() {
                    mark_model_without_temperature(
                        &base_url,
                        model.trim().trim_start_matches("models/"),
                    );
                    payload["generationConfig"]
                        .as_object_mut()
                        .unwrap()
                        .remove("temperature");
                    continue;
                }
            }
            bail!(
                "Provider error ({status}): {}",
                detail.chars().take(300).collect::<String>()
            );
        };
        let mut result = PredictionResult::default();
        let start = tokio::time::Instant::now();
        let mut completion = Completion {
            output: Output::Prediction(&mut result, start),
            protocol,
            drop_reasoning: true,
            has_output: false,
            finish: None,
            last_model: None,
            tools: HashMap::new(),
            responses_slots: HashMap::new(),
            next_responses_slot: 0,
            anthropic: Default::default(),
            gemini: Default::default(),
            web_citations: Vec::new(),
            streamed_text: String::new(),
            responses_reasoning_items: Vec::new(),
            responses_reasoning_bytes: 0,
        };
        completion
            .read_response(resp)
            .await
            .map_err(|_| anyhow::anyhow!("Provider did not confirm a complete response."))?;
        if completion.finish != Some(Finish::Stop) {
            bail!("Provider did not confirm a complete response.");
        }
        Ok((result.reply, result.usage))
    })
    .await
    .map_err(|_| anyhow::anyhow!("Request timed out."))?
}

fn oneshot_params(
    base_url: &str,
    api_key: &str,
    model: &str,
    protocol: ApiProtocol,
    instructions: &str,
    user_content: String,
) -> ChatRequestParams {
    ChatRequestParams {
        api_key: api_key.to_string(),
        base_url: base_url.to_string(),
        model: model.to_string(),
        messages: vec![ModelMessage {
            role: Role::User,
            content: user_content,
            images: Vec::new(),
            tool_calls: None,
            tool_call_id: None,
            responses_reasoning: None,
        }],
        system_prompt: instructions.to_string(),
        temperature: 0.2,
        reasoning_effort: "low".to_string(),
        stream_include_usage: true,
        timeout_ms: 90_000,
        tools: None,
        tool_choice: None,
        protocol,
        chatgpt_auth: None,
        cache_key: None,
        codex_turn_state: None,
    }
}

static NO_RESPONSES_COMPACT_ENDPOINTS: std::sync::LazyLock<std::sync::Mutex<HashSet<String>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(HashSet::new()));

fn supports_native_responses_compact(base_url: &str) -> bool {
    let key = base_url.trim().trim_end_matches('/').to_ascii_lowercase();
    !NO_RESPONSES_COMPACT_ENDPOINTS
        .lock()
        .is_ok_and(|set| set.contains(&key))
}

fn mark_endpoint_without_responses_compact(base_url: &str) {
    let key = base_url.trim().trim_end_matches('/').to_ascii_lowercase();
    if let Ok(mut set) = NO_RESPONSES_COMPACT_ENDPOINTS.lock() {
        set.insert(key);
    }
}

fn extract_native_compact_summary(val: &Value) -> Option<String> {
    if let Some(text) = val
        .get("output_text")
        .or_else(|| val.get("summary"))
        .and_then(Value::as_str)
    {
        let clean = strip_inline_thinking(text);
        if !clean.is_empty() {
            return Some(clean);
        }
    }
    let items = val.get("output").and_then(Value::as_array)?;
    let mut parts: Vec<String> = Vec::new();
    for item in items {
        if item.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        if let Some(text) = item.get("content").and_then(Value::as_str) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed.to_string());
            }
        } else if let Some(blocks) = item.get("content").and_then(Value::as_array) {
            for block in blocks {
                if let Some(text) = block.get("text").and_then(Value::as_str) {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        parts.push(trimmed.to_string());
                    }
                }
            }
        }
    }
    let joined = strip_inline_thinking(&parts.join("\n\n"));
    (!joined.is_empty()).then_some(joined)
}

async fn try_native_responses_compact(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    model: &str,
    messages: &[ModelMessage],
    cache_key: Option<&str>,
) -> Option<(String, Option<Usage>)> {
    if !supports_native_responses_compact(base_url) {
        return None;
    }
    let url = format!("{}/responses/compact", base_url.trim_end_matches('/'));
    let fitted = crate::compaction::fit_messages_for_compaction(messages, MAX_COMPACT_INPUT_CHARS);
    let mut obj = serde_json::Map::new();
    obj.insert("model".into(), json!(model));
    obj.insert("instructions".into(), json!(COMPACTION_SYSTEM_PROMPT));
    obj.insert("input".into(), build_responses_input(&fitted));
    if let Some(key) = cache_key.map(str::trim).filter(|s| !s.is_empty())
        && supports_prompt_cache_key(base_url, model)
    {
        obj.insert("prompt_cache_key".into(), json!(key));
    }
    let body = Value::Object(obj);
    let routing = cache_key
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|k| RequestRouting {
            cache_key: Some(k),
            session_id: Some(k),
            turn_state: None,
        });
    let resp = tokio::time::timeout(
        Duration::from_secs(60),
        post_for(
            client,
            &url,
            ApiProtocol::OpenAiResponses,
            api_key,
            Some(model),
            &body,
            routing,
        ),
    )
    .await
    .ok()?
    .ok()?;
    let status = resp.status().as_u16();
    if matches!(status, 404 | 405 | 501) {
        mark_endpoint_without_responses_compact(base_url);
        return None;
    }
    if !resp.status().is_success() {
        return None;
    }
    let bytes = read_body_capped(resp).await.ok()?;
    let val: Value = serde_json::from_slice(&bytes).ok()?;
    let summary = extract_native_compact_summary(&val)?;
    let usage = val
        .get("usage")
        .and_then(|u| parse_responses_usage(u).or_else(|| parse_usage(u)));
    Some((summary, usage))
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub async fn run_compaction(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    model: &str,
    messages: &[ModelMessage],
    focus: Option<&str>,
    protocol: ApiProtocol,
) -> Result<(String, Option<Usage>)> {
    run_compaction_with_cache(
        client, base_url, api_key, model, messages, focus, protocol, None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn run_compaction_with_cache(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    model: &str,
    messages: &[ModelMessage],
    focus: Option<&str>,
    protocol: ApiProtocol,
    cache_key: Option<&str>,
) -> Result<(String, Option<Usage>)> {
    if api_key.trim().is_empty() {
        bail!("Provider API key is not configured.");
    }
    let has_focus = focus.map(str::trim).is_some_and(|s| !s.is_empty());
    if protocol == ApiProtocol::OpenAiResponses
        && !has_focus
        && let Some((summary, usage)) =
            try_native_responses_compact(client, base_url, api_key, model, messages, cache_key)
                .await
    {
        return Ok((summary, usage));
    }
    let transcript = format_transcript_for_compaction(messages, focus, MAX_COMPACT_INPUT_CHARS);
    if matches!(
        protocol,
        ApiProtocol::OpenAiResponses | ApiProtocol::Anthropic | ApiProtocol::Gemini
    ) {
        let (raw, usage) = match protocol {
            ApiProtocol::OpenAiResponses => {
                collect_responses_oneshot(
                    client,
                    base_url,
                    api_key,
                    model,
                    COMPACTION_SYSTEM_PROMPT,
                    &transcript,
                    90_000,
                )
                .await?
            }
            ApiProtocol::Anthropic | ApiProtocol::Gemini => {
                collect_protocol_oneshot(
                    client,
                    oneshot_params(
                        base_url,
                        api_key,
                        model,
                        protocol,
                        COMPACTION_SYSTEM_PROMPT,
                        transcript,
                    ),
                )
                .await?
            }
            ApiProtocol::ChatCompletions => unreachable!(),
        };
        let summary = strip_inline_thinking(&raw);
        if summary.is_empty() {
            bail!("Compaction returned an empty summary.");
        }
        return Ok((summary, usage));
    }
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let mut current_effort = resolve_effort_for_model(base_url, model, "low", false);

    let build_body = |effort: Option<&str>| -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("model".into(), json!(model));
        obj.insert("stream".into(), json!(false));
        obj.insert(
            "temperature".into(),
            json!(effective_temperature(model, 0.2)),
        );
        if let Some(effort) = effort {
            obj.insert("reasoning_effort".into(), json!(effort));
        }
        obj.insert(
            "messages".into(),
            json!([
                { "role": "system", "content": COMPACTION_SYSTEM_PROMPT },
                { "role": "user", "content": transcript }
            ]),
        );
        Value::Object(obj)
    };

    let resp = loop {
        let body = build_body(current_effort);
        let body_bytes = serde_json::to_vec(&body)?;
        if body_bytes.len() > MAX_REQUEST_BODY_BYTES {
            bail!("Request exceeded the 48 MiB safety limit.");
        }
        let resp = send_completion_bytes(
            client,
            base_url,
            &url,
            api_key,
            model,
            body_bytes,
            Some(90_000),
        )
        .await?;
        if resp.status().is_success() {
            break resp;
        }
        let status = resp.status().as_u16();
        let detail = error_detail(resp).await;
        if let Some(effort) = current_effort
            && is_unsupported_effort_value(status, &detail, effort)
        {
            if let Some(tier) = EffortTier::parse(effort) {
                mark_model_effort_unsupported(base_url, model, tier);
            }
            let advertised = parse_supported_efforts_from_error(&detail);
            if !advertised.is_empty() {
                mark_model_allowed_efforts(base_url, model, &advertised);
            }
            let next = resolve_effort_for_model(base_url, model, "low", false);
            if next != current_effort {
                current_effort = next;
                continue;
            }
            mark_model_without_reasoning(base_url, model);
            current_effort = None;
            continue;
        }
        if current_effort.is_some() && is_unsupported_reasoning_param(status, &detail) {
            mark_model_without_reasoning(base_url, model);
            current_effort = None;
            continue;
        }
        bail!(
            "Provider error ({status}): {}",
            detail.chars().take(300).collect::<String>()
        );
    };

    let val: Value = serde_json::from_slice(&read_body_capped(resp).await?)?;
    parse_compaction_response(&val)
}

fn parse_compaction_response(val: &Value) -> Result<(String, Option<Usage>)> {
    let choice = &val["choices"][0];
    if extract_error_message(val).is_some()
        || !matches!(
            choice["finish_reason"].as_str(),
            Some("stop" | "end_turn" | "stop_sequence" | "eos")
        )
    {
        bail!("Provider did not confirm a complete summary.");
    }
    let raw = extract_delta_parts(&choice["message"]["content"]).0;
    let summary = strip_inline_thinking(&raw);
    if summary.is_empty() {
        bail!("Compaction returned an empty summary.");
    }
    let usage = val.get("usage").and_then(parse_usage);
    Ok((summary, usage))
}

#[cfg(test)]
#[test]
fn compaction_requires_a_complete_nonempty_answer() {
    let mut response = json!({"choices":[{"message":{"content":"brief"}}]});
    assert!(parse_compaction_response(&response).is_err());
    for reason in [
        "length",
        "max_tokens",
        "content_filter",
        "tool_calls",
        "unknown",
    ] {
        response["choices"][0]["finish_reason"] = json!(reason);
        assert!(parse_compaction_response(&response).is_err());
    }
    response["choices"][0]["finish_reason"] = json!("stop");
    assert_eq!(parse_compaction_response(&response).unwrap().0, "brief");
    response["choices"][0]["message"]["content"] = json!("<think>nothing else</think>");
    assert!(parse_compaction_response(&response).is_err());
}

pub async fn run_book_scout(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    model: &str,
    query: &str,
    chapter_map: &str,
    protocol: ApiProtocol,
) -> BookScoutResult {
    if api_key.trim().is_empty() || chapter_map.trim().is_empty() {
        return parse_book_scout_response("");
    }
    let user_msg = format!("Chapter Map:\n{chapter_map}\n\nReader Question:\n{query}");
    if matches!(
        protocol,
        ApiProtocol::OpenAiResponses | ApiProtocol::Anthropic | ApiProtocol::Gemini
    ) {
        let res = match protocol {
            ApiProtocol::OpenAiResponses => {
                collect_responses_oneshot(
                    client,
                    base_url,
                    api_key,
                    model,
                    BOOK_SCOUT_SYSTEM_PROMPT,
                    &user_msg,
                    15_000,
                )
                .await
            }
            ApiProtocol::Anthropic | ApiProtocol::Gemini => {
                let mut params = oneshot_params(
                    base_url,
                    api_key,
                    model,
                    protocol,
                    BOOK_SCOUT_SYSTEM_PROMPT,
                    user_msg,
                );
                params.temperature = 0.0;
                params.timeout_ms = 15_000;
                collect_protocol_oneshot(client, params).await
            }
            ApiProtocol::ChatCompletions => unreachable!(),
        };
        let Ok((raw, _)) = res else {
            return parse_book_scout_response("");
        };
        let clean = strip_inline_thinking(&raw);
        return parse_book_scout_response(&clean);
    }
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let mut current_effort = resolve_effort_for_model(base_url, model, "low", false);
    let build_body = |effort: Option<&str>| -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("model".into(), json!(model));
        obj.insert("stream".into(), json!(false));
        obj.insert(
            "temperature".into(),
            json!(effective_temperature(model, 0.0)),
        );
        if let Some(effort) = effort {
            obj.insert("reasoning_effort".into(), json!(effort));
        }
        obj.insert(
            "messages".into(),
            json!([
                { "role": "system", "content": BOOK_SCOUT_SYSTEM_PROMPT },
                { "role": "user", "content": user_msg }
            ]),
        );
        Value::Object(obj)
    };

    let resp = loop {
        let body = build_body(current_effort);
        let Ok(body_bytes) = serde_json::to_vec(&body) else {
            return parse_book_scout_response("");
        };
        if body_bytes.len() > MAX_REQUEST_BODY_BYTES {
            return parse_book_scout_response("");
        }
        let Ok(resp) = send_completion_bytes(
            client,
            base_url,
            &url,
            api_key,
            model,
            body_bytes,
            Some(15_000),
        )
        .await
        else {
            return parse_book_scout_response("");
        };
        if resp.status().is_success() {
            break resp;
        }
        let status = resp.status().as_u16();
        let detail = error_detail(resp).await;
        if let Some(effort) = current_effort
            && is_unsupported_effort_value(status, &detail, effort)
        {
            if let Some(tier) = EffortTier::parse(effort) {
                mark_model_effort_unsupported(base_url, model, tier);
            }
            let advertised = parse_supported_efforts_from_error(&detail);
            if !advertised.is_empty() {
                mark_model_allowed_efforts(base_url, model, &advertised);
            }
            let next = resolve_effort_for_model(base_url, model, "low", false);
            if next != current_effort {
                current_effort = next;
                continue;
            }
            mark_model_without_reasoning(base_url, model);
            current_effort = None;
            continue;
        }
        if current_effort.is_some() && is_unsupported_reasoning_param(status, &detail) {
            mark_model_without_reasoning(base_url, model);
            current_effort = None;
            continue;
        }
        return parse_book_scout_response("");
    };
    let val = match read_body_capped(resp).await {
        Ok(bytes) => bytes,
        Err(_) => return parse_book_scout_response(""),
    };
    let Ok(val) = serde_json::from_slice::<Value>(&val) else {
        return parse_book_scout_response("");
    };
    let raw = val
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .map(|c| extract_delta_parts(c).0)
        .unwrap_or_default();
    let clean = strip_inline_thinking(&raw);
    parse_book_scout_response(&clean)
}

#[cfg(test)]
#[test]
fn cumulative_sse_limit_covers_many_small_events() {
    let mut budget = StreamBudget::default();
    for _ in 0..32 {
        assert!(budget.accept(1024 * 1024));
    }
    assert!(!budget.accept(1));
    assert!(!budget.accept(usize::MAX));
}

#[cfg(test)]
#[test]
fn done_sentinel_allows_only_trailing_whitespace() {
    assert!(is_done_sentinel("[DONE]"));
    assert!(is_done_sentinel("[DONE] \t"));
    assert!(!is_done_sentinel(" [DONE]"));
    assert!(!is_done_sentinel("[DONE] trailing"));
    assert!(!is_done_sentinel("[DONE][DONE]"));
}

#[cfg(test)]
#[test]
fn outgoing_budget_measures_serialized_json() {
    let payload = json!({"messages": [{"role": "user", "content": "1234567890"}]});
    let size = serde_json::to_vec(&payload).unwrap().len();
    assert!(!request_body_exceeds_budget(&payload, size));
    assert!(request_body_exceeds_budget(&payload, size - 1));
}

#[cfg(test)]
mod responses_api_tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    #[test]
    fn usage_preserves_reported_cost_and_cache_creation() {
        for u in [
            parse_usage(
                &json!({"cost":"0.003", "prompt_tokens_details":{"cache_write_tokens":40}}),
            ),
            parse_responses_usage(
                &json!({"cost_usd":0.003,"input_tokens_details":{"cache_write_tokens":40}}),
            ),
        ] {
            let usage = u.unwrap();
            assert_eq!(usage.reported_cost_usd, Some(0.003));
            assert_eq!(usage.cache_write_tokens, Some(40));
        }
        assert!(parse_usage(&json!({"cost":"NaN"})).is_none());
    }

    async fn read_request(listener: &TcpListener) -> (tokio::net::TcpStream, String, Value) {
        let mut stream = BufReader::new(listener.accept().await.unwrap().0);
        let mut headers = String::new();
        loop {
            assert_ne!(stream.read_line(&mut headers).await.unwrap(), 0);
            if headers.ends_with("\r\n\r\n") {
                break;
            }
        }
        let lower = headers.to_ascii_lowercase();
        let len = lower
            .lines()
            .find_map(|l| l.strip_prefix("content-length: "))
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(0);
        let mut body = vec![0u8; len];
        if len > 0 {
            stream.read_exact(&mut body).await.unwrap();
        }
        let json_val = if len > 0 {
            serde_json::from_slice(&body).unwrap_or(Value::Null)
        } else {
            Value::Null
        };
        (stream.into_inner(), headers, json_val)
    }

    #[test]
    fn keyless_chat_requires_a_loopback_chat_completions_endpoint() {
        for base in [
            "http://localhost:11434/v1",
            "http://127.0.0.1:8080",
            "https://[::1]/v1",
        ] {
            assert!(allows_keyless_chat(base, ApiProtocol::ChatCompletions));
            assert!(!allows_keyless_chat(base, ApiProtocol::OpenAiResponses));
        }
        for base in [
            "https://localhost.example.org",
            "http://localhost@example.org",
            "http://192.168.1.1",
            "file:///tmp",
        ] {
            assert!(!allows_keyless_chat(base, ApiProtocol::ChatCompletions));
        }
    }

    #[tokio::test]
    async fn keyless_chat_omits_authorization() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().unwrap()
        );
        let client = http_client_builder().no_proxy().build().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, headers, _) = read_request(&listener).await;
            assert!(!headers.to_ascii_lowercase().contains("authorization:"));
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
        });
        post_for(
            &client,
            &url,
            ApiProtocol::ChatCompletions,
            "",
            Some("test-model"),
            &json!({"stream": true}),
            None,
        )
        .await
        .unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn local_model_discovery_preserves_auth_and_model_tags() {
        check_local_discovery("test-key").await;
        check_local_discovery("").await;
    }

    #[tokio::test]
    async fn provider_profiles_route_identical_ids_to_their_own_gateways() {
        use crate::models::{EnvConfig, ProviderMode, Settings, provider_origin};
        use crate::provider::{Connection, Route};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = format!("http://{}", listener.local_addr().unwrap());
        let env = EnvConfig::load();
        let mut settings = Settings {
            provider_mode: Some(ProviderMode::ApiKey),
            api_base_url: format!("{host}/a"),
            api_key: "marker-a".into(),
            api_origin: provider_origin(&host),
            model: "shared".into(),
            ..Default::default()
        };
        let first = Connection::current(&settings, &env);
        let pinned = Route::resolve(&env, &settings, &[], None);
        let second = Connection::preset(&mut settings, &env, &format!("{host}/b"));
        second.activate(&mut settings, &env);
        assert!(settings.api_key.is_empty());
        settings.api_key = "marker-b".into();
        settings.api_origin = provider_origin(&host);
        settings.model = "shared".into();
        let other = Route::resolve(&env, &settings, &[], None);
        first.activate(&mut settings, &env);
        let restored = Route::resolve(&env, &settings, &[], None);

        let server = tokio::spawn(async move {
            for (path, expected, forbidden) in [
                ("b", "marker-b", "marker-a"),
                ("a", "marker-a", "marker-b"),
                ("a", "marker-a", "marker-b"),
            ] {
                let (mut socket, headers, body) = read_request(&listener).await;
                assert!(headers.starts_with(&format!("POST /{path}/chat/completions ")));
                assert!(
                    headers
                        .to_ascii_lowercase()
                        .contains(&format!("authorization: bearer {expected}"))
                );
                assert!(!headers.contains(forbidden));
                assert_eq!(body["model"], "shared");
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await
                    .unwrap();
            }
        });
        let client = http_client_builder().no_proxy().build().unwrap();
        for route in [other, pinned, restored] {
            post_for(
                &client,
                &format!("{}/chat/completions", route.base_url),
                route.protocol,
                &route.api_key,
                Some(&route.model),
                &json!({"model":route.model}),
                None,
            )
            .await
            .unwrap();
        }
        server.await.unwrap();
    }

    async fn check_local_discovery(key: &'static str) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let client = http_client_builder().no_proxy().build().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, headers, _) = read_request(&listener).await;
            assert!(headers.starts_with("GET /v1/models "));
            let headers = headers.to_ascii_lowercase();
            if key.is_empty() {
                assert!(!headers.contains("authorization:"));
            } else {
                assert!(headers.contains("authorization: bearer test-key"));
            }
            let body = r#"{"object":"list","data":[{"id":"qwen3.5:9b","object":"model","owned_by":"library"}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        let models = fetch_models(&client, &base, key, "", ApiProtocol::ChatCompletions).await;
        assert_eq!(models[0].id, "qwen3.5:9b");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn responses_api_streams_reasoning_text_tool_calls_and_usage() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let client = http_client_builder().no_proxy().build().unwrap();
        let params = ChatRequestParams {
            api_key: "oauth-token".into(),
            base_url,
            model: "gpt-5".into(),
            messages: vec![ModelMessage {
                role: Role::User,
                content: "Check Cargo.toml".into(),
                images: Vec::new(),
                tool_call_id: None,
                tool_calls: None,
                responses_reasoning: None,
            }],
            system_prompt: "Be concise.".into(),
            temperature: 0.7,
            reasoning_effort: "high".into(),
            stream_include_usage: true,
            timeout_ms: 10_000,
            tools: Some(vec![json!({
                "type": "function",
                "function": {
                    "name": "read_file",
                    "description": "Read a file",
                    "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}
                }
            })]),
            tool_choice: Some("auto".into()),
            protocol: ApiProtocol::OpenAiResponses,
            chatgpt_auth: None,
            cache_key: None,
            codex_turn_state: None,
        };
        let (tx, mut rx) = tokio::sync::mpsc::channel(32);
        let cancel = Arc::new(AtomicBool::new(false));
        let task = tokio::spawn(stream_chat(client, params, cancel, tx));

        let (mut sock, headers, payload) = read_request(&listener).await;
        assert!(headers.starts_with("POST /v1/responses "));
        assert_eq!(payload["model"], "gpt-5");
        assert_eq!(payload["store"], false);
        assert_eq!(payload["stream"], true);
        assert_eq!(payload["instructions"], "Be concise.");
        assert_eq!(payload["tools"][0]["name"], "read_file");
        assert_eq!(payload["reasoning"]["effort"], "high");

        let sse = concat!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            "data: {\"type\":\"response.created\",\"response\":{\"model\":\"gpt-5-2026\"}}\n\n",
            "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"Thinking step\"}\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Checking file.\"}\n\n",
            "data: {\"type\":\"response.output_item.added\",\"output_index\":1,\"item\":{\"id\":\"fc_1\",\"type\":\"function_call\",\"call_id\":\"call_abc\",\"name\":\"read_file\",\"arguments\":\"\"}}\n\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc_1\",\"delta\":\"{\\\"path\\\":\"}\n\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc_1\",\"delta\":\"\\\"Cargo.toml\\\"}\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":100,\"input_tokens_details\":{\"cached_tokens\":64},\"output_tokens\":25,\"output_tokens_details\":{\"reasoning_tokens\":10},\"total_tokens\":125}}}\n\n"
        );
        sock.write_all(sse.as_bytes()).await.unwrap();
        drop(sock);

        let mut events = Vec::new();
        while let Some(ev) = rx.recv().await {
            events.push(ev);
        }
        task.await.unwrap();

        assert!(
            events
                .iter()
                .any(|e| matches!(e, StreamEvent::Model(m) if m == "gpt-5-2026"))
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, StreamEvent::Thinking(t) if t == "Thinking step"))
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, StreamEvent::Delta(d) if d == "Checking file."))
        );
        assert!(events.iter().any(|e| matches!(
            e,
            StreamEvent::Usage(u)
                if u.prompt_tokens == Some(100)
                    && u.cached_tokens == Some(64)
                    && u.completion_tokens == Some(25)
                    && u.completion_tokens_details.as_ref().and_then(|d| d.reasoning_tokens) == Some(10)
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            StreamEvent::ToolCall(c)
                if c.id == "call_abc" && c.name == "read_file" && c.arguments == "{\"path\":\"Cargo.toml\"}"
        )));
        assert!(matches!(events.last(), Some(StreamEvent::Done)));
    }

    #[tokio::test]
    async fn responses_api_maps_plan_limit_error_and_lists_chatgpt_models() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let client = http_client_builder().no_proxy().build().unwrap();

        // 1. Model discovery with `{ "models": [{ "slug", "visibility": "list" }] }`.
        let fetch_task = {
            let client = client.clone();
            let base_url = base_url.clone();
            tokio::spawn(async move {
                fetch_models(
                    &client,
                    &base_url,
                    "oauth-token",
                    "luna-6",
                    ApiProtocol::OpenAiResponses,
                )
                .await
            })
        };
        let (mut sock, headers, _) = read_request(&listener).await;
        assert!(headers.starts_with("GET /v1/models "));
        let body = r#"{"models":[{"slug":"luna-6","visibility":"list","context_window":272000},{"slug":"gpt-5","visibility":"list"},{"slug":"internal-hidden","visibility":"hidden"},{"slug":"o4-mini","visibility":"list"}]}"#;
        sock.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        drop(sock);
        let models = fetch_task.await.unwrap();
        assert_eq!(models.len(), 3);
        assert_eq!(models[0].id, "luna-6");
        assert_eq!(models[0].metadata.context_window, Some(272_000));
        assert_eq!(models[1].id, "gpt-5");
        assert_eq!(models[2].id, "o4-mini");

        // 2. Plan usage limit exceeded -> Notice::ChatGptPlanLimit.
        let params = ChatRequestParams {
            api_key: "oauth-token".into(),
            base_url,
            model: "luna-6".into(),
            messages: vec![ModelMessage {
                role: Role::User,
                content: "hi".into(),
                images: Vec::new(),
                tool_call_id: None,
                tool_calls: None,
                responses_reasoning: None,
            }],
            system_prompt: String::new(),
            temperature: 0.7,
            reasoning_effort: String::new(),
            stream_include_usage: true,
            timeout_ms: 10_000,
            tools: None,
            tool_choice: None,
            protocol: ApiProtocol::OpenAiResponses,
            chatgpt_auth: None,
            cache_key: None,
            codex_turn_state: None,
        };
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let task = tokio::spawn(stream_chat(
            client,
            params,
            Arc::new(AtomicBool::new(false)),
            tx,
        ));
        let (mut sock, _, _) = read_request(&listener).await;
        let err_body = r#"{"error":{"code":"subscription_sharing_usage_limit_exceeded","message":"Weekly cap reached"}}"#;
        sock.write_all(
            format!(
                "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err_body}",
                err_body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        drop(sock);
        let first = rx.recv().await.unwrap();
        assert!(matches!(
            first,
            StreamEvent::Error(Notice::ChatGptPlanLimit)
        ));
        task.await.unwrap();
    }

    #[tokio::test]
    async fn responses_web_search_falls_back_to_local_and_appends_missing_citations() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let client = http_client_builder().no_proxy().build().unwrap();

        let params = ChatRequestParams {
            api_key: "oauth-token".into(),
            base_url,
            model: "gpt-5-fallback-test".into(),
            messages: vec![ModelMessage {
                role: Role::User,
                content: "laptops in skopje".into(),
                images: Vec::new(),
                tool_call_id: None,
                tool_calls: None,
                responses_reasoning: None,
            }],
            system_prompt: String::new(),
            temperature: 0.7,
            reasoning_effort: String::new(),
            stream_include_usage: true,
            timeout_ms: 10_000,
            tools: Some(vec![json!({ "type": "web_search" })]),
            tool_choice: Some("auto".into()),
            protocol: ApiProtocol::OpenAiResponses,
            chatgpt_auth: None,
            cache_key: None,
            codex_turn_state: None,
        };
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        let task = tokio::spawn(stream_chat(
            client,
            params,
            Arc::new(AtomicBool::new(false)),
            tx,
        ));

        // First attempt sends native `web_search`; reject it so the client falls back.
        let (mut sock1, _, req1) = read_request(&listener).await;
        assert_eq!(req1["tools"][0]["type"], "web_search");
        let err =
            r#"{"error":{"message":"Tool type 'web_search' is not supported for this model"}}"#;
        sock1
            .write_all(
                format!(
                    "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err}",
                    err.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        drop(sock1);

        // Retry should replace native `web_search` with local function `web_search`.
        let (mut sock2, _, req2) = read_request(&listener).await;
        assert_eq!(req2["tools"][0]["type"], "function");
        assert_eq!(req2["tools"][0]["name"], "web_search");
        let sse = concat!(
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Anhoch sells Lenovo laptops.\"}\n\n",
            "data: {\"type\":\"response.output_text.annotation.added\",\"annotation\":{\"type\":\"url_citation\",\"title\":\"Anhoch\",\"url\":\"https://anhoch.com/laptops\"}}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n"
        );
        sock2
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{sse}"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        drop(sock2);

        let mut text = String::new();
        while let Some(ev) = rx.recv().await {
            if let StreamEvent::Delta(d) = ev {
                text.push_str(&d);
            }
        }
        task.await.unwrap();
        assert!(text.contains("Anhoch sells Lenovo laptops."));
        assert!(text.contains("[Anhoch](https://anhoch.com/laptops)"));
    }

    #[tokio::test]
    async fn unsupported_medium_effort_rounds_up_to_high_and_caches_for_next_call() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let client = http_client_builder().no_proxy().build().unwrap();

        let make_params = || ChatRequestParams {
            api_key: "oauth-token".into(),
            base_url: base_url.clone(),
            model: "luna-6-effort-fallback-test".into(),
            messages: vec![ModelMessage {
                role: Role::User,
                content: "hi".into(),
                images: Vec::new(),
                tool_call_id: None,
                tool_calls: None,
                responses_reasoning: None,
            }],
            system_prompt: String::new(),
            temperature: 0.7,
            reasoning_effort: "medium".into(),
            stream_include_usage: true,
            timeout_ms: 10_000,
            tools: None,
            tool_choice: None,
            protocol: ApiProtocol::OpenAiResponses,
            chatgpt_auth: None,
            cache_key: None,
            codex_turn_state: None,
        };

        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        let task = tokio::spawn(stream_chat(
            client.clone(),
            make_params(),
            Arc::new(AtomicBool::new(false)),
            tx,
        ));

        // 1. First request sends `medium`; server rejects it saying only `low` and `high` are supported.
        let (mut sock1, _, req1) = read_request(&listener).await;
        assert_eq!(req1["reasoning"]["effort"], "medium");
        let err = r#"{"error":{"message":"Unsupported value: 'medium' for reasoning.effort. Supported values are: 'low' and 'high'."}}"#;
        sock1
            .write_all(
                format!(
                    "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err}",
                    err.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        drop(sock1);

        // 2. Retry rounds UP from `medium` to `high` (closest higher tier).
        let (mut sock2, _, req2) = read_request(&listener).await;
        assert_eq!(req2["reasoning"]["effort"], "high");
        let sse = concat!(
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hello!\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n"
        );
        sock2
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{sse}"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        drop(sock2);

        let mut out = String::new();
        while let Some(ev) = rx.recv().await {
            if let StreamEvent::Delta(d) = ev {
                out.push_str(&d);
            }
        }
        task.await.unwrap();
        assert_eq!(out, "Hello!");

        // 3. Subsequent request for the same model with `medium` goes straight to `high` on try 1.
        let (tx2, mut rx2) = tokio::sync::mpsc::channel(16);
        let task2 = tokio::spawn(stream_chat(
            client,
            make_params(),
            Arc::new(AtomicBool::new(false)),
            tx2,
        ));
        let (mut sock3, _, req3) = read_request(&listener).await;
        assert_eq!(req3["reasoning"]["effort"], "high");
        sock3
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{sse}"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        drop(sock3);
        while rx2.recv().await.is_some() {}
        task2.await.unwrap();
    }

    async fn read_http_request(listener: &TcpListener) -> (tokio::net::TcpStream, String, Value) {
        let mut stream = BufReader::new(listener.accept().await.unwrap().0);
        let mut headers = String::new();
        loop {
            assert_ne!(stream.read_line(&mut headers).await.unwrap(), 0);
            if headers.ends_with("\r\n\r\n") {
                break;
            }
        }
        let lower = headers.to_ascii_lowercase();
        let len = lower
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))
            .and_then(|value| value.trim().parse::<usize>().ok())
            .unwrap_or(0);
        let mut body = vec![0u8; len];
        if len > 0 {
            stream.read_exact(&mut body).await.unwrap();
        }
        let val = if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&body).unwrap()
        };
        (stream.into_inner(), headers, val)
    }

    #[tokio::test]
    async fn anthropic_streaming_preserves_usage_handles_zero_arg_tools_and_omits_cache_key() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let client = build_local_http_client();

        let params = ChatRequestParams {
            api_key: "sk-ant-test".into(),
            base_url: base_url.clone(),
            model: "claude-sonnet-4-5".into(),
            messages: vec![ModelMessage {
                role: Role::User,
                content: "Inspect files".into(),
                images: Vec::new(),
                tool_calls: None,
                tool_call_id: None,
                responses_reasoning: None,
            }],
            system_prompt: "Be helpful".into(),
            temperature: 0.7,
            reasoning_effort: "high".into(),
            stream_include_usage: true,
            timeout_ms: 10_000,
            tools: Some(vec![
                json!({"type":"function","function":{"name":"read","description":"Read","parameters":{"type":"object"}}}),
                json!({"type":"function","function":{"name":"list_dir","description":"List","parameters":{"type":"object"}}}),
            ]),
            tool_choice: Some("auto".into()),
            protocol: ApiProtocol::Anthropic,
            chatgpt_auth: None,
            cache_key: None,
            codex_turn_state: None,
        };

        let (tx, mut rx) = tokio::sync::mpsc::channel(32);
        let (prefix_tx, _prefix_rx) = oneshot::channel();
        let task = tokio::spawn(stream_parent(
            client.clone(),
            params,
            Arc::new(AtomicBool::new(false)),
            tx,
            "chat-cache-key".into(),
            prefix_tx,
        ));

        let (mut sock, headers, body) = read_http_request(&listener).await;
        let lower = headers.to_ascii_lowercase();
        assert!(headers.starts_with("POST /v1/messages "), "{headers}");
        assert!(lower.contains("x-api-key: sk-ant-test"), "{headers}");
        assert!(lower.contains("anthropic-version: 2023-06-01"), "{headers}");
        assert!(!lower.contains("authorization:"), "{headers}");
        assert!(body.get("prompt_cache_key").is_none(), "{body}");
        assert!(
            body["max_tokens"].as_u64().unwrap()
                > body["thinking"]["budget_tokens"].as_u64().unwrap(),
            "{body}"
        );

        let sse = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-sonnet-4-5\",\"usage\":{\"input_tokens\":10,\"cache_read_input_tokens\":5,\"cache_creation_input_tokens\":2,\"output_tokens\":1}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"plan\"}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"read\",\"input\":{}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"a\\\"}\"}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_2\",\"name\":\"list_dir\",\"input\":{}}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":2}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":7}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        );
        sock.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{sse}"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        drop(sock);

        let mut last_usage = None;
        let mut tools = Vec::new();
        let mut thinking = String::new();
        while let Some(ev) = rx.recv().await {
            match ev {
                StreamEvent::Usage(u) => last_usage = Some(u),
                StreamEvent::ToolCall(c) => tools.push(c),
                StreamEvent::Thinking(t) => thinking.push_str(&t),
                StreamEvent::Error(e) | StreamEvent::Incomplete(e) => {
                    panic!("unexpected stream error: {e:?}");
                }
                _ => {}
            }
        }
        task.await.unwrap();

        assert_eq!(thinking, "plan");
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0].name, "read");
        assert_eq!(tools[0].arguments, "{\"path\":\"a\"}");
        assert_eq!(tools[1].name, "list_dir");
        assert_eq!(tools[1].arguments, "{}");
        let usage = last_usage.expect("usage event");
        assert_eq!(usage.prompt_tokens, Some(17));
        assert_eq!(usage.cached_tokens, Some(5));
        assert_eq!(usage.cache_write_tokens, Some(2));
        assert_eq!(usage.completion_tokens, Some(7));
        assert_eq!(usage.total_tokens, Some(24));

        // Verify Anthropic compaction uses /messages and x-api-key.
        let compact_task = tokio::spawn({
            let client = client.clone();
            let base_url = base_url.clone();
            async move {
                run_compaction(
                    &client,
                    &base_url,
                    "sk-ant-test",
                    "claude-sonnet-4-5",
                    &[ModelMessage {
                        role: Role::User,
                        content: "Earlier discussion".into(),
                        images: Vec::new(),
                        tool_calls: None,
                        tool_call_id: None,
                        responses_reasoning: None,
                    }],
                    None,
                    ApiProtocol::Anthropic,
                )
                .await
            }
        });
        let (mut sock_c, headers_c, _) = read_http_request(&listener).await;
        assert!(headers_c.starts_with("POST /v1/messages "), "{headers_c}");
        let body_c = r#"{"id":"msg_1","type":"message","role":"assistant","content":[{"type":"text","text":"Compact summary"}],"stop_reason":"end_turn","usage":{"input_tokens":20,"output_tokens":4}}"#;
        sock_c
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_c}",
                    body_c.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        drop(sock_c);
        let (summary, compact_usage) = compact_task.await.unwrap().unwrap();
        assert_eq!(summary, "Compact summary");
        assert_eq!(compact_usage.unwrap().prompt_tokens, Some(20));

        // Verify Anthropic fetch_models sends x-api-key and anthropic-version.
        let models_task = tokio::spawn(async move {
            fetch_models(
                &client,
                &base_url,
                "sk-ant-test",
                "claude-sonnet-4-5",
                ApiProtocol::Anthropic,
            )
            .await
        });
        let (mut sock_m, headers_m, _) = read_http_request(&listener).await;
        let lower_m = headers_m.to_ascii_lowercase();
        assert!(headers_m.starts_with("GET /v1/models "), "{headers_m}");
        assert!(lower_m.contains("x-api-key: sk-ant-test"), "{headers_m}");
        assert!(
            lower_m.contains("anthropic-version: 2023-06-01"),
            "{headers_m}"
        );
        let body_m = r#"{"data":[{"id":"claude-sonnet-4-5","display_name":"Claude Sonnet 4.5"}]}"#;
        sock_m
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_m}",
                    body_m.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        drop(sock_m);
        let discovered = models_task.await.unwrap();
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].id, "claude-sonnet-4-5");
        assert_eq!(
            discovered[0].metadata.name.as_deref(),
            Some("Claude Sonnet 4.5")
        );
    }

    #[tokio::test]
    async fn gemini_streaming_nonstreaming_parallel_tools_discovery_and_compaction() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1beta", listener.local_addr().unwrap());
        let client = build_local_http_client();

        let params = ChatRequestParams {
            api_key: "gm-test-key".into(),
            base_url: base_url.clone(),
            model: "gemini-2.5-flash".into(),
            messages: vec![ModelMessage {
                role: Role::User,
                content: "Fetch two pages".into(),
                images: Vec::new(),
                tool_calls: None,
                tool_call_id: None,
                responses_reasoning: None,
            }],
            system_prompt: "Research".into(),
            temperature: 0.7,
            reasoning_effort: "medium".into(),
            stream_include_usage: true,
            timeout_ms: 10_000,
            tools: Some(vec![json!({
                "type": "function",
                "function": {
                    "name": "web_fetch",
                    "description": "Fetch",
                    "parameters": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": { "url": { "type": "string" } }
                    }
                }
            })]),
            tool_choice: Some("auto".into()),
            protocol: ApiProtocol::Gemini,
            chatgpt_auth: None,
            cache_key: None,
            codex_turn_state: None,
        };

        let (tx, mut rx) = tokio::sync::mpsc::channel(32);
        let (prefix_tx, _prefix_rx) = oneshot::channel();
        let task = tokio::spawn(stream_parent(
            client.clone(),
            params,
            Arc::new(AtomicBool::new(false)),
            tx,
            "chat-cache-key".into(),
            prefix_tx,
        ));

        let (mut sock, headers, body) = read_http_request(&listener).await;
        let lower = headers.to_ascii_lowercase();
        assert!(
            headers
                .starts_with("POST /v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse "),
            "{headers}"
        );
        assert!(lower.contains("x-goog-api-key: gm-test-key"), "{headers}");
        assert!(!lower.contains("authorization:"), "{headers}");
        assert!(body.get("prompt_cache_key").is_none(), "{body}");
        assert!(
            body["tools"][0]["functionDeclarations"][0]["parameters"]
                .get("additionalProperties")
                .is_none(),
            "{body}"
        );

        // Two parallel calls to the SAME tool with Gemini's normal finishReason=STOP.
        let sse = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"checking\",\"thought\":true},{\"functionCall\":{\"name\":\"web_fetch\",\"args\":{\"url\":\"https://a.example\"}},\"thoughtSignature\":\"sigA\"},{\"functionCall\":{\"name\":\"web_fetch\"}}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":30,\"candidatesTokenCount\":12,\"cachedContentTokenCount\":8,\"thoughtsTokenCount\":5,\"totalTokenCount\":47}}\n\n";
        sock.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{sse}"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        drop(sock);

        let mut tools = Vec::new();
        let mut last_usage = None;
        while let Some(ev) = rx.recv().await {
            match ev {
                StreamEvent::ToolCall(c) => tools.push(c),
                StreamEvent::Usage(u) => last_usage = Some(u),
                StreamEvent::Error(e) | StreamEvent::Incomplete(e) => {
                    panic!("unexpected gemini stream error: {e:?}");
                }
                _ => {}
            }
        }
        task.await.unwrap();

        assert_eq!(tools.len(), 2);
        assert_ne!(tools[0].id, tools[1].id);
        assert_eq!(tools[0].arguments, "{\"url\":\"https://a.example\"}");
        assert_eq!(tools[1].arguments, "{}");
        let usage = last_usage.expect("usage event");
        assert_eq!(usage.prompt_tokens, Some(30));
        assert_eq!(usage.cached_tokens, Some(8));
        assert_eq!(usage.completion_tokens, Some(17));
        assert_eq!(
            usage
                .completion_tokens_details
                .and_then(|d| d.reasoning_tokens),
            Some(5)
        );

        // Verify non-streaming application/json response with usageMetadata succeeds via run_compaction.
        let compact_task = tokio::spawn({
            let client = client.clone();
            let base_url = base_url.clone();
            async move {
                run_compaction(
                    &client,
                    &base_url,
                    "gm-test-key",
                    "gemini-2.5-flash",
                    &[ModelMessage {
                        role: Role::User,
                        content: "Long thread".into(),
                        images: Vec::new(),
                        tool_calls: None,
                        tool_call_id: None,
                        responses_reasoning: None,
                    }],
                    None,
                    ApiProtocol::Gemini,
                )
                .await
            }
        });
        let (mut sock_c, headers_c, _) = read_http_request(&listener).await;
        assert!(
            headers_c
                .starts_with("POST /v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse "),
            "{headers_c}"
        );
        let body_c = r#"{"candidates":[{"content":{"parts":[{"text":"Gemini summary"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":15,"candidatesTokenCount":3,"cachedContentTokenCount":2}}"#;
        sock_c
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_c}",
                    body_c.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        drop(sock_c);
        let (summary, compact_usage) = compact_task.await.unwrap().unwrap();
        assert_eq!(summary, "Gemini summary");
        assert_eq!(compact_usage.unwrap().cached_tokens, Some(2));

        // Verify Gemini fetch_models sends x-goog-api-key and parses displayName + token limits.
        let models_task = tokio::spawn(async move {
            fetch_models(
                &client,
                &base_url,
                "gm-test-key",
                "gemini-2.5-flash",
                ApiProtocol::Gemini,
            )
            .await
        });
        let (mut sock_m, headers_m, _) = read_http_request(&listener).await;
        let lower_m = headers_m.to_ascii_lowercase();
        assert!(headers_m.starts_with("GET /v1beta/models "), "{headers_m}");
        assert!(
            lower_m.contains("x-goog-api-key: gm-test-key"),
            "{headers_m}"
        );
        let body_m = r#"{"models":[
            {"name":"models/embedding-001","displayName":"Embedding","supportedGenerationMethods":["embedContent"]},
            {"name":"models/gemini-2.5-flash","displayName":"Gemini 2.5 Flash","inputTokenLimit":1048576,"outputTokenLimit":65536,"supportedGenerationMethods":["generateContent"]}
        ]}"#;
        sock_m
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_m}",
                    body_m.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        drop(sock_m);
        let discovered = models_task.await.unwrap();
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].id, "gemini-2.5-flash");
        assert_eq!(
            discovered[0].metadata.name.as_deref(),
            Some("Gemini 2.5 Flash")
        );
        assert_eq!(discovered[0].metadata.context_window, Some(1_048_576));
        assert_eq!(discovered[0].metadata.max_tokens, Some(65_536));
    }

    #[tokio::test]
    async fn anthropic_tool_continuation_prediction_book_scout_and_error_handling() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let client = build_local_http_client();

        // 1) Multi-round tool continuation omits thinking (no 400), captures
        // PredictionPrefix, and runs Predictive Typing over /messages.
        let params = ChatRequestParams {
            api_key: "sk-ant-loop".into(),
            base_url: base_url.clone(),
            model: "claude-sonnet-4-5".into(),
            messages: vec![
                ModelMessage {
                    role: Role::User,
                    content: "Read Cargo.toml".into(),
                    images: Vec::new(),
                    tool_calls: None,
                    tool_call_id: None,
                    responses_reasoning: None,
                },
                ModelMessage {
                    role: Role::Assistant,
                    content: "Reading...".into(),
                    images: Vec::new(),
                    tool_calls: Some(vec![crate::compaction::ModelToolCall {
                        id: "toolu_1".into(),
                        call_type: "function".into(),
                        function: crate::compaction::ModelToolFunction {
                            name: "read".into(),
                            arguments: "{\"path\":\"Cargo.toml\"}".into(),
                        },
                    }]),
                    tool_call_id: None,
                    responses_reasoning: None,
                },
                ModelMessage {
                    role: Role::Tool,
                    content: "[package]\nname = \"utter\"".into(),
                    images: Vec::new(),
                    tool_calls: None,
                    tool_call_id: Some("toolu_1".into()),
                    responses_reasoning: None,
                },
            ],
            system_prompt: "Helpful".into(),
            temperature: 0.7,
            reasoning_effort: "high".into(),
            stream_include_usage: true,
            timeout_ms: 10_000,
            tools: Some(vec![
                json!({"type":"function","function":{"name":"read","description":"Read","parameters":{"type":"object"}}}),
            ]),
            tool_choice: Some("auto".into()),
            protocol: ApiProtocol::Anthropic,
            chatgpt_auth: None,
            cache_key: None,
            codex_turn_state: None,
        };
        let (tx, mut rx) = tokio::sync::mpsc::channel(32);
        let (prefix_tx, prefix_rx) = oneshot::channel();
        let task = tokio::spawn(stream_parent(
            client.clone(),
            params,
            Arc::new(AtomicBool::new(false)),
            tx,
            "ant-chat".into(),
            prefix_tx,
        ));
        let (mut sock, headers, body) = read_http_request(&listener).await;
        assert!(headers.starts_with("POST /v1/messages "), "{headers}");
        assert!(body.get("thinking").is_none(), "{body}");
        let sse = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-sonnet-4-5\",\"usage\":{\"input_tokens\":12}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Package is utter.\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":4}}\n\n"
        );
        sock.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{sse}"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        drop(sock);
        let mut reply = String::new();
        while let Some(ev) = rx.recv().await {
            if let StreamEvent::Delta(d) = ev {
                reply.push_str(&d);
            }
        }
        task.await.unwrap();
        assert_eq!(reply, "Package is utter.");

        let prefix = prefix_rx.await.expect("prediction prefix");
        let (_cancel_tx, cancel_rx) = oneshot::channel();
        let pred_task = tokio::spawn(run_ephemeral_turn(
            client.clone(),
            prefix,
            reply,
            "Suggest next user message".into(),
            10_000,
            cancel_rx,
        ));
        let (mut sock_p, headers_p, body_p) = read_http_request(&listener).await;
        let lower_p = headers_p.to_ascii_lowercase();
        assert!(headers_p.starts_with("POST /v1/messages "), "{headers_p}");
        assert!(lower_p.contains("x-api-key: sk-ant-loop"), "{headers_p}");
        let msgs_p = body_p["messages"].as_array().unwrap();
        assert_eq!(msgs_p.last().unwrap()["role"], "user");
        assert_eq!(msgs_p[msgs_p.len() - 2]["role"], "assistant");
        let pred_sse = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":20,\"cache_read_input_tokens\":10}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Run the tests\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":3}}\n\n"
        );
        sock_p
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{pred_sse}"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        drop(sock_p);
        let pred = pred_task.await.unwrap();
        assert_eq!(pred.stop_reason, "stop");
        assert_eq!(pred.reply, "Run the tests");
        assert_eq!(pred.usage.as_ref().and_then(|u| u.cached_tokens), Some(10));

        // 2) Turn-specific thinking 400 retries with clamped max_tokens and does NOT poison reasoning cache.
        let model_temp = "claude-retry-guard-test";
        let params_retry = ChatRequestParams {
            api_key: "sk-ant-loop".into(),
            base_url: base_url.clone(),
            model: model_temp.into(),
            messages: vec![ModelMessage {
                role: Role::User,
                content: "Explain".into(),
                images: Vec::new(),
                tool_calls: None,
                tool_call_id: None,
                responses_reasoning: None,
            }],
            system_prompt: String::new(),
            temperature: 0.7,
            reasoning_effort: "xhigh".into(),
            stream_include_usage: true,
            timeout_ms: 10_000,
            tools: None,
            tool_choice: None,
            protocol: ApiProtocol::Anthropic,
            chatgpt_auth: None,
            cache_key: None,
            codex_turn_state: None,
        };
        let (tx_r, mut rx_r) = tokio::sync::mpsc::channel(16);
        let task_r = tokio::spawn(stream_chat(
            client.clone(),
            params_retry,
            Arc::new(AtomicBool::new(false)),
            tx_r,
        ));
        let (mut sock_r1, _, body_r1) = read_http_request(&listener).await;
        assert!(body_r1.get("thinking").is_some());
        assert!(body_r1["max_tokens"].as_u64().unwrap() > 8192);
        let err_r1 = r#"{"error":{"type":"invalid_request_error","message":"thinking.budget_tokens exceeds limit for this turn"}}"#;
        sock_r1
            .write_all(
                format!(
                    "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err_r1}",
                    err_r1.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        drop(sock_r1);

        let (mut sock_r2, _, body_r2) = read_http_request(&listener).await;
        assert!(body_r2.get("thinking").is_none(), "{body_r2}");
        assert_eq!(body_r2["max_tokens"], 8192);
        let mid_err_sse = concat!(
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Partial\"}}\n\n",
            "event: error\n",
            "data: {\"type\":\"error\",\"error\":{\"message\":\"overloaded\"}}\n\n"
        );
        sock_r2
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{mid_err_sse}"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        drop(sock_r2);
        let mut saw_incomplete = false;
        while let Some(ev) = rx_r.recv().await {
            if matches!(ev, StreamEvent::Incomplete(Notice::Provider { .. })) {
                saw_incomplete = true;
            }
        }
        task_r.await.unwrap();
        assert!(
            saw_incomplete,
            "mid-stream error after partial text should emit Incomplete"
        );
        assert!(
            crate::model_filter::supports_reasoning_effort(&base_url, model_temp),
            "turn-specific thinking error must not poison NO_REASONING_CACHE"
        );

        // 3) Book Scout works over Anthropic /messages.
        let scout_task = tokio::spawn({
            let client = client.clone();
            let base_url = base_url.clone();
            async move {
                run_book_scout(
                    &client,
                    &base_url,
                    "sk-ant-loop",
                    "claude-sonnet-4-5",
                    "Ch 1: Intro\nCh 2: Details",
                    "Find details",
                    ApiProtocol::Anthropic,
                )
                .await
            }
        });
        let (mut sock_s, headers_s, _) = read_http_request(&listener).await;
        assert!(headers_s.starts_with("POST /v1/messages "), "{headers_s}");
        let body_s = r#"{"id":"m","type":"message","role":"assistant","content":[{"type":"text","text":"{\"scope\":\"chapters\",\"chapterIndices\":[2]}"}],"stop_reason":"end_turn","usage":{"input_tokens":10,"output_tokens":5}}"#;
        sock_s
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_s}",
                    body_s.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        drop(sock_s);
        let scout = scout_task.await.unwrap();
        assert!(!scout.fallback);
        assert_eq!(scout.chapter_indices, vec![2]);
    }

    #[tokio::test]
    async fn gemini_tool_roundtrip_prediction_book_scout_and_error_fallbacks() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1beta", listener.local_addr().unwrap());
        let client = build_local_http_client();

        // 1) Gemini turn with includeThoughts 400 fallback -> emits clean call_id + signature ->
        // Round 2 re-emits thoughtSignature on outer Part -> PredictionPrefix runs Predictive Typing.
        let params1 = ChatRequestParams {
            api_key: "gm-key".into(),
            base_url: base_url.clone(),
            model: "gemini-2.5-pro".into(),
            messages: vec![ModelMessage {
                role: Role::User,
                content: "Check status".into(),
                images: Vec::new(),
                tool_calls: None,
                tool_call_id: None,
                responses_reasoning: None,
            }],
            system_prompt: "Agent".into(),
            temperature: 0.5,
            reasoning_effort: "high".into(),
            stream_include_usage: true,
            timeout_ms: 10_000,
            tools: Some(vec![json!({
                "type": "function",
                "function": {
                    "name": "status",
                    "description": "Status",
                    "parameters": { "type": "object", "properties": {} }
                }
            })]),
            tool_choice: Some("auto".into()),
            protocol: ApiProtocol::Gemini,
            chatgpt_auth: None,
            cache_key: None,
            codex_turn_state: None,
        };
        let (tx1, mut rx1) = tokio::sync::mpsc::channel(16);
        let t1 = tokio::spawn(stream_chat(
            client.clone(),
            params1,
            Arc::new(AtomicBool::new(false)),
            tx1,
        ));
        let (mut s1a, _, b1a) = read_http_request(&listener).await;
        assert_eq!(
            b1a["generationConfig"]["thinkingConfig"]["includeThoughts"],
            true
        );
        // Simulate endpoint rejecting only includeThoughts with array-wrapped Gemini error.
        let err_inc = r#"[{"error":{"code":400,"message":"Unknown name \"includeThoughts\" in thinkingConfig"}}]"#;
        s1a.write_all(
            format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err_inc}",
                err_inc.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        drop(s1a);

        let (mut s1b, _, b1b) = read_http_request(&listener).await;
        assert!(
            b1b["generationConfig"]["thinkingConfig"]
                .get("includeThoughts")
                .is_none()
        );
        assert_eq!(
            b1b["generationConfig"]["thinkingConfig"]["thinkingBudget"],
            8192
        );
        let sse1 = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"functionCall\":{\"name\":\"status\",\"args\":{}},\"thoughtSignature\":\"opaque_sig_99\"}]},\"finishReason\":\"STOP\"}]}\n\n";
        s1b.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{sse1}"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        drop(s1b);

        let mut call = None;
        while let Some(ev) = rx1.recv().await {
            if let StreamEvent::ToolCall(c) = ev {
                call = Some(c);
            }
        }
        t1.await.unwrap();
        let call = call.expect("gemini tool call");
        assert!(call.id.starts_with("call_") && call.id.len() <= 40);
        assert!(
            call.id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        );

        // Round 2 sends tool result back to Gemini, verifies thoughtSignature is re-attached,
        // and runs Predictive Typing on the captured PredictionPrefix.
        let params2 = ChatRequestParams {
            api_key: "gm-key".into(),
            base_url: base_url.clone(),
            model: "gemini-2.5-pro".into(),
            messages: vec![
                ModelMessage {
                    role: Role::User,
                    content: "Check status".into(),
                    images: Vec::new(),
                    tool_calls: None,
                    tool_call_id: None,
                    responses_reasoning: None,
                },
                ModelMessage {
                    role: Role::Assistant,
                    content: String::new(),
                    images: Vec::new(),
                    tool_calls: Some(vec![crate::compaction::ModelToolCall {
                        id: call.id.clone(),
                        call_type: "function".into(),
                        function: crate::compaction::ModelToolFunction {
                            name: call.name.clone(),
                            arguments: call.arguments.clone(),
                        },
                    }]),
                    tool_call_id: None,
                    responses_reasoning: None,
                },
                ModelMessage {
                    role: Role::Tool,
                    content: "clean".into(),
                    images: Vec::new(),
                    tool_calls: None,
                    tool_call_id: Some(call.id.clone()),
                    responses_reasoning: None,
                },
            ],
            system_prompt: "Agent".into(),
            temperature: 0.5,
            reasoning_effort: String::new(),
            stream_include_usage: true,
            timeout_ms: 10_000,
            tools: None,
            tool_choice: None,
            protocol: ApiProtocol::Gemini,
            chatgpt_auth: None,
            cache_key: None,
            codex_turn_state: None,
        };
        let (tx2, mut rx2) = tokio::sync::mpsc::channel(16);
        let (prefix_tx, prefix_rx) = oneshot::channel();
        let t2 = tokio::spawn(stream_parent(
            client.clone(),
            params2,
            Arc::new(AtomicBool::new(false)),
            tx2,
            "gm-chat".into(),
            prefix_tx,
        ));
        let (mut s2, _, b2) = read_http_request(&listener).await;
        assert_eq!(
            b2["contents"][1]["parts"][0]["thoughtSignature"],
            "opaque_sig_99"
        );
        assert_eq!(
            b2["contents"][2]["parts"][0]["functionResponse"]["name"],
            "status"
        );
        let sse2 = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"All green.\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":20,\"candidatesTokenCount\":5}}\n\n";
        s2.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{sse2}"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        drop(s2);
        while rx2.recv().await.is_some() {}
        t2.await.unwrap();

        let prefix = prefix_rx.await.expect("gemini prediction prefix");
        let (_cancel_tx, cancel_rx) = oneshot::channel();
        let pred_task = tokio::spawn(run_ephemeral_turn(
            client.clone(),
            prefix,
            "All green.".into(),
            "Predict next".into(),
            10_000,
            cancel_rx,
        ));
        let (mut sp, headers_p, bp) = read_http_request(&listener).await;
        assert!(
            headers_p
                .to_ascii_lowercase()
                .contains("x-goog-api-key: gm-key")
        );
        let contents_p = bp["contents"].as_array().unwrap();
        assert_eq!(contents_p.last().unwrap()["role"], "user");
        assert_eq!(contents_p[contents_p.len() - 2]["role"], "model");
        let sse_p = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Deploy now\"}]},\"finishReason\":\"STOP\"}]}\n\n";
        sp.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{sse_p}"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        drop(sp);
        let pred = pred_task.await.unwrap();
        assert_eq!(pred.stop_reason, "stop");
        assert_eq!(pred.reply, "Deploy now");

        // 2) Array-wrapped Gemini HTTP 400 surfaces clean error message.
        let params_err = ChatRequestParams {
            api_key: "bad-key".into(),
            base_url: base_url.clone(),
            model: "gemini-2.5-pro".into(),
            messages: vec![ModelMessage {
                role: Role::User,
                content: "Hi".into(),
                images: Vec::new(),
                tool_calls: None,
                tool_call_id: None,
                responses_reasoning: None,
            }],
            system_prompt: String::new(),
            temperature: 0.5,
            reasoning_effort: String::new(),
            stream_include_usage: true,
            timeout_ms: 10_000,
            tools: None,
            tool_choice: None,
            protocol: ApiProtocol::Gemini,
            chatgpt_auth: None,
            cache_key: None,
            codex_turn_state: None,
        };
        let (tx_e, mut rx_e) = tokio::sync::mpsc::channel(8);
        let te = tokio::spawn(stream_chat(
            client.clone(),
            params_err,
            Arc::new(AtomicBool::new(false)),
            tx_e,
        ));
        let (mut se, _, _) = read_http_request(&listener).await;
        let err_body = r#"[{"error":{"code":400,"message":"API key not valid."}}]"#;
        se.write_all(
            format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err_body}",
                err_body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        drop(se);
        let mut detail = None;
        while let Some(ev) = rx_e.recv().await {
            if let StreamEvent::Error(Notice::Provider { detail: d, .. }) = ev {
                detail = Some(d);
            }
        }
        te.await.unwrap();
        assert_eq!(detail.as_deref(), Some("API key not valid."));

        // 3) Book Scout works over Gemini.
        let scout_task = tokio::spawn({
            let client = client.clone();
            let base_url = base_url.clone();
            async move {
                run_book_scout(
                    &client,
                    &base_url,
                    "gm-key",
                    "gemini-2.5-flash",
                    "Ch 1: Start\nCh 3: End",
                    "Find ending",
                    ApiProtocol::Gemini,
                )
                .await
            }
        });
        let (mut ss, _, _) = read_http_request(&listener).await;
        let body_s = r#"{"candidates":[{"content":{"parts":[{"text":"{\"scope\":\"chapters\",\"chapterIndices\":[3]}"}]},"finishReason":"STOP"}]}"#;
        ss.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_s}",
                body_s.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        drop(ss);
        let scout = scout_task.await.unwrap();
        assert!(!scout.fallback);
        assert_eq!(scout.chapter_indices, vec![3]);
    }

    #[tokio::test]
    async fn gemini_and_anthropic_retry_unsupported_temperature_and_gemini_tolerates_unspecified_finish()
     {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1beta", listener.local_addr().unwrap());
        let client = build_local_http_client();

        // 1) Gemini rejects generationConfig.temperature with 400 -> retries without it,
        // caches the rejection, and streams FINISH_REASON_UNSPECIFIED followed by STOP cleanly.
        let make_gemini = |model: &str| ChatRequestParams {
            api_key: "gm-key".into(),
            base_url: base_url.clone(),
            model: model.into(),
            messages: vec![ModelMessage {
                role: Role::User,
                content: "Say hello".into(),
                images: Vec::new(),
                tool_calls: None,
                tool_call_id: None,
                responses_reasoning: None,
            }],
            system_prompt: String::new(),
            temperature: 0.7,
            reasoning_effort: String::new(),
            stream_include_usage: true,
            timeout_ms: 10_000,
            tools: None,
            tool_choice: None,
            protocol: ApiProtocol::Gemini,
            chatgpt_auth: None,
            cache_key: None,
            codex_turn_state: None,
        };
        let (tx1, mut rx1) = tokio::sync::mpsc::channel(16);
        let t1 = tokio::spawn(stream_chat(
            client.clone(),
            make_gemini("models/gemini-no-temp-e2e"),
            Arc::new(AtomicBool::new(false)),
            tx1,
        ));
        let (mut s1a, _, b1a) = read_http_request(&listener).await;
        assert!(
            b1a["generationConfig"].get("temperature").is_some(),
            "{b1a}"
        );
        let err_temp =
            r#"[{"error":{"code":400,"message":"temperature is not supported for this model"}}]"#;
        s1a.write_all(
            format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err_temp}",
                err_temp.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        drop(s1a);

        let (mut s1b, _, b1b) = read_http_request(&listener).await;
        assert!(
            b1b["generationConfig"].get("temperature").is_none(),
            "{b1b}"
        );
        let sse = concat!(
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Hel\"}]},\"finishReason\":\"FINISH_REASON_UNSPECIFIED\"}]}\n\n",
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"lo\"}]},\"finishReason\":\"STOP\"}]}\n\n"
        );
        s1b.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{sse}"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        drop(s1b);

        let mut text = String::new();
        while let Some(ev) = rx1.recv().await {
            match ev {
                StreamEvent::Delta(d) => text.push_str(&d),
                StreamEvent::Error(e) | StreamEvent::Incomplete(e) => {
                    panic!("unexpected gemini error: {e:?}");
                }
                _ => {}
            }
        }
        t1.await.unwrap();
        assert_eq!(text, "Hello");

        // Second Gemini request (unprefixed) immediately omits temperature via cache.
        let (tx2, mut rx2) = tokio::sync::mpsc::channel(16);
        let t2 = tokio::spawn(stream_chat(
            client.clone(),
            make_gemini("gemini-no-temp-e2e"),
            Arc::new(AtomicBool::new(false)),
            tx2,
        ));
        let (mut s2, _, b2) = read_http_request(&listener).await;
        assert!(b2["generationConfig"].get("temperature").is_none(), "{b2}");
        let sse2 = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Again\"}]},\"finishReason\":\"STOP\"}]}\n\n";
        s2.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{sse2}"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        drop(s2);
        while rx2.recv().await.is_some() {}
        t2.await.unwrap();

        // 2) Anthropic rejects temperature with 400 -> retries without it and remembers on turn 2.
        let make_anthropic = || ChatRequestParams {
            api_key: "sk-ant".into(),
            base_url: base_url.clone(),
            model: "claude-no-temp-e2e".into(),
            messages: vec![ModelMessage {
                role: Role::User,
                content: "Ping".into(),
                images: Vec::new(),
                tool_calls: None,
                tool_call_id: None,
                responses_reasoning: None,
            }],
            system_prompt: String::new(),
            temperature: 0.7,
            reasoning_effort: String::new(),
            stream_include_usage: true,
            timeout_ms: 10_000,
            tools: None,
            tool_choice: None,
            protocol: ApiProtocol::Anthropic,
            chatgpt_auth: None,
            cache_key: None,
            codex_turn_state: None,
        };
        let (tx3, mut rx3) = tokio::sync::mpsc::channel(16);
        let t3 = tokio::spawn(stream_chat(
            client.clone(),
            make_anthropic(),
            Arc::new(AtomicBool::new(false)),
            tx3,
        ));
        let (mut s3a, _, b3a) = read_http_request(&listener).await;
        assert!(b3a.get("temperature").is_some(), "{b3a}");
        let err_ant = r#"{"error":{"type":"invalid_request_error","message":"temperature is not supported for this model"}}"#;
        s3a.write_all(
            format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err_ant}",
                err_ant.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        drop(s3a);

        let (mut s3b, _, b3b) = read_http_request(&listener).await;
        assert!(b3b.get("temperature").is_none(), "{b3b}");
        let ant_sse = concat!(
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Pong\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n"
        );
        s3b.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{ant_sse}"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        drop(s3b);
        while rx3.recv().await.is_some() {}
        t3.await.unwrap();

        let (tx4, mut rx4) = tokio::sync::mpsc::channel(16);
        let t4 = tokio::spawn(stream_chat(
            client.clone(),
            make_anthropic(),
            Arc::new(AtomicBool::new(false)),
            tx4,
        ));
        let (mut s4, _, b4) = read_http_request(&listener).await;
        assert!(b4.get("temperature").is_none(), "{b4}");
        s4.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{ant_sse}"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        drop(s4);
        while rx4.recv().await.is_some() {}
        t4.await.unwrap();
    }

    #[tokio::test]
    async fn responses_api_sends_codex_affinity_without_predictions_and_replays_encrypted_reasoning()
     {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let client = build_local_http_client();

        // Round 1: `stream_chat` (no Predictive Typing snapshot) still sends
        // `prompt_cache_key`, `session_id`, `conversation_id`, and `include`.
        let params1 = ChatRequestParams {
            api_key: "oauth-tok".into(),
            base_url: base_url.clone(),
            model: "gpt-6.3-astra".into(),
            messages: vec![ModelMessage {
                role: Role::User,
                content: "Inspect Cargo.toml".into(),
                images: Vec::new(),
                tool_call_id: None,
                tool_calls: None,
                responses_reasoning: None,
            }],
            system_prompt: "Stable system prefix".into(),
            temperature: 0.7,
            reasoning_effort: "high".into(),
            stream_include_usage: true,
            timeout_ms: 10_000,
            tools: Some(vec![json!({
                "type": "function",
                "function": {
                    "name": "read_file",
                    "description": "Read a file",
                    "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}
                }
            })]),
            tool_choice: Some("auto".into()),
            protocol: ApiProtocol::OpenAiResponses,
            chatgpt_auth: None,
            cache_key: Some("chat-99".into()),
            codex_turn_state: None,
        };
        let (tx1, mut rx1) = tokio::sync::mpsc::channel(32);
        let t1 = tokio::spawn(stream_chat(
            client.clone(),
            params1,
            Arc::new(AtomicBool::new(false)),
            tx1,
        ));

        let (mut s1, h1, b1) = read_http_request(&listener).await;
        let h1_lower = h1.to_ascii_lowercase();
        assert!(h1_lower.contains("session_id: chat-99\r\n"), "{h1_lower}");
        assert!(
            h1_lower.contains("conversation_id: chat-99\r\n"),
            "{h1_lower}"
        );
        assert!(
            h1_lower.contains("x-prompt-cache-key: chat-99\r\n"),
            "{h1_lower}"
        );
        assert_eq!(b1["prompt_cache_key"], "chat-99");
        assert_eq!(b1["include"], json!(["reasoning.encrypted_content"]));

        // Return reasoning item in both `output_item.done` and `response.completed` to verify dedup.
        let sse1 = concat!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nx-codex-turn-state: ts_round_1\r\nConnection: close\r\n\r\n",
            "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"reasoning\",\"id\":\"rs_abc\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"Check file\"}],\"encrypted_content\":\"SECRET_ENCRYPTED_BLOB\"}}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"Cargo.toml\\\"}\"}}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[{\"type\":\"reasoning\",\"id\":\"rs_abc\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"Check file\"}],\"encrypted_content\":\"SECRET_ENCRYPTED_BLOB\"}],\"usage\":{\"input_tokens\":100,\"output_tokens\":20,\"total_tokens\":120}}}\n\n"
        );
        s1.write_all(sse1.as_bytes()).await.unwrap();
        drop(s1);

        let mut captured_turn_state = None;
        let mut captured_reasoning = None;
        let mut captured_calls = Vec::new();
        while let Some(ev) = rx1.recv().await {
            match ev {
                StreamEvent::CodexTurnState(ts) => captured_turn_state = Some(ts),
                StreamEvent::ReasoningItems(items) => captured_reasoning = Some(items),
                StreamEvent::ToolCall(c) => captured_calls.push(c),
                StreamEvent::Error(e) | StreamEvent::Incomplete(e) => {
                    panic!("unexpected error: {e:?}")
                }
                _ => {}
            }
        }
        t1.await.unwrap();

        assert_eq!(captured_turn_state.as_deref(), Some("ts_round_1"));
        let reasoning_items = captured_reasoning.expect("encrypted reasoning items");
        assert_eq!(reasoning_items.0.len(), 1);
        let debug_str = format!("{reasoning_items:?}");
        assert!(
            !debug_str.contains("SECRET_ENCRYPTED_BLOB"),
            "Debug must redact encrypted reasoning: {debug_str}"
        );
        assert_eq!(captured_calls.len(), 1);

        // Round 2: replays encrypted reasoning before function_call and echoes `x-codex-turn-state`.
        let params2 = ChatRequestParams {
            api_key: "oauth-tok".into(),
            base_url: base_url.clone(),
            model: "gpt-6.3-astra".into(),
            messages: vec![
                ModelMessage {
                    role: Role::User,
                    content: "Inspect Cargo.toml".into(),
                    images: Vec::new(),
                    tool_call_id: None,
                    tool_calls: None,
                    responses_reasoning: None,
                },
                ModelMessage {
                    role: Role::Assistant,
                    content: String::new(),
                    images: Vec::new(),
                    tool_call_id: None,
                    tool_calls: Some(vec![crate::compaction::ModelToolCall {
                        id: "call_1".into(),
                        call_type: "function".into(),
                        function: crate::compaction::ModelToolFunction {
                            name: "read_file".into(),
                            arguments: "{\"path\":\"Cargo.toml\"}".into(),
                        },
                    }]),
                    responses_reasoning: Some(reasoning_items),
                },
                ModelMessage {
                    role: Role::Tool,
                    content: "[package]\nname = \"utter\"".into(),
                    images: Vec::new(),
                    tool_call_id: Some("call_1".into()),
                    tool_calls: None,
                    responses_reasoning: None,
                },
            ],
            system_prompt: "Stable system prefix".into(),
            temperature: 0.7,
            reasoning_effort: "high".into(),
            stream_include_usage: true,
            timeout_ms: 10_000,
            tools: Some(vec![json!({
                "type": "function",
                "function": {
                    "name": "read_file",
                    "description": "Read a file",
                    "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}
                }
            })]),
            tool_choice: Some("auto".into()),
            protocol: ApiProtocol::OpenAiResponses,
            chatgpt_auth: None,
            cache_key: Some("chat-99".into()),
            codex_turn_state: captured_turn_state,
        };
        let (tx2, mut rx2) = tokio::sync::mpsc::channel(32);
        let t2 = tokio::spawn(stream_chat(
            client,
            params2,
            Arc::new(AtomicBool::new(false)),
            tx2,
        ));

        let (mut s2, h2, b2) = read_http_request(&listener).await;
        let h2_lower = h2.to_ascii_lowercase();
        assert!(h2_lower.contains("session_id: chat-99\r\n"), "{h2_lower}");
        assert!(
            h2_lower.contains("conversation_id: chat-99\r\n"),
            "{h2_lower}"
        );
        assert!(
            h2_lower.contains("x-codex-turn-state: ts_round_1\r\n"),
            "{h2_lower}"
        );
        let input2 = b2["input"].as_array().unwrap();
        assert_eq!(input2.len(), 4, "{input2:?}");
        assert_eq!(input2[0]["role"], "user");
        assert_eq!(input2[1]["type"], "reasoning");
        assert_eq!(input2[1]["id"], "rs_abc");
        assert_eq!(input2[1]["encrypted_content"], "SECRET_ENCRYPTED_BLOB");
        assert_eq!(input2[2]["type"], "function_call");
        assert_eq!(input2[3]["type"], "function_call_output");

        let sse2 = concat!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"All good.\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":140,\"input_tokens_details\":{\"cached_tokens\":100},\"output_tokens\":5,\"total_tokens\":145}}}\n\n"
        );
        s2.write_all(sse2.as_bytes()).await.unwrap();
        drop(s2);

        let mut text = String::new();
        while let Some(ev) = rx2.recv().await {
            if let StreamEvent::Delta(d) = ev {
                text.push_str(&d);
            }
        }
        t2.await.unwrap();
        assert_eq!(text, "All good.");
    }

    #[tokio::test]
    async fn responses_api_falls_back_on_rejected_include_and_stale_replayed_reasoning() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let client = build_local_http_client();

        // 1) Proxy rejects `include: ["reasoning.encrypted_content"]` -> retries without it and remembers.
        let make_params = |model: &str, replayed: Option<ReasoningItems>| ChatRequestParams {
            api_key: "tok".into(),
            base_url: base_url.clone(),
            model: model.into(),
            messages: vec![
                ModelMessage {
                    role: Role::User,
                    content: "Hi".into(),
                    images: Vec::new(),
                    tool_call_id: None,
                    tool_calls: None,
                    responses_reasoning: None,
                },
                ModelMessage {
                    role: Role::Assistant,
                    content: "Hello".into(),
                    images: Vec::new(),
                    tool_call_id: None,
                    tool_calls: None,
                    responses_reasoning: replayed,
                },
                ModelMessage {
                    role: Role::User,
                    content: "Next".into(),
                    images: Vec::new(),
                    tool_call_id: None,
                    tool_calls: None,
                    responses_reasoning: None,
                },
            ],
            system_prompt: "Sys".into(),
            temperature: 0.5,
            reasoning_effort: "high".into(),
            stream_include_usage: true,
            timeout_ms: 10_000,
            tools: None,
            tool_choice: None,
            protocol: ApiProtocol::OpenAiResponses,
            chatgpt_auth: None,
            cache_key: Some("c1".into()),
            codex_turn_state: None,
        };

        let (tx1, mut rx1) = tokio::sync::mpsc::channel(16);
        let t1 = tokio::spawn(stream_chat(
            client.clone(),
            make_params("strict-no-include-model", None),
            Arc::new(AtomicBool::new(false)),
            tx1,
        ));
        let (mut s1a, _, b1a) = read_http_request(&listener).await;
        assert_eq!(b1a["include"], json!(["reasoning.encrypted_content"]));
        let err_inc = r#"{"error":{"message":"Unknown parameter: 'include'"}}"#;
        s1a.write_all(
            format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err_inc}",
                err_inc.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        drop(s1a);

        let (mut s1b, _, b1b) = read_http_request(&listener).await;
        assert!(b1b.get("include").is_none(), "{b1b}");
        assert_eq!(b1b["reasoning"]["effort"], "high");
        let ok_sse = concat!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"OK\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n"
        );
        s1b.write_all(ok_sse.as_bytes()).await.unwrap();
        drop(s1b);
        while rx1.recv().await.is_some() {}
        t1.await.unwrap();
        assert!(!supports_encrypted_reasoning(
            &base_url,
            "strict-no-include-model"
        ));

        // 2) Stale replayed reasoning item rejected -> stripped from input while keeping `reasoning.effort` intact.
        let stale = ReasoningItems(vec![json!({
            "type": "reasoning",
            "id": "rs_stale",
            "summary": [],
            "encrypted_content": "stale_blob"
        })]);
        let (tx2, mut rx2) = tokio::sync::mpsc::channel(16);
        let t2 = tokio::spawn(stream_chat(
            client,
            make_params("model-with-stale-reasoning", Some(stale)),
            Arc::new(AtomicBool::new(false)),
            tx2,
        ));
        let (mut s2a, _, b2a) = read_http_request(&listener).await;
        assert!(
            b2a["input"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["type"] == "reasoning")
        );
        let err_stale = r#"{"error":{"message":"Invalid reasoning item 'rs_stale' in input"}}"#;
        s2a.write_all(
            format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err_stale}",
                err_stale.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        drop(s2a);

        let (mut s2b, _, b2b) = read_http_request(&listener).await;
        assert!(
            !b2b["input"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["type"] == "reasoning"),
            "{b2b}"
        );
        assert_eq!(b2b["reasoning"]["effort"], "high");
        s2b.write_all(ok_sse.as_bytes()).await.unwrap();
        drop(s2b);
        while rx2.recv().await.is_some() {}
        t2.await.unwrap();
        assert!(crate::model_filter::supports_reasoning_effort(
            &base_url,
            "model-with-stale-reasoning"
        ));
    }

    #[tokio::test]
    async fn anthropic_retries_without_cache_control_on_400_and_remembers_model() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let client = build_local_http_client();
        let model = "claude-proxy-no-cache-test";

        let params = ChatRequestParams {
            api_key: "sk-ant".into(),
            base_url: base_url.clone(),
            model: model.into(),
            messages: vec![ModelMessage {
                role: Role::User,
                content: "hello".into(),
                images: Vec::new(),
                tool_calls: None,
                tool_call_id: None,
                responses_reasoning: None,
            }],
            system_prompt: "Be concise".into(),
            temperature: 0.7,
            reasoning_effort: String::new(),
            stream_include_usage: true,
            timeout_ms: 10_000,
            tools: None,
            tool_choice: None,
            protocol: ApiProtocol::Anthropic,
            chatgpt_auth: None,
            cache_key: None,
            codex_turn_state: None,
        };

        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        let task = tokio::spawn(stream_chat(
            client,
            params,
            Arc::new(AtomicBool::new(false)),
            tx,
        ));

        let (mut s1, _, b1) = read_http_request(&listener).await;
        assert_eq!(b1["system"][0]["cache_control"]["type"], "ephemeral");
        let err = r#"{"error":{"message":"Unknown field cache_control"}}"#;
        s1.write_all(
            format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err}",
                err.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        drop(s1);

        let (mut s2, _, b2) = read_http_request(&listener).await;
        assert_eq!(b2["system"], "Be concise");
        assert!(
            b2["messages"][0]["content"][0]
                .get("cache_control")
                .is_none()
        );
        let sse = concat!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\n",
        );
        s2.write_all(sse.as_bytes()).await.unwrap();
        drop(s2);

        let mut text = String::new();
        while let Some(ev) = rx.recv().await {
            if let StreamEvent::Delta(d) = ev {
                text.push_str(&d);
            }
        }
        task.await.unwrap();
        assert_eq!(text, "ok");
        assert!(!crate::model_filter::supports_anthropic_prompt_cache(
            &base_url, model
        ));
    }

    async fn read_ws_client_frame(sock: &mut tokio::net::TcpStream) -> Value {
        let mut hdr = [0u8; 2];
        sock.read_exact(&mut hdr).await.unwrap();
        assert_eq!(hdr[0] & 0x0F, 0x1, "expected text frame");
        assert_ne!(hdr[1] & 0x80, 0, "client frame must be masked");
        let len7 = (hdr[1] & 0x7F) as usize;
        let len = if len7 < 126 {
            len7
        } else if len7 == 126 {
            let mut ext = [0u8; 2];
            sock.read_exact(&mut ext).await.unwrap();
            u16::from_be_bytes(ext) as usize
        } else {
            let mut ext = [0u8; 8];
            sock.read_exact(&mut ext).await.unwrap();
            u64::from_be_bytes(ext) as usize
        };
        let mut mask = [0u8; 4];
        sock.read_exact(&mut mask).await.unwrap();
        let mut payload = vec![0u8; len];
        sock.read_exact(&mut payload).await.unwrap();
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
        serde_json::from_slice(&payload).unwrap()
    }

    async fn write_ws_server_text(sock: &mut tokio::net::TcpStream, text: &str) {
        let bytes = text.as_bytes();
        let mut frame = Vec::with_capacity(bytes.len() + 10);
        frame.push(0x81);
        if bytes.len() < 126 {
            frame.push(bytes.len() as u8);
        } else {
            frame.push(126);
            frame.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
        }
        frame.extend_from_slice(bytes);
        sock.write_all(&frame).await.unwrap();
        sock.flush().await.unwrap();
    }

    async fn accept_ws_upgrade(listener: &TcpListener) -> (tokio::net::TcpStream, String) {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let mut tmp = [0u8; 2048];
        while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = sock.read(&mut tmp).await.unwrap();
            assert!(n > 0);
            buf.extend_from_slice(&tmp[..n]);
        }
        let req = String::from_utf8(buf).unwrap();
        let key = req
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.eq_ignore_ascii_case("sec-websocket-key")
                    .then(|| v.trim().to_string())
            })
            .expect("missing Sec-WebSocket-Key");
        // Compute RFC 6455 Sec-WebSocket-Accept using responses_ws helper.
        let accept = responses_ws::expected_ws_accept_for_test(&key);
        let resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\nx-codex-turn-state: ws-ts-1\r\n\r\n"
        );
        sock.write_all(resp.as_bytes()).await.unwrap();
        sock.flush().await.unwrap();
        (sock, req)
    }

    #[tokio::test]
    async fn responses_ws_chains_previous_response_id_delta_and_falls_back_to_sse() {
        // 1) Two turns over a reused WebSocket: Turn 2 sends previous_response_id + delta only.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ws_base = format!("ws://{}/codex", listener.local_addr().unwrap());
        let client = build_local_http_client();
        let chat_key = format!("ws-chat-{}", uuid::Uuid::new_v4());

        let make_params = |messages: Vec<ModelMessage>| ChatRequestParams {
            api_key: "oauth-ws-token".into(),
            base_url: ws_base.clone(),
            model: "gpt-6.3-astra".into(),
            messages,
            system_prompt: "Be helpful.".into(),
            temperature: 0.7,
            reasoning_effort: "high".into(),
            stream_include_usage: true,
            timeout_ms: 10_000,
            tools: None,
            tool_choice: None,
            protocol: ApiProtocol::OpenAiResponses,
            chatgpt_auth: None,
            cache_key: Some(chat_key.clone()),
            codex_turn_state: None,
        };

        let server = tokio::spawn(async move {
            let (mut sock, headers) = accept_ws_upgrade(&listener).await;
            assert!(headers.starts_with("GET /codex/responses HTTP/1.1"));
            assert!(headers.to_ascii_lowercase().contains("session_id:"));

            // Turn 1: full input, no previous_response_id
            let f1 = read_ws_client_frame(&mut sock).await;
            assert_eq!(f1["type"], "response.create");
            assert!(f1.get("previous_response_id").is_none(), "{f1}");
            assert_eq!(f1["input"].as_array().unwrap().len(), 1);
            write_ws_server_text(
                &mut sock,
                r#"{"type":"response.created","response":{"id":"resp_turn1","model":"gpt-6.3-astra"}}"#,
            )
            .await;
            write_ws_server_text(
                &mut sock,
                r#"{"type":"response.output_text.delta","delta":"Hello!"}"#,
            )
            .await;
            write_ws_server_text(
                &mut sock,
                r#"{"type":"response.completed","response":{"id":"resp_turn1","status":"completed","usage":{"input_tokens":50,"output_tokens":5}}}"#,
            )
            .await;

            // Turn 2 on SAME socket: sends previous_response_id + ONLY the new user message
            let f2 = read_ws_client_frame(&mut sock).await;
            assert_eq!(f2["type"], "response.create");
            assert_eq!(f2["previous_response_id"], "resp_turn1");
            let delta = f2["input"].as_array().unwrap();
            assert_eq!(delta.len(), 1, "expected delta-only input: {f2}");
            assert_eq!(delta[0]["content"], "follow up");
            write_ws_server_text(
                &mut sock,
                r#"{"type":"response.created","response":{"id":"resp_turn2","model":"gpt-6.3-astra"}}"#,
            )
            .await;
            write_ws_server_text(
                &mut sock,
                r#"{"type":"response.output_text.delta","delta":"Sure!"}"#,
            )
            .await;
            write_ws_server_text(
                &mut sock,
                r#"{"type":"response.completed","response":{"id":"resp_turn2","status":"completed","usage":{"input_tokens":60,"input_tokens_details":{"cached_tokens":50},"output_tokens":4}}}"#,
            )
            .await;
        });

        let (tx1, mut rx1) = tokio::sync::mpsc::channel(16);
        stream_chat(
            client.clone(),
            make_params(vec![ModelMessage {
                role: Role::User,
                content: "hi".into(),
                images: Vec::new(),
                tool_calls: None,
                tool_call_id: None,
                responses_reasoning: None,
            }]),
            Arc::new(AtomicBool::new(false)),
            tx1,
        )
        .await;
        let mut out1 = String::new();
        while let Some(ev) = rx1.recv().await {
            if let StreamEvent::Delta(d) = ev {
                out1.push_str(&d);
            }
        }
        assert_eq!(out1, "Hello!");

        let (tx2, mut rx2) = tokio::sync::mpsc::channel(16);
        stream_chat(
            client.clone(),
            make_params(vec![
                ModelMessage {
                    role: Role::User,
                    content: "hi".into(),
                    images: Vec::new(),
                    tool_calls: None,
                    tool_call_id: None,
                    responses_reasoning: None,
                },
                ModelMessage {
                    role: Role::Assistant,
                    content: "Hello!".into(),
                    images: Vec::new(),
                    tool_calls: None,
                    tool_call_id: None,
                    responses_reasoning: None,
                },
                ModelMessage {
                    role: Role::User,
                    content: "follow up".into(),
                    images: Vec::new(),
                    tool_calls: None,
                    tool_call_id: None,
                    responses_reasoning: None,
                },
            ]),
            Arc::new(AtomicBool::new(false)),
            tx2,
        )
        .await;
        let mut out2 = String::new();
        while let Some(ev) = rx2.recv().await {
            if let StreamEvent::Delta(d) = ev {
                out2.push_str(&d);
            }
        }
        assert_eq!(out2, "Sure!");
        server.await.unwrap();
        invalidate_responses_ws_session(&chat_key);

        // 2) Rejected WS upgrade (404) seamlessly falls back to HTTP SSE and remembers endpoint.
        let fb_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fb_base = format!("ws://{}/codex", fb_listener.local_addr().unwrap());
        let fb_chat = format!("ws-fb-{}", uuid::Uuid::new_v4());
        let fb_params = ChatRequestParams {
            api_key: "oauth-fb".into(),
            base_url: fb_base.clone(),
            model: "gpt-6.3-astra".into(),
            messages: vec![ModelMessage {
                role: Role::User,
                content: "ping".into(),
                images: Vec::new(),
                tool_calls: None,
                tool_call_id: None,
                responses_reasoning: None,
            }],
            system_prompt: "Helpful".into(),
            temperature: 0.7,
            reasoning_effort: "low".into(),
            stream_include_usage: true,
            timeout_ms: 10_000,
            tools: None,
            tool_choice: None,
            protocol: ApiProtocol::OpenAiResponses,
            chatgpt_auth: None,
            cache_key: Some(fb_chat),
            codex_turn_state: None,
        };
        let (tx3, mut rx3) = tokio::sync::mpsc::channel(16);
        let t3 = tokio::spawn(stream_chat(
            client,
            fb_params,
            Arc::new(AtomicBool::new(false)),
            tx3,
        ));

        // First connection is WS GET -> return 404.
        let (mut ws_sock, _) = fb_listener.accept().await.unwrap();
        let mut hbuf = Vec::new();
        let mut htmp = [0u8; 1024];
        while !hbuf.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = ws_sock.read(&mut htmp).await.unwrap();
            hbuf.extend_from_slice(&htmp[..n]);
        }
        assert!(String::from_utf8_lossy(&hbuf).starts_with("GET /codex/responses "));
        ws_sock
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        drop(ws_sock);

        // Second connection is HTTP POST SSE fallback!
        let (mut http_sock, headers, body) = read_http_request(&fb_listener).await;
        assert!(headers.starts_with("POST /codex/responses "));
        assert!(body.get("previous_response_id").is_none());
        let sse = concat!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"sse fallback\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n"
        );
        http_sock.write_all(sse.as_bytes()).await.unwrap();
        drop(http_sock);

        let mut out3 = String::new();
        while let Some(ev) = rx3.recv().await {
            if let StreamEvent::Delta(d) = ev {
                out3.push_str(&d);
            }
        }
        t3.await.unwrap();
        assert_eq!(out3, "sse fallback");
        assert!(!responses_ws::supports_responses_ws(&format!(
            "{fb_base}/responses"
        )));
    }

    #[tokio::test]
    async fn responses_compact_uses_native_endpoint_and_falls_back_on_404() {
        let client = build_local_http_client();
        let msgs = vec![
            ModelMessage {
                role: Role::User,
                content: "Summarize the project layout".into(),
                images: Vec::new(),
                tool_calls: None,
                tool_call_id: None,
                responses_reasoning: None,
            },
            ModelMessage {
                role: Role::Assistant,
                content: "The repo is a Rust GPUI desktop app.".into(),
                images: Vec::new(),
                tool_calls: None,
                tool_call_id: None,
                responses_reasoning: None,
            },
        ];

        // 1) Native /responses/compact succeeds with prompt_cache_key + session_id.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/codex", listener.local_addr().unwrap());
        let task = tokio::spawn({
            let client = client.clone();
            let base = base.clone();
            let msgs = msgs.clone();
            async move {
                run_compaction_with_cache(
                    &client,
                    &base,
                    "oauth-compact",
                    "gpt-6.3-astra",
                    &msgs,
                    None,
                    ApiProtocol::OpenAiResponses,
                    Some("compact-chat-1"),
                )
                .await
            }
        });
        let (mut sock, headers, body) = read_http_request(&listener).await;
        assert!(
            headers.starts_with("POST /codex/responses/compact "),
            "{headers}"
        );
        assert!(
            headers
                .to_ascii_lowercase()
                .contains("session_id: compact-chat-1")
        );
        assert_eq!(body["prompt_cache_key"], "compact-chat-1");
        let resp_json = r#"{"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Brief: Rust GPUI app."}]}],"usage":{"input_tokens":120,"input_tokens_details":{"cached_tokens":100},"output_tokens":12}}"#;
        sock.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_json}",
                resp_json.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        drop(sock);
        let (summary, usage) = task.await.unwrap().unwrap();
        assert_eq!(summary, "Brief: Rust GPUI app.");
        assert_eq!(usage.and_then(|u| u.cached_tokens), Some(100));

        // 2) 404 on /responses/compact falls back cleanly to /responses and caches unsupported endpoint.
        let fb_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fb_base = format!("http://{}/codex", fb_listener.local_addr().unwrap());
        let task2 = tokio::spawn({
            let client = client.clone();
            let fb_base = fb_base.clone();
            async move {
                run_compaction_with_cache(
                    &client,
                    &fb_base,
                    "oauth-compact",
                    "gpt-6.3-astra",
                    &msgs,
                    None,
                    ApiProtocol::OpenAiResponses,
                    Some("compact-chat-2"),
                )
                .await
            }
        });
        let (mut s_404, h_404, _) = read_http_request(&fb_listener).await;
        assert!(
            h_404.starts_with("POST /codex/responses/compact "),
            "{h_404}"
        );
        s_404
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        drop(s_404);

        let (mut s_fb, h_fb, _) = read_http_request(&fb_listener).await;
        assert!(h_fb.starts_with("POST /codex/responses "), "{h_fb}");
        let sse = concat!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Fallback summary.\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n"
        );
        s_fb.write_all(sse.as_bytes()).await.unwrap();
        drop(s_fb);

        let (summary2, _) = task2.await.unwrap().unwrap();
        assert_eq!(summary2, "Fallback summary.");
        assert!(!supports_native_responses_compact(&fb_base));
    }
}
