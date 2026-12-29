//! Goal control is separate from the ordinary tool loop. Planning and audit
//! requests own a generation token but never insert synthetic chat messages.
mod review;
use super::app::{CompletionOverrides, UtterApp};
use super::generation::GenerationStatus;
use crate::api::{ChatRequestParams, StreamEvent, stream_chat};
use crate::app_text::Language;
use crate::commands::{SlashCommandId, parse_slash_command};
use crate::compaction::{ModelMessage, estimate_tokens};
use crate::goal::{Goal, Status};
use crate::models::{AgentPhase, Role, SkillId, Usage};
use crate::provider::Route;
use gpui::{App, Context};
use review::{Decision, Pass};

fn parts(args: &str) -> (&str, &str) {
    args.trim()
        .split_once(char::is_whitespace)
        .map_or((args.trim(), ""), |(op, rest)| (op, rest.trim()))
}

pub(super) fn starts_goal(args: &str) -> bool {
    let (op, rest) = parts(args);
    match op.to_ascii_lowercase().as_str() {
        "" | "show" | "pause" | "off" | "resume" | "budget" | "verifier" | "verify" => false,
        "edit" | "set" => !rest.is_empty(),
        _ => true,
    }
}

pub(super) fn charge(
    goal: &mut Goal,
    model: &str,
    usage: Option<&Usage>,
    input: u64,
    output: u64,
    pricing: crate::catalog::Pricing,
) {
    let mut measured = usage.cloned().unwrap_or_default();
    measured.pricing.get_or_insert_with(|| pricing.into());
    if let Some(total) = measured.total_tokens.filter(|n| *n > 0) {
        // With only a total, use the observed response size to estimate the
        // split. A reported input or output count always takes precedence.
        if measured.prompt_tokens.is_none() && measured.completion_tokens.is_none() {
            measured.completion_tokens = Some(output.min(total));
        }
    } else {
        measured.prompt_tokens.get_or_insert(input);
        measured.completion_tokens.get_or_insert(output);
        measured.total_tokens = None;
    }
    goal.charge(model, &measured);
}

pub(super) fn add_context(goal: &Goal, messages: &mut Vec<ModelMessage>) {
    messages.push(user_message(review::instruction(goal)));
}
fn user_message(content: String) -> ModelMessage {
    ModelMessage {
        role: Role::User,
        content,
        images: Vec::new(),
        tool_call_id: None,
        tool_calls: None,
        responses_reasoning: None,
    }
}

impl UtterApp {
    pub(super) fn can_submit_goal_control(&self, cx: &App) -> bool {
        self.streaming()
            && !self.has_blocking_modal()
            && self
                .active_chat()
                .and_then(|c| c.goal.as_ref())
                .is_some_and(Goal::active)
            && parse_slash_command(&self.composer_input.read(cx).value).is_some_and(|cmd| {
                cmd.id == SlashCommandId::Goal
                    && matches!(
                        cmd.args.to_ascii_lowercase().as_str(),
                        "pause" | "off" | "show" | ""
                    )
            })
    }

