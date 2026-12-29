//! Gemini GenerateContent API.
use super::{ChatRequestParams, StreamEvent, Value, json};
use crate::app_text::Notice;
use crate::compaction::ModelMessage;
use crate::model_filter::{
    EffortTier, effective_temperature, supports_reasoning_effort, supports_temperature,
};
use crate::models::Role;
use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex};

const MAX_THOUGHT_SIGNATURES: usize = 512;

#[derive(Default)]
struct SignatureCache {
    map: HashMap<String, String>,
    order: VecDeque<String>,
}

static THOUGHT_SIGNATURES: LazyLock<Mutex<SignatureCache>> =
    LazyLock::new(|| Mutex::new(SignatureCache::default()));

fn remember_thought_signature(call_id: &str, signature: &str) {
    if call_id.is_empty() || signature.is_empty() {
        return;
    }
    if let Ok(mut cache) = THOUGHT_SIGNATURES.lock()
        && cache
            .map
            .insert(call_id.to_owned(), signature.to_owned())
            .is_none()
    {
        cache.order.push_back(call_id.to_owned());
        while cache.order.len() > MAX_THOUGHT_SIGNATURES {
            if let Some(evicted) = cache.order.pop_front() {
                cache.map.remove(&evicted);
            }
        }
    }
}

fn lookup_thought_signature(call_id: &str) -> Option<String> {
    if let Ok(cache) = THOUGHT_SIGNATURES.lock()
        && let Some(sig) = cache.map.get(call_id)
    {
        return Some(sig.clone());
    }
    // Legacy format fallback for conversations saved before clean call IDs.
    call_id
        .split('\u{1f}')
        .nth(2)
        .filter(|sig| !sig.is_empty())
        .map(str::to_owned)
}

#[derive(Default)]
pub(super) struct State {
    next_slot: u16,
    saw_tool_calls: bool,
}

pub(super) fn request(params: &ChatRequestParams) -> Result<(String, Value), StreamEvent> {
    let model = params.model.trim().trim_start_matches("models/");
    let url = format!(
        "{}/models/{}:streamGenerateContent?alt=sse",
        params.base_url.trim_end_matches('/'),
        model
    );
    let mut generation = json!({});
    let catalog_allows_reasoning = crate::catalog::lookup(&params.base_url, params.protocol, model)
        .and_then(|m| m.reasoning)
        != Some(false);
    let thinking_budget = (catalog_allows_reasoning
        && supports_reasoning_effort(&params.base_url, model)
        && (model == params.model || supports_reasoning_effort(&params.base_url, &params.model)))
    .then(|| EffortTier::parse(&params.reasoning_effort).map(effort_budget))
    .flatten();
    if let Some(budget) = thinking_budget {
        generation["thinkingConfig"] = json!({
            "thinkingBudget": budget,
            "includeThoughts": true,
        });
    } else if supports_temperature(&params.base_url, model)
        && (model == params.model || supports_temperature(&params.base_url, &params.model))
    {
        generation["temperature"] = json!(effective_temperature(model, params.temperature));
    }
    let mut body = json!({
        "contents": contents(&params.messages),
        "generationConfig": generation,
    });
    if !params.system_prompt.trim().is_empty() {
        body["systemInstruction"] = json!({"parts":[{"text": params.system_prompt}]});
    }
    if let Some(tools) = params.tools.as_ref().filter(|tools| !tools.is_empty()) {
        let declarations: Vec<_> = tools.iter().filter_map(tool).collect();
        if !declarations.is_empty() {
            body["tools"] = json!([{"functionDeclarations": declarations}]);
            body["toolConfig"] = json!({"functionCallingConfig":{"mode": match params.tool_choice.as_deref() {
                Some("none") => "NONE",
                Some("required") => "ANY",
                _ => "AUTO",
            }}});
        }
    }
    Ok((url, body))
}

