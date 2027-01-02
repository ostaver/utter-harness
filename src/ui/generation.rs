//! UI-owned jobs. A chat can run one turn at a time. The cancellation token is
//! also the identity of that turn, so old work can never finish a newer turn.

use super::app::UtterApp;
use super::harness::append_cancelled_tool_results;
use crate::app_text::{Language, Notice};
use crate::compaction::invalidate_compaction_at;
use crate::models::{AgentPhase, Conversation, Role};
use gpui::Context;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum GenerationStatus {
    Generating,
    Compacting,
    ToolRound,
    Terminal,
}

impl GenerationStatus {
    pub fn label(self, language: Language) -> &'static str {
        match self {
            Self::Generating => language.status_generating(),
            Self::Compacting => language.status_compacting(),
            Self::ToolRound => language.status_tool_round(),
            Self::Terminal => language.status_terminal(),
        }
    }
}

pub(super) struct Generation {
    pub tab_marker: super::animations::RunMarker,
    pub sidebar_marker: super::animations::RunMarker,
    pub cancel: Arc<AtomicBool>,
    pub status: GenerationStatus,
    pub phase: AgentPhase,
    pub phase_started: Instant,
    pub started: Instant,
    /// When the first reasoning or text chunk arrived (for accurate tok/s).
    pub first_token_at: Option<Instant>,
    /// The first request's start, only for continuations after tools.
    pub work_started: Option<Instant>,
    pub chars: usize,
    pub context_base: std::cell::OnceCell<usize>,
    pub assistant_id: Option<String>,
    pub replace_id: Option<String>,
    pub in_tools: bool,
    /// Same-turn Codex sticky-routing token (`x-codex-turn-state`) preserved
    /// across tool rounds within one user turn.
    pub codex_turn_state: Option<String>,
}

impl Generation {
    pub fn new(phase: AgentPhase, status: GenerationStatus, assistant_id: Option<String>) -> Self {
        let started = Instant::now();
        Self {
            tab_marker: Default::default(),
            sidebar_marker: Default::default(),
            cancel: Arc::new(AtomicBool::new(false)),
            status,
            phase,
            phase_started: started,
            started,
            first_token_at: None,
            work_started: None,
            chars: 0,
            context_base: Default::default(),
            assistant_id,
            replace_id: None,
            in_tools: false,
            codex_turn_state: None,
        }
    }

    pub fn owns(&self, token: &Arc<AtomicBool>) -> bool {
        Arc::ptr_eq(&self.cancel, token)
    }

    pub fn set_phase(&mut self, next: AgentPhase) {
        if self.phase != next {
            self.phase = next;
            self.phase_started = Instant::now();
        }
    }
}

/// Only remove the original answer once its replacement actually succeeded.
/// Keep tool history if the model took actions before the failure.
pub(super) fn settle_replacement(
    chat: &mut Conversation,
    original: &str,
    success: bool,
    language: Language,
) -> Option<String> {
    let pos = chat.messages.iter().rposition(|m| m.id == original)?;
    if success {
        // The old answer may be the compaction boundary (or may be covered by
        // the summary). Removing it without invalidating leaves either a
        // dangling ID or a summary describing content that no longer exists.
        invalidate_compaction_at(&chat.messages, &mut chat.compaction, pos);
        chat.messages.remove(pos);
    } else if pos + 2 == chat.messages.len() {
        let placeholder = pos + 1;
        invalidate_compaction_at(&chat.messages, &mut chat.compaction, placeholder);
        return chat.messages.pop().map(|message| match message.notice {
            Some(notice) => notice.render(language).into_owned(),
            None => message.interruption.unwrap_or(message.content),
        });
    }
    None
}

impl UtterApp {
    pub(super) fn begin_generation(
        &mut self,
        id: &str,
        phase: AgentPhase,
        status: GenerationStatus,
        assistant_id: Option<String>,
    ) -> Arc<AtomicBool> {
        if self.active_id.as_deref() == Some(id) {
            self.cancel_prediction();
        }
        let mut run = Generation::new(phase, status, assistant_id);
        if let Some(previous) = self.generations.get(id).filter(|r| r.in_tools)
            && run.assistant_id.is_some()
        {
            run.work_started = previous.work_started.or(Some(previous.started));
            run.codex_turn_state = previous.codex_turn_state.clone();
        }
        let token = run.cancel.clone();
        if let Some(prev) = self.generations.insert(id.into(), run) {
            prev.cancel.store(true, Ordering::Relaxed);
        }
        token
    }

