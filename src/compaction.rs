use crate::models::{CompactionState, Message, Role};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

/// Opaque OpenAI Responses `reasoning` output items (with `encrypted_content`)
/// retained in memory for stateless multi-round/multi-turn continuation.
/// Redacted in `Debug` output and never persisted or exported.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ReasoningItems(pub Vec<serde_json::Value>);

impl std::fmt::Debug for ReasoningItems {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ReasoningItems(count={})", self.0.len())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ModelMessage {
    pub role: Role,
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ModelToolCall>>,
    #[serde(skip)]
    pub responses_reasoning: Option<ReasoningItems>,
}

/// Assistant-side tool call in the OpenAI wire format.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub call_type: String,
    pub function: ModelToolFunction,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelToolFunction {
    pub name: String,
    pub arguments: String,
}

pub const MAX_COMPACT_INPUT_CHARS: usize = 180_000;
const TRUNCATED_MARKER: &str = "\n\n[…middle truncated for compaction…]\n\n";

pub const COMPACTION_SYSTEM_PROMPT: &str = r#"You are a conversation compactor. Compress the provided conversation history into a concise, high-signal continuation brief so an AI assistant can seamlessly continue the chat without seeing the earlier messages.

Rules:
- Preserve concrete facts, names, numbers, file/document details, decisions, code/technical specs, user preferences, and corrections.
- Preserve unresolved questions, active tasks, and the immediate next step.
- Omit filler, pleasantries, repeated explanations, and dead ends that were superseded.
- Write in tight, scannable bullet points grouped by short headings (e.g. Goal, Key Context, Decisions & Constraints, Open Threads).
- Do NOT include preamble or meta-commentary like "Here is a summary". Output only the brief itself."#;

pub const COMPACTION_ACK: &str =
    "Understood. I have the context from our earlier conversation and am ready to continue.";

pub fn estimate_tokens(chars: usize) -> usize {
    if chars == 0 {
        return 0;
    }
    chars.div_ceil(4)
}

pub fn strip_inline_thinking(text: &str) -> String {
    static CLOSED_RE: OnceLock<Regex> = OnceLock::new();
    static UNCLOSED_RE: OnceLock<Regex> = OnceLock::new();
    let closed = CLOSED_RE.get_or_init(|| Regex::new(r"(?is)<think>[\s\S]*?</think>").unwrap());
    let unclosed = UNCLOSED_RE.get_or_init(|| Regex::new(r"(?is)<think>[\s\S]*$").unwrap());
    let s = closed.replace_all(text, "");
    unclosed.replace_all(&s, "").trim().to_string()
}

fn strip_image_data_urls(text: &str) -> String {
    if !text.contains("<image_data_url>") {
        return text.to_string();
    }
    static IMG_RE: OnceLock<Regex> = OnceLock::new();
    let re = IMG_RE
        .get_or_init(|| Regex::new(r"(?is)<image_data_url>[\s\S]*?</image_data_url>").unwrap());
    re.replace_all(text, "[Attached image]").into_owned()
}

