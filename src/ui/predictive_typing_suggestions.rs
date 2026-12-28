//! A single foreground prediction. Background completions never borrow the visible draft.
use super::app::UtterApp;
use crate::api::{PredictionPrefix, PredictionResult, run_ephemeral_turn};
use crate::models::{Conversation, Settings};
use crate::prediction::{parse, prompt};
use crate::prediction_usage::{PredictionCompletion, PredictionUsage};
use crate::provider::Route;
use gpui::Context;
use std::{cell::Cell, rc::Rc, time::Instant};
use tokio::sync::oneshot;
use uuid::Uuid;

// Message IDs are immutable within a chat. Imports regenerate IDs; retries replace
// the answer; edits truncate the suffix. Arc identity changes on ordinary saves.
struct Source {
    chat: String,
    leaf: String,
    id: String,
    model: Rc<str>,
    selected: String,
    abliterated: bool,
    alternatives: bool,
}

impl Source {
    fn new(
        chat: &Conversation,
        entry: &PredictionUsage,
        settings: &Settings,
        alternatives: bool,
    ) -> Self {
        Self {
            chat: chat.id.clone(),
            leaf: entry.leaf_id.clone(),
            id: entry.id.clone(),
            model: format!("{}/{}", entry.provider, entry.model).into(),
            selected: settings.model.clone(),
            abliterated: settings.abliterated,
            alternatives,
        }
    }

    fn current(&self, chat: &Conversation, settings: &Settings) -> bool {
        settings.composer.predictions
            && (!self.alternatives || settings.composer.prediction_alternatives)
            && self.selected == settings.model
            && self.abliterated == settings.abliterated
            && chat.id == self.chat
            && chat
                .prediction_usage
                .last()
                .is_some_and(|e| !e.invalidated && e.id == self.id)
            && chat.prediction_anchor().is_some_and(|m| m.id == self.leaf)
    }
}

#[derive(Clone)]
pub(super) struct PaintMarker {
    first: Rc<Cell<Option<Instant>>>,
    model: Rc<str>,
}

impl PaintMarker {
    pub(super) fn shown(&self) {
        if self.first.get().is_none() {
            self.first.set(Some(Instant::now()));
            crate::perf::prediction("prediction.shown", &self.model, 1, None, None);
        }
    }
}

struct Offer {
    choices: Vec<String>,
    paint: PaintMarker,
    accepted: Option<usize>,
}

impl Offer {
    fn new(choices: Vec<String>, model: Rc<str>) -> Self {
        Self {
            choices,
            paint: PaintMarker {
                first: Default::default(),
                model,
            },
            accepted: None,
        }
    }

    fn accept(&mut self, rank: usize) {
        if self.accepted.replace(rank).is_none()
            && let Some(shown) = self.paint.first.get()
        {
            crate::perf::prediction(
                "prediction.accept.delay",
                &self.paint.model,
                shown.elapsed().as_millis() as u64,
                None,
                None,
            );
        }
    }
}

impl Drop for Offer {
    fn drop(&mut self) {
        if self.paint.first.get().is_some() {
            let result = if self.accepted.is_some() {
                "accepted"
            } else {
                "ignored"
            };
            crate::perf::prediction(
                "prediction.resolved",
                &self.paint.model,
                1,
                Some(result),
                self.accepted,
            );
        }
    }
}

enum State {
    Pending(oneshot::Sender<()>),
    Offered(Offer),
}

#[derive(Default)]
pub(super) struct Controller(Option<(Source, State)>);

impl UtterApp {
    fn prediction_current(&self, source: &Source) -> bool {
        !self.streaming()
            && self.editing_message_id.is_none()
            && self
                .active_chat()
                .is_some_and(|chat| source.current(chat, &self.settings))
    }

    pub(super) fn prediction_choices(&self) -> &[String] {
        match &self.predictive_typing_suggestions.0 {
            Some((source, State::Offered(offer))) if self.prediction_current(source) => {
                &offer.choices
            }
            _ => &[],
        }
    }

    pub(super) fn prediction_paint_marker(&self) -> PaintMarker {
        let Some((_, State::Offered(offer))) = &self.predictive_typing_suggestions.0 else {
            unreachable!("only offered choices can paint")
        };
        offer.paint.clone()
    }