    pub(super) fn is_current(&self, id: &str, token: &Arc<AtomicBool>) -> bool {
        self.generations.get(id).is_some_and(|run| run.owns(token))
    }

    pub(super) fn is_generating(&self, id: &str) -> bool {
        self.generations.contains_key(id)
    }

    pub(super) fn active_generation(&self) -> Option<&Generation> {
        self.generations.get(self.active_id.as_deref()?)
    }

    pub(super) fn streaming(&self) -> bool {
        self.active_generation().is_some()
    }

    pub(super) fn cancel_run(&mut self, id: &str) {
        let Some(run) = self.generations.remove(id) else {
            return;
        };
        run.cancel.store(true, Ordering::Relaxed);
        if self
            .pending_approval
            .as_ref()
            .is_some_and(|pa| pa.chat_id == id)
        {
            self.pending_approval = None;
            self.last_focused_approval_id = None;
        }
        self.pause_active_goal(id, Language::English.goal_paused());
        let Some(assistant) = run.assistant_id else {
            return;
        };
        let Some(chat) = self.chat_mut(id) else {
            return;
        };
        let Some(pos) = chat.messages.iter().rposition(|m| m.id == assistant) else {
            return;
        };
        if run.status == GenerationStatus::Terminal {
            let msg = &mut chat.messages[pos];
            if let Some(info) = &mut msg.tool_info
                && info.running
            {
                info.running = false;
                info.is_error = true;
                let notice = Notice::ToolCancelled;
                let english = notice.render(Language::English).into_owned();
                info.summary = Some(english.clone());
                info.duration_ms = Some(run.started.elapsed().as_millis() as u64);
                msg.error = Some(true);
                if msg.content.trim().is_empty() {
                    msg.content = english;
                }
                msg.notice = Some(notice);
            }
            return;
        }
        if run.in_tools {
            for msg in &mut chat.messages[pos + 1..] {
                if let Some(info) = &mut msg.tool_info
                    && info.running
                {
                    info.running = false;
                    info.is_error = true;
                    let notice = Notice::ToolCancelled;
                    let english = notice.render(Language::English).into_owned();
                    info.summary = Some(english.clone());
                    msg.error = Some(true);
                    msg.content = english;
                    msg.notice = Some(notice);
                }
            }
            if let Some(calls) = chat.messages[pos].tool_calls.clone() {
                append_cancelled_tool_results(self, id, &calls, pos);
            }
        } else {
            let msg = &mut chat.messages[pos];
            debug_assert_eq!(msg.role, Role::Assistant);
            msg.tool_calls = None;
            if run.phase == AgentPhase::Reasoning && msg.thinking.is_some() {
                msg.thought_ms = Some(run.started.elapsed().as_millis() as u64);
            }
            if msg.content.is_empty() || run.replace_id.is_some() {
                invalidate_compaction_at(&chat.messages, &mut chat.compaction, pos);
                chat.messages.remove(pos);
                self.message_appeared_at.remove(&assistant);
                self.expanded_thinking.remove(&assistant);
                if self.settings.motion.animated()
                    && self.active_id.as_deref() == Some(id)
                    && let Some(old) = run.replace_id
                {
                    self.regen_restored = Some((old, Instant::now()));
                }
            } else {
                let notice = Notice::Stopped;
                msg.interruption = Some(notice.render(Language::English).into_owned());
                msg.notice = Some(notice);
            }
        }
        if (run.in_tools || run.work_started.is_some())
            && let Some(last) = self.chat_mut(id).and_then(|chat| chat.messages.last_mut())
            && (last.role == Role::Tool || last.id == assistant)
        {
            last.work_ms = Some(
                run.work_started
                    .unwrap_or(run.started)
                    .elapsed()
                    .as_millis() as u64,
            );
        }
    }

    pub(super) fn cancel_all_runs(&mut self) {
        let ids = self.generations.keys().cloned().collect::<Vec<_>>();
        for id in ids {
            self.cancel_run(&id);
        }
    }

