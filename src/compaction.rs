use crate::models::{AttachmentFile, CompactionState, Message, Role};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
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

/// Session-only request selection. The original compaction boundary still applies
/// when the summary is hidden; excluding it must never resurrect earlier turns.
#[derive(Clone, Default)]
pub(crate) struct ContextFilter {
    pub messages: HashSet<String>,
    pub files: HashSet<String>,
    pub omit_summary: bool,
}

impl ContextFilter {
    pub fn is_empty(&self) -> bool {
        self.messages.is_empty() && self.files.is_empty() && !self.omit_summary
    }

    pub fn files<'a>(
        &'a self,
        msg: &'a Message,
    ) -> impl Iterator<Item = &'a AttachmentFile> + Clone {
        msg.attachments
            .iter()
            .filter(|f| !self.files.contains(&f.id))
    }

    pub fn includes(&self, m: &Message, replace: Option<&str>) -> bool {
        replace != Some(&m.id)
            && !self.messages.contains(&m.id)
            && (m.role == Role::Tool || !m.error.unwrap_or(false))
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
    build_model_messages_with_reasoning(
        messages,
        compaction,
        format_parts,
        |_| None,
        exclude_id,
        &ContextFilter::default(),
    )
}

/// Returns `true` for standalone user-initiated `!!` terminal runs.
pub(crate) fn is_user_terminal_message(m: &Message) -> bool {
    m.role == Role::Tool
        && m.tool_call_id.is_none()
        && m.tool_info
            .as_ref()
            .is_some_and(|info| info.name == "terminal")
}