    pub(super) fn goal_command(&mut self, args: &str, cx: &mut Context<Self>) {
        if self.has_blocking_modal() {
            return;
        }
        let lang = self.settings.language;
        let (op, rest) = parts(args);
        let op = op.to_ascii_lowercase();
        let op = op.as_str();
        let current = self.active_chat().and_then(|c| c.goal.as_ref());
        let active = current.is_some_and(Goal::active);
        if self.streaming() && !(active && matches!(op, "pause" | "off" | "" | "show")) {
            self.show_toast(lang.goal_busy(), None, cx);
            return;
        }
        if starts_goal(args) {
            let objective = if matches!(op, "edit" | "set") {
                rest
            } else {
                args.trim()
            };
            if op == "edit" && current.is_none() {
                self.show_toast(lang.goal_missing(), None, cx);
                return;
            }
            self.submit_prompt(
                objective.to_owned(),
                CompletionOverrides {
                    start_goal: true,
                    ..Default::default()
                },
                cx,
            );
            return;
        }
        if !rest.is_empty() && !matches!(op, "budget" | "verifier") {
            self.show_toast(lang.goal_invalid(), None, cx);
            return;
        }
        if op == "off" {
            if active {
                self.stop_generation(cx);
            }
            if let Some(chat) = self.active_chat_mut() {
                chat.goal = None;
                if chat.skill == Some(SkillId::Goal) {
                    chat.skill = None;
                }
                chat.updated_at = chrono::Utc::now().timestamp_millis();
            }
            self.persist();
            self.show_toast(lang.toast_goal_deactivated(), None, cx);
            return;
        }
        let Some(goal) = current else {
            self.show_toast(lang.goal_missing(), None, cx);
            return;
        };
        match op {
            "" | "show" => {
                self.show_toast(goal.objective.clone(), None, cx);
                return;
            }
            "pause" => {
                if active {
                    self.stop_generation(cx);
                }
                return;
            }
            "edit" => {
                if !self.composer_input.read(cx).value.is_empty()
                    || self.editing_message_id.is_some()
                {
                    self.show_toast(lang.goal_edit_draft(), None, cx);
                    return;
                }
                let draft = format!("/goal edit {}", goal.objective);
                self.composer_input
                    .update(cx, |ti, cx| ti.set_value(draft, cx));
                return;
            }
            "resume" | "verify" => {
                if goal.exhausted() {
                    self.show_toast(lang.goal_limit(), None, cx);
                    return;
                }
                if (op == "resume" && goal.status != Status::Paused)
                    || (op == "verify" && goal.criteria.is_empty())
                {
                    self.show_toast(lang.goal_invalid(), None, cx);
                    return;
                }
                let planning = goal.criteria.is_empty();
                if !self.guard_local_inference(cx) {
                    return;
                }
                let chat = self.active_chat_mut().unwrap();
                let id = chat.id.clone();
                chat.skill = Some(SkillId::Goal);
                chat.goal.as_mut().unwrap().resume();
                let route = self.resolve_route();
                if op == "verify" {
                    self.goal_pass(id, route, Pass::Manual, cx);
                } else if planning {
                    self.plan_goal(id, route, cx);
                } else {
                    self.goal_work(id, route, cx);
                }
            }
            "budget" | "verifier" => {
                let chat = self.active_chat_mut().unwrap();
                let goal = chat.goal.as_mut().unwrap();
                let valid = if op == "budget" {
                    goal.set_budget(rest)
                } else if !rest.is_empty()
                    && rest.len() <= 256
                    && !rest.contains(char::is_whitespace)
                {
                    goal.verifier = (!rest.eq_ignore_ascii_case("off")).then(|| rest.to_owned());
                    true
                } else {
                    false
                };
                if !valid {
                    self.show_toast(lang.goal_invalid(), None, cx);
                    return;
                }
                chat.updated_at = chrono::Utc::now().timestamp_millis();
            }
            _ => {
                self.show_toast(lang.goal_invalid(), None, cx);
                return;
            }
        }
        self.persist();
        cx.notify();
    }