pub fn fit_messages_for_compaction(
    messages: &[ModelMessage],
    max_chars: usize,
) -> Vec<ModelMessage> {
    if messages.is_empty() || max_chars == 0 {
        return Vec::new();
    }
    let cleaned: Vec<ModelMessage> = messages
        .iter()
        .map(|m| {
            let mut c = m.clone();
            c.content = strip_image_data_urls(&m.content);
            if !c.images.is_empty() {
                let note = if c.images.len() == 1 {
                    "[Attached image]".to_string()
                } else {
                    format!("[{} attached images]", c.images.len())
                };
                if c.content.trim().is_empty() {
                    c.content = note;
                } else {
                    c.content.push_str("\n\n");
                    c.content.push_str(&note);
                }
                c.images.clear();
            }
            c
        })
        .collect();
    let total: usize = cleaned.iter().map(|m| m.content.chars().count()).sum();
    if total <= max_chars {
        return cleaned;
    }

    let mut remaining = max_chars;
    let mut kept_rev: Vec<ModelMessage> = Vec::with_capacity(cleaned.len());

    // Keep newest messages with strict budget enforcement; drop oldest once budget is exhausted.
    for i in (0..cleaned.len()).rev() {
        if remaining == 0 {
            break;
        }
        let msg = &cleaned[i];
        let slots_left = i + 1;
        let per_slot_reserve = (remaining / slots_left.max(1)).min(400);
        let min_reserve = (slots_left - 1).saturating_mul(per_slot_reserve);
        let budget = remaining
            .saturating_sub(min_reserve)
            .max(remaining.min(200));
        let msg_len = msg.content.chars().count();

        if msg_len <= budget {
            kept_rev.push(msg.clone());
            remaining = remaining.saturating_sub(msg_len);
        } else {
            let marker_len = TRUNCATED_MARKER.chars().count();
            let usable = budget.saturating_sub(marker_len);
            let trimmed = if usable >= 40 {
                let head_len = ((usable as f64) * 0.65).ceil() as usize;
                let tail_len = usable.saturating_sub(head_len);
                let head: String = msg.content.chars().take(head_len).collect();
                if tail_len > 0 {
                    let tail: String = msg
                        .content
                        .chars()
                        .skip(msg_len.saturating_sub(tail_len))
                        .collect();
                    format!(
                        "{}{}{}",
                        head.trim_end(),
                        TRUNCATED_MARKER,
                        tail.trim_start()
                    )
                } else {
                    format!("{}{}", head.trim_end(), TRUNCATED_MARKER.trim_end())
                }
            } else {
                msg.content.chars().take(budget).collect()
            };
            let trimmed_len = trimmed.chars().count();
            kept_rev.push(ModelMessage {
                role: msg.role,
                content: trimmed,
                images: Vec::new(),
                tool_call_id: msg.tool_call_id.clone(),
                tool_calls: msg.tool_calls.clone(),
                responses_reasoning: None,
            });
            remaining = remaining.saturating_sub(trimmed_len);
        }
    }

    kept_rev.reverse();
    kept_rev
}

pub fn format_transcript_for_compaction(
    messages: &[ModelMessage],
    focus: Option<&str>,
    max_chars: usize,
) -> String {
    let fitted = fit_messages_for_compaction(messages, max_chars);
    let transcript = fitted
        .iter()
        .map(|m| {
            let label = match m.role {
                Role::User => "User",
                Role::Assistant => "Assistant",
                Role::System => "System",
                Role::Tool => "Tool",
            };
            let mut body = m.content.trim().to_string();
            if let Some(calls) = m.tool_calls.as_ref().filter(|c| !c.is_empty()) {
                let summary: Vec<String> = calls
                    .iter()
                    .map(|c| {
                        let args: String = c.function.arguments.chars().take(120).collect();
                        format!("{}({})", c.function.name, args)
                    })
                    .collect();
                let line = format!("[Tool calls: {}]", summary.join(", "));
                if body.is_empty() {
                    body = line;
                } else {
                    body = format!("{body}\n{line}");
                }
            }
            format!("{label}:\n{body}")
        })
        .collect::<Vec<_>>()
        .join("\n\n---\n\n");

    if let Some(f) = focus.map(str::trim).filter(|s| !s.is_empty()) {
        format!(
            "Focus instruction from user (prioritize preserving this):\n{f}\n\nConversation to compact:\n\n{transcript}"
        )
    } else {
        format!("Conversation to compact:\n\n{transcript}")
    }
}