    pub(super) fn prediction_accepted(&mut self, rank: usize) {
        let Some((source, State::Offered(offer))) = &mut self.predictive_typing_suggestions.0
        else {
            return;
        };
        offer.accept(rank);
        let id = source.id.clone();
        if let Some(entry) = self
            .active_chat_mut()
            .and_then(|chat| chat.prediction_usage.last_mut())
            .filter(|e| e.id == id)
        {
            entry.accept(rank);
            self.persist();
        }
    }

    pub(super) fn sync_predictions(&mut self) {
        if self
            .predictive_typing_suggestions
            .0
            .as_ref()
            .is_some_and(|(source, _)| !self.prediction_current(source))
        {
            self.cancel_prediction();
        }
    }

    pub(super) fn cancel_pending_prediction(&mut self) {
        if matches!(
            self.predictive_typing_suggestions.0,
            Some((_, State::Pending(_)))
        ) {
            self.cancel_prediction();
        }
    }

    pub(super) fn cancel_prediction(&mut self) {
        if let Some((_, State::Pending(cancel))) = self.predictive_typing_suggestions.0.take() {
            let _ = cancel.send(());
        }
        self.prediction_ui = Default::default();
    }

    pub(super) fn restore_prediction(&mut self) {
        if !self.settings.composer.predictions || self.streaming() {
            return;
        }
        let Some(chat) = self.active_chat() else {
            return;
        };
        let Some(entry) = chat.restorable_prediction() else {
            return;
        };
        let Some(reply) = entry.completion.as_ref().and_then(|c| c.reply.as_deref()) else {
            return;
        };
        let alternatives = self.settings.composer.prediction_alternatives;
        if !alternatives && reply.contains(['\r', '\n']) {
            return;
        }
        let choices = parse(reply, alternatives);
        if !choices.is_empty() {
            let source = Source::new(chat, entry, &self.settings, choices.len() > 1);
            let offer = Offer::new(choices, source.model.clone());
            self.predictive_typing_suggestions.0 = Some((source, State::Offered(offer)));
        }
    }