    pub(super) fn pause_active_goal(&mut self, id: &str, reason: &str) {
        if !self
            .chats
            .iter()
            .find(|c| c.id == id)
            .and_then(|c| c.goal.as_ref())
            .is_some_and(Goal::active)
        {
            return;
        }
        if let Some(chat) = self.chat_mut(id) {
            chat.goal.as_mut().unwrap().pause(reason.into());
            chat.skill = None;
            chat.updated_at = chrono::Utc::now().timestamp_millis();
        }
    }
    pub(super) fn halt_goal(&mut self, id: &str, reason: &str, cx: &mut Context<Self>) {
        self.pause_active_goal(id, reason);
        self.cancel_run(id);
        self.persist();
        cx.notify();
    }
    pub(super) fn enforce_goal_deadlines(&mut self, cx: &mut Context<Self>) {
        if self.generations.is_empty() {
            return;
        }
        while let Some(id) = self
            .chats
            .iter()
            .find(|c| {
                c.goal.as_ref().is_some_and(|g| g.active() && g.exhausted())
                    && self.is_generating(&c.id)
            })
            .map(|c| c.id.clone())
        {
            self.halt_goal(&id, Language::English.goal_limit(), cx);
        }
    }
    fn goal_work(&mut self, id: String, route: Route, cx: &mut Context<Self>) {
        self.run_completion(
            CompletionOverrides {
                route: Some(route),
                target_chat_id: Some(id),
                ..Default::default()
            },
            cx,
        );
    }
    pub(super) fn plan_goal(&mut self, id: String, route: Route, cx: &mut Context<Self>) {
        self.goal_pass(id, route, Pass::Plan, cx);
    }
    pub(super) fn review_goal(&mut self, id: String, route: Route, cx: &mut Context<Self>) {
        self.goal_pass(id, route, Pass::Review, cx);
    }