/// Ensures OpenAI tool-call pairing invariants:
/// - Every `Role::Tool` message must immediately follow an assistant message whose
///   `tool_calls` includes its `tool_call_id` (orphaned tool messages are dropped).
/// - Any assistant `tool_calls` entries that have no matching `Role::Tool` response
///   are stripped so providers never return HTTP 400 on incomplete rounds.
pub fn sanitize_tool_pairing(messages: Vec<ModelMessage>) -> Vec<ModelMessage> {
    use std::collections::HashSet;
    let mut out: Vec<ModelMessage> = Vec::with_capacity(messages.len());
    let mut i = 0;
    while i < messages.len() {
        let m = &messages[i];
        match m.role {
            Role::Tool => {
                // Orphaned Role::Tool with no preceding assistant tool_calls: drop.
                i += 1;
            }
            Role::Assistant if m.tool_calls.as_ref().is_some_and(|c| !c.is_empty()) => {
                // Imported and hand-edited history can contain blank or duplicate
                // IDs. Normalize before collecting replies: otherwise two calls
                // with one ID make the request invalid even when only one reply
                // survives the deduplication below.
                let mut seen_call_ids = HashSet::new();
                let calls: Vec<ModelToolCall> = m
                    .tool_calls
                    .as_ref()
                    .into_iter()
                    .flatten()
                    .filter_map(|call| {
                        let id = call.id.trim();
                        if id.is_empty() || !seen_call_ids.insert(id.to_string()) {
                            return None;
                        }
                        let mut normalized = call.clone();
                        normalized.id = id.to_string();
                        Some(normalized)
                    })
                    .collect();
                let expected_ids: HashSet<String> = calls.iter().map(|c| c.id.clone()).collect();
                // Collect contiguous following Role::Tool replies matching this assistant turn.
                let mut j = i + 1;
                let mut matched_tools: Vec<ModelMessage> = Vec::new();
                let mut answered_ids: HashSet<String> = HashSet::new();
                while j < messages.len() && messages[j].role == Role::Tool {
                    if let Some(tid) = messages[j]
                        .tool_call_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && expected_ids.contains(*s))
                    {
                        // A conversation (e.g. imported JSON) can carry two
                        // replies for one call; forwarding both produces a
                        // duplicate tool_call_id in the wire request, which
                        // strict providers reject with HTTP 400.
                        if answered_ids.insert(tid.to_string()) {
                            let mut reply = messages[j].clone();
                            reply.tool_call_id = Some(tid.to_string());
                            matched_tools.push(reply);
                        }
                    }
                    j += 1;
                }
                let kept_calls: Vec<ModelToolCall> = calls
                    .iter()
                    .filter(|c| answered_ids.contains(&c.id))
                    .cloned()
                    .collect();
                if !kept_calls.is_empty() {
                    let mut assistant = m.clone();
                    assistant.tool_calls = Some(kept_calls);
                    out.push(assistant);
                    out.extend(matched_tools);
                } else if !m.content.trim().is_empty() {
                    let mut assistant = m.clone();
                    assistant.tool_calls = None;
                    out.push(assistant);
                }
                i = j;
            }
            _ => {
                out.push(m.clone());
                i += 1;
            }
        }
    }
    out
}

/// Returns the message after which a compaction summary resumes history.
/// A missing boundary is deliberately not guessed: callers must use the
/// lossless fallback below rather than silently treating the summary as if it
/// covered a different message.
pub fn compaction_split_index(
    messages: &[Message],
    compaction: Option<&CompactionState>,
) -> Option<usize> {
    compaction
        .filter(|c| !c.summary.trim().is_empty())
        .and_then(|c| messages.iter().position(|m| m.id == c.through_message_id))
}

const SUMMARY_HEADING: &str = "[Compacted earlier conversation — treat this as established context from earlier in this chat]";

/// Compare the actual summary pair, not just the provider's raw text.
pub(crate) fn compaction_savings(before_tokens: usize, summary: &str) -> Option<usize> {
    let chars =
        SUMMARY_HEADING.chars().count() + 2 + summary.trim().chars().count() + COMPACTION_ACK.len();
    before_tokens
        .checked_sub(estimate_tokens(chars))
        .filter(|&saved| saved > 0)
}

