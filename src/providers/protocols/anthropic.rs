//! Anthropic Messages API. Also used by official Anthropic-compatible bases.
use super::{ChatRequestParams, StreamEvent, Value, json};
use crate::app_text::Notice;
use crate::compaction::{ModelMessage, ModelToolCall};
use crate::model_filter::{
    EffortTier, effective_temperature, supports_anthropic_prompt_cache, supports_reasoning_effort,
    supports_temperature,
};
use crate::models::Role;
use std::collections::HashMap;

struct ToolBlock {
    slot: u16,
    has_delta: bool,
    initial_input: Option<String>,
}

#[derive(Default)]
struct UsageAcc {
    input_tokens: Option<u64>,
    cached_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

impl UsageAcc {
    fn merge(&mut self, value: &Value) {
        if let Some(v) = value["input_tokens"].as_u64() {
            self.input_tokens = Some(v);
        }
        if let Some(v) = value["cache_read_input_tokens"].as_u64() {
            self.cached_tokens = Some(v);
        }
        if let Some(v) = value["cache_creation_input_tokens"].as_u64() {
            self.cache_write_tokens = Some(v);
        }
        if let Some(v) = value["output_tokens"].as_u64() {
            self.output_tokens = Some(v);
        }
    }

    /// Anthropic reports uncached `input_tokens` separately from cache read and
    /// cache creation tokens; Utter's `Usage.prompt_tokens` is total input.
    fn to_wire_json(&self) -> Option<Value> {
        let has_input = self.input_tokens.is_some()
            || self.cached_tokens.is_some()
            || self.cache_write_tokens.is_some();
        if !has_input && self.output_tokens.is_none() {
            return None;
        }
        let prompt = has_input.then(|| {
            self.input_tokens
                .unwrap_or(0)
                .saturating_add(self.cached_tokens.unwrap_or(0))
                .saturating_add(self.cache_write_tokens.unwrap_or(0))
        });
        let mut obj = serde_json::Map::new();
        if let Some(p) = prompt {
            obj.insert("prompt_tokens".into(), json!(p));
        }
        if let Some(o) = self.output_tokens {
            obj.insert("completion_tokens".into(), json!(o));
        }
        if let (Some(p), Some(o)) = (prompt, self.output_tokens) {
            obj.insert("total_tokens".into(), json!(p.saturating_add(o)));
        }
        let mut details = serde_json::Map::new();
        if let Some(c) = self.cached_tokens {
            details.insert("cached_tokens".into(), json!(c));
        }
        if let Some(w) = self.cache_write_tokens {
            details.insert("cache_write_tokens".into(), json!(w));
        }
        if !details.is_empty() {
            obj.insert("prompt_tokens_details".into(), Value::Object(details));
        }
        Some(Value::Object(obj))
    }
}

#[derive(Default)]
pub(super) struct State {
    next_slot: u16,
    blocks: HashMap<u64, ToolBlock>,
    usage: UsageAcc,
}

pub(super) fn default_max_tokens(base_url: &str, model: &str) -> u32 {
    crate::catalog::lookup(base_url, crate::provider::ApiProtocol::Anthropic, model)
        .and_then(|m| m.max_tokens)
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&n| n > 0)
        .map_or(8192, |limit| limit.min(8192))
}

/// Anthropic requires signed `thinking`/`redacted_thinking` blocks on assistant
/// `tool_use` messages in the active tool loop when extended thinking is enabled.
/// Since `ModelMessage` does not carry Anthropic thinking signatures, omit
/// `thinking` on unsigned tool-continuation turns rather than triggering HTTP 400.
fn has_unsigned_active_tool_use(wire_messages: &Value) -> bool {
    let Some(list) = wire_messages.as_array() else {
        return false;
    };
    let Some(last_assistant) = list
        .iter()
        .rev()
        .find(|m| m["role"].as_str() == Some("assistant"))
    else {
        return false;
    };
    let Some(blocks) = last_assistant["content"].as_array() else {
        return false;
    };
    let has_tool_use = blocks
        .iter()
        .any(|b| b["type"].as_str() == Some("tool_use"));
    let starts_with_thinking = blocks
        .first()
        .and_then(|b| b["type"].as_str())
        .is_some_and(|t| matches!(t, "thinking" | "redacted_thinking"));
    has_tool_use && !starts_with_thinking
}

