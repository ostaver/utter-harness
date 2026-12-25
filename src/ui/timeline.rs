//! Conversation navigation model: prompt timeline markers, sticky-prompt
//! tracking, keyboard prompt jumping, turn-separation classification, and
//! human-friendly hover timestamps.

use super::thought_line::ActivityRows;
use crate::models::{Message, Role};
use chrono::{DateTime, Datelike, Local, TimeZone, Timelike};

/// One user prompt in the conversation timeline rail and sticky prompt banner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PromptMarker {
    /// 0-based index among user prompts in this conversation.
    pub prompt_index: usize,
    /// `ActivityRows` row index of this user message in `ListState`.
    pub row_index: usize,
    /// Stable message id for jump highlight pulses and keys.
    pub message_id: String,
    /// Compact prompt excerpt for the timeline hover card headline.
    pub prompt_excerpt: String,
    /// Single-line prompt excerpt for the sticky prompt bar.
    pub sticky_excerpt: String,
    /// Excerpt from the assistant reply that answered this prompt, if any.
    pub reply_excerpt: Option<String>,
    /// Epoch milliseconds when the prompt was sent.
    pub created_at: Option<i64>,
}

/// Precomputed per-render navigation metadata aligned to `ActivityRows`.
#[derive(Debug, Default, Clone)]
pub(super) struct ConversationTimeline {
    pub prompts: Vec<PromptMarker>,
    /// For each `ActivityRows` row, the owning `prompt_index` (if any).
    pub row_to_prompt: Vec<Option<usize>>,
    /// True when an assistant/system row directly follows another agent row
    /// (no intervening user prompt), indicating consecutive agent turns.
    pub consecutive_agent_row: Vec<bool>,
    /// True when a user row starts a new exchange after an earlier row.
    pub new_exchange_row: Vec<bool>,
}