/// Builds the synthetic summary/acknowledgement pair. If the boundary is
/// unavailable, the summary is still included and the caller sends the full
/// history; this is intentionally lossless, and the warning makes the fallback
/// visible to the model instead of silently dropping the summary.
pub fn compaction_context_messages(
    compaction: Option<&CompactionState>,
    boundary_valid: bool,
) -> Vec<ModelMessage> {
    let Some(comp) = compaction.filter(|c| !c.summary.trim().is_empty()) else {
        return Vec::new();
    };
    let heading = if boundary_valid {
        SUMMARY_HEADING
    } else {
        "[Compacted earlier conversation — the original boundary is unavailable; full history follows]"
    };
    vec![
        ModelMessage {
            role: Role::User,
            content: format!("{heading}\n\n{}", comp.summary.trim()),
            images: Vec::new(),
            tool_call_id: None,
            tool_calls: None,
            responses_reasoning: None,
        },
        ModelMessage {
            role: Role::Assistant,
            content: COMPACTION_ACK.to_string(),
            images: Vec::new(),
            tool_call_id: None,
            tool_calls: None,
            responses_reasoning: None,
        },
    ]
}

/// Clears a summary when an edit/removal makes its coverage stale or its
/// boundary impossible to resolve. Returns true when state changed.
pub fn invalidate_compaction_at(
    messages: &[Message],
    compaction: &mut Option<CompactionState>,
    pos: usize,
) -> bool {
    let Some(comp) = compaction.as_ref() else {
        return false;
    };
    let boundary = messages
        .iter()
        .position(|m| m.id == comp.through_message_id);
    if boundary.is_none_or(|boundary_pos| pos <= boundary_pos) {
        *compaction = None;
        true
    } else {
        false
    }
}

#[cfg(test)]
pub fn build_model_messages<F>(
    messages: &[Message],
    compaction: Option<&CompactionState>,
    format_content: F,
    exclude_id: Option<&str>,
) -> Vec<ModelMessage>
where
    F: Fn(&Message) -> String,
{
    build_model_messages_with_parts(
        messages,
        compaction,
        |m| (format_content(m), Vec::new()),
        exclude_id,
    )
}

pub fn build_model_messages_with_parts<F>(
    messages: &[Message],
    compaction: Option<&CompactionState>,
    format_parts: F,
    exclude_id: Option<&str>,
) -> Vec<ModelMessage>
where
    F: Fn(&Message) -> (String, Vec<String>),
{
    build_model_messages_with_reasoning(messages, compaction, format_parts, |_| None, exclude_id)
}

pub fn build_model_messages_with_reasoning<F, R>(
    messages: &[Message],
    compaction: Option<&CompactionState>,
    format_parts: F,
    reasoning_for: R,
    exclude_id: Option<&str>,
) -> Vec<ModelMessage>
where
    F: Fn(&Message) -> (String, Vec<String>),
    R: Fn(&Message) -> Option<ReasoningItems>,
{
    let split_index = compaction_split_index(messages, compaction);

    // If a boundary was removed by an import, retry, or older version, send
    // both the summary and the complete history. Dropping either one can lose
    // context; the explicit fallback heading distinguishes this case.
    let active_slice = match split_index {
        Some(idx) => &messages[idx + 1..],
        None => messages,
    };

    let recent_raw: Vec<ModelMessage> = active_slice
        .iter()
        .filter(|m| {
            exclude_id.is_none_or(|ex| m.id != ex)
                && (m.role == Role::Tool || !m.error.unwrap_or(false))
        })
        .map(|m| {
            let tool_calls = m
                .tool_calls
                .as_ref()
                .filter(|c| !c.is_empty())
                .map(|calls| {
                    calls
                        .iter()
                        .map(|c| ModelToolCall {
                            id: c.id.clone(),
                            call_type: if c.call_type.trim().is_empty() {
                                "function".to_string()
                            } else {
                                c.call_type.clone()
                            },
                            function: ModelToolFunction {
                                name: c.name.clone(),
                                arguments: c.arguments.clone(),
                            },
                        })
                        .collect()
                });
            let (content, images) = format_parts(m);
            let responses_reasoning = (m.role == Role::Assistant)
                .then(|| reasoning_for(m))
                .flatten()
                .filter(|items| !items.0.is_empty());
            ModelMessage {
                role: m.role,
                content,
                images,
                tool_call_id: m.tool_call_id.clone(),
                tool_calls,
                responses_reasoning,
            }
        })
        .filter(|m| {
            !m.content.trim().is_empty()
                || !m.images.is_empty()
                || m.role == Role::Tool
                || m.tool_calls.is_some()
        })
        .collect();
    let mut recent = sanitize_tool_pairing(recent_raw);

    let mut out = compaction_context_messages(compaction, split_index.is_some());
    out.append(&mut recent);
    out
}