    fn goal_pass(&mut self, id: String, mut route: Route, pass: Pass, cx: &mut Context<Self>) {
        let Some(chat) = self.chat_mut(&id) else {
            return;
        };
        let Some(goal) = chat.goal.as_mut().filter(|g| g.active()) else {
            return;
        };
        let mut model = route.model.clone();
        if pass != Pass::Plan {
            goal.status = Status::Verifying;
            if let Some(verifier) = &goal.verifier {
                model.clone_from(verifier);
            }
        }
        chat.updated_at = chrono::Utc::now().timestamp_millis();
        chat.invalidate_prediction();
        let (pricing, reasoning, efforts) = if model == route.model {
            (route.pricing, route.reasoning, route.efforts.clone())
        } else {
            // A verifier can select a different model, not another endpoint.
            let current = self.resolve_route();
            let meta =
                if current.base_url == route.base_url && current.protocol == route.protocol {
                    self.models
                        .iter()
                        .find(|m| m.id == model)
                        .map(|m| m.metadata.clone())
                } else {
                    None
                }
                .or_else(|| {
                    crate::catalog::lookup(&route.base_url, route.protocol, &model).cloned()
                });
            match meta {
                Some(m) => (m.pricing.unwrap_or_default(), m.reasoning, m.efforts),
                None => (Default::default(), None, Vec::new()),
            }
        };
        let token = self.begin_generation(
            &id,
            AgentPhase::Thinking,
            GenerationStatus::Generating,
            None,
        );
        let snapshot = self.chats.iter().find(|c| c.id == id).unwrap().clone();
        let mut params = ChatRequestParams {
            model: model.clone(),
            api_key: route.api_key.clone(),
            base_url: route.base_url.clone(),
            protocol: route.protocol,
            chatgpt_auth: route.chatgpt_auth.clone(),
            temperature: 0.0,
            reasoning_effort: crate::catalog::effort(
                reasoning,
                &efforts,
                self.effective_reasoning_effort(),
            ),
            timeout_ms: self.env.request_timeout_ms,
            stream_include_usage: self.env.stream_include_usage,
            tools: None,
            tool_choice: None,
            system_prompt: pass.prompt().into(),
            messages: Vec::new(),
            cache_key: Some(format!("{id}:goal-review")),
            codex_turn_state: None,
        };
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        let (size_tx, size_rx) = tokio::sync::oneshot::channel();
        let cancel = token.clone();
        let client = self.http_for_url(&route.base_url);
        self.rt.spawn(async move {
            let Ok(packet) =
                tokio::task::spawn_blocking(move || review::packet(&snapshot, pass)).await
            else {
                return;
            };
            let _ = size_tx.send(estimate_tokens(packet.len() + params.system_prompt.len()) as u64);
            params.messages.push(user_message(packet));
            stream_chat(client, params, cancel, tx).await;
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let input = size_rx.await.unwrap_or_default();
            let mut reply = String::new();
            let mut usage = None;
            let mut error = false;
            let mut done = false;
            let mut output = 0;
            while let Some(event) = rx.recv().await {
                match event {
                    StreamEvent::Done => {
                        done = true;
                        break;
                    }
                    StreamEvent::Delta(s) => {
                        output += s.len();
                        if reply.len() + s.len() <= 64 * 1024 {
                            reply.push_str(&s);
                        } else {
                            error = true;
                        }
                    }
                    StreamEvent::Thinking(s) => output += s.len(),
                    StreamEvent::Usage(u) => usage = Some(u),
                    StreamEvent::Model(m) => model = m,
                    StreamEvent::AuthRefreshed(auth) => {
                        route.api_key.clone_from(&auth.access_token);
                        route.chatgpt_auth = Some((*auth).clone());
                        let _ = this.update(cx, |app, _| {
                            if app.is_current(&id, &token) {
                                app.apply_refreshed_chatgpt_auth(*auth);
                            }
                        });
                    }
                    StreamEvent::Quota(q) => {
                        let _ = this.update(cx, |app, _| {
                            if app.is_current(&id, &token) {
                                app.record_quota_headers(&route, *q);
                            }
                        });
                    }
                    StreamEvent::CodexTurnState(_) | StreamEvent::ReasoningItems(_) => {}
                    _ => error = true,
                }
            }
            let _ = this.update(cx, |app, cx| {
                if !app.is_current(&id, &token) {
                    return;
                }
                app.generations.remove(&id);
                let Some(chat) = app.chat_mut(&id) else {
                    return;
                };
                let Some(goal) = chat.goal.as_mut().filter(|g| g.active()) else {
                    return;
                };
                charge(
                    goal,
                    &model,
                    usage.as_ref(),
                    input,
                    estimate_tokens(output) as u64,
                    pricing,
                );
                let decision = if done && !error {
                    review::apply(chat, pass, &reply)
                } else {
                    None
                };
                let goal = chat.goal.as_mut().unwrap();
                let en = Language::English;
                let mut work = false;
                match decision {
                    Some(Decision::Complete) => (),
                    Some(Decision::Blocked(reason)) => goal.pause(reason),
                    None => goal.pause(en.goal_review_failed().into()),
                    Some(Decision::Work) if goal.exhausted() => goal.pause(en.goal_limit().into()),
                    Some(Decision::Work) if pass != Pass::Plan && goal.stalled_review() => {
                        goal.pause(en.goal_stalled().into())
                    }
                    Some(Decision::Work) => {
                        goal.status = Status::Running;
                        work = true;
                    }
                }
                if !work {
                    chat.skill = None;
                }
                chat.updated_at = chrono::Utc::now().timestamp_millis();
                if work {
                    app.goal_work(id, route, cx);
                }
                app.persist();
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn goal_controls_are_not_prompts() {
        for cmd in [
            "",
            "off",
            "OFF",
            "pause",
            "show",
            "resume",
            "verify",
            "edit",
            "budget 200k",
            "verifier other",
        ] {
            assert!(!starts_goal(cmd));
        }
        for cmd in ["ship tests", "edit improve coverage", "set off"] {
            assert!(starts_goal(cmd));
        }
    }
    #[test]
    fn goal_charges_missing_usage() {
        let mut g = Goal::new("x".into(), 0);
        let pricing = crate::catalog::Pricing::new(1.0, 3.0, None, None);
        charge(&mut g, "custom", None, 90, 10, pricing);
        assert_eq!(g.tokens, 100);
        assert!((g.cost_usd - 0.00012).abs() < 1e-12);
        assert!(!g.has_unpriced_usage);
    }

    #[test]
    fn goal_uses_reported_total_before_estimates() {
        let mut g = Goal::new("x".into(), 0);
        let pricing = crate::catalog::Pricing::new(1.0, 3.0, None, None);
        let usage = Usage {
            total_tokens: Some(100),
            ..Default::default()
        };
        charge(&mut g, "custom", Some(&usage), 200, 10, pricing);
        assert_eq!(g.tokens, 100);
        assert!((g.cost_usd - 0.00012).abs() < 1e-12);
    }
}