impl ConversationTimeline {
    /// Builds the prompt markers and row-level turn classifiers from the
    /// active conversation's messages and current `ActivityRows`.
    pub fn build(messages: &[Message], rows: &ActivityRows) -> Self {
        let row_count = rows.len();
        let mut timeline = Self {
            prompts: Vec::new(),
            row_to_prompt: Vec::with_capacity(row_count),
            consecutive_agent_row: Vec::with_capacity(row_count),
            new_exchange_row: Vec::with_capacity(row_count),
        };
        let mut current_prompt: Option<usize> = None;
        let mut prev_was_agent = false;

        for row in 0..row_count {
            let Some(range) = rows.range(row) else {
                timeline.row_to_prompt.push(current_prompt);
                timeline.consecutive_agent_row.push(false);
                timeline.new_exchange_row.push(false);
                continue;
            };
            let Some(turn) = messages.get(range) else {
                timeline.row_to_prompt.push(current_prompt);
                timeline.consecutive_agent_row.push(false);
                timeline.new_exchange_row.push(false);
                continue;
            };
            let first = &turn[0];
            let last = turn.last().unwrap_or(first);

            match first.role {
                Role::User => {
                    let prompt_index = timeline.prompts.len();
                    let raw = if first.content.trim().is_empty() && !first.attachments.is_empty() {
                        first
                            .attachments
                            .iter()
                            .map(|a| a.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    } else {
                        first.content.clone()
                    };
                    timeline.prompts.push(PromptMarker {
                        prompt_index,
                        row_index: row,
                        message_id: first.id.clone(),
                        prompt_excerpt: summarize_excerpt(&raw, 108),
                        sticky_excerpt: summarize_excerpt(&raw, 136),
                        reply_excerpt: None,
                        created_at: first.created_at,
                    });
                    current_prompt = Some(prompt_index);
                    timeline.row_to_prompt.push(current_prompt);
                    timeline.consecutive_agent_row.push(false);
                    timeline.new_exchange_row.push(row > 0);
                    prev_was_agent = false;
                }
                Role::Assistant | Role::System => {
                    if let Some(pidx) = current_prompt {
                        let candidate = turn
                            .iter()
                            .rev()
                            .find(|m| {
                                matches!(m.role, Role::Assistant | Role::System)
                                    && !m.content.trim().is_empty()
                            })
                            .map(|m| m.content.as_str())
                            .or_else(|| {
                                (!last.content.trim().is_empty()).then_some(last.content.as_str())
                            });
                        if let Some(reply_text) = candidate {
                            timeline.prompts[pidx].reply_excerpt =
                                Some(summarize_excerpt(reply_text, 152));
                        }
                    }
                    timeline.row_to_prompt.push(current_prompt);
                    timeline.consecutive_agent_row.push(prev_was_agent);
                    timeline.new_exchange_row.push(false);
                    prev_was_agent = true;
                }
                Role::Tool => {
                    timeline.row_to_prompt.push(current_prompt);
                    timeline.consecutive_agent_row.push(false);
                    timeline.new_exchange_row.push(false);
                    prev_was_agent = true;
                }
            }
        }

        timeline
    }

    /// Returns the prompt currently active in the viewport based on `ListState`'s
    /// logical scroll top row.
    pub fn active_prompt_index(&self, top_row: usize) -> Option<usize> {
        if self.prompts.is_empty() {
            return None;
        }
        let clamped = top_row.min(self.row_to_prompt.len().saturating_sub(1));
        // If rows exist before the first user prompt (e.g. system notice), highlight prompt 0.
        self.row_to_prompt
            .get(clamped)
            .copied()
            .flatten()
            .or(Some(0))
    }

    /// Returns the prompt that should be pinned in the sticky banner once the
    /// user has scrolled past the prompt bubble into its response.
    pub fn sticky_prompt_for_scroll(
        &self,
        top_row: usize,
        offset_in_item_px: f32,
    ) -> Option<&PromptMarker> {
        if self.row_to_prompt.is_empty() {
            return None;
        }
        let clamped = top_row.min(self.row_to_prompt.len() - 1);
        let pidx = self.row_to_prompt[clamped]?;
        let marker = self.prompts.get(pidx)?;
        if top_row > marker.row_index || (top_row == marker.row_index && offset_in_item_px > 58.0) {
            Some(marker)
        } else {
            None
        }
    }

    /// Computes the next or previous prompt target `(row_index, message_id)` for
    /// keyboard prompt jumping (`direction < 0` = previous, `direction > 0` = next).
    pub fn adjacent_prompt(
        &self,
        current_top_row: usize,
        current_offset_px: f32,
        direction: isize,
    ) -> Option<(usize, String)> {
        if self.prompts.is_empty() || direction == 0 {
            return None;
        }
        if direction < 0 {
            // Find the last prompt at or before `current_top_row`.
            let i = self
                .prompts
                .iter()
                .rposition(|p| p.row_index <= current_top_row)?;
            let cur = &self.prompts[i];
            // If scrolled down into this prompt's response (or past its top),
            // jump cleanly back to this prompt first.
            let target_idx = if current_top_row > cur.row_index || current_offset_px > 16.0 {
                i
            } else {
                i.checked_sub(1)?
            };
            let target = &self.prompts[target_idx];
            Some((target.row_index, target.message_id.clone()))
        } else {
            let target = self
                .prompts
                .iter()
                .find(|p| p.row_index > current_top_row)?;
            Some((target.row_index, target.message_id.clone()))
        }
    }
}

/// Formats an epoch-millisecond timestamp for hover labels and timeline cards.
/// Same-day timestamps render as `12:11 PM`; earlier days include month/day.
pub(super) fn format_message_timestamp(created_at_ms: i64, now: DateTime<Local>) -> Option<String> {
    let dt = Local.timestamp_millis_opt(created_at_ms).single()?;
    let (is_pm, hour12) = dt.hour12();
    let suffix = if is_pm { "PM" } else { "AM" };
    let clock = format!("{hour12}:{:02} {suffix}", dt.minute());
    if dt.date_naive() == now.date_naive() {
        Some(clock)
    } else {
        let month = short_month(dt.month());
        if dt.year() == now.year() {
            Some(format!("{month} {} · {clock}", dt.day()))
        } else {
            Some(format!("{month} {}, {} · {clock}", dt.day(), dt.year()))
        }
    }
}

fn short_month(month: u32) -> &'static str {
    match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        _ => "Dec",
    }
}

