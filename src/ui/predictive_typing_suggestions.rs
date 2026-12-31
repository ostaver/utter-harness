//! A single foreground prediction. Background completions never borrow the visible draft.
use super::app::UtterApp;
use crate::api::{PredictionPrefix, PredictionResult, run_ephemeral_turn};
use crate::catalog::Pricing;
use crate::models::{Conversation, ProviderModel, Settings};
use crate::prediction::{parse, prompt};
use crate::prediction_usage::{PredictionCompletion, PredictionUsage};
use crate::provider::{ApiProtocol, Route};
use gpui::Context;
use std::{
    cell::Cell,
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};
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
            alternatives,
        }
    }

    fn current(&self, chat: &Conversation, settings: &Settings) -> bool {
        settings.composer.predictions
            && (!self.alternatives || settings.composer.prediction_alternatives)
            && self.selected == settings.model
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

const MIN_PREDICTION_ANSWER_CHARS: usize = 20;
const PREDICTION_COOLDOWN: Duration = Duration::from_secs(4);
const EXPENSIVE_MODEL_OUTPUT_PER_M: f64 = 5.0;

#[derive(Default)]
pub(super) struct Controller {
    active: Option<(Source, State)>,
    last_dispatched: HashMap<String, Instant>,
}

fn should_skip_prediction(answer: &str, last_dispatched: Option<Instant>, now: Instant) -> bool {
    if answer.trim().chars().count() < MIN_PREDICTION_ANSWER_CHARS {
        return true;
    }
    if let Some(prev) = last_dispatched
        && now.saturating_duration_since(prev) < PREDICTION_COOLDOWN
    {
        return true;
    }
    false
}

fn is_lightweight_model_id(id: &str) -> bool {
    let lower = id.trim().to_ascii_lowercase();
    lower.contains("mini")
        || lower.contains("nano")
        || lower.contains("luna")
        || lower.contains("spark")
        || lower.contains("haiku")
        || lower.contains("flash")
        || lower.contains("lite")
        || lower.contains("small")
}

/// Choose a lightweight sibling model already advertised by the active endpoint
/// when the chat's primary model is expensive or a heavy reasoning tier (e.g.
/// Codex `gpt-6.3-astra` -> `gpt-6-luna` / `gpt-5.4-mini`, Claude Opus/Sonnet
/// -> Haiku, Gemini Pro -> Flash). Returns `None` when the active model is
/// already lightweight or no cheaper sibling is discovered on the same endpoint.
fn select_cheap_prediction_model(
    route: &Route,
    available_models: &[ProviderModel],
) -> Option<(String, Pricing)> {
    if is_lightweight_model_id(&route.model) {
        return None;
    }
    let active_output = route.pricing.rates.output;
    let expensive_primary = route.protocol == ApiProtocol::OpenAiResponses
        || active_output.is_some_and(|price| price >= EXPENSIVE_MODEL_OUTPUT_PER_M);
    if !expensive_primary {
        return None;
    }

    let active_lower = route.model.trim().to_ascii_lowercase();
    let mut best: Option<(u8, f64, String, Pricing)> = None;

    for candidate in available_models {
        let id = candidate.id.trim();
        if id.is_empty()
            || id.eq_ignore_ascii_case(&active_lower)
            || !crate::model_filter::is_chat_capable_model(id)
        {
            continue;
        }
        let meta = crate::catalog::lookup(&route.base_url, route.protocol, id);
        let cand_pricing = meta.and_then(|m| m.pricing).unwrap_or_default();
        let cand_output = cand_pricing.rates.output;
        let is_light_name = is_lightweight_model_id(id);
        let is_much_cheaper = match (active_output, cand_output) {
            (Some(a), Some(c)) if a > 0.0 && c > 0.0 => c * 4.0 <= a,
            _ => false,
        };
        if !is_light_name && !is_much_cheaper {
            continue;
        }
        let lower = id.to_ascii_lowercase();
        let rank = if lower.contains("nano") || lower.contains("flash-lite") {
            0
        } else if lower.contains("luna") || lower.contains("spark") || lower.contains("haiku") {
            1
        } else if lower.contains("mini") || lower.contains("flash") || lower.contains("lite") {
            2
        } else {
            3
        };
        let price = cand_output.unwrap_or(f64::INFINITY);
        let replace = match &best {
            None => true,
            Some((best_rank, best_price, _, _)) => {
                (price.is_finite() && !best_price.is_finite())
                    || (price < *best_price && rank <= *best_rank + 1)
                    || (rank < *best_rank && price <= *best_price)
            }
        };
        if replace {
            best = Some((rank, price, id.to_string(), cand_pricing));
        }
    }

    best.map(|(_, _, id, pricing)| (id, pricing))
}

impl UtterApp {
    fn prediction_current(&self, source: &Source) -> bool {
        !self.streaming()
            && self.editing_message_id.is_none()
            && self
                .active_chat()
                .is_some_and(|chat| source.current(chat, &self.settings))
    }

    pub(super) fn prediction_choices(&self) -> &[String] {
        match &self.predictive_typing_suggestions.active {
            Some((source, State::Offered(offer))) if self.prediction_current(source) => {
                &offer.choices
            }
            _ => &[],
        }
    }

    pub(super) fn prediction_paint_marker(&self) -> PaintMarker {
        let Some((_, State::Offered(offer))) = &self.predictive_typing_suggestions.active else {
            unreachable!("only offered choices can paint")
        };
        offer.paint.clone()
    }

    pub(super) fn prediction_accepted(&mut self, rank: usize) {
        let Some((source, State::Offered(offer))) = &mut self.predictive_typing_suggestions.active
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
            .active
            .as_ref()
            .is_some_and(|(source, _)| !self.prediction_current(source))
        {
            self.cancel_prediction();
        }
    }

    pub(super) fn cancel_pending_prediction(&mut self) {
        if matches!(
            self.predictive_typing_suggestions.active,
            Some((_, State::Pending(_)))
        ) {
            self.cancel_prediction();
        }
    }

    pub(super) fn cancel_prediction(&mut self) {
        if let Some((_, State::Pending(cancel))) = self.predictive_typing_suggestions.active.take()
        {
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
            self.predictive_typing_suggestions.active = Some((source, State::Offered(offer)));
        }
    }

    pub(super) fn request_prediction(
        &mut self,
        mut prefix: PredictionPrefix,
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
        // Recheck the current route, including origin-bound credentials, before replaying anything.
        let current = self.resolve_route();
        if current.model != route.model
            || current.base_url != route.base_url
            || current.api_key != route.api_key
        {
            return;
        }
        let Some(chat) = self.active_chat() else {
            return;
        };
        let Some(answer_msg) = chat.prediction_anchor().filter(|m| m.id == leaf) else {
            return;
        };
        let now = Instant::now();
        let last_dispatched = self
            .predictive_typing_suggestions
            .last_dispatched
            .get(&chat.id)
            .copied();
        if should_skip_prediction(&answer_msg.content, last_dispatched, now) {
            return;
        }
        let answer = answer_msg.content.trim().to_owned();
        let chat_id_for_cooldown = chat.id.clone();

        let (effective_model, pricing) = if let Some((cheap_model, cheap_pricing)) =
            select_cheap_prediction_model(route, self.chat_models())
        {
            prefix.retarget_to_compact_model(&cheap_model);
            (cheap_model, cheap_pricing)
        } else {
            (route.model.clone(), route.pricing)
        };

        let provider = if route.base_url == self.env.effective_subq_base_url() {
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
            model: effective_model,
            stop_reason: "cancelled".into(),
            ..Default::default()
        };
        let source = Source::new(chat, &entry, &self.settings, alternatives);
        let id = entry.id.clone();
        let chat_id = source.chat.clone();
        let model = source.model.clone();
        if self.predictive_typing_suggestions.last_dispatched.len() >= 128 {
            self.predictive_typing_suggestions.last_dispatched.clear();
        }
        self.predictive_typing_suggestions
            .last_dispatched
            .insert(chat_id_for_cooldown, now);
        self.active_chat_mut().unwrap().prediction_usage.push(entry);
        let (cancel, signal) = oneshot::channel();
        self.predictive_typing_suggestions.active = Some((source, State::Pending(cancel)));
        let client = self.http_for_url(&route.base_url);
        let task = self.rt.spawn(async move {
            let mut result = run_ephemeral_turn(
                client,
                prefix,
                answer,
                prompt(alternatives),
                timeout,
                signal,
            )
            .await;
            if let Some(usage) = &mut result.usage {
                usage.pricing = Some(pricing.into());
            }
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
                    .active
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
                    let (source, state) =
                        this.predictive_typing_suggestions.active.as_mut().unwrap();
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

    #[test]
    fn prediction_filter_skips_trivial_replies_and_cooldown_bursts() {
        let now = Instant::now();
        assert!(should_skip_prediction("Done.", None, now));
        assert!(should_skip_prediction("   OK   ", None, now));
        let long_reply = "I updated the caching layer and verified all unit tests pass.";
        assert!(!should_skip_prediction(long_reply, None, now));
        assert!(should_skip_prediction(
            long_reply,
            Some(now - Duration::from_secs(1)),
            now
        ));
        assert!(!should_skip_prediction(
            long_reply,
            Some(now - Duration::from_secs(5)),
            now
        ));
    }

    #[test]
    fn cheap_prediction_router_selects_lightweight_sibling_on_same_endpoint() {
        let models = vec![
            ProviderModel {
                id: "gpt-6.3-astra".into(),
                metadata: Default::default(),
                is_default: false,
            },
            ProviderModel {
                id: "gpt-6-luna".into(),
                metadata: Default::default(),
                is_default: false,
            },
            ProviderModel {
                id: "gpt-5.4-mini".into(),
                metadata: Default::default(),
                is_default: false,
            },
        ];
        let route = Route {
            api_key: "oauth".into(),
            base_url: "https://chatgpt.com/backend-api/codex".into(),
            model: "gpt-6.3-astra".into(),
            effort: "low".into(),
            protocol: ApiProtocol::OpenAiResponses,
            context_window: Some(272_000),
            pricing: Pricing::default(),
            reasoning: Some(true),
            efforts: vec![],
            chatgpt_auth: None,
        };
        let picked = select_cheap_prediction_model(&route, &models).unwrap();
        assert_eq!(picked.0, "gpt-6-luna");

        // Already lightweight primary model keeps parent prefix reuse (no retarget).
        let light_route = Route {
            model: "gpt-6-luna".into(),
            ..route
        };
        assert!(select_cheap_prediction_model(&light_route, &models).is_none());
    }
}
