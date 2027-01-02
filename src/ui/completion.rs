//! Per-turn streaming, book selection, tool continuations and UI event delivery.

use super::app::{CompletionOverrides, UtterApp};
use super::generation::{GenerationStatus, settle_replacement};
use crate::api::{ChatRequestParams, StreamEvent, run_book_scout, stream_chat, stream_parent};
use crate::app_text::{Language, Notice};
use crate::book::{
    analyze_book_query, build_book_model_messages, compute_book_context_budget, select_book_context,
};
use crate::models::{AgentPhase, Message, Role, SkillId};
use crate::provider::Route;
use crate::skills::compose_system_prompt;
use chrono::Utc;
use gpui::{Context, FollowMode};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use uuid::Uuid;

pub(super) const TOOL_GUIDANCE: &str = concat!(
    "\n\nFor multi-step tasks (3+ actions or distinct phases), call `update_plan` early with a concise checklist (3–7 steps, marking the active step `in_progress` and setting a short present-participle `status` line describing what you are doing) and update steps to `completed` as you finish them; skip `update_plan` for quick single-step replies. When calling `bash`, pass a short `description` summarizing what the command does (e.g. 'check git status and recent commits'). Include a brief user-facing progress update only when a finding changes the next step. State verified findings, not private reasoning. Keep the final answer self-contained.",
    "\n\nFor web research, use web search (supports `domains`, `exclude_domains`, `recency`, `provider`) for discovery and `web_fetch` to read pages, APIs, RSS feeds, `llms.txt`, or developer/community links (GitHub, Reddit, Wikipedia, arXiv, Crates.io, npm, PyPI, Hacker News, Stack Exchange, YouTube) directly — never shell out to `curl` for web pages. Batch independent `web_search` or `web_fetch` calls in the same turn so they run in parallel, use `web_fetch`'s `query`/`offset`/`extract_links` parameters on large pages, and cite clickable `[Title](URL)` sources."
);

impl UtterApp {
    pub(super) fn advance_reply(&mut self, now: Instant) -> bool {
        let Some(mut reveal) = self.reply_reveal.take() else {
            return false;
        };
        if !self.decor_live || self.thread_find_open {
            return false;
        }
        let Some(msg) = self.active_chat().and_then(|chat| chat.messages.last()) else {
            return false;
        };
        if msg.id != reveal.message
            || msg.error == Some(true)
            || msg.interruption.is_some()
            || msg.tool_calls.is_some()
        {
            return false;
        }
        let streaming = self.streaming();
        let pending = reveal.advance(&msg.content, streaming, now);
        if pending || streaming {
            self.reply_reveal = Some(reveal);
        }
        pending
    }

    fn assistant_mut(&mut self, chat_id: &str, assistant_id: &str) -> Option<&mut Message> {
        self.chat_mut(chat_id)?
            .messages
            .iter_mut()
            .rev()
            .find(|m| m.id == assistant_id)
    }