/// Collapses whitespace and strips light markdown decoration for readable
/// single-paragraph excerpts, truncating cleanly on a word boundary with `…`.
pub(super) fn summarize_excerpt(text: &str, max_chars: usize) -> String {
    let mut compact = String::with_capacity(text.len().min(max_chars + 16));
    let mut fallback = String::new();
    let mut prev_space = true;
    let mut in_fence = false;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if line.is_empty() {
            continue;
        }
        if in_fence {
            if fallback.chars().count() <= max_chars + 16 {
                if !fallback.is_empty() {
                    fallback.push(' ');
                }
                fallback.push_str(line);
            }
            continue;
        }
        let stripped = line.trim_start_matches(['#', '>', '-', '*', ' ']);
        for ch in stripped.chars() {
            if ch.is_whitespace() {
                if !prev_space {
                    compact.push(' ');
                    prev_space = true;
                }
            } else {
                compact.push(ch);
                prev_space = false;
            }
        }
        if !prev_space {
            compact.push(' ');
            prev_space = true;
        }
        if compact.chars().count() > max_chars + 24 {
            break;
        }
    }
    let source = if compact.trim().is_empty() {
        fallback.trim()
    } else {
        compact.trim()
    };
    let trimmed = source;
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let mut cutoff_byte = 0;
    let mut last_space_byte = None;
    for (count, (byte_idx, ch)) in trimmed.char_indices().enumerate() {
        if count >= max_chars {
            break;
        }
        cutoff_byte = byte_idx + ch.len_utf8();
        if ch == ' ' {
            last_space_byte = Some(byte_idx);
        }
    }
    let end = last_space_byte
        .filter(|&sp| sp >= cutoff_byte / 2)
        .unwrap_or(cutoff_byte);
    let mut out = trimmed[..end].trim_end().to_owned();
    out.push('…');
    out
}

/// Returns `(single_line_preview, non_empty_line_count)` for collapsed messages.
pub(super) fn collapsed_message_summary(text: &str, max_chars: usize) -> (String, usize) {
    let lines = text.lines().filter(|l| !l.trim().is_empty()).count().max(1);
    (summarize_excerpt(text, max_chars), lines)
}

#[cfg(test)]
mod tests {
    use super::{
        ActivityRows, ConversationTimeline, collapsed_message_summary, format_message_timestamp,
        summarize_excerpt,
    };
    use crate::models::Message;
    use chrono::{Local, TimeZone};
    use serde_json::json;

    fn sample_messages() -> Vec<Message> {
        serde_json::from_value(json!([
            {"id":"u1","role":"user","content":"First prompt about Rust lifetimes","createdAt":1700000000000_i64},
            {"id":"a1","role":"assistant","content":"Here is a detailed explanation of lifetimes.","createdAt":1700000005000_i64},
            {"id":"a1b","role":"assistant","content":"Continued follow-up agent turn.","createdAt":1700000010000_i64},
            {"id":"u2","role":"user","content":"Second prompt about GPUI lists","createdAt":1700000020000_i64},
            {"id":"a2-call","role":"assistant","content":"Checking files","toolCalls":[{"id":"t1","name":"read_file","arguments":"{}"}]},
            {"id":"t1-res","role":"tool","content":"file contents","toolCallId":"t1","toolInfo":{"name":"read_file","args":"lib.rs"}},
            {"id":"a2-final","role":"assistant","content":"GPUI ListState handles variable-height rows.","createdAt":1700000030000_i64}
        ]))
        .unwrap()
    }

    #[test]
    fn timeline_maps_prompts_consecutive_agent_turns_and_replies() {
        let msgs = sample_messages();
        let mut rows = ActivityRows::default();
        assert_eq!(rows.refresh(&msgs, None, true), 5);
        let tl = ConversationTimeline::build(&msgs, &rows);

        assert_eq!(tl.prompts.len(), 2);
        assert_eq!(tl.prompts[0].row_index, 0);
        assert_eq!(
            tl.prompts[0].reply_excerpt.as_deref(),
            Some("Continued follow-up agent turn.")
        );
        assert_eq!(tl.prompts[1].row_index, 3);
        assert_eq!(
            tl.prompts[1].reply_excerpt.as_deref(),
            Some("GPUI ListState handles variable-height rows.")
        );

        assert_eq!(
            tl.row_to_prompt,
            vec![Some(0), Some(0), Some(0), Some(1), Some(1)]
        );
        assert_eq!(
            tl.consecutive_agent_row,
            vec![false, false, true, false, false]
        );
        assert_eq!(tl.new_exchange_row, vec![false, false, false, true, false]);
    }