    pub(super) fn stop_all_generations(&mut self, cx: &mut Context<Self>) {
        self.cancel_all_runs();
        self.restore_edit_draft(cx);
        self.star_border.set_hovered(false);
        cx.notify();
    }

    pub fn stop_generation(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.active_id.clone() {
            self.cancel_run(&id);
            self.star_border.set_hovered(false);
            self.persist();
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn late_completion_cannot_finish_restarted_or_other_chat() {
        let make = || Generation::new(AgentPhase::Thinking, GenerationStatus::Generating, None);
        let mut jobs = std::collections::HashMap::from([("a", make()), ("b", make())]);
        let first = jobs["a"].cancel.clone();
        let other = jobs["b"].cancel.clone();
        jobs.insert("a", make())
            .unwrap()
            .cancel
            .store(true, Ordering::Relaxed);
        assert!(first.load(Ordering::Relaxed));
        assert!(!jobs["a"].owns(&first));
        assert!(!jobs["b"].owns(&first));
        assert!(jobs["b"].owns(&other));
        assert!(!other.load(Ordering::Relaxed));
    }

    #[test]
    fn replacing_a_summarized_answer_invalidates_its_boundary() {
        let mut chat = serde_json::from_value::<Conversation>(serde_json::json!({
            "id":"c","title":"chat","createdAt":0,"updatedAt":0,
            "messages":[{"id":"old","role":"assistant","content":"original"},
                        {"id":"new","role":"assistant","content":"new answer"}],
            "compaction":{"summary":"old summary","throughMessageId":"old","createdAt":0,"savedTokens":1}
        }))
        .unwrap();
        settle_replacement(&mut chat, "old", true, Language::English);
        assert!(chat.compaction.is_none());
    }

    #[test]
    fn replacement_commits_only_after_success() {
        let chat = || {
            serde_json::from_value::<Conversation>(serde_json::json!({
                "id":"c","title":"chat","createdAt":0,"updatedAt":0,
                "messages":[{"id":"old","role":"assistant","content":"original"},
                            {"id":"new","role":"assistant","content":"new answer"}]
            }))
            .unwrap()
        };
        let mut failed = chat();
        assert_eq!(
            settle_replacement(&mut failed, "old", false, Language::DevTerms).as_deref(),
            Some("new answer")
        );
        assert_eq!(failed.messages.last().unwrap().content, "original");
        let mut success = chat();
        settle_replacement(&mut success, "old", true, Language::English);
        assert_eq!(success.messages.len(), 1);
        assert_eq!(success.messages[0].content, "new answer");
    }

    #[test]
    fn retry_failure_localizes_typed_notice_but_preserves_legacy_interruption() {
        let chat = || {
            serde_json::from_value::<Conversation>(serde_json::json!({
                "id":"c","title":"chat","createdAt":0,"updatedAt":0,
                "messages":[{"id":"old","role":"assistant","content":"original"},
                            {"id":"new","role":"assistant","content":"partial answer",
                             "interruption":"The model reached its token limit."}]
            }))
            .unwrap()
        };

        let mut typed = chat();
        typed.messages.last_mut().unwrap().notice = Some(Notice::StreamTokenLimit);
        assert_eq!(
            settle_replacement(&mut typed, "old", false, Language::DevTerms).as_deref(),
            Some(Language::DevTerms.stream_token_limit())
        );

        let mut legacy = chat();
        assert_eq!(
            settle_replacement(&mut legacy, "old", false, Language::DevTerms).as_deref(),
            Some("The model reached its token limit.")
        );
    }

    #[test]
    fn terminal_generation_status_and_identity_behave_cleanly() {
        assert_eq!(
            GenerationStatus::Terminal.label(Language::English),
            "Running command"
        );
        assert_eq!(
            GenerationStatus::Terminal.label(Language::DevTerms),
            "⟦status.terminal⟧"
        );
        let first = Generation::new(
            AgentPhase::Writing,
            GenerationStatus::Terminal,
            Some("term-1".into()),
        );
        let replacement = Generation::new(
            AgentPhase::Writing,
            GenerationStatus::Terminal,
            Some("term-2".into()),
        );
        let old_token = first.cancel.clone();
        assert!(first.owns(&old_token));
        assert!(!replacement.owns(&old_token));
    }
}