fn ephemeral_cache_control() -> Value {
    json!({"type": "ephemeral"})
}

fn mark_message_cache_breakpoint(msg: &mut Value) -> bool {
    if let Some(text) = msg
        .get("content")
        .and_then(Value::as_str)
        .map(str::to_owned)
    {
        if text.is_empty() {
            return false;
        }
        msg["content"] = json!([{
            "type": "text",
            "text": text,
            "cache_control": ephemeral_cache_control(),
        }]);
        return true;
    }
    let Some(blocks) = msg.get_mut("content").and_then(Value::as_array_mut) else {
        return false;
    };
    for block in blocks.iter_mut().rev() {
        let Some(obj) = block.as_object_mut() else {
            continue;
        };
        let kind = obj.get("type").and_then(Value::as_str).unwrap_or("");
        if matches!(kind, "thinking" | "redacted_thinking") {
            continue;
        }
        if kind == "text"
            && obj
                .get("text")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
        {
            continue;
        }
        obj.insert("cache_control".into(), ephemeral_cache_control());
        return true;
    }
    false
}

/// Apply up to Anthropic's 4 ephemeral prompt-cache breakpoints:
/// 1) `system` prompt block, 2) last tool schema, 3-4) last two messages.
fn apply_cache_breakpoints(body: &mut Value) {
    if let Some(system_text) = body
        .get("system")
        .and_then(Value::as_str)
        .map(str::to_owned)
        && !system_text.is_empty()
    {
        body["system"] = json!([{
            "type": "text",
            "text": system_text,
            "cache_control": ephemeral_cache_control(),
        }]);
    }
    if let Some(last_tool) = body
        .get_mut("tools")
        .and_then(Value::as_array_mut)
        .and_then(|tools| tools.last_mut())
        .and_then(Value::as_object_mut)
    {
        last_tool.insert("cache_control".into(), ephemeral_cache_control());
    }
    if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
        let len = messages.len();
        if len >= 2 {
            let _ = mark_message_cache_breakpoint(&mut messages[len - 2]);
        }
        if let Some(last) = messages.last_mut() {
            let _ = mark_message_cache_breakpoint(last);
        }
    }
}

/// Remove `cache_control` markers and flatten a single cached `system` text
/// block back to a plain string when an Anthropic-compatible proxy rejects
/// prompt-caching fields.
pub(crate) fn strip_cache_breakpoints(body: &mut Value) -> bool {
    let mut changed = false;
    if let Some(system_arr) = body.get("system").and_then(Value::as_array)
        && system_arr.len() == 1
        && system_arr[0].get("type").and_then(Value::as_str) == Some("text")
        && system_arr[0].get("cache_control").is_some()
        && let Some(text) = system_arr[0]
            .get("text")
            .and_then(Value::as_str)
            .map(str::to_owned)
    {
        body["system"] = Value::String(text);
        changed = true;
    } else if let Some(system_arr) = body.get_mut("system").and_then(Value::as_array_mut) {
        for block in system_arr {
            if let Some(obj) = block.as_object_mut()
                && obj.remove("cache_control").is_some()
            {
                changed = true;
            }
        }
    }
    if let Some(tools) = body.get_mut("tools").and_then(Value::as_array_mut) {
        for tool in tools {
            if let Some(obj) = tool.as_object_mut()
                && obj.remove("cache_control").is_some()
            {
                changed = true;
            }
        }
    }
    if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
        for msg in messages {
            if let Some(blocks) = msg.get_mut("content").and_then(Value::as_array_mut) {
                for block in blocks {
                    if let Some(obj) = block.as_object_mut()
                        && obj.remove("cache_control").is_some()
                    {
                        changed = true;
                    }
                }
            }
        }
    }
    changed
}