    pub(super) fn request_prediction(
        &mut self,
        prefix: PredictionPrefix,
        route: &Route,
        leaf: &str,
        cx: &mut Context<Self>,
    ) {
        self.cancel_prediction();
        if self.hidden_to_tray
            || !self.settings.composer.predictions
            || route.model.trim().is_empty()
            || self.streaming()
            || self.editing_message_id.is_some()
            || !self.composer_input.read(cx).value.is_empty()
        {
            return;
        }
        // A one-off retry can intentionally differ from the default model. Recheck
        // its route, including origin-bound credentials, before replaying anything.
        let current = Route::resolve(&self.env, &self.settings, Some(route.abliterated));
        if current.model != route.model
            || current.base_url != route.base_url
            || current.api_key != route.api_key
        {
            return;
        }
        let Some(chat) = self.active_chat() else {
            return;
        };
        let Some(answer) = chat.prediction_anchor().filter(|m| m.id == leaf) else {
            return;
        };
        let provider = if route.abliterated {
            "abliterated"
        } else if route.base_url == self.env.effective_subq_base_url() {
            "savant"
        } else {
            "primary"
        };
        let alternatives = self.settings.composer.prediction_alternatives;
        let timeout = self.settings.composer.prediction_timeout_ms;
        // Reserve the journal position before dispatch. Even shutdown mid-request
        // leaves a non-restorable interrupted attempt in the synchronous flush.
        let entry = PredictionUsage {
            id: Uuid::new_v4().to_string(),
            leaf_id: leaf.into(),
            provider: provider.into(),
            model: route.model.clone(),
            stop_reason: "cancelled".into(),
            ..Default::default()
        };
        let source = Source::new(chat, &entry, &self.settings, alternatives);
        let answer = answer.content.trim().to_owned();
        let id = entry.id.clone();
        let chat_id = source.chat.clone();
        let model = source.model.clone();
        self.active_chat_mut().unwrap().prediction_usage.push(entry);
        let (cancel, signal) = oneshot::channel();
        self.predictive_typing_suggestions.0 = Some((source, State::Pending(cancel)));
        let client = self.http_for_url(&route.base_url);
        let task = self.rt.spawn(async move {
            let result = run_ephemeral_turn(
                client,
                prefix,
                answer,
                prompt(alternatives),
                timeout,
                signal,
            )
            .await;
            let choices = if result.stop_reason == "stop" {
                parse(&result.reply, alternatives)
            } else {
                Vec::new()
            };
            (result, choices)
        });
        cx.spawn(async move |this, cx| {
            let Ok((result, choices)) = task.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let current = this
                    .predictive_typing_suggestions
                    .0
                    .as_ref()
                    .is_some_and(|(s, _)| s.id == id && this.prediction_current(s));
                let outcome = match result.stop_reason.as_str() {
                    "cancelled" => "cancelled",
                    "timeout" => "timeout",
                    "stop" if !current => "stale",
                    "stop" if choices.is_empty() => "skipped",
                    "stop" => "offered",
                    _ => "error",
                };
                let offered = outcome == "offered";
                let count = offered.then_some(choices.len());
                crate::perf::prediction("prediction.requests", &model, 1, Some(outcome), count);
                crate::perf::prediction(
                    "prediction.duration",
                    &model,
                    result.duration,
                    Some(outcome),
                    count,
                );
                if let Some(entry) = this
                    .chat_mut(&chat_id)
                    .and_then(|chat| chat.prediction_usage.iter_mut().rev().find(|e| e.id == id))
                {
                    settle(entry, result, offered);
                    this.persist();
                }
                if offered {
                    let (source, state) = this.predictive_typing_suggestions.0.as_mut().unwrap();
                    source.alternatives = choices.len() > 1;
                    *state = State::Offered(Offer::new(choices, model));
                    cx.notify();
                } else if current {
                    this.cancel_prediction();
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

fn settle(entry: &mut PredictionUsage, result: PredictionResult, offered: bool) {
    entry.usage = result.usage;
    entry.duration = result.duration;
    entry.ttft = result.ttft;
    entry.error_message = result.error_message;
    entry.stop_reason = result.stop_reason;
    entry.completion = (entry.stop_reason == "stop").then(|| {
        if offered {
            PredictionCompletion::offered(result.reply)
        } else {
            PredictionCompletion::default()
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prediction_source_rejects_wrong_session_generation_model_and_settings() {
        let mut chat: Conversation = serde_json::from_value(serde_json::json!({
            "id":"a","title":"test","createdAt":0,"updatedAt":0,
            "messages":[{"role":"assistant","content":"done","id":"answer"}]
        }))
        .unwrap();
        let mut settings = Settings::default();
        settings.composer.prediction_alternatives = true;
        chat.prediction_usage.push(PredictionUsage {
            id: "request".into(),
            leaf_id: "answer".into(),
            ..Default::default()
        });
        let source = Source::new(&chat, &chat.prediction_usage[0], &settings, true);
        assert!(source.current(&chat, &settings));
        chat.id = "b".into();
        assert!(!source.current(&chat, &settings));
        chat.id = "a".into();
        chat.prediction_usage[0].id = "superseding".into();
        assert!(!source.current(&chat, &settings));
        chat.prediction_usage[0].id = "request".into();
        settings.model = "other".into();
        assert!(!source.current(&chat, &settings));
        settings.model.clear();
        settings.composer.prediction_alternatives = false;
        assert!(!source.current(&chat, &settings));
        settings.composer.prediction_alternatives = true;
        settings.composer.predictions = false;
        assert!(!source.current(&chat, &settings));
        settings.composer.predictions = true;
        chat.invalidate_prediction();
        assert!(!source.current(&chat, &settings));
    }

    #[test]
    fn prediction_stale_or_failed_reply_is_never_restorable() {
        for reason in ["stop", "cancelled", "timeout", "error"] {
            let mut entry = PredictionUsage::default();
            settle(
                &mut entry,
                PredictionResult {
                    stop_reason: reason.into(),
                    reply: "stale answer".into(),
                    duration: 12,
                    ttft: Some(3),
                    ..Default::default()
                },
                false,
            );
            assert_eq!(entry.stop_reason, reason);
            assert_eq!(entry.duration, 12);
            assert_eq!(entry.ttft, Some(3));
            assert!(
                entry
                    .completion
                    .is_none_or(|c| !c.offered && c.reply.is_none())
            );
        }
    }
}