/// Formats a completed user-initiated `!!` terminal run as structured user
/// context so every provider sees the command, working directory, exit status,
/// and output without needing an assistant `tool_call_id`.
pub(crate) fn format_user_terminal_for_model(m: &Message) -> String {
    let info = m.tool_info.as_ref();
    let cmd = info.map_or("", |i| i.args.as_str()).trim();
    let cwd = info
        .and_then(|i| i.target_path.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let status = info
        .and_then(|i| i.summary.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(if m.error.unwrap_or(false) {
            "error"
        } else {
            "ok"
        });
    let output = m.content.trim();
    let mut out = String::from("<user_terminal_command>\n");
    if !cmd.is_empty() {
        out.push_str("command: ");
        out.push_str(cmd);
        out.push('\n');
    }
    if let Some(dir) = cwd {
        out.push_str("cwd: ");
        out.push_str(dir);
        out.push('\n');
    }
    out.push_str("status: ");
    out.push_str(status);
    out.push_str("\noutput:\n");
    if output.is_empty() {
        out.push_str("(no output)\n");
    } else {
        out.push_str(output);
        out.push('\n');
    }
    out.push_str("</user_terminal_command>");
    out
}

pub(crate) fn build_model_messages_with_reasoning<F, R>(
    messages: &[Message],
    compaction: Option<&CompactionState>,
    mut format_parts: F,
    reasoning_for: R,
    exclude_id: Option<&str>,
    filter: &ContextFilter,
) -> Vec<ModelMessage>
where
    F: FnMut(&Message) -> (String, Vec<String>),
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
        .filter(|m| filter.includes(m, exclude_id))
        .filter_map(|m| {
            if is_user_terminal_message(m) {
                if m.tool_info.as_ref().is_some_and(|i| i.running) {
                    return None;
                }
                return Some(ModelMessage {
                    role: Role::User,
                    content: format_user_terminal_for_model(m),
                    images: Vec::new(),
                    tool_call_id: None,
                    tool_calls: None,
                    responses_reasoning: None,
                });
            }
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
            Some(ModelMessage {
                role: m.role,
                content,
                images,
                tool_call_id: m.tool_call_id.clone(),
                tool_calls,
                responses_reasoning,
            })
        })
        .filter(|m| {
            !m.content.trim().is_empty()
                || !m.images.is_empty()
                || m.role == Role::Tool
                || m.tool_calls.is_some()
        })
        .collect();
    let mut recent = sanitize_tool_pairing(recent_raw);

    let mut out = compaction_context_messages(
        compaction.filter(|_| !filter.omit_summary),
        split_index.is_some(),
    );
    out.append(&mut recent);
    out
}

/// High-water mark above which older tool outputs and settled encrypted
/// reasoning blobs are pruned from the wire request (never mutating saved
/// chat history). Below this threshold, wire messages remain byte-identical
/// so provider prompt caches stay warm across turns.
const WIRE_PRUNE_WINDOW_RATIO_NUM: u64 = 65;
const WIRE_PRUNE_WINDOW_RATIO_DEN: u64 = 100;
const WIRE_PRUNE_FALLBACK_CHARS: usize = 180_000;
const WIRE_PRUNE_KEEP_RECENT_USER_TURNS: usize = 2;
const STALE_TOOL_OUTPUT_MAX_CHARS: usize = 2_000;
const STALE_TOOL_HEAD_CHARS: usize = 1_100;
const STALE_TOOL_TAIL_CHARS: usize = 700;

/// Prune oversized old `Role::Tool` outputs and settled `responses_reasoning`
/// blobs from outgoing wire messages once active context crosses the high-water
/// mark (65% of `context_window`, or 180k chars when unknown).
///
/// The active tool loop and the most recent user turns are never modified.
/// Returns `true` if any message was pruned.
pub fn prune_stale_context_for_wire(
    messages: &mut [ModelMessage],
    context_window: Option<u64>,
) -> bool {
    let total_chars: usize = messages
        .iter()
        .map(|m| {
            let reasoning_bytes = m
                .responses_reasoning
                .as_ref()
                .map(|r| r.0.iter().map(|v| v.to_string().len()).sum::<usize>())
                .unwrap_or(0);
            let tool_call_chars = m
                .tool_calls
                .as_ref()
                .map(|calls| {
                    calls
                        .iter()
                        .map(|c| c.function.name.len() + c.function.arguments.len())
                        .sum::<usize>()
                })
                .unwrap_or(0);
            m.content.chars().count() + tool_call_chars + reasoning_bytes
        })
        .sum();
    let est_tokens = estimate_tokens(total_chars) as u64;
    let over_threshold = match context_window.filter(|&w| w >= 8_192) {
        Some(window) => {
            est_tokens.saturating_mul(WIRE_PRUNE_WINDOW_RATIO_DEN)
                >= window.saturating_mul(WIRE_PRUNE_WINDOW_RATIO_NUM)
        }
        None => total_chars >= WIRE_PRUNE_FALLBACK_CHARS,
    };
    if !over_threshold {
        return false;
    }

    // Protect everything from the Nth-most-recent user turn onward.
    let mut user_turns_seen = 0usize;
    let mut protected_from = messages.len();
    for (idx, msg) in messages.iter().enumerate().rev() {
        if msg.role == Role::User {
            user_turns_seen += 1;
            protected_from = idx;
            if user_turns_seen >= WIRE_PRUNE_KEEP_RECENT_USER_TURNS {
                break;
            }
        }
    }
    if protected_from == 0 {
        return false;
    }

    let mut pruned = false;
    for msg in &mut messages[..protected_from] {
        if msg.role == Role::Assistant && msg.responses_reasoning.take().is_some() {
            pruned = true;
        }
        if msg.role == Role::Tool {
            let char_len = msg.content.chars().count();
            if char_len > STALE_TOOL_OUTPUT_MAX_CHARS {
                let head: String = msg.content.chars().take(STALE_TOOL_HEAD_CHARS).collect();
                let tail: String = msg
                    .content
                    .chars()
                    .skip(char_len.saturating_sub(STALE_TOOL_TAIL_CHARS))
                    .collect();
                let omitted =
                    char_len.saturating_sub(STALE_TOOL_HEAD_CHARS + STALE_TOOL_TAIL_CHARS);
                msg.content = format!(
                    "{}\n\n[…{omitted} chars omitted from earlier tool output…]\n\n{}",
                    head.trim_end(),
                    tail.trim_start()
                );
                pruned = true;
            }
        }
    }
    pruned
}

/// Decide whether a completed turn should trigger automatic background
/// compaction to keep context inside the model's window and below
/// long-context pricing tiers.
pub fn should_auto_compact(
    used_tokens: u64,
    context_window: Option<u64>,
    long_context_threshold: Option<u64>,
) -> bool {
    if used_tokens == 0 {
        return false;
    }
    if let Some(window) = context_window.filter(|&w| w >= 16_384)
        && used_tokens.saturating_mul(100) >= window.saturating_mul(80)
    {
        return true;
    }
    if let Some(lc) = long_context_threshold.filter(|&t| t >= 32_768)
        && used_tokens.saturating_mul(100) >= lc.saturating_mul(90)
    {
        return true;
    }
    false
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

    #[test]
    fn prune_stale_context_is_noop_below_threshold_and_prunes_older_turns_above() {
        let big_tool = "x".repeat(12_000);
        let mk_msg = |role: Role, content: &str| ModelMessage {
            role,
            content: content.to_string(),
            images: Vec::new(),
            tool_call_id: (role == Role::Tool).then(|| "call_1".into()),
            tool_calls: None,
            responses_reasoning: None,
        };
        let mut msgs = vec![
            mk_msg(Role::User, "turn 1"),
            ModelMessage {
                responses_reasoning: Some(ReasoningItems(vec![json!({
                    "type": "reasoning",
                    "id": "rs_old",
                    "summary": [],
                    "encrypted_content": "opaque_old"
                })])),
                ..mk_msg(Role::Assistant, "working")
            },
            mk_msg(Role::Tool, &big_tool),
            mk_msg(Role::User, "turn 2"),
            ModelMessage {
                responses_reasoning: Some(ReasoningItems(vec![json!({
                    "type": "reasoning",
                    "id": "rs_recent",
                    "summary": [],
                    "encrypted_content": "opaque_recent"
                })])),
                ..mk_msg(Role::Assistant, "recent")
            },
            mk_msg(Role::Tool, &big_tool),
            mk_msg(Role::User, "turn 3"),
        ];

        // Below threshold for a 200k window -> no-op (preserves byte-identical cache prefix).
        let mut below = msgs.clone();
        assert!(!prune_stale_context_for_wire(&mut below, Some(200_000)));
        assert_eq!(below, msgs);

        // Above threshold for a tiny 8,192 window -> prunes turn 1 tool + reasoning only.
        assert!(prune_stale_context_for_wire(&mut msgs, Some(8_192)));
        assert!(msgs[1].responses_reasoning.is_none());
        assert!(
            msgs[2]
                .content
                .contains("chars omitted from earlier tool output")
        );
        assert!(msgs[2].content.chars().count() < big_tool.len());
        // Recent turns (turn 2 & 3) stay intact.
        assert!(msgs[4].responses_reasoning.is_some());
        assert_eq!(msgs[5].content, big_tool);
    }

    #[test]
    fn should_auto_compact_checks_window_and_long_context_threshold() {
        assert!(!should_auto_compact(100_000, Some(200_000), None));
        assert!(should_auto_compact(160_000, Some(200_000), None));
        assert!(!should_auto_compact(
            200_000,
            Some(1_000_000),
            Some(272_000)
        ));
        assert!(should_auto_compact(245_000, Some(1_000_000), Some(272_000)));
        assert!(!should_auto_compact(0, Some(16_384), None));
    }

    #[test]
    fn user_terminal_messages_are_forwarded_to_model_including_errors() {
        let terminal_err = Message {
            id: "t1".into(),
            role: Role::Tool,
            content: "[stderr]\nhey : not recognized".into(),
            created_at: None,
            error: Some(true),
            interruption: None,
            notice: None,
            thinking: None,
            thought_ms: None,
            work_ms: None,
            model: None,
            reasoning_effort: None,
            usage: None,
            tokens_per_second: None,
            attachments: Vec::new(),
            tool_calls: None,
            tool_call_id: None,
            tool_info: Some(crate::models::ToolInfo {
                name: "terminal".into(),
                args: "hey".into(),
                running: false,
                is_error: true,
                summary: Some("exit 1".into()),
                target_path: Some("C:\\Users\\filip".into()),
                ..Default::default()
            }),
        };
        let mut terminal_running = terminal_err.clone();
        terminal_running.id = "t2".into();
        terminal_running.tool_info.as_mut().unwrap().running = true;

        let user_followup = Message {
            id: "u1".into(),
            role: Role::User,
            content: "do you see the error?".into(),
            created_at: None,
            error: None,
            interruption: None,
            notice: None,
            thinking: None,
            thought_ms: None,
            work_ms: None,
            model: None,
            reasoning_effort: None,
            usage: None,
            tokens_per_second: None,
            attachments: Vec::new(),
            tool_calls: None,
            tool_call_id: None,
            tool_info: None,
        };

        let out = build_model_messages(
            &[terminal_err.clone(), terminal_running, user_followup],
            None,
            |m| m.content.clone(),
            None,
        );
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].role, Role::User);
        assert!(out[0].content.contains("<user_terminal_command>"));
        assert!(out[0].content.contains("command: hey"));
        assert!(out[0].content.contains("status: exit 1"));
        assert!(out[0].content.contains("hey : not recognized"));
        assert_eq!(out[1].content, "do you see the error?");

        // ContextFilter can exclude a specific terminal command.
        let mut filter = ContextFilter::default();
        filter.messages.insert("t1".into());
        let filtered = build_model_messages_with_reasoning(
            &[terminal_err],
            None,
            |m| (m.content.clone(), Vec::new()),
            |_| None,
            None,
            &filter,
        );
        assert!(filtered.is_empty());
    }
}