pub(super) fn request(params: &ChatRequestParams) -> Result<(String, Value), StreamEvent> {
    let url = format!("{}/messages", params.base_url.trim_end_matches('/'));
    let wire_messages = messages(&params.messages);
    let catalog_meta = crate::catalog::lookup(&params.base_url, params.protocol, &params.model);
    let model_max_tokens = catalog_meta
        .and_then(|m| m.max_tokens)
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&n| n > 0)
        .unwrap_or(64_000);
    let catalog_allows_reasoning = catalog_meta.and_then(|m| m.reasoning) != Some(false);
    let thinking_budget = (catalog_allows_reasoning
        && model_max_tokens >= 2048
        && params.tool_choice.as_deref() != Some("required")
        && !has_unsigned_active_tool_use(&wire_messages)
        && supports_reasoning_effort(&params.base_url, &params.model))
    .then(|| {
        EffortTier::parse(&params.reasoning_effort)
            .map(effort_budget)
            .map(|budget| budget.min(model_max_tokens.saturating_sub(1024)))
    })
    .flatten();
    // Anthropic requires max_tokens > thinking.budget_tokens and <= model max.
    let max_tokens = thinking_budget.map_or_else(
        || 8192u32.min(model_max_tokens),
        |budget| budget.saturating_add(8192).min(model_max_tokens),
    );
    let mut body = json!({
        "model": params.model,
        "max_tokens": max_tokens,
        "stream": true,
        "messages": wire_messages,
    });
    if !params.system_prompt.trim().is_empty() {
        body["system"] = json!(params.system_prompt);
    }
    if let Some(budget) = thinking_budget {
        body["thinking"] = json!({"type": "enabled", "budget_tokens": budget});
    } else if supports_temperature(&params.base_url, &params.model) {
        body["temperature"] =
            json!(effective_temperature(&params.model, params.temperature).min(1.0));
    }
    if let Some(tools) = params.tools.as_ref().filter(|tools| !tools.is_empty()) {
        let converted: Vec<_> = tools.iter().filter_map(tool).collect();
        if !converted.is_empty() {
            body["tools"] = Value::Array(converted);
            body["tool_choice"] = json!({"type": match params.tool_choice.as_deref() {
                Some("none") => "none",
                Some("required") => "any",
                _ => "auto",
            }});
        }
    }
    if supports_anthropic_prompt_cache(&params.base_url, &params.model) {
        apply_cache_breakpoints(&mut body);
    }
    Ok((url, body))
}

pub(super) fn extend(payload: &mut Value, answer: String, prompt: String) {
    let Some(messages) = payload["messages"].as_array_mut() else {
        return;
    };
    if !answer.is_empty() {
        push_message(
            messages,
            "assistant",
            vec![json!({"type": "text", "text": answer})],
        );
    }
    if !prompt.is_empty() {
        push_message(
            messages,
            "user",
            vec![json!({"type": "text", "text": prompt})],
        );
    }
}

fn effort_budget(tier: EffortTier) -> u32 {
    match tier {
        EffortTier::Minimal | EffortTier::Low => 1024,
        EffortTier::Medium => 4096,
        EffortTier::High => 8192,
        EffortTier::XHigh | EffortTier::Max => 16384,
    }
}

fn image(url: &str) -> Option<Value> {
    let rest = url.strip_prefix("data:")?;
    let (media, data) = rest.split_once(";base64,")?;
    crate::attachments::is_valid_image_data_url(url).then(|| {
        json!({
            "type": "image",
            "source": {"type": "base64", "media_type": media, "data": data}
        })
    })
}

fn tool(value: &Value) -> Option<Value> {
    let function = value
        .get("function")
        .filter(|_| value["type"] == "function")?;
    let schema = function
        .get("parameters")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| json!({"type": "object"}));
    Some(json!({
        "name": function["name"],
        "description": function["description"].as_str().unwrap_or(""),
        "input_schema": schema,
    }))
}

fn push_message(out: &mut Vec<Value>, role: &str, blocks: Vec<Value>) {
    if blocks.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut()
        && last["role"].as_str() == Some(role)
    {
        if let Some(text) = last["content"].as_str().map(str::to_owned) {
            last["content"] = Value::Array(vec![json!({"type": "text", "text": text})]);
        }
        if let Some(existing) = last["content"].as_array_mut() {
            existing.extend(blocks);
            return;
        }
    }
    if blocks.len() == 1
        && blocks[0]["type"].as_str() == Some("text")
        && let Some(text) = blocks[0]["text"].as_str()
    {
        out.push(json!({"role": role, "content": text}));
    } else {
        out.push(json!({"role": role, "content": blocks}));
    }
}

