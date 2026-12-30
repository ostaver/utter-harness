use super::{Completion, Notice, Output, StreamEvent, Usage, Value, strip_inline_thinking};
use crate::provider::ApiProtocol;
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::time::Instant;

/// Single-use, in-memory handoff. Never serialize or debug the route or payload.
pub(crate) struct PredictionPrefix {
    pub(super) url: String,
    pub(super) base_url: String,
    pub(super) api_key: String,
    pub(super) payload: Value,
    pub(super) cache_key: String,
    pub(super) turn_state: Option<String>,
    pub(super) parent_reasoning: Vec<Value>,
    pub(super) protocol: ApiProtocol,
}

#[derive(Default)]
pub(crate) struct PredictionResult {
    pub reply: String,
    pub usage: Option<Usage>,
    pub stop_reason: String,
    pub error_message: Option<String>,
    pub ttft: Option<u64>,
    pub duration: u64,
}

impl PredictionResult {
    pub(super) fn record(&mut self, event: StreamEvent, start: Instant) {
        match event {
            StreamEvent::Usage(usage) => self.usage = Some(usage),
            StreamEvent::Delta(text) => {
                self.ttft
                    .get_or_insert_with(|| start.elapsed().as_millis() as u64);
                self.reply.push_str(&text);
            }
            _ => {}
        }
    }
}

const COMPACT_PREDICTION_SYSTEM: &str =
    "Predict the user's likely next follow-up message. Respond with text only.";
const COMPACT_PREDICTION_MAX_ITEMS: usize = 6;
const COMPACT_PREDICTION_MAX_ITEM_CHARS: usize = 2_000;

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let head: String = s.chars().take(max_chars).collect();
        format!("{head}…")
    }
}