    #[test]
    fn sticky_prompt_appears_only_when_scrolled_past_prompt() {
        let msgs = sample_messages();
        let mut rows = ActivityRows::default();
        rows.refresh(&msgs, None, true);
        let tl = ConversationTimeline::build(&msgs, &rows);

        // Prompt 0 visible at top -> no sticky bar.
        assert!(tl.sticky_prompt_for_scroll(0, 0.0).is_none());
        assert!(tl.sticky_prompt_for_scroll(0, 40.0).is_none());
        // Scrolled deep into tall prompt 0 -> sticky bar shows prompt 0.
        assert_eq!(
            tl.sticky_prompt_for_scroll(0, 72.0).map(|p| p.prompt_index),
            Some(0)
        );
        // Reading assistant reply row 1 -> sticky bar shows prompt 0.
        assert_eq!(
            tl.sticky_prompt_for_scroll(1, 0.0).map(|p| p.prompt_index),
            Some(0)
        );
        // Prompt 1 visible at top -> no sticky bar.
        assert!(tl.sticky_prompt_for_scroll(3, 10.0).is_none());
        // Reading prompt 1's response row 4 -> sticky bar shows prompt 1.
        assert_eq!(
            tl.sticky_prompt_for_scroll(4, 0.0).map(|p| p.prompt_index),
            Some(1)
        );
    }

    #[test]
    fn adjacent_prompt_navigation_handles_mid_response_and_bounds() {
        let msgs = sample_messages();
        let mut rows = ActivityRows::default();
        rows.refresh(&msgs, None, true);
        let tl = ConversationTimeline::build(&msgs, &rows);

        // From top of prompt 0: prev is None, next is prompt 1 (row 3).
        assert!(tl.adjacent_prompt(0, 0.0, -1).is_none());
        assert_eq!(tl.adjacent_prompt(0, 0.0, 1), Some((3, "u2".into())));

        // From mid-response row 2: prev snaps to prompt 0 (row 0), next jumps to prompt 1 (row 3).
        assert_eq!(tl.adjacent_prompt(2, 0.0, -1), Some((0, "u1".into())));
        assert_eq!(tl.adjacent_prompt(2, 0.0, 1), Some((3, "u2".into())));

        // From top of prompt 1 (row 3): prev jumps to prompt 0 (row 0), next is None.
        assert_eq!(tl.adjacent_prompt(3, 0.0, -1), Some((0, "u1".into())));
        assert!(tl.adjacent_prompt(3, 0.0, 1).is_none());

        // From prompt 1's reply (row 4): prev jumps back to prompt 1 (row 3).
        assert_eq!(tl.adjacent_prompt(4, 0.0, -1), Some((3, "u2".into())));
    }

    #[test]
    fn timestamp_formatting_matches_day_and_year_boundaries() {
        let now = Local.with_ymd_and_hms(2026, 12, 25, 17, 30, 0).unwrap();
        let same_day = Local.with_ymd_and_hms(2026, 12, 25, 12, 11, 0).unwrap();
        let midnight = Local.with_ymd_and_hms(2026, 12, 25, 0, 5, 0).unwrap();
        let earlier_day = Local.with_ymd_and_hms(2026, 12, 24, 9, 4, 0).unwrap();
        let prev_year = Local.with_ymd_and_hms(2025, 11, 3, 15, 22, 0).unwrap();

        assert_eq!(
            format_message_timestamp(same_day.timestamp_millis(), now).as_deref(),
            Some("12:11 PM")
        );
        assert_eq!(
            format_message_timestamp(midnight.timestamp_millis(), now).as_deref(),
            Some("12:05 AM")
        );
        assert_eq!(
            format_message_timestamp(earlier_day.timestamp_millis(), now).as_deref(),
            Some("Dec 24 · 9:04 AM")
        );
        assert_eq!(
            format_message_timestamp(prev_year.timestamp_millis(), now).as_deref(),
            Some("Nov 3, 2025 · 3:22 PM")
        );
    }

    #[test]
    fn excerpt_collapses_markdown_and_truncates_cleanly() {
        let raw = "```rust\nfn main() {}\n```\n## Heading\nHello   world\nfrom Utter Harness";
        assert_eq!(
            summarize_excerpt(raw, 80),
            "Heading Hello world from Utter Harness"
        );
        assert_eq!(
            summarize_excerpt("commit everything you see separately in the git branch", 26),
            "commit everything you see…"
        );
        let (summary, lines) = collapsed_message_summary("line one\n\nline two\nline three", 40);
        assert_eq!(lines, 3);
        assert_eq!(summary, "line one line two line three");
    }
}