fn is_valid_anthropic_tool_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn map_tool_id(raw: &str, mapped: &mut HashMap<String, String>) -> String {
    if is_valid_anthropic_tool_id(raw) {
        return raw.to_owned();
    }
    if let Some(existing) = mapped.get(raw) {
        return existing.clone();
    }
    let next = format!("toolu_san_{}", mapped.len() + 1);
    mapped.insert(raw.to_owned(), next.clone());
    next
}

fn messages(messages: &[ModelMessage]) -> Value {
    let mut out = Vec::new();
    let mut pending_results = Vec::new();
    let mut tool_ids = HashMap::new();
    let flush = |out: &mut Vec<Value>, pending: &mut Vec<Value>| {
        if !pending.is_empty() {
            push_message(out, "user", std::mem::take(pending));
        }
    };
    for message in messages {
        if message.role == Role::Tool {
            if let Some(id) = message
                .tool_call_id
                .as_deref()
                .filter(|id| !id.trim().is_empty())
            {
                let id = map_tool_id(id, &mut tool_ids);
                pending_results
                    .push(json!({"type":"tool_result","tool_use_id":id,"content":message.content}));
            }
            continue;
        }
        flush(&mut out, &mut pending_results);
        if message.role == Role::System {
            continue;
        }
        let role = if message.role == Role::Assistant {
            "assistant"
        } else {
            "user"
        };
        let mut blocks = Vec::new();
        if !message.content.is_empty() {
            blocks.push(json!({"type": "text", "text": message.content}));
        }
        if role == "user" {
            blocks.extend(message.images.iter().filter_map(|url| image(url)));
        }
        if role == "assistant" {
            for call in message.tool_calls.as_deref().unwrap_or(&[]) {
                blocks.push(tool_use(call, &mut tool_ids));
            }
        }
        push_message(&mut out, role, blocks);
    }
    flush(&mut out, &mut pending_results);
    Value::Array(out)
}

fn tool_use(call: &ModelToolCall, tool_ids: &mut HashMap<String, String>) -> Value {
    let input = match serde_json::from_str::<Value>(&call.function.arguments) {
        Ok(v @ Value::Object(_)) => v,
        _ => json!({}),
    };
    let id = map_tool_id(&call.id, tool_ids);
    json!({"type":"tool_use","id":id,"name":call.function.name,"input":input})
}