impl PredictionPrefix {
    /// Retarget this prediction onto a cheaper, lightweight sibling model on the
    /// same endpoint with a compact conversation tail and no tool schemas or
    /// parent reasoning blobs, cutting side-channel cost and preserving the
    /// expensive parent model's quota.
    pub(crate) fn retarget_to_compact_model(&mut self, cheap_model: &str) {
        let cheap = cheap_model.trim();
        if cheap.is_empty() {
            return;
        }
        self.parent_reasoning.clear();
        self.turn_state = None;

        match self.protocol {
            ApiProtocol::OpenAiResponses => {
                if let Some(obj) = self.payload.as_object_mut() {
                    obj.insert("model".into(), Value::String(cheap.to_string()));
                    obj.insert(
                        "instructions".into(),
                        Value::String(COMPACT_PREDICTION_SYSTEM.to_string()),
                    );
                    obj.remove("tools");
                    obj.remove("tool_choice");
                    obj.remove("include");
                    obj.remove("prompt_cache_key");
                    obj.remove("reasoning");
                    if let Some(effort) = crate::model_filter::resolve_effort_for_model(
                        &self.base_url,
                        cheap,
                        "low",
                        true,
                    ) {
                        obj.insert("reasoning".into(), serde_json::json!({ "effort": effort }));
                    }
                    if let Some(items) = obj.get("input").and_then(Value::as_array) {
                        let compact: Vec<Value> = items
                            .iter()
                            .filter(|item| {
                                matches!(
                                    item.get("role").and_then(Value::as_str),
                                    Some("user" | "assistant")
                                )
                            })
                            .rev()
                            .take(COMPACT_PREDICTION_MAX_ITEMS)
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .filter_map(|item| {
                                let role = item.get("role").and_then(Value::as_str)?;
                                let text = item
                                    .get("content")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned)
                                    .or_else(|| {
                                        item.get("content").and_then(Value::as_array).map(|arr| {
                                            arr.iter()
                                                .filter_map(|p| {
                                                    p.get("text").and_then(Value::as_str)
                                                })
                                                .collect::<Vec<_>>()
                                                .join("\n")
                                        })
                                    })?;
                                let trimmed = text.trim();
                                if trimmed.is_empty() {
                                    return None;
                                }
                                let body =
                                    truncate_chars(trimmed, COMPACT_PREDICTION_MAX_ITEM_CHARS);
                                if role == "assistant" {
                                    Some(serde_json::json!({
                                        "type": "message",
                                        "role": "assistant",
                                        "content": [{ "type": "output_text", "text": body }],
                                    }))
                                } else {
                                    Some(serde_json::json!({
                                        "role": "user",
                                        "content": body,
                                    }))
                                }
                            })
                            .collect();
                        obj.insert("input".into(), Value::Array(compact));
                    }
                }
            }
            ApiProtocol::ChatCompletions => {
                if let Some(obj) = self.payload.as_object_mut() {
                    obj.insert("model".into(), Value::String(cheap.to_string()));
                    obj.remove("tools");
                    obj.remove("tool_choice");
                    obj.remove("prompt_cache_key");
                    obj.remove("reasoning_effort");
                    if let Some(msgs) = obj.get("messages").and_then(Value::as_array) {
                        let mut compact: Vec<Value> = vec![serde_json::json!({
                            "role": "system",
                            "content": COMPACT_PREDICTION_SYSTEM,
                        })];
                        let tail: Vec<Value> = msgs
                            .iter()
                            .filter(|m| {
                                matches!(
                                    m.get("role").and_then(Value::as_str),
                                    Some("user" | "assistant")
                                )
                            })
                            .rev()
                            .take(COMPACT_PREDICTION_MAX_ITEMS)
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .filter_map(|m| {
                                let role = m.get("role").and_then(Value::as_str)?;
                                let text = m.get("content").and_then(Value::as_str)?.trim();
                                (!text.is_empty()).then(|| {
                                    serde_json::json!({
                                        "role": role,
                                        "content": truncate_chars(text, COMPACT_PREDICTION_MAX_ITEM_CHARS),
                                    })
                                })
                            })
                            .collect();
                        compact.extend(tail);
                        obj.insert("messages".into(), Value::Array(compact));
                    }
                }
            }
            ApiProtocol::Anthropic => {
                if let Some(obj) = self.payload.as_object_mut() {
                    obj.insert("model".into(), Value::String(cheap.to_string()));
                    obj.insert(
                        "system".into(),
                        Value::String(COMPACT_PREDICTION_SYSTEM.to_string()),
                    );
                    obj.remove("tools");
                    obj.remove("tool_choice");
                    obj.remove("thinking");
                    obj.insert("max_tokens".into(), Value::from(1024));
                    if let Some(msgs) = obj.get("messages").and_then(Value::as_array) {
                        let mut compact: Vec<Value> = Vec::new();
                        let tail: Vec<&Value> = msgs
                            .iter()
                            .rev()
                            .take(COMPACT_PREDICTION_MAX_ITEMS)
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .collect();
                        for m in tail {
                            let Some(role) = m.get("role").and_then(Value::as_str) else {
                                continue;
                            };
                            let text = m
                                .get("content")
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                                .or_else(|| {
                                    m.get("content").and_then(Value::as_array).map(|arr| {
                                        arr.iter()
                                            .filter(|b| {
                                                b.get("type").and_then(Value::as_str)
                                                    == Some("text")
                                            })
                                            .filter_map(|b| b.get("text").and_then(Value::as_str))
                                            .collect::<Vec<_>>()
                                            .join("\n")
                                    })
                                })
                                .unwrap_or_default();
                            let trimmed = text.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            if compact.is_empty() && role != "user" {
                                continue;
                            }
                            let body = truncate_chars(trimmed, COMPACT_PREDICTION_MAX_ITEM_CHARS);
                            if let Some(last) = compact.last_mut()
                                && last.get("role").and_then(Value::as_str) == Some(role)
                                && let Some(prev) = last.get("content").and_then(Value::as_str)
                            {
                                last["content"] = Value::String(format!("{prev}\n\n{body}"));
                            } else {
                                compact.push(serde_json::json!({
                                    "role": role,
                                    "content": body,
                                }));
                            }
                        }
                        obj.insert("messages".into(), Value::Array(compact));
                    }
                }
            }
            ApiProtocol::Gemini => {
                let norm = cheap.trim_start_matches("models/");
                let base = self.base_url.trim_end_matches('/');
                self.url = format!("{base}/models/{norm}:streamGenerateContent?alt=sse");
                if let Some(obj) = self.payload.as_object_mut() {
                    obj.remove("tools");
                    obj.remove("toolConfig");
                    obj.insert(
                        "systemInstruction".into(),
                        serde_json::json!({"parts": [{"text": COMPACT_PREDICTION_SYSTEM}]}),
                    );
                    if let Some(gc) = obj
                        .get_mut("generationConfig")
                        .and_then(Value::as_object_mut)
                    {
                        gc.remove("thinkingConfig");
                    }
                    if let Some(contents) = obj.get("contents").and_then(Value::as_array) {
                        let compact: Vec<Value> = contents
                            .iter()
                            .rev()
                            .take(COMPACT_PREDICTION_MAX_ITEMS)
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .filter_map(|c| {
                                let role = c.get("role").and_then(Value::as_str)?;
                                let text = c
                                    .get("parts")
                                    .and_then(Value::as_array)?
                                    .iter()
                                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                let trimmed = text.trim();
                                (!trimmed.is_empty()).then(|| {
                                    serde_json::json!({
                                        "role": role,
                                        "parts": [{"text": truncate_chars(trimmed, COMPACT_PREDICTION_MAX_ITEM_CHARS)}],
                                    })
                                })
                            })
                            .collect();
                        obj.insert("contents".into(), Value::Array(compact));
                    }
                }
            }
        }
    }

    fn extend(&mut self, answer: String, mut prompt: String) {
        prompt.push_str("\nDo not call any tools. Respond with text only.");
        match self.protocol {
            ApiProtocol::ChatCompletions => {
                // This adapter only supports request-wide reasoning. An absent effort
                // (including after a fallback) doesn't rule out implicit reasoning.
                let effort = self.payload["reasoning_effort"].as_str();
                if matches!(effort, Some("none" | "off" | "disabled"))
                    || self.payload["model"]
                        .as_str()
                        .is_some_and(crate::model_filter::known_non_reasoning_model)
                {
                    self.payload["max_tokens"] = Value::from(4096);
                }
                let messages = self.payload["messages"].as_array_mut().unwrap();
                for (role, content) in [("assistant", answer), ("user", prompt)] {
                    let mut message = serde_json::json!({"role": role});
                    message["content"] = Value::String(content);
                    messages.push(message);
                }
            }
            ApiProtocol::OpenAiResponses => {
                // Ephemeral predictions discard reasoning output: omit encrypted
                // reasoning/summaries and clamp heavy efforts down to the lightest
                // supported tier so suggestions don't burn reasoning tokens.
                if let Some(obj) = self.payload.as_object_mut() {
                    obj.remove("include");
                }
                let model = self.payload["model"].as_str().unwrap_or("").to_string();
                if let Some(reasoning) = self
                    .payload
                    .get_mut("reasoning")
                    .and_then(Value::as_object_mut)
                {
                    reasoning.remove("summary");
                    let current = reasoning
                        .get("effort")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let already_light = matches!(
                        current.trim().to_ascii_lowercase().as_str(),
                        "none" | "off" | "disabled" | "minimal" | "min" | "low"
                    );
                    if !already_light
                        && let Some(light) = crate::model_filter::resolve_effort_for_model(
                            &self.base_url,
                            &model,
                            "low",
                            true,
                        )
                    {
                        reasoning.insert("effort".into(), Value::String(light.into()));
                    }
                }
                let input = self.payload["input"].as_array_mut().unwrap();
                for item in self.parent_reasoning.drain(..) {
                    if super::is_replayable_reasoning_item(&item) {
                        input.push(item);
                    }
                }
                input.push(serde_json::json!({
                    "type": "message",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": answer }],
                }));
                input.push(serde_json::json!({
                    "role": "user",
                    "content": prompt,
                }));
            }
            ApiProtocol::Anthropic => super::anthropic::extend(&mut self.payload, answer, prompt),
            ApiProtocol::Gemini => super::gemini::extend(&mut self.payload, answer, prompt),
        }
    }

    async fn collect(
        mut self,
        client: &reqwest::Client,
        answer: String,
        prompt: String,
        result: &mut PredictionResult,
        start: Instant,
    ) -> Result<(), StreamEvent> {
        self.extend(answer, prompt);
        let session = format!("{}:side:{}", self.cache_key, uuid::Uuid::new_v4());
        let protocol = self.protocol;
        let model = self.payload["model"].as_str();
        let routing = Some(super::RequestRouting {
            cache_key: Some(&self.cache_key),
            session_id: Some(&session),
            turn_state: self.turn_state.as_deref(),
        });
        let mut response = super::post_for(
            client,
            &self.url,
            protocol,
            &self.api_key,
            model,
            &self.payload,
            routing,
        )
        .await?;
        if matches!(response.status().as_u16(), 400 | 422)
            && protocol != ApiProtocol::Anthropic
            && self.payload.get("max_tokens").is_some()
        {
            let status = response.status().as_u16();
            let detail = super::error_detail(response).await;
            if detail.contains("max_tokens") {
                self.payload.as_object_mut().unwrap().remove("max_tokens");
                let model = self.payload["model"].as_str();
                response = super::post_for(
                    client,
                    &self.url,
                    protocol,
                    &self.api_key,
                    model,
                    &self.payload,
                    routing,
                )
                .await?;
            } else {
                drop(self);
                return Err(StreamEvent::Error(Notice::Provider {
                    status: Some(status),
                    detail: String::new(),
                }));
            }
        }
        drop(self);
        if !response.status().is_success() {
            return Err(StreamEvent::Error(Notice::Provider {
                status: Some(response.status().as_u16()),
                detail: String::new(),
            }));
        }
        let mut completion = Completion {
            output: Output::Prediction(result, start),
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
        completion.read_response(response).await?;
        if !completion.tools.is_empty() {
            return Err(completion.invalid_tools());
        }
        Ok(())
    }
}