    pub fn run_completion(&mut self, overrides: CompletionOverrides, cx: &mut Context<Self>) {
        let Some(chat_id) = overrides
            .target_chat_id
            .clone()
            .or_else(|| self.active_id.clone())
            .filter(|id| self.chats.iter().any(|c| c.id == *id))
        else {
            return;
        };
        let replace_id = overrides.replace_id;
        let filter = self
            .inspector
            .filters
            .get(&chat_id)
            .cloned()
            .unwrap_or_default();
        if !filter.is_empty()
            && let Some(user) = self
                .chats
                .iter()
                .find(|c| c.id == chat_id)
                .and_then(|chat| chat.messages.iter().rev().find(|m| m.role == Role::User))
            && (filter.messages.contains(&user.id)
                || (user.content.trim().is_empty() && filter.files(user).next().is_none()))
        {
            self.show_toast(self.settings.language.context_prompt_blocked(), None, cx);
            return;
        }

        let mut route = overrides
            .route
            .unwrap_or_else(|| self.route_for_chat(&chat_id));
        let Route {
            model,
            api_key,
            base_url,
            protocol,
            chatgpt_auth,
            ..
        } = route.clone();

        let assistant_id = Uuid::new_v4().to_string();
        let placeholder = Message {
            id: assistant_id.clone(),
            role: Role::Assistant,
            content: String::new(),
            created_at: Some(chrono::Utc::now().timestamp_millis()),
            error: None,
            interruption: None,
            notice: None,
            thinking: None,
            thought_ms: None,
            work_ms: None,
            model: Some(model.clone()),
            reasoning_effort: None,
            usage: None,
            tokens_per_second: None,
            attachments: Vec::new(),
            tool_calls: None,
            tool_call_id: None,
            tool_info: None,
        };

        // Push before snapshotting so the snapshot never forces `make_mut` to copy
        // the chat; the empty placeholder is filtered out of outgoing messages.
        let Some(chat) = self.chat_mut(&chat_id) else {
            return;
        };
        chat.invalidate_prediction();
        chat.messages.push(placeholder);
        let chat_snapshot = self
            .chats
            .iter()
            .find(|c| c.id == chat_id)
            .cloned()
            .expect("chat pushed above");
        let book_mode = chat_snapshot.skill == Some(SkillId::Book);
        let goal_active = chat_snapshot
            .goal
            .as_ref()
            .is_some_and(crate::goal::Goal::active);
        let live_today = Utc::now().format("%Y-%m-%d").to_string();

        let raw_user_query = chat_snapshot
            .messages
            .iter()
            .rev()
            .find(|m| m.role == Role::User)
            .map(|m| m.content.clone())
            .unwrap_or_default();

        if self.settings.motion.animated() {
            self.message_appeared_at
                .insert(assistant_id.clone(), Instant::now());
        }
        let stream_gen = self.begin_generation(
            &chat_id,
            AgentPhase::Thinking,
            GenerationStatus::Generating,
            Some(assistant_id.clone()),
        );
        self.generations.get_mut(&chat_id).unwrap().replace_id = replace_id.clone();
        let cancel = stream_gen.clone();
        if self.active_id.as_deref() == Some(&chat_id) {
            self.star_border.set_hovered(false);
            self.dna_pulse_seq = self.dna_pulse_seq.wrapping_add(1);
            if self.generations[&chat_id].work_started.is_none() {
                self.cancel_tail_glide();
                self.messages_scroll.set_follow_mode(FollowMode::Tail);
                self.live_work_scroll
                    .set_offset(gpui::point(gpui::px(0.0), gpui::px(0.0)));
            }
        }
        cx.notify();

        let client = self.http_for_url(&base_url);
        let rt = self.rt.clone();
        let ctx_window = route.context_window;
        let reasoning_effort =
            crate::catalog::effort(route.reasoning, &route.efforts, route.effort.clone());
        let route_reasoning = route.reasoning;
        let route_efforts = route.efforts.clone();
        let temperature = self.settings.temperature;
        let stream_include_usage = self.env.stream_include_usage;
        let timeout_ms = if book_mode {
            self.env.request_timeout_ms.max(240_000)
        } else {
            self.env.request_timeout_ms
        };
        let scout_model = model.clone();

        // Pin the exact attachment set, excluding any unsent composer files.
        let turn_books = if book_mode {
            self.books_for_turn(&chat_snapshot, cx)
        } else {
            None
        };
        if book_mode
            && turn_books.is_some()
            && chat_snapshot.messages.iter().any(|message| {
                !filter.messages.contains(&message.id)
                    && filter
                        .files(message)
                        .any(|attachment| attachment.kind == "IMAGE")
            })
        {
            let msg = self.settings.language.book_images_omitted();
            self.show_toast(msg, None, cx);
        }
        let harness_tools = if overrides.disable_tools {
            None
        } else {
            self.tool_schemas_for_protocol(protocol)
        };
        let mcp_snapshot = self.mcp_manager.status_snapshot();
        let active_roots = self.chat_permissions(Some(&chat_id)).roots().to_vec();
        let local_harness_enabled = self.settings.harness_enabled;
        let session_manifest = crate::harness::SessionCapabilityManifest::from_runtime(
            harness_tools.as_deref(),
            local_harness_enabled,
            self.chat_auto_approve(Some(&chat_id)),
            &active_roots,
            mcp_snapshot.clone(),
        );
        let shell_available = session_manifest.shell_available;
        let read_skill_available = session_manifest
            .exposed_tools
            .iter()
            .any(|t| t == "read_skill");
        let live_session_context = session_manifest.render_prompt_block();
        let last_user_id = chat_snapshot
            .messages
            .iter()
            .rev()
            .find(|m| m.role == Role::User)
            .map(|m| m.id.clone());
        let is_fresh_user_turn = last_user_id
            .as_deref()
            .is_some_and(|uid| !self.turn_on_demand_contexts.contains_key(uid));

        if self.pinned_session_prefixes.len() >= 256
            && !self.pinned_session_prefixes.contains_key(&chat_id)
        {
            let live_chat_ids: std::collections::HashSet<&str> =
                self.chats.iter().map(|c| c.id.as_str()).collect();
            self.pinned_session_prefixes
                .retain(|cid, _| live_chat_ids.contains(cid.as_str()));
            if self.pinned_session_prefixes.len() >= 256 {
                self.pinned_session_prefixes.clear();
            }
        }
        let (pinned_date, pinned_session_context, session_delta_note) =
            if let Some(pinned) = self.pinned_session_prefixes.get_mut(&chat_id) {
                let delta = if is_fresh_user_turn {
                    let note = crate::harness::SessionCapabilityManifest::build_session_delta_note(
                        &pinned.last_reported_date,
                        &live_today,
                        &pinned.last_reported_context,
                        &live_session_context,
                    );
                    if note.is_some() {
                        pinned.last_reported_date = live_today.clone();
                        pinned.last_reported_context = live_session_context.clone();
                    }
                    note
                } else {
                    None
                };
                (pinned.date.clone(), pinned.session_context.clone(), delta)
            } else {
                self.pinned_session_prefixes.insert(
                    chat_id.clone(),
                    super::app::PinnedSessionPrefix {
                        date: live_today.clone(),
                        session_context: live_session_context.clone(),
                        last_reported_date: live_today.clone(),
                        last_reported_context: live_session_context.clone(),
                    },
                );
                (live_today, live_session_context, None)
            };

        let skill = chat_snapshot
            .skill
            .filter(|s| *s != SkillId::Goal || goal_active);
        let mut system_prompt = compose_system_prompt(
            &self.settings.system_prompt,
            &self.env.default_system_prompt,
            skill,
            &pinned_date,
        );
        system_prompt.push_str("\n\n");
        system_prompt.push_str(&pinned_session_context);
        if harness_tools.is_some() {
            system_prompt.push_str(TOOL_GUIDANCE);
        }
        let tool_choice = harness_tools.as_ref().map(|_| "auto".to_string());
        let (tx, mut rx) = tokio::sync::mpsc::channel::<StreamEvent>(128);
        let (prefix_tx, mut prefix_rx) = tokio::sync::oneshot::channel();
        let capture_prediction = self.settings.composer.predictions && !goal_active;
        let codex_turn_state = self
            .generations
            .get(&chat_id)
            .and_then(|run| run.codex_turn_state.clone());
        let (request_tx, mut request_rx) = tokio::sync::oneshot::channel();
        let (turn_ctx_tx, mut turn_ctx_rx) =
            tokio::sync::oneshot::channel::<(String, Option<String>)>();

        let normalized_endpoint = base_url.trim().trim_end_matches('/').to_ascii_lowercase();
        let mut reasoning_snapshot: std::collections::HashMap<
            String,
            crate::compaction::ReasoningItems,
        > = std::collections::HashMap::new();
        if protocol == crate::provider::ApiProtocol::OpenAiResponses {
            for m in &chat_snapshot.messages {
                if m.role == Role::Assistant
                    && let Some(cached) = self.responses_reasoning.get(&m.id)
                    && cached.endpoint == normalized_endpoint
                    && cached.model == model
                {
                    reasoning_snapshot.insert(m.id.clone(), cached.items.clone());
                }
            }
        }
        let mut turn_contexts_snapshot: std::collections::HashMap<String, Option<String>> =
            std::collections::HashMap::new();
        for m in &chat_snapshot.messages {
            if m.role == Role::User
                && filter.includes(m, replace_id.as_deref())
                && let Some(cached) = self.turn_on_demand_contexts.get(&m.id)
            {
                turn_contexts_snapshot.insert(m.id.clone(), cached.clone());
            }
        }

        let forced_skills = overrides.forced_skills;
        let need_turn_on_demand = !forced_skills.is_empty() || is_fresh_user_turn;
        let chat_id_for_stream = chat_id.clone();
        rt.spawn(async move {
            // Progressive-disclosure skill metadata + project context stay in
            // the system prompt (byte-identical across turns for prompt caching).
            // Per-turn on-demand context (`/skill:<name>`, mentioned skills, live
            // Aside probes, and mid-session runtime deltas) attaches to the
            // triggering user message instead.
            let active_slice = match crate::compaction::compaction_split_index(
                &chat_snapshot.messages,
                chat_snapshot.compaction.as_ref(),
            ) {
                Some(idx) => &chat_snapshot.messages[idx + 1..],
                None => &chat_snapshot.messages[..],
            };
            let mut already_injected_skills: std::collections::HashSet<String> =
                std::collections::HashSet::new();
            let mut already_injected_aside = false;
            for m in active_slice {
                if m.role == Role::User
                    && last_user_id.as_deref() != Some(m.id.as_str())
                    && let Some(Some(ctx)) = turn_contexts_snapshot.get(&m.id)
                {
                    let (skills, aside) = crate::harness::on_demand::extract_injected_topics(ctx);
                    already_injected_skills.extend(skills);
                    already_injected_aside |= aside;
                }
            }
            let merge_turn_context = |prev: Option<&str>, a: Option<String>, b: Option<String>| {
                let mut parts: Vec<String> = Vec::new();
                if let Some(p) = prev.filter(|s| !s.trim().is_empty()) {
                    parts.push(p.to_string());
                }
                if let Some(x) = a.filter(|s| !s.trim().is_empty()) {
                    parts.push(x);
                }
                if let Some(y) = b.filter(|s| !s.trim().is_empty()) {
                    parts.push(y);
                }
                (!parts.is_empty()).then(|| parts.join("\n\n"))
            };
            let should_build_context = local_harness_enabled
                || (need_turn_on_demand
                    && (!forced_skills.is_empty()
                        || crate::harness::on_demand::mentions_aside(&raw_user_query)));
            if should_build_context {
                let mcp_for_probe = mcp_snapshot.clone();
                let current_query = raw_user_query.clone();
                if let Ok(split) = tokio::task::spawn_blocking(move || {
                    let refs = [current_query.as_str()];
                    crate::harness::on_demand::build_split_turn_context(
                        &refs,
                        local_harness_enabled,
                        shell_available,
                        read_skill_available,
                        &active_roots,
                        &mcp_for_probe,
                        &forced_skills,
                        need_turn_on_demand,
                        &already_injected_skills,
                        already_injected_aside,
                    )
                })
                .await
                {
                    if let Some(static_ctx) = split.static_session_context {
                        system_prompt.push_str("\n\n");
                        system_prompt.push_str(&static_ctx);
                    }
                    if need_turn_on_demand && let Some(uid) = last_user_id.clone() {
                        let merged = merge_turn_context(
                            turn_contexts_snapshot.get(&uid).and_then(|v| v.as_deref()),
                            session_delta_note,
                            split.turn_on_demand_context,
                        );
                        turn_contexts_snapshot.insert(uid.clone(), merged.clone());
                        let _ = turn_ctx_tx.send((uid, merged));
                    }
                }
            } else if need_turn_on_demand && let Some(uid) = last_user_id.clone() {
                let merged = merge_turn_context(
                    turn_contexts_snapshot.get(&uid).and_then(|v| v.as_deref()),
                    session_delta_note,
                    None,
                );
                turn_contexts_snapshot.insert(uid.clone(), merged.clone());
                let _ = turn_ctx_tx.send((uid, merged));
            }

            let mut report = super::context_inspector::Report::default();
            let mut format_user_parts = |m: &Message, is_book: bool| -> (String, Vec<String>) {
                let (mut content, images) =
                    crate::attachments::message_parts_for_model(m, is_book, filter.files(m));
                if !m.attachments.is_empty() {
                    report.attachments += content[m.content.trim().len()..].chars().count();
                }
                if m.role == Role::User
                    && let Some(Some(ctx)) = turn_contexts_snapshot.get(&m.id)
                {
                    report.injected += ctx.chars().count();
                    if content.trim().is_empty() {
                        content = ctx.clone();
                    } else {
                        content.push_str("\n\n");
                        content.push_str(ctx);
                    }
                }
                (content, images)
            };

            let mut effective_reasoning = reasoning_effort;
            let mut outgoing = if let Some(job) = turn_books {
                let cancel_wait = cancel.clone();
                let wait_cancel_idx = async move {
                    while !cancel_wait.load(Ordering::Relaxed) {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                };
                let books = tokio::select! {
                    biased;
                    _ = wait_cancel_idx => {
                        let _ = tx.send(StreamEvent::Done).await;
                        return;
                    }
                    b = job.wait() => b,
                };
                let Some(books) = books else {
                    let _ = tx.send(StreamEvent::Error(Notice::BookIndexFailed)).await;
                    let _ = tx.send(StreamEvent::Done).await;
                    return;
                };
                if !books.is_empty() {
                    let analysis = analyze_book_query(&books, &raw_user_query);
                    let scout = if analysis.needs_scout {
                        let cancel_ref = cancel.clone();
                        let wait_cancel = async move {
                            while !cancel_ref.load(Ordering::Relaxed) {
                                tokio::time::sleep(Duration::from_millis(50)).await;
                            }
                        };
                        tokio::select! {
                            s = run_book_scout(
                                &client,
                                &base_url,
                                &api_key,
                                &scout_model,
                                &raw_user_query,
                                &analysis.scout_chapter_map,
                                protocol,
                            ) => Some(s),
                            _ = wait_cancel => {
                                let _ = tx.send(StreamEvent::Done).await;
                                return;
                            }
                        }
                    } else {
                        None
                    };
                    if let Some(ref s) = scout {
                        effective_reasoning = apply_book_scout_reasoning(
                            &effective_reasoning,
                            s.reasoning.as_deref(),
                            route_reasoning,
                            &route_efforts,
                        );
                    }
                    // Count only the active post-compaction history in chars (not UTF-8 bytes).
                    let comp_chars = chat_snapshot
                        .compaction
                        .as_ref()
                        .filter(|_| !filter.omit_summary)
                        .map_or(0, |c| c.summary.chars().count());
                    let hist_chars: usize = comp_chars
                        + active_slice
                            .iter()
                            .filter(|m| filter.includes(m, replace_id.as_deref()))
                            .map(|m| m.content.chars().count())
                            .sum::<usize>();
                    let budget = compute_book_context_budget(
                        ctx_window,
                        system_prompt.chars().count().saturating_add(hist_chars),
                    );
                    let selection =
                        select_book_context(&books, &raw_user_query, budget, scout.as_ref());
                    let mut msgs = build_book_model_messages(
                        &chat_snapshot.messages,
                        chat_snapshot.compaction.as_ref(),
                        &selection,
                        replace_id.as_deref(),
                        &filter,
                    );
                    report.retrieved = selection.included_chars;
                    report.coverage = Some(selection.coverage);
                    report.pages = selection.matched_pages;
                    if let Some(uid) = last_user_id.as_deref()
                        && let Some(Some(ctx)) = turn_contexts_snapshot.get(uid)
                        && let Some(last_user) =
                            msgs.iter_mut().rev().find(|m| m.role == Role::User)
                    {
                        report.injected += ctx.chars().count();
                        if last_user.content.trim().is_empty() {
                            last_user.content = ctx.clone();
                        } else {
                            last_user.content.push_str("\n\n");
                            last_user.content.push_str(ctx);
                        }
                    }
                    msgs
                } else {
                    crate::compaction::build_model_messages_with_reasoning(
                        &chat_snapshot.messages,
                        chat_snapshot.compaction.as_ref(),
                        |m| format_user_parts(m, true),
                        |m| reasoning_snapshot.get(&m.id).cloned(),
                        replace_id.as_deref(),
                        &filter,
                    )
                }
            } else {
                crate::compaction::build_model_messages_with_reasoning(
                    &chat_snapshot.messages,
                    chat_snapshot.compaction.as_ref(),
                    |m| format_user_parts(m, book_mode),
                    |m| reasoning_snapshot.get(&m.id).cloned(),
                    replace_id.as_deref(),
                    &filter,
                )
            };
            if !book_mode {
                crate::compaction::prune_stale_context_for_wire(&mut outgoing, ctx_window);
            }
            let mut estimated_input = 0;
            if let Some(goal) = chat_snapshot.goal.as_ref().filter(|g| g.active()) {
                super::goals::add_context(goal, &mut outgoing);
                let bytes = system_prompt.len()
                    + outgoing
                        .iter()
                        .map(|m| {
                            m.content.len()
                                + m.images.len() * 4096
                                + m.tool_calls
                                    .iter()
                                    .flatten()
                                    .map(|c| c.function.arguments.len())
                                    .sum::<usize>()
                        })
                        .sum::<usize>()
                    + harness_tools
                        .as_ref()
                        .map_or(0, |tools| serde_json::to_vec(tools).map_or(0, |v| v.len()));
                estimated_input = crate::compaction::estimate_tokens(bytes) as u64;
            }
            report.measure(
                &outgoing,
                super::context_inspector::Baseline::new(
                    system_prompt.chars().count(),
                    skill,
                    harness_tools.as_deref(),
                ),
                !filter.omit_summary
                    && chat_snapshot
                        .compaction
                        .as_ref()
                        .is_some_and(|c| !c.summary.trim().is_empty()),
                ctx_window,
            );
            let _ = request_tx.send((estimated_input, effective_reasoning.clone(), report));
            // Release the pinned chat before the stream so later saves and deltas
            // are the only owners of the live conversation.
            drop(chat_snapshot);

            let params = ChatRequestParams {
                api_key,
                base_url,
                model,
                messages: outgoing,
                system_prompt,
                temperature,
                reasoning_effort: effective_reasoning,
                stream_include_usage,
                timeout_ms,
                tools: harness_tools,
                tool_choice,
                protocol,
                chatgpt_auth,
                cache_key: Some(chat_id_for_stream.clone()),
                codex_turn_state,
            };

            if capture_prediction {
                stream_parent(client, params, cancel, tx, chat_id_for_stream, prefix_tx).await;
            } else {
                stream_chat(client, params, cancel, tx).await;
            }
        });

        cx.spawn(async move |this, cx| {
            let mut saw_done = false;
            let mut estimated_input = 0;
            // Until a successful terminal event, no tool request is executable or persistent.
            let mut calls = Vec::new();
            while let Some(first_ev) = rx.recv().await {
                // Drain all queued SSE events into one batch so fast providers
                // (200-500 chunks/sec) trigger one UI repaint per batch, not per token.
                let mut batch = vec![first_ev];
                while batch.len() < 64 {
                    match rx.try_recv() {
                        Ok(ev) => batch.push(ev),
                        Err(_) => break,
                    }
                }
                let mut done = false;
                let still_current = this
                    .update(cx, |this, cx| {
                        if !this.is_current(&chat_id, &stream_gen) {
                            return false;
                        }
                        if let Ok((input, effort, report)) = request_rx.try_recv() {
                            this.inspector.last.insert(chat_id.clone(), report);
                            estimated_input = input;
                            if !effort.is_empty()
                                && let Some(msg) = this.assistant_mut(&chat_id, &assistant_id)
                            {
                                msg.reasoning_effort = Some(effort);
                            }
                        }
                        if let Ok((uid, ctx)) = turn_ctx_rx.try_recv() {
                            if this.turn_on_demand_contexts.len() >= 512 {
                                let live: std::collections::HashSet<&str> = this
                                    .chats
                                    .iter()
                                    .flat_map(|c| c.messages.iter().map(|m| m.id.as_str()))
                                    .collect();
                                this.turn_on_demand_contexts
                                    .retain(|id, _| live.contains(id.as_str()));
                                if this.turn_on_demand_contexts.len() >= 512 {
                                    this.turn_on_demand_contexts.clear();
                                }
                            }
                            this.turn_on_demand_contexts.insert(uid, ctx);
                        }
                        let find_tail =
                            this.thread_find
                                .streaming_tail(&this.chats, &chat_id, &assistant_id);
                        for ev in batch {
                            if matches!(ev, StreamEvent::Done) {
                                done = true;
                                saw_done = true;
                            }
                            match ev {
                                StreamEvent::Model(m) => {
                                    if let Some(msg) = this.assistant_mut(&chat_id, &assistant_id) {
                                        msg.model = Some(m);
                                    }
                                }
                                StreamEvent::AuthRefreshed(auth) => {
                                    route.api_key.clone_from(&auth.access_token);
                                    route.chatgpt_auth = Some((*auth).clone());
                                    this.apply_refreshed_chatgpt_auth(*auth);
                                }
                                StreamEvent::Thinking(chunk) => {
                                    let run = this.generations.get_mut(&chat_id).unwrap();
                                    run.first_token_at.get_or_insert_with(Instant::now);
                                    run.set_phase(AgentPhase::Reasoning);
                                    run.chars += chunk.chars().count();
                                    if let Some(msg) = this.assistant_mut(&chat_id, &assistant_id) {
                                        msg.thinking
                                            .get_or_insert_with(String::new)
                                            .push_str(&chunk);
                                    }
                                }
                                StreamEvent::Delta(chunk) => {
                                    let run = this.generations.get_mut(&chat_id).unwrap();
                                    run.first_token_at.get_or_insert_with(Instant::now);
                                    let thought = (run.phase == AgentPhase::Reasoning)
                                        .then(|| run.started.elapsed().as_millis() as u64);
                                    run.set_phase(AgentPhase::Writing);
                                    run.chars += chunk.chars().count();
                                    if let Some(ms) = thought
                                        && let Some(msg) =
                                            this.assistant_mut(&chat_id, &assistant_id)
                                    {
                                        msg.thought_ms = Some(ms);
                                    }
                                    let mode = this.settings.motion;
                                    let start = mode.animated()
                                        && this.decor_live
                                        && !this.thread_find_open
                                        && this.active_id.as_deref() == Some(&chat_id)
                                        && this
                                            .reply_reveal
                                            .as_ref()
                                            .is_none_or(|r| r.message != assistant_id);
                                    if let Some(msg) = this.assistant_mut(&chat_id, &assistant_id) {
                                        let reveal = start.then(|| {
                                            super::animations::ReplyReveal::new(
                                                &assistant_id,
                                                &msg.content,
                                                mode,
                                            )
                                        });
                                        msg.content.push_str(&chunk);
                                        if let Some(reveal) = reveal {
                                            this.reply_reveal = Some(reveal);
                                        }
                                    }
                                }
                                StreamEvent::Usage(mut u) => {
                                    if !this.inspector.filtered(&chat_id) {
                                        this.inspector.filters.remove(&chat_id);
                                    }
                                    u.pricing = Some(route.pricing.into());
                                    if let Some(msg) = this.assistant_mut(&chat_id, &assistant_id) {
                                        msg.usage = Some(u);
                                    }
                                }
                                StreamEvent::Quota(quota) => {
                                    this.record_quota_headers(&route, *quota);
                                }
                                StreamEvent::CodexTurnState(ts) => {
                                    if let Some(run) = this.generations.get_mut(&chat_id) {
                                        run.codex_turn_state = Some(ts);
                                    }
                                }
                                StreamEvent::ReasoningItems(items) => {
                                    if !items.0.is_empty() {
                                        if this.responses_reasoning.len() >= 256 {
                                            let live: std::collections::HashSet<&str> = this
                                                .chats
                                                .iter()
                                                .flat_map(|c| {
                                                    c.messages.iter().map(|m| m.id.as_str())
                                                })
                                                .collect();
                                            this.responses_reasoning
                                                .retain(|id, _| live.contains(id.as_str()));
                                            if this.responses_reasoning.len() >= 256 {
                                                this.responses_reasoning.clear();
                                            }
                                        }
                                        let endpoint = route
                                            .base_url
                                            .trim()
                                            .trim_end_matches('/')
                                            .to_ascii_lowercase();
                                        this.responses_reasoning.insert(
                                            assistant_id.clone(),
                                            super::app::CachedReasoning {
                                                endpoint,
                                                model: route.model.clone(),
                                                items,
                                            },
                                        );
                                    }
                                }
                                StreamEvent::ToolCall(call) => {
                                    calls.push(call);
                                }
                                error @ (StreamEvent::Error(_)
                                | StreamEvent::Incomplete(_)
                                | StreamEvent::ResponseTooLarge) => {
                                    if let Some(msg) = this.assistant_mut(&chat_id, &assistant_id) {
                                        let notice = match error {
                                            StreamEvent::Error(notice)
                                            | StreamEvent::Incomplete(notice) => notice,
                                            _ => Notice::ResponseTooLarge,
                                        };
                                        let english = notice.render(Language::English).into_owned();
                                        if msg.content.is_empty() {
                                            msg.content = english;
                                            msg.error = Some(true);
                                        } else {
                                            msg.interruption = Some(english);
                                        }
                                        msg.notice = Some(notice);
                                    }
                                }
                                StreamEvent::Done => {
                                    let run = &this.generations[&chat_id];
                                    let work_started = run.work_started;
                                    let elapsed_f32 = run.started.elapsed().as_secs_f32();
                                    let gen_elapsed = run
                                        .first_token_at
                                        .unwrap_or(run.started)
                                        .elapsed()
                                        .as_secs_f64()
                                        .max(0.1);
                                    let approx_toks = (run.chars as f64) / 4.0;
                                    let replace_id = run.replace_id.clone();

                                    let language = this.settings.language;

                                    // The client only emits calls for requests that offered tools.
                                    let tools_enabled = true;
                                    let Some(chat) = this.chat_mut(&chat_id) else {
                                        return false;
                                    };
                                    let Some(msg) =
                                        chat.messages.last_mut().filter(|m| m.id == assistant_id)
                                    else {
                                        return false;
                                    };
                                    let reported_toks = msg
                                        .usage
                                        .as_ref()
                                        .and_then(|u| u.completion_tokens)
                                        .filter(|&n| n > 0)
                                        .map(|n| n as f64)
                                        .unwrap_or(approx_toks);
                                    let tps = (reported_toks / gen_elapsed * 10.0).round() / 10.0;
                                    if msg.thinking.is_some() && msg.thought_ms.is_none() {
                                        msg.thought_ms = Some((elapsed_f32 * 1000.0) as u64);
                                    }
                                    let mut success =
                                        !msg.error.unwrap_or(false) && msg.interruption.is_none();
                                    let mut budget_hit = false;
                                    if let Some(goal) = chat.goal.as_mut().filter(|g| g.active()) {
                                        let output = (approx_toks.ceil() as u64)
                                            + calls
                                                .iter()
                                                .map(|c| {
                                                    crate::compaction::estimate_tokens(
                                                        c.arguments.len(),
                                                    )
                                                        as u64
                                                })
                                                .sum::<u64>();
                                        super::goals::charge(
                                            goal,
                                            msg.model.as_deref().unwrap_or(&route.model),
                                            msg.usage.as_ref(),
                                            estimated_input,
                                            output,
                                            route.pricing,
                                        );
                                        budget_hit = goal.exhausted();
                                    }
                                    let kick_tool_round = success
                                        && !budget_hit
                                        && tools_enabled
                                        && !calls.is_empty();
                                    if !kick_tool_round {
                                        msg.work_ms =
                                            work_started.map(|at| at.elapsed().as_millis() as u64);
                                    }
                                    if kick_tool_round {
                                        msg.tool_calls = Some(std::mem::take(&mut calls));
                                    } else if budget_hit && !calls.is_empty() {
                                        // Never commit unexecuted tool calls to provider history.
                                        if msg.content.is_empty() {
                                            chat.messages.pop();
                                        }
                                    } else if success && msg.content.trim().is_empty() {
                                        let notice = Notice::NoResponse;
                                        msg.content = notice.render(Language::English).into_owned();
                                        msg.error = Some(true);
                                        msg.notice = Some(notice);
                                        success = false;
                                    } else if success {
                                        msg.tokens_per_second = Some(tps);
                                    }
                                    chat.updated_at = Utc::now().timestamp_millis();
                                    if !kick_tool_round {
                                        if let Some(old) = replace_id {
                                            if let Some(reason) =
                                                settle_replacement(chat, &old, success, language)
                                            {
                                                this.show_toast(reason, None, cx);
                                            }
                                            if this.settings.motion.animated()
                                                && this.active_id.as_deref() == Some(&chat_id)
                                            {
                                                if success {
                                                    this.regen_settled = Some((
                                                        assistant_id.clone(),
                                                        Instant::now(),
                                                    ));
                                                } else {
                                                    this.regen_restored =
                                                        Some((old, Instant::now()));
                                                }
                                            }
                                        }
                                        this.generations.remove(&chat_id);
                                        if success {
                                            this.refresh_local_context(&route, cx);
                                        }
                                        let auto_compact = if success
                                            && !this.inspector.filtered(&chat_id)
                                            && !goal_active
                                            && !book_mode
                                            && calls.is_empty()
                                        {
                                            this.chats
                                                .iter()
                                                .find(|c| c.id == chat_id)
                                                .is_some_and(|chat| {
                                                    let active_slice = match crate::compaction::compaction_split_index(
                                                        &chat.messages,
                                                        chat.compaction.as_ref(),
                                                    ) {
                                                        Some(idx) => &chat.messages[idx + 1..],
                                                        None => &chat.messages[..],
                                                    };
                                                    if active_slice.len() < 4 {
                                                        return false;
                                                    }
                                                    let reported = chat
                                                        .messages
                                                        .last()
                                                        .and_then(|m| m.usage.as_ref())
                                                        .and_then(|u| u.prompt_tokens);
                                                    let used = reported.unwrap_or_else(|| {
                                                        let chars: usize = active_slice
                                                            .iter()
                                                            .map(|m| m.content.chars().count())
                                                            .sum();
                                                        crate::compaction::estimate_tokens(chars) as u64
                                                    });
                                                    let lc_threshold = route
                                                        .pricing
                                                        .long_context
                                                        .map(|lc| lc.input_threshold);
                                                    crate::compaction::should_auto_compact(
                                                        used,
                                                        ctx_window,
                                                        lc_threshold,
                                                    )
                                                })
                                        } else {
                                            false
                                        };
                                        if goal_active {
                                            if budget_hit || !success {
                                                this.pause_active_goal(
                                                    &chat_id,
                                                    if budget_hit {
                                                        Language::English.goal_limit()
                                                    } else {
                                                        Language::English.goal_failed()
                                                    },
                                                );
                                            } else {
                                                this.review_goal(
                                                    chat_id.clone(),
                                                    route.clone(),
                                                    cx,
                                                );
                                            }
                                        } else if auto_compact {
                                            this.run_auto_compact(
                                                chat_id.clone(),
                                                route.clone(),
                                                cx,
                                            );
                                        } else if success
                                            && this.active_id.as_deref() == Some(&chat_id)
                                            && calls.is_empty()
                                            && let Ok(prefix) = prefix_rx.try_recv()
                                        {
                                            this.request_prediction(
                                                prefix,
                                                &route,
                                                &assistant_id,
                                                cx,
                                            );
                                        }
                                    }
                                    this.persist();
                                    if !kick_tool_round && !(goal_active && success && !budget_hit) {
                                        let chat_title = this
                                            .chats
                                            .iter()
                                            .find(|c| c.id == chat_id)
                                            .map(|c| c.title.as_str())
                                            .unwrap_or("");
                                        crate::notifications::notify_agent_finished(
                                            chat_title, success,
                                        );
                                    }
                                    if kick_tool_round {
                                        this.run_tool_round(
                                            route.clone(),
                                            chat_id.clone(),
                                            assistant_id.clone(),
                                            cx,
                                        );
                                    }
                                }
                            }
                        }
                        // Done may replace an older answer or start tools. Let
                        // those structural changes invalidate the full search.
                        if !done && let Some(slot) = find_tail {
                            this.thread_find.mark_tail_changed(&this.chats[slot]);
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if done || !still_current {
                    break;
                }
            }

            // Safety net: if background worker exited without sending Done, never leave streaming stuck true
            if !saw_done {
                let _ = this.update(cx, |this, cx| {
                    if this.is_current(&chat_id, &stream_gen) {
                        this.cancel_run(&chat_id);
                        this.show_toast(this.settings.language.answer_interrupted(), None, cx);
                        this.persist();
                    }
                });
            }
        })
        .detach();
    }
}

/// Apply Book Scout's `"low"` downgrade while respecting catalog non-reasoning
/// models, advertised effort tiers, and explicit user opt-outs (`none`/`off`/
/// `disabled`/`minimal`).
fn apply_book_scout_reasoning(
    current: &str,
    scout_reasoning: Option<&str>,
    model_reasoning: Option<bool>,
    model_efforts: &[String],
) -> String {
    if scout_reasoning != Some("low") {
        return current.to_string();
    }
    let lowered = current.trim().to_ascii_lowercase();
    if matches!(
        lowered.as_str(),
        "none" | "off" | "disabled" | "minimal" | "min"
    ) {
        return current.to_string();
    }
    crate::catalog::effort(model_reasoning, model_efforts, "low".to_string())
}

#[cfg(test)]
mod tests {
    use super::apply_book_scout_reasoning;

    #[test]
    fn book_scout_low_respects_catalog_and_user_opt_out() {
        // Non-reasoning catalog model stays disabled even when scout asks for low.
        assert_eq!(
            apply_book_scout_reasoning("", Some("low"), Some(false), &[]),
            ""
        );
        assert_eq!(
            apply_book_scout_reasoning(
                "",
                Some("low"),
                Some(false),
                &["low".into(), "high".into()]
            ),
            ""
        );
        // Reasoning model downgrades high -> low and clamps to supported tiers.
        assert_eq!(
            apply_book_scout_reasoning("high", Some("low"), Some(true), &[]),
            "low"
        );
        assert_eq!(
            apply_book_scout_reasoning(
                "high",
                Some("low"),
                Some(true),
                &["medium".into(), "high".into()]
            ),
            "medium"
        );
        // Explicit user opt-outs or lighter tiers are never raised to low.
        for kept in ["none", "off", "disabled", "minimal", "NONE"] {
            assert_eq!(
                apply_book_scout_reasoning(kept, Some("low"), Some(true), &[]),
                kept
            );
        }
        // Non-"low" scout advice leaves current reasoning unchanged.
        assert_eq!(
            apply_book_scout_reasoning("high", Some("high"), Some(true), &[]),
            "high"
        );
        assert_eq!(
            apply_book_scout_reasoning("medium", None, Some(true), &[]),
            "medium"
        );
    }
}