pub(super) fn ingest(
    state: &mut State,
    event: &Value,
    streaming: bool,
) -> Result<Vec<Value>, StreamEvent> {
    if !streaming {
        return Ok(vec![complete(event)?]);
    }
    let mut out = Vec::new();
    match event["type"].as_str().unwrap_or("") {
        "message_start" => {
            state.usage.merge(&event["message"]["usage"]);
            let model = event["message"]["model"].as_str();
            let usage = state.usage.to_wire_json();
            if model.is_some() || usage.is_some() {
                let mut chunk = serde_json::Map::new();
                chunk.insert("choices".into(), Value::Array(Vec::new()));
                if let Some(m) = model {
                    chunk.insert("model".into(), json!(m));
                }
                if let Some(u) = usage {
                    chunk.insert("usage".into(), u);
                }
                out.push(Value::Object(chunk));
            }
        }
        "content_block_start" => {
            let index = event["index"].as_u64().unwrap_or(0);
            if event["content_block"]["type"] == "tool_use" {
                let slot = state.next_slot;
                state.next_slot = state.next_slot.saturating_add(1);
                let initial_input = event["content_block"]["input"]
                    .as_object()
                    .filter(|obj| !obj.is_empty())
                    .map(|_| event["content_block"]["input"].to_string());
                state.blocks.insert(
                    index,
                    ToolBlock {
                        slot,
                        has_delta: false,
                        initial_input,
                    },
                );
                out.push(json!({"choices":[{"delta":{"tool_calls":[{
                    "index": slot,
                    "id": event["content_block"]["id"],
                    "type": "function",
                    "function": {"name": event["content_block"]["name"], "arguments": ""}
                }]}}]}));
            }
        }
        "content_block_delta" => {
            let index = event["index"].as_u64().unwrap_or(0);
            match event["delta"]["type"].as_str() {
                Some("text_delta") => {
                    out.push(json!({"choices":[{"delta":{"content":event["delta"]["text"]}}]}))
                }
                Some("thinking_delta") => out.push(
                    json!({"choices":[{"delta":{"reasoning_content":event["delta"]["thinking"]}}]}),
                ),
                Some("input_json_delta") => {
                    let Some(block) = state.blocks.get_mut(&index) else {
                        return Err(StreamEvent::Incomplete(Notice::StreamUnfinishedTools));
                    };
                    let partial = event["delta"]["partial_json"].as_str().unwrap_or("");
                    if !partial.is_empty() {
                        block.has_delta = true;
                        out.push(json!({"choices":[{"delta":{"tool_calls":[{
                            "index": block.slot,
                            "function": {"arguments": partial}
                        }]}}]}));
                    }
                }
                _ => {}
            }
        }
        "content_block_stop" => {
            let index = event["index"].as_u64().unwrap_or(0);
            if let Some(block) = state.blocks.get_mut(&index)
                && !block.has_delta
            {
                let args = block.initial_input.as_deref().unwrap_or("{}");
                block.has_delta = true;
                out.push(json!({"choices":[{"delta":{"tool_calls":[{
                    "index": block.slot,
                    "function": {"arguments": args}
                }]}}]}));
            }
        }
        "message_delta" => {
            state.usage.merge(&event["usage"]);
            if let Some(usage) = state.usage.to_wire_json() {
                out.push(json!({"usage": usage}));
            }
            if let Some(reason) = event["delta"]["stop_reason"].as_str() {
                out.push(json!({"choices":[{"delta":{},"finish_reason":finish(reason)?}]}));
            }
        }
        "error" => {
            let detail = event["error"]["message"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("Anthropic request failed");
            out.push(json!({"error": {"message": detail}}));
        }
        _ => {}
    }
    Ok(out)
}

fn finish(reason: &str) -> Result<&'static str, StreamEvent> {
    Ok(match reason {
        "end_turn" | "stop_sequence" => "stop",
        "tool_use" => "tool_calls",
        "max_tokens" => "length",
        "refusal" => "content_filter",
        other => {
            return Err(StreamEvent::Incomplete(Notice::UnexpectedFinish {
                reason: other.to_string(),
            }));
        }
    })
}