// Only local, content-free classifications enter the journal. Provider error
// details, URLs and unexpected finish strings can all echo private content.
fn failure(event: StreamEvent) -> (&'static str, &'static str) {
    match event {
        StreamEvent::Error(notice) | StreamEvent::Incomplete(notice) => match notice {
            Notice::StreamIdleTimeout | Notice::ConnectionTimeout | Notice::CompletionTimeout => {
                ("timeout", "Prediction timed out")
            }
            Notice::StreamTokenLimit => ("length", "Prediction exceeded token limit"),
            Notice::StreamFiltered => ("content_filter", "Prediction blocked by provider"),
            Notice::StreamUnfinishedTools => ("tool_calls", "Prediction attempted a tool call"),
            Notice::RequestTooLarge => ("error", "Prediction request too large"),
            Notice::Provider { .. } => ("error", "Provider rejected prediction"),
            _ => ("error", "Prediction request failed"),
        },
        StreamEvent::ResponseTooLarge => ("error", "Prediction response too large"),
        _ => unreachable!("not a completion failure"),
    }
}

pub(crate) async fn run_ephemeral_turn(
    client: reqwest::Client,
    prefix: PredictionPrefix,
    answer: String,
    prompt: String,
    timeout_ms: u64,
    cancel: oneshot::Receiver<()>,
) -> PredictionResult {
    let start = Instant::now();
    let mut result = PredictionResult::default();
    // No detached reader: losing this select drops the request/body immediately,
    // preserving any usage already received, even on partial responses.
    let outcome = tokio::select! {
        biased;
        _ = cancel => Err(("cancelled", "Prediction cancelled")),
        _ = tokio::time::sleep(Duration::from_millis(timeout_ms)) => Err(("timeout", "Prediction timed out")),
        response = prefix.collect(&client, answer, prompt, &mut result, start) => response.map_err(failure),
    };
    match outcome {
        Ok(()) => {
            result.stop_reason = "stop".into();
            if result.reply.contains('<') {
                result.reply = strip_inline_thinking(&result.reply);
            }
        }
        Err((reason, message)) => {
            result.reply = String::new();
            result.stop_reason = reason.into();
            result.error_message = Some(message.into());
        }
    }
    result.duration = start.elapsed().as_millis() as u64;
    result
}

#[cfg(test)]
mod tests;