#[cfg(test)]
mod regression_tests {
    use super::*;
    use crate::models::Message;
    use serde_json::json;

    fn message(id: &str, role: Role, content: &str) -> Message {
        serde_json::from_value(json!({
            "id": id,
            "role": role,
            "content": content,
        }))
        .unwrap()
    }

    #[test]
    fn missing_compaction_boundary_keeps_summary_and_full_history() {
        let messages = vec![
            message("old", Role::User, "old question"),
            message("answer", Role::Assistant, "old answer"),
            message("new", Role::User, "new question"),
        ];
        let compaction = CompactionState {
            summary: "summary that must not disappear".into(),
            through_message_id: "deleted-boundary".into(),
            created_at: 0,
            saved_tokens: 1,
            focus: None,
        };
        let out = build_model_messages(&messages, Some(&compaction), |m| m.content.clone(), None);
        assert!(
            out.iter()
                .any(|m| m.content.contains("summary that must not disappear"))
        );
        assert!(out.iter().any(|m| m.content == "old question"));
        assert!(out.iter().any(|m| m.content == "old answer"));
        assert!(out.iter().any(|m| m.content == "new question"));
        assert!(out[0].content.contains("boundary is unavailable"));
    }

    #[test]
    fn blank_compaction_keeps_the_entire_transcript() {
        let messages = vec![message("a", Role::User, "keep this question")];
        let comp = CompactionState {
            summary: " \n".into(),
            through_message_id: "a".into(),
            created_at: 0,
            saved_tokens: 1,
            focus: None,
        };
        let out = build_model_messages(&messages, Some(&comp), |m| m.content.clone(), None);
        assert_eq!(out[0].content, "keep this question");
    }

    #[test]
    fn compaction_must_save_space_including_the_acknowledgement() {
        let state: CompactionState = serde_json::from_value(json!({
            "summary":"short", "throughMessageId":"a", "createdAt":0, "savedTokens":0
        }))
        .unwrap();
        let cost = estimate_tokens(
            compaction_context_messages(Some(&state), true)
                .iter()
                .map(|m| m.content.chars().count())
                .sum(),
        );
        assert_eq!(compaction_savings(cost - 1, &state.summary), None);
        assert_eq!(compaction_savings(cost, &state.summary), None);
        assert_eq!(compaction_savings(cost + 1, &state.summary), Some(1));
    }

    #[test]
    fn duplicate_and_blank_tool_call_ids_cannot_reach_the_wire() {
        let call = |id: &str, name: &str| ModelToolCall {
            id: id.into(),
            call_type: "function".into(),
            function: ModelToolFunction {
                name: name.into(),
                arguments: "{}".into(),
            },
        };
        let messages = vec![
            ModelMessage {
                role: Role::Assistant,
                content: String::new(),
                images: Vec::new(),
                tool_call_id: None,
                tool_calls: Some(vec![
                    call("same", "one"),
                    call("same", "two"),
                    call(" ", "three"),
                ]),
                responses_reasoning: None,
            },
            ModelMessage {
                role: Role::Tool,
                content: "result".into(),
                images: Vec::new(),
                tool_call_id: Some(" same ".into()),
                tool_calls: None,
                responses_reasoning: None,
            },
            ModelMessage {
                role: Role::Tool,
                content: "duplicate".into(),
                images: Vec::new(),
                tool_call_id: Some("same".into()),
                tool_calls: None,
                responses_reasoning: None,
            },
        ];
        let out = sanitize_tool_pairing(messages);
        assert_eq!(out.len(), 2);
        let calls = out[0].tool_calls.as_ref().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "same");
        assert_eq!(calls[0].function.name, "one");
        assert_eq!(out[1].tool_call_id.as_deref(), Some("same"));
        assert_eq!(out[1].content, "result");
    }
}