pub(super) fn extend(payload: &mut Value, answer: String, prompt: String) {
    let Some(contents) = payload["contents"].as_array_mut() else {
        return;
    };
    if !answer.is_empty() {
        push_turn(contents, "model", vec![json!({"text": answer})]);
    }
    if !prompt.is_empty() {
        push_turn(contents, "user", vec![json!({"text": prompt})]);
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

/// Normalize JSON Schema objects for Gemini's v1beta Schema proto.
fn sanitize_schema(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                if matches!(
                    k.as_str(),
                    "additionalProperties"
                        | "$schema"
                        | "$id"
                        | "$defs"
                        | "definitions"
                        | "$comment"
                        | "title"
                        | "default"
                        | "examples"
                        | "exclusiveMinimum"
                        | "exclusiveMaximum"
                        | "patternProperties"
                        | "propertyNames"
                        | "dependencies"
                        | "if"
                        | "then"
                        | "else"
                        | "not"
                ) {
                    continue;
                }
                if k == "type"
                    && let Value::Array(types) = v
                {
                    let mut nullable = false;
                    let mut chosen: Option<&str> = None;
                    for item in types {
                        match item.as_str() {
                            Some("null") => nullable = true,
                            Some(t) if chosen.is_none() => chosen = Some(t),
                            _ => {}
                        }
                    }
                    if let Some(t) = chosen {
                        out.insert("type".into(), json!(t));
                    }
                    if nullable {
                        out.insert("nullable".into(), json!(true));
                    }
                    continue;
                }
                if k == "const" {
                    out.insert("enum".into(), Value::Array(vec![v.clone()]));
                    continue;
                }
                if k == "properties"
                    && let Value::Object(props) = v
                {
                    if props.is_empty() {
                        continue;
                    }
                    let mut cleaned = serde_json::Map::new();
                    for (pk, pv) in props {
                        cleaned.insert(pk.clone(), sanitize_schema(pv));
                    }
                    out.insert(k.clone(), Value::Object(cleaned));
                } else {
                    out.insert(k.clone(), sanitize_schema(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(sanitize_schema).collect()),
        other => other.clone(),
    }
}

fn tool(value: &Value) -> Option<Value> {
    let function = value
        .get("function")
        .filter(|_| value["type"] == "function")?;
    let params = function
        .get("parameters")
        .filter(|v| v.is_object())
        .map(sanitize_schema)
        .unwrap_or_else(|| json!({"type": "object"}));
    Some(json!({
        "name": function["name"],
        "description": function["description"].as_str().unwrap_or(""),
        "parameters": params,
    }))
}

fn image(url: &str) -> Option<Value> {
    let rest = url.strip_prefix("data:")?;
    let (mime, data) = rest.split_once(";base64,")?;
    crate::attachments::is_valid_image_data_url(url)
        .then(|| json!({"inline_data":{"mime_type":mime,"data":data}}))
}

fn push_turn(out: &mut Vec<Value>, role: &str, parts: Vec<Value>) {
    if parts.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut()
        && last["role"].as_str() == Some(role)
        && let Some(existing) = last["parts"].as_array_mut()
    {
        existing.extend(parts);
        return;
    }
    out.push(json!({"role": role, "parts": parts}));
}

fn contents(messages: &[ModelMessage]) -> Value {
    let mut call_names: HashMap<&str, &str> = HashMap::new();
    for message in messages {
        if message.role == Role::Assistant {
            for call in message.tool_calls.as_deref().unwrap_or(&[]) {
                if !call.id.is_empty() && !call.function.name.is_empty() {
                    call_names.insert(call.id.as_str(), call.function.name.as_str());
                }
            }
        }
    }

    let mut out = Vec::new();
    let mut results = Vec::new();
    let flush = |out: &mut Vec<Value>, results: &mut Vec<Value>| {
        if !results.is_empty() {
            push_turn(out, "user", std::mem::take(results));
        }
    };
    for message in messages {
        if message.role == Role::Tool {
            if let Some(id) = message.tool_call_id.as_deref()
                && let Some(name) = call_names
                    .get(id)
                    .copied()
                    .or_else(|| id.split_once('\u{1f}').map(|(name, _)| name))
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
            {
                let response = match serde_json::from_str::<Value>(&message.content) {
                    Ok(v @ Value::Object(_)) => v,
                    _ => json!({"result": message.content}),
                };
                results.push(json!({"functionResponse":{"name":name,"response":response}}));
            }
            continue;
        }
        flush(&mut out, &mut results);
        if message.role == Role::System {
            continue;
        }
        let role = if message.role == Role::Assistant {
            "model"
        } else {
            "user"
        };
        let mut parts = Vec::new();
        if !message.content.is_empty() {
            parts.push(json!({"text": message.content}));
        }
        if role == "user" {
            parts.extend(message.images.iter().filter_map(|url| image(url)));
        }
        if role == "model" {
            for call in message.tool_calls.as_deref().unwrap_or(&[]) {
                let args = match serde_json::from_str::<Value>(&call.function.arguments) {
                    Ok(v @ Value::Object(_)) => v,
                    _ => json!({}),
                };
                let mut part = json!({
                    "functionCall": {
                        "name": call.function.name,
                        "args": args,
                    }
                });
                if let Some(signature) = lookup_thought_signature(&call.id) {
                    part["thoughtSignature"] = json!(signature);
                }
                parts.push(part);
            }
        }
        push_turn(&mut out, role, parts);
    }
    flush(&mut out, &mut results);
    Value::Array(out)
}

fn usage_wire_json(value: &Value) -> Option<Value> {
    let prompt = value["promptTokenCount"].as_u64();
    let candidates = value["candidatesTokenCount"].as_u64();
    let cached = value["cachedContentTokenCount"].as_u64();
    let reasoning = value["thoughtsTokenCount"].as_u64();
    // Gemini reports `thoughtsTokenCount` separately from `candidatesTokenCount`
    // and bills both as output tokens. Utter's `Usage.completion_tokens` follows
    // OpenAI convention and includes `completion_tokens_details.reasoning_tokens`.
    let output = match (candidates, reasoning) {
        (Some(c), Some(r)) => Some(c.saturating_add(r)),
        (Some(c), None) => Some(c),
        (None, Some(r)) => Some(r),
        (None, None) => None,
    };
    let total = value["totalTokenCount"]
        .as_u64()
        .or_else(|| prompt.zip(output).map(|(a, b)| a.saturating_add(b)));
    if prompt.is_none()
        && output.is_none()
        && cached.is_none()
        && reasoning.is_none()
        && total.is_none()
    {
        return None;
    }
    let mut obj = serde_json::Map::new();
    if let Some(p) = prompt {
        obj.insert("prompt_tokens".into(), json!(p));
    }
    if let Some(o) = output {
        obj.insert("completion_tokens".into(), json!(o));
    }
    if let Some(t) = total {
        obj.insert("total_tokens".into(), json!(t));
    }
    if let Some(c) = cached {
        obj.insert(
            "prompt_tokens_details".into(),
            json!({ "cached_tokens": c }),
        );
    }
    if let Some(r) = reasoning {
        obj.insert(
            "completion_tokens_details".into(),
            json!({ "reasoning_tokens": r }),
        );
    }
    Some(Value::Object(obj))
}

pub(super) fn ingest(
    state: &mut State,
    event: &Value,
    streaming: bool,
) -> Result<Vec<Value>, StreamEvent> {
    if let Some(message) = super::extract_error_message(event) {
        return Ok(vec![json!({"error": {"message": message}})]);
    }
    let usage = usage_wire_json(&event["usageMetadata"]);
    let Some(candidate) = event["candidates"]
        .as_array()
        .and_then(|items| items.first())
    else {
        if event["promptFeedback"]["blockReason"]
            .as_str()
            .is_some_and(|r| !r.trim().is_empty())
        {
            return Err(StreamEvent::Incomplete(Notice::StreamFiltered));
        }
        return Ok(if streaming {
            usage.map(|u| json!({"usage": u})).into_iter().collect()
        } else {
            Vec::new()
        });
    };
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut calls = Vec::new();
    for part in candidate["content"]["parts"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if part["thought"] == true {
            reasoning.push_str(part["text"].as_str().unwrap_or(""));
        } else if let Some(value) = part["text"].as_str() {
            text.push_str(value);
        }
        if part.get("functionCall").is_some() {
            let name = part["functionCall"]["name"].as_str().unwrap_or("");
            let signature = part["thoughtSignature"].as_str().unwrap_or("");
            let uid = uuid::Uuid::new_v4().simple().to_string();
            let id = format!("call_{}", &uid[..24]);
            if !signature.is_empty() {
                remember_thought_signature(&id, signature);
            }
            let args = if part["functionCall"]["args"].is_object() {
                part["functionCall"]["args"].to_string()
            } else {
                "{}".to_string()
            };
            let slot = state.next_slot;
            state.next_slot = state.next_slot.saturating_add(1);
            state.saw_tool_calls = true;
            calls.push(json!({
                "index": slot,
                "id": id,
                "type": "function",
                "function": {
                    "name": name,
                    "arguments": args,
                }
            }));
        }
    }
    let reason = candidate["finishReason"]
        .as_str()
        .filter(|raw| !raw.is_empty() && (!streaming || *raw != "FINISH_REASON_UNSPECIFIED"))
        .map(|raw| finish(raw, state.saw_tool_calls))
        .transpose()?;
    if streaming {
        let mut out = Vec::new();
        if let Some(u) = usage {
            out.push(json!({"usage": u}));
        }
        let mut delta = json!({});
        if !text.is_empty() {
            delta["content"] = json!(text);
        }
        if !reasoning.is_empty() {
            delta["reasoning_content"] = json!(reasoning);
        }
        if !calls.is_empty() {
            delta["tool_calls"] = Value::Array(calls);
        }
        if delta.as_object().is_some_and(|fields| !fields.is_empty()) || reason.is_some() {
            out.push(json!({"choices":[{"delta": delta, "finish_reason": reason}]}));
        }
        Ok(out)
    } else {
        let mut message = json!({"role":"assistant","content":text});
        if !reasoning.is_empty() {
            message["reasoning_content"] = json!(reasoning);
        }
        if !calls.is_empty() {
            for call in &mut calls {
                call.as_object_mut().unwrap().remove("index");
            }
            message["tool_calls"] = Value::Array(calls);
        }
        let final_reason = reason.unwrap_or(if state.saw_tool_calls {
            "tool_calls"
        } else {
            "stop"
        });
        let mut chunk = json!({
            "choices": [{"message": message, "finish_reason": final_reason}]
        });
        if let Some(u) = usage {
            chunk["usage"] = u;
        }
        Ok(vec![chunk])
    }
}

fn finish(reason: &str, saw_tool_calls: bool) -> Result<&'static str, StreamEvent> {
    Ok(match reason {
        "STOP" | "FINISH_REASON_UNSPECIFIED" => {
            if saw_tool_calls {
                "tool_calls"
            } else {
                "stop"
            }
        }
        "MAX_TOKENS" => "length",
        "SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII" => "content_filter",
        "MALFORMED_FUNCTION_CALL" => {
            return Err(StreamEvent::Incomplete(Notice::StreamUnfinishedTools));
        }
        other => {
            return Err(StreamEvent::Incomplete(Notice::UnexpectedFinish {
                reason: other.to_string(),
            }));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_keeps_function_calls_thoughts_and_single_nonstreaming_chunk() {
        let event = json!({"candidates":[{"content":{"parts":[
            {"text":"think","thought":true},
            {"text":"answer"},
            {"functionCall":{"name":"read","args":{"path":"a"}},"thoughtSignature":"sig"},
            {"functionCall":{"name":"read"}}
        ]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":4,"candidatesTokenCount":2,"cachedContentTokenCount":1,"thoughtsTokenCount":3}});
        let chunks = ingest(&mut State::default(), &event, false).unwrap();
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0]["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(chunks[0]["usage"]["completion_tokens"], 5);
        assert_eq!(
            chunks[0]["usage"]["prompt_tokens_details"]["cached_tokens"],
            1
        );
        assert_eq!(
            chunks[0]["usage"]["completion_tokens_details"]["reasoning_tokens"],
            3
        );
        let message = &chunks[0]["choices"][0]["message"];
        assert_eq!(message["content"], "answer");
        assert_eq!(message["reasoning_content"], "think");
        let calls = message["tool_calls"].as_array().unwrap();
        assert_eq!(calls.len(), 2);
        let id0 = calls[0]["id"].as_str().unwrap();
        let id1 = calls[1]["id"].as_str().unwrap();
        assert_ne!(id0, id1);
        assert!(id0.starts_with("call_") && id0.len() <= 40);
        assert!(!id0.contains('\u{1f}'));
        assert_eq!(calls[1]["function"]["arguments"], "{}");
        assert_eq!(lookup_thought_signature(id0).as_deref(), Some("sig"));
        assert_eq!(lookup_thought_signature(id1), None);
    }

    #[test]
    fn tool_schema_strips_additional_properties_and_contents_places_signature_on_part() {
        let declared = tool(&json!({
            "type": "function",
            "function": {
                "name": "manage_suggestions",
                "description": "Manage",
                "parameters": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "action": {"type": "string"}
                    }
                }
            }
        }))
        .unwrap();
        assert!(declared["parameters"].get("additionalProperties").is_none());

        let msgs = vec![
            ModelMessage {
                role: Role::Assistant,
                content: String::new(),
                images: Vec::new(),
                tool_calls: Some(vec![crate::compaction::ModelToolCall {
                    id: "read\u{1f}abc123\u{1f}sig_tok".into(),
                    call_type: "function".into(),
                    function: crate::compaction::ModelToolFunction {
                        name: "read".into(),
                        arguments: "{\"path\":\"x\"}".into(),
                    },
                }]),
                tool_call_id: None,
                responses_reasoning: None,
            },
            ModelMessage {
                role: Role::Tool,
                content: "42".into(),
                images: Vec::new(),
                tool_calls: None,
                tool_call_id: Some("read\u{1f}abc123\u{1f}sig_tok".into()),
                responses_reasoning: None,
            },
        ];
        let body = contents(&msgs);
        let model_part = &body[0]["parts"][0];
        assert_eq!(model_part["thoughtSignature"], "sig_tok");
        assert!(model_part["functionCall"].get("thoughtSignature").is_none());
        let resp = &body[1]["parts"][0]["functionResponse"];
        assert_eq!(resp["name"], "read");
        assert!(resp["response"].is_object());
        assert_eq!(resp["response"]["result"], "42");
    }

    #[test]
    fn schema_normalizes_nullable_types_and_prompt_block_reports_filtered() {
        let declared = tool(&json!({
            "type": "function",
            "function": {
                "name": "mcp_tool",
                "description": "Test",
                "parameters": {
                    "type": "object",
                    "title": "Args",
                    "additionalProperties": false,
                    "properties": {
                        "query": { "type": ["string", "null"], "default": null },
                        "mode": { "const": "fast" },
                        "emptyObj": { "type": "object", "properties": {} }
                    }
                }
            }
        }))
        .unwrap();
        let params = &declared["parameters"];
        assert!(params.get("title").is_none());
        assert_eq!(params["properties"]["query"]["type"], "string");
        assert_eq!(params["properties"]["query"]["nullable"], true);
        assert_eq!(params["properties"]["mode"]["enum"], json!(["fast"]));
        assert!(params["properties"]["emptyObj"].get("properties").is_none());

        // promptFeedback.blockReason without candidates reports StreamFiltered.
        let blocked = ingest(
            &mut State::default(),
            &json!({"promptFeedback": {"blockReason": "SAFETY"}}),
            true,
        );
        assert!(matches!(
            blocked,
            Err(StreamEvent::Incomplete(Notice::StreamFiltered))
        ));

        // Thinking request sets includeThoughts on reasoning models and omits thinkingConfig on non-reasoning models.
        let make_req = |model: &str| {
            request(&ChatRequestParams {
                api_key: "k".into(),
                base_url: "https://generativelanguage.googleapis.com/v1beta".into(),
                model: model.into(),
                messages: vec![ModelMessage {
                    role: Role::User,
                    content: "hi".into(),
                    images: Vec::new(),
                    tool_calls: None,
                    tool_call_id: None,
                    responses_reasoning: None,
                }],
                system_prompt: String::new(),
                temperature: 0.5,
                reasoning_effort: "high".into(),
                stream_include_usage: true,
                timeout_ms: 10_000,
                tools: None,
                tool_choice: None,
                protocol: crate::provider::ApiProtocol::Gemini,
                chatgpt_auth: None,
                cache_key: None,
                codex_turn_state: None,
            })
            .unwrap()
            .1
        };
        let flash25 = make_req("gemini-2.5-flash");
        assert_eq!(
            flash25["generationConfig"]["thinkingConfig"]["includeThoughts"],
            true
        );
        let flash20 = make_req("gemini-2.0-flash");
        assert!(
            flash20["generationConfig"].get("thinkingConfig").is_none(),
            "{flash20}"
        );
        let flash20_prefixed = make_req("models/gemini-2.0-flash");
        assert!(
            flash20_prefixed["generationConfig"]
                .get("thinkingConfig")
                .is_none(),
            "{flash20_prefixed}"
        );
        let flash25_prefixed = make_req("models/gemini-2.5-flash");
        assert_eq!(
            flash25_prefixed["generationConfig"]["thinkingConfig"]["includeThoughts"],
            true
        );

        let custom_base = "https://gemini-cache-test.invalid/v1beta";
        crate::model_filter::mark_model_without_reasoning(custom_base, "gemini-custom-test");
        crate::model_filter::mark_model_without_temperature(custom_base, "gemini-custom-test");
        let cached_req = request(&ChatRequestParams {
            api_key: "k".into(),
            base_url: custom_base.into(),
            model: "models/gemini-custom-test".into(),
            messages: vec![ModelMessage {
                role: Role::User,
                content: "hi".into(),
                images: Vec::new(),
                tool_calls: None,
                tool_call_id: None,
                responses_reasoning: None,
            }],
            system_prompt: String::new(),
            temperature: 0.5,
            reasoning_effort: "high".into(),
            stream_include_usage: true,
            timeout_ms: 10_000,
            tools: None,
            tool_choice: None,
            protocol: crate::provider::ApiProtocol::Gemini,
            chatgpt_auth: None,
            cache_key: None,
            codex_turn_state: None,
        })
        .unwrap()
        .1;
        assert!(
            cached_req["generationConfig"]
                .get("thinkingConfig")
                .is_none(),
            "{cached_req}"
        );
        assert!(
            cached_req["generationConfig"].get("temperature").is_none(),
            "{cached_req}"
        );
    }

    #[test]
    fn streaming_ignores_intermediate_finish_reason_unspecified() {
        let mut state = State::default();
        let first = ingest(
            &mut state,
            &json!({"candidates":[{"content":{"parts":[{"text":"Hel"}]},"finishReason":"FINISH_REASON_UNSPECIFIED"}]}),
            true,
        )
        .unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0]["choices"][0]["delta"]["content"], "Hel");
        assert!(first[0]["choices"][0]["finish_reason"].is_null());

        let second = ingest(
            &mut state,
            &json!({"candidates":[{"content":{"parts":[{"text":"lo"}]},"finishReason":"STOP"}]}),
            true,
        )
        .unwrap();
        assert_eq!(second.len(), 1);
        assert_eq!(second[0]["choices"][0]["delta"]["content"], "lo");
        assert_eq!(second[0]["choices"][0]["finish_reason"], "stop");
    }

    #[test]
    fn contents_skips_orphaned_clean_tool_ids_and_preserves_legacy_delimited_ids() {
        let msgs = vec![
            ModelMessage {
                role: Role::Tool,
                content: "orphan-clean".into(),
                images: Vec::new(),
                tool_calls: None,
                tool_call_id: Some("call_0123456789abcdef01234567".into()),
                responses_reasoning: None,
            },
            ModelMessage {
                role: Role::Tool,
                content: "orphan-blank-legacy".into(),
                images: Vec::new(),
                tool_calls: None,
                tool_call_id: Some("   \u{1f}abc123".into()),
                responses_reasoning: None,
            },
            ModelMessage {
                role: Role::Tool,
                content: "orphan-legacy".into(),
                images: Vec::new(),
                tool_calls: None,
                tool_call_id: Some("read\u{1f}abc123\u{1f}sig_tok".into()),
                responses_reasoning: None,
            },
            ModelMessage {
                role: Role::Assistant,
                content: String::new(),
                images: Vec::new(),
                tool_calls: Some(vec![crate::compaction::ModelToolCall {
                    id: "call_paired1234567890abcdef".into(),
                    call_type: "function".into(),
                    function: crate::compaction::ModelToolFunction {
                        name: "grep".into(),
                        arguments: "{\"pattern\":\"foo\"}".into(),
                    },
                }]),
                tool_call_id: None,
                responses_reasoning: None,
            },
            ModelMessage {
                role: Role::Tool,
                content: "{\"matches\":2}".into(),
                images: Vec::new(),
                tool_calls: None,
                tool_call_id: Some("call_paired1234567890abcdef".into()),
                responses_reasoning: None,
            },
        ];
        let body = contents(&msgs);
        let turns = body.as_array().unwrap();
        assert_eq!(turns.len(), 3, "{body}");
        let legacy_parts = turns[0]["parts"].as_array().unwrap();
        assert_eq!(legacy_parts.len(), 1, "{body}");
        assert_eq!(legacy_parts[0]["functionResponse"]["name"], "read");
        assert_eq!(
            legacy_parts[0]["functionResponse"]["response"]["result"],
            "orphan-legacy"
        );
        assert_eq!(turns[1]["role"], "model");
        assert_eq!(turns[1]["parts"][0]["functionCall"]["name"], "grep");
        let paired_parts = turns[2]["parts"].as_array().unwrap();
        assert_eq!(paired_parts.len(), 1, "{body}");
        assert_eq!(paired_parts[0]["functionResponse"]["name"], "grep");
        assert_eq!(
            paired_parts[0]["functionResponse"]["response"]["matches"],
            2
        );
    }
}