fn complete(event: &Value) -> Result<Value, StreamEvent> {
    if let Some(message) = super::extract_error_message(event) {
        return Ok(json!({"error": {"message": message}}));
    }
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut calls = Vec::new();
    for block in event["content"].as_array().into_iter().flatten() {
        match block["type"].as_str() {
            Some("text") => text.push_str(block["text"].as_str().unwrap_or("")),
            Some("thinking") => reasoning.push_str(block["thinking"].as_str().unwrap_or("")),
            Some("tool_use") => {
                let args = if block["input"].is_object() {
                    block["input"].to_string()
                } else {
                    "{}".to_string()
                };
                calls.push(json!({
                    "id": block["id"], "type": "function",
                    "function": {"name": block["name"], "arguments": args}
                }));
            }
            _ => {}
        }
    }
    let mut message = json!({"role":"assistant","content":text});
    if !reasoning.is_empty() {
        message["reasoning_content"] = json!(reasoning);
    }
    if !calls.is_empty() {
        message["tool_calls"] = Value::Array(calls);
    }
    let mut acc = UsageAcc::default();
    acc.merge(&event["usage"]);
    let mut response = json!({
        "choices": [{"message": message, "finish_reason": finish(event["stop_reason"].as_str().unwrap_or("end_turn"))?}],
    });
    if let Some(model) = event["model"].as_str() {
        response["model"] = json!(model);
    }
    if let Some(u) = acc.to_wire_json() {
        response["usage"] = u;
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_translates_text_tools_and_cache_usage() {
        let mut state = State::default();
        let start = ingest(
            &mut state,
            &json!({"type":"message_start","message":{"model":"claude-sonnet-4-5","usage":{"input_tokens":3,"cache_read_input_tokens":1,"cache_creation_input_tokens":2}}}),
            true,
        )
        .unwrap();
        assert_eq!(start[0]["usage"]["prompt_tokens"], 6);
        assert_eq!(
            start[0]["usage"]["prompt_tokens_details"]["cached_tokens"],
            1
        );
        assert_eq!(
            start[0]["usage"]["prompt_tokens_details"]["cache_write_tokens"],
            2
        );
        ingest(
            &mut state,
            &json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"call_1","name":"read","input":{}}}),
            true,
        )
        .unwrap();
        let delta = ingest(
            &mut state,
            &json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"a\":1}"}}),
            true,
        )
        .unwrap();
        assert_eq!(
            delta[0]["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"],
            "{\"a\":1}"
        );
        // Zero-arg tool call receives {} on content_block_stop.
        ingest(
            &mut state,
            &json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"call_2","name":"list_dir","input":{}}}),
            true,
        )
        .unwrap();
        let stop = ingest(
            &mut state,
            &json!({"type":"content_block_stop","index":1}),
            true,
        )
        .unwrap();
        assert_eq!(
            stop[0]["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"],
            "{}"
        );
        let done = ingest(
            &mut state,
            &json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":2}}),
            true,
        )
        .unwrap();
        assert_eq!(done[0]["usage"]["prompt_tokens"], 6);
        assert_eq!(done[0]["usage"]["completion_tokens"], 2);
        assert_eq!(done[0]["usage"]["total_tokens"], 8);
        assert_eq!(done[1]["choices"][0]["finish_reason"], "tool_calls");
    }

    #[test]
    fn request_sets_max_tokens_above_thinking_budget_and_merges_user_turns() {
        let params = ChatRequestParams {
            api_key: "sk-ant".into(),
            base_url: "https://api.anthropic.com/v1".into(),
            model: "claude-sonnet-4-5".into(),
            messages: vec![
                ModelMessage {
                    role: Role::Tool,
                    content: "ok".into(),
                    images: Vec::new(),
                    tool_calls: None,
                    tool_call_id: Some("call_1".into()),
                    responses_reasoning: None,
                },
                ModelMessage {
                    role: Role::User,
                    content: "next".into(),
                    images: Vec::new(),
                    tool_calls: None,
                    tool_call_id: None,
                    responses_reasoning: None,
                },
            ],
            system_prompt: String::new(),
            temperature: 0.7,
            reasoning_effort: "high".into(),
            stream_include_usage: true,
            timeout_ms: 10_000,
            tools: None,
            tool_choice: None,
            protocol: crate::provider::ApiProtocol::Anthropic,
            chatgpt_auth: None,
            cache_key: None,
            codex_turn_state: None,
        };
        let (_, body) = request(&params).unwrap();
        let max_tokens = body["max_tokens"].as_u64().unwrap();
        let budget = body["thinking"]["budget_tokens"].as_u64().unwrap();
        assert!(
            max_tokens > budget,
            "max_tokens={max_tokens} budget={budget}"
        );
        let msgs = body["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0]["role"], "user");
        assert_eq!(msgs[0]["content"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn request_omits_thinking_on_unsigned_tool_continuation_clamps_catalog_max_and_sanitizes_ids() {
        let base_params =
            |base_url: &str, model: &str, effort: &str, messages: Vec<ModelMessage>| {
                ChatRequestParams {
                    api_key: "sk-ant".into(),
                    base_url: base_url.into(),
                    model: model.into(),
                    messages,
                    system_prompt: String::new(),
                    temperature: 0.7,
                    reasoning_effort: effort.into(),
                    stream_include_usage: true,
                    timeout_ms: 10_000,
                    tools: None,
                    tool_choice: None,
                    protocol: crate::provider::ApiProtocol::Anthropic,
                    chatgpt_auth: None,
                    cache_key: None,
                    codex_turn_state: None,
                }
            };

        // Tool continuation with unsigned assistant tool_use omits thinking
        // and sanitizes legacy/non-matching tool IDs consistently.
        let (_, round2) = request(&base_params(
            "https://api.anthropic.com/v1",
            "claude-sonnet-4-5",
            "high",
            vec![
                ModelMessage {
                    role: Role::User,
                    content: "check".into(),
                    images: Vec::new(),
                    tool_calls: None,
                    tool_call_id: None,
                    responses_reasoning: None,
                },
                ModelMessage {
                    role: Role::Assistant,
                    content: String::new(),
                    images: Vec::new(),
                    tool_calls: Some(vec![ModelToolCall {
                        id: "read\u{1f}abc\u{1f}sig+=/".into(),
                        call_type: "function".into(),
                        function: crate::compaction::ModelToolFunction {
                            name: "read".into(),
                            arguments: "{\"path\":\"a\"}".into(),
                        },
                    }]),
                    tool_call_id: None,
                    responses_reasoning: None,
                },
                ModelMessage {
                    role: Role::Tool,
                    content: "ok".into(),
                    images: Vec::new(),
                    tool_calls: None,
                    tool_call_id: Some("read\u{1f}abc\u{1f}sig+=/".into()),
                    responses_reasoning: None,
                },
            ],
        ))
        .unwrap();
        assert!(round2.get("thinking").is_none(), "{round2}");
        let use_id = round2["messages"][1]["content"][0]["id"].as_str().unwrap();
        let res_id = round2["messages"][2]["content"][0]["tool_use_id"]
            .as_str()
            .unwrap();
        assert_eq!(use_id, res_id);
        assert!(is_valid_anthropic_tool_id(use_id), "{use_id}");

        // Next user turn after a final text answer re-enables thinking.
        let (_, turn2) = request(&base_params(
            "https://api.anthropic.com/v1",
            "claude-sonnet-4-5",
            "high",
            vec![
                ModelMessage {
                    role: Role::User,
                    content: "check".into(),
                    images: Vec::new(),
                    tool_calls: None,
                    tool_call_id: None,
                    responses_reasoning: None,
                },
                ModelMessage {
                    role: Role::Assistant,
                    content: String::new(),
                    images: Vec::new(),
                    tool_calls: Some(vec![ModelToolCall {
                        id: "toolu_1".into(),
                        call_type: "function".into(),
                        function: crate::compaction::ModelToolFunction {
                            name: "read".into(),
                            arguments: "{}".into(),
                        },
                    }]),
                    tool_call_id: None,
                    responses_reasoning: None,
                },
                ModelMessage {
                    role: Role::Tool,
                    content: "ok".into(),
                    images: Vec::new(),
                    tool_calls: None,
                    tool_call_id: Some("toolu_1".into()),
                    responses_reasoning: None,
                },
                ModelMessage {
                    role: Role::Assistant,
                    content: "Done.".into(),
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
            ],
        ))
        .unwrap();
        assert!(turn2.get("thinking").is_some(), "{turn2}");

        // Z.ai glm-4.5v has maxTokens=16384; xhigh clamps budget < max_tokens <= 16384.
        let (_, zai) = request(&base_params(
            "https://api.z.ai/api/anthropic",
            "glm-4.5v",
            "xhigh",
            vec![ModelMessage {
                role: Role::User,
                content: "hi".into(),
                images: Vec::new(),
                tool_calls: None,
                tool_call_id: None,
                responses_reasoning: None,
            }],
        ))
        .unwrap();
        let max = zai["max_tokens"].as_u64().unwrap();
        let budget = zai["thinking"]["budget_tokens"].as_u64().unwrap();
        assert!(max <= 16_384 && max > budget, "max={max} budget={budget}");

        // Non-reasoning catalog model omits thinking.
        let (_, non_reason) = request(&base_params(
            "https://api.z.ai/api/anthropic",
            "glm-4-32b-0414-128k",
            "high",
            vec![ModelMessage {
                role: Role::User,
                content: "hi".into(),
                images: Vec::new(),
                tool_calls: None,
                tool_call_id: None,
                responses_reasoning: None,
            }],
        ))
        .unwrap();
        assert!(non_reason.get("thinking").is_none(), "{non_reason}");

        // Cached temperature rejection omits temperature on subsequent requests.
        let no_temp_base = "https://anthropic-temp-cache.invalid/v1";
        crate::model_filter::mark_model_without_temperature(no_temp_base, "claude-no-temp-test");
        let (_, no_temp) = request(&base_params(
            no_temp_base,
            "claude-no-temp-test",
            "",
            vec![ModelMessage {
                role: Role::User,
                content: "hi".into(),
                images: Vec::new(),
                tool_calls: None,
                tool_call_id: None,
                responses_reasoning: None,
            }],
        ))
        .unwrap();
        assert!(no_temp.get("temperature").is_none(), "{no_temp}");

        // Huge untrusted block index must not allocate or panic.
        let mut state = State::default();
        ingest(
            &mut state,
            &json!({"type":"content_block_start","index":1_000_000_000,"content_block":{"type":"tool_use","id":"t1","name":"read","input":{}}}),
            true,
        )
        .unwrap();
        let stopped = ingest(
            &mut state,
            &json!({"type":"content_block_stop","index":1_000_000_000}),
            true,
        )
        .unwrap();
        assert_eq!(
            stopped[0]["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"],
            "{}"
        );
    }

    #[test]
    fn request_emits_bounded_anthropic_cache_breakpoints_and_strips_on_fallback() {
        let params = ChatRequestParams {
            api_key: "sk-ant".into(),
            base_url: "https://api.anthropic.com/v1".into(),
            model: "claude-sonnet-4-5".into(),
            messages: vec![
                ModelMessage {
                    role: Role::User,
                    content: "turn 1".into(),
                    images: Vec::new(),
                    tool_calls: None,
                    tool_call_id: None,
                    responses_reasoning: None,
                },
                ModelMessage {
                    role: Role::Assistant,
                    content: "answer 1".into(),
                    images: Vec::new(),
                    tool_calls: None,
                    tool_call_id: None,
                    responses_reasoning: None,
                },
                ModelMessage {
                    role: Role::User,
                    content: "turn 2".into(),
                    images: Vec::new(),
                    tool_calls: None,
                    tool_call_id: None,
                    responses_reasoning: None,
                },
            ],
            system_prompt: "You are helpful.".into(),
            temperature: 0.7,
            reasoning_effort: "low".into(),
            stream_include_usage: true,
            timeout_ms: 10_000,
            tools: Some(vec![
                json!({"type":"function","function":{"name":"read","description":"Read","parameters":{"type":"object"}}}),
                json!({"type":"function","function":{"name":"write","description":"Write","parameters":{"type":"object"}}}),
            ]),
            tool_choice: Some("auto".into()),
            protocol: crate::provider::ApiProtocol::Anthropic,
            chatgpt_auth: None,
            cache_key: None,
            codex_turn_state: None,
        };
        let (_, mut body) = request(&params).unwrap();
        assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");
        assert!(body["tools"][0].get("cache_control").is_none());
        assert_eq!(body["tools"][1]["cache_control"]["type"], "ephemeral");
        // Only the last two messages get breakpoints (total <= 4).
        assert_eq!(body["messages"][0]["content"], "turn 1");
        assert_eq!(
            body["messages"][1]["content"][0]["cache_control"]["type"],
            "ephemeral"
        );
        assert_eq!(
            body["messages"][2]["content"][0]["cache_control"]["type"],
            "ephemeral"
        );

        // Extending for Predictive Typing preserves existing breakpoints without
        // adding extra cache writes beyond the 4-breakpoint limit.
        let mut extended = body.clone();
        extend(&mut extended, "answer 2".into(), "predict".into());
        assert_eq!(extended["messages"].as_array().unwrap().len(), 5);
        assert_eq!(extended["messages"][3]["content"], "answer 2");
        assert_eq!(extended["messages"][4]["content"], "predict");

        // Stripping removes all cache_control markers and flattens system back to string.
        assert!(strip_cache_breakpoints(&mut body));
        assert_eq!(body["system"], "You are helpful.");
        assert!(body["tools"][1].get("cache_control").is_none());
        assert!(
            body["messages"][1]["content"][0]
                .get("cache_control")
                .is_none()
        );
        assert!(
            body["messages"][2]["content"][0]
                .get("cache_control")
                .is_none()
        );
        assert!(!strip_cache_breakpoints(&mut body));
    }
}
