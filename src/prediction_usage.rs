//! Side-turn accounting is persisted alongside, never inside, model history.
use crate::models::{Conversation, Message, Role, Usage};
use serde::{Deserialize, Serialize};

const PURPOSE: &str = "composer-prediction";
// Room for four 500-character choices even with four-byte UTF-8 characters.
const MAX_REPLY_BYTES: usize = 8192;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PredictionCompletion {
    pub offered: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
}

impl PredictionCompletion {
    pub fn offered(reply: String) -> Self {
        Self {
            offered: true,
            // Never truncate into a different, potentially actionable suggestion.
            reply: (reply.len() <= MAX_REPLY_BYTES).then_some(reply),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PredictionUsage {
    pub id: String,
    pub leaf_id: String,
    pub purpose: String,
    pub api: String,
    pub provider: String,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    pub stop_reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    pub duration: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttft: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completion: Option<PredictionCompletion>,
    /// Each insertion belongs to this offer ID, including subsequent picker changes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accepted_ranks: Vec<usize>,
    #[serde(default)]
    pub invalidated: bool,
}

impl Default for PredictionUsage {
    fn default() -> Self {
        Self {
            id: String::new(),
            leaf_id: String::new(),
            purpose: PURPOSE.into(),
            api: "chat/completions".into(),
            provider: String::new(),
            model: String::new(),
            usage: None,
            stop_reason: String::new(),
            error_message: None,
            duration: 0,
            ttft: None,
            completion: None,
            accepted_ranks: Vec::new(),
            invalidated: false,
        }
    }
}

impl PredictionUsage {
    pub fn accept(&mut self, rank: usize) {
        self.accepted_ranks.push(rank);
    }
}

#[derive(Default)]
pub struct SessionUsage {
    pub reported_tokens: Option<u64>,
    pub cached_input: Option<u64>,
    pub uncached_input: Option<u64>,
    pub unclassified_input: u64,
    pub prediction_tokens: Option<u64>,
    pub prediction_requests: usize,
}

pub(crate) fn prompt_tokens(usage: &Usage) -> Option<u64> {
    usage
        .prompt_tokens
        .or_else(|| usage.total_tokens?.checked_sub(usage.completion_tokens?))
}

pub(crate) fn reported_tokens(usage: &Usage) -> Option<u64> {
    usage
        .total_tokens
        .or_else(|| match (usage.prompt_tokens, usage.completion_tokens) {
            (Some(input), Some(output)) => Some(input.saturating_add(output)),
            (input, output) => input.or(output),
        })
}

impl Conversation {
    pub fn session_usage(&self) -> SessionUsage {
        if let Some(meta) = &self.unloaded_meta {
            return SessionUsage {
                reported_tokens: meta.reported_tokens,
                ..Default::default()
            };
        }
        let mut totals = SessionUsage {
            prediction_requests: self.prediction_usage.len(),
            ..Default::default()
        };
        let mut add = |usage: &Usage, prediction: bool| {
            if let Some(tokens) = reported_tokens(usage) {
                totals.reported_tokens =
                    Some(totals.reported_tokens.unwrap_or(0).saturating_add(tokens));
                if prediction {
                    totals.prediction_tokens =
                        Some(totals.prediction_tokens.unwrap_or(0).saturating_add(tokens));
                }
            }
            // Classify each request independently: a provider omitting its cache
            // breakdown must not inflate the uncached count of another request.
            let writes = usage.cache_write_tokens.unwrap_or_default();
            match (prompt_tokens(usage), usage.cached_tokens) {
                (Some(input), Some(hit)) if hit <= input && writes <= input - hit => {
                    totals.cached_input =
                        Some(totals.cached_input.unwrap_or(0).saturating_add(hit));
                    totals.uncached_input = Some(
                        totals
                            .uncached_input
                            .unwrap_or(0)
                            .saturating_add(input - hit),
                    );
                }
                (Some(input), _) => {
                    totals.unclassified_input = totals.unclassified_input.saturating_add(input)
                }
                (None, Some(hit)) => {
                    totals.cached_input = Some(totals.cached_input.unwrap_or(0).saturating_add(hit))
                }
                (None, None) => {}
            }
        };
        for usage in self.messages.iter().filter_map(|m| m.usage.as_ref()) {
            add(usage, false);
        }
        for usage in self
            .prediction_usage
            .iter()
            .filter_map(|e| e.usage.as_ref())
        {
            add(usage, true);
        }
        totals
    }

    /// Mirror the history exclusions in build_model_messages without rendering documents.
    pub fn prediction_anchor(&self) -> Option<&Message> {
        let boundary = self
            .compaction
            .as_ref()
            .map(|c| c.through_message_id.as_str());
        let last = self
            .messages
            .iter()
            .rev()
            .take_while(|m| Some(m.id.as_str()) != boundary)
            .find(|m| {
                m.role == Role::Tool
                    || (!m.error.unwrap_or(false)
                        && (!m.content.trim().is_empty()
                            || !m.attachments.is_empty()
                            || m.tool_calls.as_ref().is_some_and(|calls| !calls.is_empty())))
            })?;
        (last.role == Role::Assistant
            && last.interruption.is_none()
            && last.tool_calls.as_ref().is_none_or(Vec::is_empty)
            && !last.content.trim().is_empty())
        .then_some(last)
    }

    /// Edits, compaction and replacement attempts can change context while
    /// leaving the same assistant ID at the tip. Keep the historical charge.
    pub fn invalidate_prediction(&mut self) {
        if let Some(last) = self.prediction_usage.last_mut() {
            last.invalidated = true;
        }
    }

    pub fn restorable_prediction(&self) -> Option<&PredictionUsage> {
        // A newer attempt (including a refusal or cancellation) supersedes every older offer.
        let last = self.prediction_usage.last()?;
        let completion = last.completion.as_ref()?;
        let reply = completion.reply.as_deref()?;
        (!last.invalidated
            && last.purpose == PURPOSE
            && last.stop_reason == "stop"
            && completion.offered
            && reply.len() <= MAX_REPLY_BYTES
            && !reply.trim().is_empty()
            && !last.id.is_empty()
            && !last.leaf_id.is_empty()
            && self.prediction_anchor()?.id == last.leaf_id)
            .then_some(last)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn chat() -> Conversation {
        let mut chat: Conversation = serde_json::from_value(json!({
            "id":"chat", "title":"example", "createdAt":0, "updatedAt":1,
            "messages":[{"id":"answer", "role":"assistant", "content":"Done", "usage":{"total_tokens":10}}]
        })).unwrap();
        chat.prediction_usage.push(PredictionUsage {
            id: "offer".into(),
            leaf_id: "answer".into(),
            stop_reason: "stop".into(),
            completion: Some(PredictionCompletion::offered("Next?".into())),
            usage: Some(Usage {
                prompt_tokens: Some(11),
                completion_tokens: Some(2),
                ..Default::default()
            }),
            ..Default::default()
        });
        chat
    }

    #[test]
    fn cache_split_counts_main_and_prediction_input_only() {
        let mut chat = chat();
        let main = chat.messages[0].usage.as_mut().unwrap();
        main.prompt_tokens = Some(8);
        main.cached_tokens = Some(3);
        chat.prediction_usage[0]
            .usage
            .as_mut()
            .unwrap()
            .cached_tokens = Some(9);
        let saved = serde_json::to_vec(&chat).unwrap();
        let resumed: Conversation = serde_json::from_slice(&saved).unwrap();
        let totals = resumed.session_usage();
        assert_eq!(totals.cached_input, Some(12));
        assert_eq!(totals.uncached_input, Some(7));
        assert_eq!(totals.reported_tokens, Some(23));
        assert_eq!(totals.unclassified_input, 0);
    }

    #[test]
    fn missing_prompt_uses_total_less_completion_for_cache_split() {
        let mut chat = chat();
        let usage = chat.messages[0].usage.as_mut().unwrap();
        usage.completion_tokens = Some(2);
        usage.cached_tokens = Some(3);
        usage.cache_write_tokens = Some(5);
        let totals = chat.session_usage();
        assert_eq!(totals.cached_input, Some(3));
        assert_eq!(totals.uncached_input, Some(5));
        assert_eq!(totals.reported_tokens, Some(23));
    }

    #[test]
    fn absent_or_invalid_cache_counts_are_not_misses() {
        let mut chat = chat();
        let totals = chat.session_usage();
        assert_eq!(totals.cached_input, None);
        assert_eq!(totals.uncached_input, None);
        assert_eq!(totals.unclassified_input, 11);
        let main = chat.messages[0].usage.as_mut().unwrap();
        main.prompt_tokens = Some(8);
        main.cached_tokens = Some(0);
        chat.prediction_usage[0]
            .usage
            .as_mut()
            .unwrap()
            .cached_tokens = Some(12);
        let totals = chat.session_usage();
        assert_eq!(totals.cached_input, Some(0));
        assert_eq!(totals.uncached_input, Some(8));
        assert_eq!(totals.unclassified_input, 11);
    }

    #[test]
    fn restore_only_latest_offer_on_current_leaf() {
        let mut chat = chat();
        let mut note = chat.messages[0].clone();
        note.id = "note".into();
        note.error = Some(true);
        chat.messages.push(note);
        assert_eq!(chat.restorable_prediction().unwrap().id, "offer");
        chat.messages[1].error = None;
        assert!(chat.restorable_prediction().is_none());
        chat.messages.pop();
        chat.prediction_usage.push(PredictionUsage {
            id: "retry".into(),
            leaf_id: "answer".into(),
            stop_reason: "timeout".into(),
            ..Default::default()
        });
        assert!(chat.restorable_prediction().is_none());
    }

    #[test]
    fn compaction_hides_covered_answers_but_allows_a_later_offer() {
        let mut chat = chat();
        chat.compaction = Some(crate::models::CompactionState {
            summary: "Summary".into(),
            through_message_id: "answer".into(),
            created_at: 2,
            saved_tokens: 1,
            focus: None,
        });
        assert!(chat.restorable_prediction().is_none());
        let mut next = chat.messages[0].clone();
        next.id = "later".into();
        chat.messages.push(next);
        let mut offer = chat.prediction_usage[0].clone();
        offer.id = "new".into();
        offer.leaf_id = "later".into();
        chat.prediction_usage.push(offer);
        assert_eq!(chat.restorable_prediction().unwrap().id, "new");
    }

    #[test]
    fn rewritten_context_keeps_usage_and_acceptances_but_not_restoration() {
        let mut chat = chat();
        chat.prediction_usage[0].accept(0);
        chat.prediction_usage[0].accept(2);
        chat.invalidate_prediction();
        let saved = serde_json::to_string(&chat).unwrap();
        let resumed: Conversation = serde_json::from_str(&saved).unwrap();
        assert!(resumed.restorable_prediction().is_none());
        assert_eq!(resumed.prediction_usage[0].accepted_ranks, [0, 2]);
        let usage = resumed.session_usage();
        assert_eq!(usage.prediction_tokens, Some(13));
        assert_eq!(usage.reported_tokens, Some(23));
    }

    #[test]
    fn oversized_offer_is_not_truncated_or_restored() {
        let mut chat = chat();
        chat.prediction_usage[0].completion = Some(PredictionCompletion::offered(
            "é".repeat(MAX_REPLY_BYTES / 2 + 1),
        ));
        assert!(chat.restorable_prediction().is_none());
        assert!(!serde_json::to_string(&chat).unwrap().contains('é'));
    }
}
