//! Harness UI: the agent tool loop, the permission approval modal, and the
//! harness section of the Settings modal.

use crate::app_text::{Language, Notice, term};
use crate::assets::FONT_MONO;
use crate::harness::fs_write::{
    RestoreChange, RestoreOutcome, RestoreReview, SafetyIssue, restore_backup_file,
};
use crate::harness::{Decision, Effect, PermissionEngine, Scope, shared_default_registry};
use crate::models::{Message, Role, ToolInfo};
use crate::theme::{
    hover_mix, mix_shadows, radius, scale_shadows, spacing, typography, with_alpha,
};
use crate::ui::animations::{HOVER_CONTROL, MotionCue};
use crate::ui::app::{ApprovalOutcome, PendingApproval, UtterApp};
use crate::ui::generation::GenerationStatus;
use crate::ui::icons::Icon;
use gpui::prelude::FluentBuilder;
use gpui::*;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use uuid::Uuid;

impl UtterApp {
    pub(super) fn chat_permissions(
        &self,
        chat_id: Option<&str>,
    ) -> std::borrow::Cow<'_, PermissionEngine> {
        self.permission_engine
            .for_chat(self.project_root(chat_id), self.chat_auto_approve(chat_id))
    }

    // ===== Settings sync =====

    /// Rebuilds the engine from `Settings` while preserving session grants.
    pub fn sync_engine_from_settings(&mut self) {
        let session: Vec<_> = self.permission_engine.session_rules().to_vec();
        let mut engine = self.settings.permission_engine();
        for rule in session {
            engine.add_session_rule(rule);
        }
        self.permission_engine = engine;
    }

    /// Writes engine state back into `Settings` and schedules a save.
    pub fn sync_harness_settings_from_engine(&mut self) {
        // Persist the raw configured roots rather than the canonicalized
        // effective ones: `roots()` drops entries that currently fail to
        // canonicalize (e.g. an unmounted network drive), and syncing those
        // back would silently erase them from Settings.
        self.settings.trusted_folders = self.permission_engine.raw_roots().to_vec();
        self.settings.permission_rules = self.permission_engine.persistent_rules().to_vec();
        self.schedule_persist();
    }

    pub fn harness_remove_rule(&mut self, index: usize, cx: &mut Context<Self>) {
        self.permission_engine.remove_persistent_rule(index);
        self.sync_harness_settings_from_engine();
        cx.notify();
    }

    pub fn harness_remove_session_rule(&mut self, index: usize, cx: &mut Context<Self>) {
        self.permission_engine.remove_session_rule(index);
        cx.notify();
    }

    pub fn harness_clear_session_rules(&mut self, cx: &mut Context<Self>) {
        self.permission_engine.clear_session_rules();
        cx.notify();
    }

    pub fn toggle_harness(&mut self, cx: &mut Context<Self>) {
        self.settings.harness_enabled = !self.settings.harness_enabled;
        self.schedule_persist();
        self.reload_mcp_servers(cx);
        cx.notify();
    }

    /// Reloads `<data_dir>/mcp.json` and starts enabled stdio MCP servers off-thread
    /// when Agent Harness is enabled (or stops running servers when disabled).
    pub fn reload_mcp_servers(&mut self, cx: &mut Context<Self>) {
        let mcp = self.mcp_manager.clone();
        let start_enabled = self.settings.harness_enabled;
        let rt = self.rt.clone();
        let (tx, rx) = flume::bounded(1);
        rt.spawn(async move {
            mcp.reload_and_start(start_enabled).await;
            let _ = tx.send(());
        });
        cx.spawn(async move |this, cx| {
            let _ = rx.recv_async().await;
            let _ = this.update(cx, |_this, cx| {
                cx.notify();
            });
        })
        .detach();
    }

    /// Ensures `<data_dir>/mcp.json` exists (without overwriting any existing file)
    /// and opens it in the OS default editor.
    pub fn open_mcp_config(&mut self, cx: &mut Context<Self>) {
        let path = self.mcp_manager.config_path();
        if let Err(err) = crate::harness::mcp::ensure_starter_mcp_config(&path) {
            let msg = self
                .settings
                .language
                .toast_mcp_config_open_failed(&err.to_string());
            self.show_toast(msg, None, cx);
            return;
        }
        if let Err(err) = open::that_detached(&path) {
            let msg = self
                .settings
                .language
                .toast_mcp_config_open_failed(&err.to_string());
            self.show_toast(msg, None, cx);
        } else {
            // Refresh config_exists flag without disrupting running servers if untouched.
            if !self.settings.harness_enabled {
                self.mcp_manager.load_config_only("Agent Harness is off");
                cx.notify();
            }
        }
    }

    pub fn harness_add_folder(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            if let Some(handle) = rfd::AsyncFileDialog::new().pick_folder().await {
                let path = handle.path().to_path_buf();
                let _ = this.update(cx, |this, cx| {
                    this.permission_engine.add_root(path);
                    this.sync_harness_settings_from_engine();
                    let msg = this.settings.language.toast_folder_added();
                    this.show_toast(msg, None, cx);
                });
            }
        })
        .detach();
    }

    pub fn harness_remove_folder(&mut self, path: String, cx: &mut Context<Self>) {
        self.permission_engine
            .remove_root(std::path::Path::new(&path));
        self.prune_workspace_shortcuts();
        self.sync_harness_settings_from_engine();
        let msg = self.settings.language.toast_folder_removed();
        self.show_toast(msg, None, cx);
    }

    pub fn harness_adjust_iterations(&mut self, delta: i32, cx: &mut Context<Self>) {
        let next = (self.settings.harness_max_iterations as i32 + delta).clamp(1, 50) as u32;
        if next != self.settings.harness_max_iterations {
            self.settings.harness_max_iterations = next;
            self.settings_ui.trigger_value_pulse(
                "harness:iter",
                Instant::now(),
                self.settings.motion,
            );
            self.schedule_persist();
        }
        cx.notify();
    }

    pub fn harness_adjust_timeout(&mut self, delta: i64, cx: &mut Context<Self>) {
        let next = (self.settings.shell_timeout_s as i64 + delta).clamp(5, 300) as u64;
        if next != self.settings.shell_timeout_s {
            self.settings.shell_timeout_s = next;
            self.settings_ui.trigger_value_pulse(
                "harness:timeout",
                Instant::now(),
                self.settings.motion,
            );
            self.schedule_persist();
        }
        cx.notify();
    }
}

#[derive(PartialEq)]
struct RestoreCard {
    chat_id: String,
    msg_id: String,
    target: String,
    backup: String,
    pre_write_hash: Option<[u8; 32]>,
    post_write_hash: Option<[u8; 32]>,
}

pub(super) struct PendingRestore {
    card: RestoreCard,
    require_preview: bool,
    // None while the worker holds the tool lock. Only a review can be cancelled.
    review: Option<RestoreReview>,
}

impl PendingRestore {
    pub(super) fn chat_id(&self) -> &str {
        &self.card.chat_id
    }
}

impl UtterApp {
    fn restore_card(&self, msg_id: &str) -> Option<RestoreCard> {
        let chat = self.active_chat()?;
        let msg = chat
            .messages
            .iter()
            .find(|m| m.id == msg_id && m.role == Role::Tool)?;
        let info = msg.tool_info.as_ref()?;
        if info.restored
            || info.running
            || info.is_error
            || !matches!(info.name.as_str(), "edit" | "write_file")
        {
            return None;
        }
        Some(RestoreCard {
            chat_id: chat.id.clone(),
            msg_id: msg_id.to_owned(),
            target: info.target_path.clone()?,
            backup: info.backup_path.clone()?,
            pre_write_hash: info.pre_write_hash,
            post_write_hash: info.post_write_hash,
        })
    }

    pub fn restore_tool_backup(&mut self, msg_id: &str, cx: &mut Context<Self>) {
        self.start_restore(msg_id, false, cx);
    }

    pub(super) fn review_tool_backup(&mut self, msg_id: &str, cx: &mut Context<Self>) {
        self.start_restore(msg_id, true, cx);
    }

    fn start_restore(&mut self, msg_id: &str, require_preview: bool, cx: &mut Context<Self>) {
        if self.pending_restore.is_some() {
            return;
        }
        if let Some(card) = self.restore_card(msg_id) {
            self.pending_restore = Some(PendingRestore {
                card,
                require_preview,
                review: None,
            });
            self.restore_opened_at = Instant::now();
            self.run_restore(cx);
        }
    }

    pub(super) fn cancel_restore(&mut self, cx: &mut Context<Self>) {
        if self
            .pending_restore
            .as_ref()
            .is_some_and(|p| p.review.is_some())
        {
            self.pending_restore = None;
            cx.notify();
        }
    }

    pub(super) fn confirm_pending_restore(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = &self.pending_restore
            && p.review.is_some()
        {
            if self.restore_card(&p.card.msg_id).as_ref() == Some(&p.card) {
                self.run_restore(cx);
            } else {
                self.cancel_restore(cx);
                self.show_toast(self.settings.language.restore_unavailable(), None, cx);
            }
        }
    }

    fn run_restore(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_restore.as_mut() else {
            return;
        };
        let consent = pending.review.take().map(|r| r.confirmation);
        let target = std::path::PathBuf::from(&pending.card.target);
        let backup = std::path::PathBuf::from(&pending.card.backup);
        let before = pending.card.pre_write_hash;
        let expected = pending.card.post_write_hash;
        let require_preview = pending.require_preview;
        // Never queue a destructive action behind a possibly long-running tool.
        let Ok(guard) = self.tool_lock.clone().try_lock_owned() else {
            self.pending_restore = None;
            self.show_toast(self.settings.language.restore_busy(), None, cx);
            return;
        };
        let chat_id = self.pending_restore.as_ref().unwrap().chat_id();
        let engine = self.chat_permissions(Some(chat_id)).into_owned();
        let worker = self.rt.spawn_blocking(move || {
            let _guard = guard;
            restore_backup_file(
                &engine,
                &target,
                &backup,
                before,
                expected,
                require_preview,
                consent,
            )
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = worker.await;
            let _ = this.update(cx, |this, cx| {
                let Some(mut pending) = this.pending_restore.take() else {
                    return;
                };
                let card = &pending.card;
                let text = this.settings.language;
                match result {
                    Ok(Ok(RestoreOutcome::Review(review))) => {
                        pending.review = Some(review);
                        this.pending_restore = Some(pending);
                        cx.notify();
                    }
                    Ok(Ok(RestoreOutcome::Restored(issue))) => {
                        if let Some(chat) = this.chat_mut(&card.chat_id)
                            && let Some(info) = chat
                                .messages
                                .iter_mut()
                                .find(|m| m.id == card.msg_id)
                                .and_then(|m| m.tool_info.as_mut())
                            && info.target_path.as_ref() == Some(&card.target)
                            && info.backup_path.as_ref() == Some(&card.backup)
                            && info.post_write_hash == card.post_write_hash
                        {
                            info.restored = true;
                            info.accepted = false;
                            chat.updated_at = chrono::Utc::now().timestamp_millis();
                            this.persist();
                        }
                        let name = std::path::Path::new(&card.target)
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or(&card.target);
                        let mut msg = text.toast_backup_restored(name);
                        if let Some(reason) = issue {
                            msg.push(' ');
                            msg.push_str(match reason {
                                SafetyIssue::Oversized => text.note_safety_backup_skipped(),
                                SafetyIssue::Failed => text.note_safety_backup_failed(),
                            });
                        }
                        this.show_toast(msg, None, cx);
                    }
                    Ok(Err(error)) => {
                        let reason = error.to_string();
                        this.show_toast(text.toast_restore_failed(&reason), None, cx);
                    }
                    Err(_) => this.show_toast(text.restore_unavailable(), None, cx),
                }
            });
        })
        .detach();
    }

    pub(super) fn render_restore_modal(&self, cx: &mut Context<Self>) -> AnyElement {
        let text = self.settings.language;
        let theme = self.theme();
        let pending = self
            .pending_restore
            .as_ref()
            .expect("restore modal requires a pending action");
        let (p, rise) = self.settings.motion.reveal(
            MotionCue::PopoverIn,
            self.motion_age(self.restore_opened_at),
        );
        let travel = self.settings.motion.travel(14.0, 4.0);
        let backdrop = div()
            .id("restore-backdrop")
            .absolute()
            .top(px(crate::ui::titlebar::TITLEBAR_HEIGHT))
            .left_0()
            .right_0()
            .bottom_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .bg(with_alpha(theme.overlay, theme.overlay.a * p));
        let panel = div()
            .mt(px(rise * travel))
            .opacity(p)
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .max_w(relative(0.94))
            .max_h(relative(0.94))
            .rounded(radius::XL)
            .border(px(theme.border_width()))
            .border_color(theme.border_strong())
            .bg(theme.surface)
            .shadow(scale_shadows(&theme.shadow_lg(), p))
            .text_size(typography::MD)
            .text_color(theme.fg);
        let Some(review) = &pending.review else {
            return backdrop
                .child(panel.child(text.restore_working()))
                .into_any_element();
        };
        let warning = match review.change {
            RestoreChange::Changed => text.restore_changed(),
            RestoreChange::Unknown => text.restore_unknown(),
            RestoreChange::Missing => text.restore_missing(),
            RestoreChange::Unchanged => text.harness_revert(),
        };
        let safety = review.confirmation.safety;
        let mut button = |key: &'static str, label: &'static str, confirm: bool| {
            let hp = self.hover_p(key, HOVER_CONTROL, cx);
            div()
                .id(key)
                .cursor_pointer()
                .px_3()
                .py_2()
                .rounded(radius::MD)
                .when(theme.contrast, |el| {
                    el.border(px(1.5)).border_color(if confirm {
                        theme.danger
                    } else {
                        theme.line_strong
                    })
                })
                .bg(hover_mix(
                    theme.bg,
                    if confirm { theme.danger } else { theme.accent },
                    hp * 0.10,
                ))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if confirm { theme.danger } else { theme.fg })
                .on_hover(cx.listener(move |this, h: &bool, _, cx| this.set_hover(key, *h, cx)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if !confirm {
                        this.cancel_restore(cx);
                    } else if let Some(p) = &this.pending_restore
                        && p.review.is_some()
                    {
                        if this.restore_card(&p.card.msg_id).as_ref() == Some(&p.card) {
                            this.run_restore(cx);
                        } else {
                            this.cancel_restore(cx);
                            this.show_toast(this.settings.language.restore_unavailable(), None, cx);
                        }
                    }
                }))
                .child(label)
        };
        let actions = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap_2()
            .child(button("restore-cancel", text.cancel(), false))
            .child(button(
                "restore-confirm",
                if safety.is_some() {
                    text.restore_without_backup()
                } else {
                    text.harness_revert()
                },
                true,
            ));
        let panel = panel
            .w(px(640.0))
            .child(
                div()
                    .text_size(typography::TITLE)
                    .font_weight(FontWeight::BOLD)
                    .child(warning),
            )
            .when_some(safety, |el, reason| {
                el.child(div().text_color(theme.danger).child(match reason {
                    SafetyIssue::Oversized => text.restore_oversized(),
                    SafetyIssue::Failed => text.restore_copy_failed(),
                }))
            })
            .child(
                div()
                    .id("restore-path")
                    .max_h(px(80.))
                    .overflow_y_scroll()
                    .font_family(FONT_MONO)
                    .text_size(typography::SM)
                    .child(pending.card.target.clone()),
            )
            .child(
                div()
                    .text_color(theme.muted)
                    .child(if review.diff.is_empty() {
                        text.restore_same()
                    } else if review.partial {
                        text.restore_excerpt()
                    } else {
                        text.restore_direction()
                    }),
            )
            .when(!review.diff.is_empty(), |el| {
                el.child(
                    div()
                        .id("restore-preview")
                        .min_h_0()
                        .max_h(px(360.0))
                        .overflow_y_scroll()
                        .overflow_x_scroll()
                        .p_2()
                        .rounded(radius::SM)
                        .when(theme.contrast, |el| {
                            el.border(px(1.5)).border_color(theme.line)
                        })
                        .bg(theme.code_bg)
                        .font_family(FONT_MONO)
                        .text_size(typography::CAPTION)
                        .child(crate::ui::messages::render_styled_diff_lines(
                            &review.diff,
                            &theme,
                            text,
                            400,
                        )),
                )
            })
            .child(actions);
        backdrop.child(panel).into_any_element()
    }

    /// Whether a specific tool is allowed: web tools and the in-memory
    /// `update_plan` checklist are always enabled when tools are offered,
    /// while local workspace/shell tools follow `harness_enabled`.
    pub fn tool_enabled_by_settings(&self, tool: &str) -> bool {
        if crate::harness::web::is_web_tool(tool) || tool == "update_plan" {
            true
        } else {
            self.settings.harness_enabled
        }
    }

    /// Wire-format tool schemas for the resolved provider protocol.
    /// - Web tools and `update_plan` are always enabled (ChatGPT `OpenAiResponses`
    ///   gets OpenAI's native `web_search` with automatic fallback to local
    ///   `web_search` in `api.rs` plus local `web_fetch`; API Key `ChatCompletions`
    ///   gets local `web_search` and `web_fetch`).
    /// - Local file/shell tools are included when `harness_enabled` is on.
    pub fn tool_schemas_for_protocol(
        &self,
        protocol: crate::provider::ApiProtocol,
    ) -> Option<Vec<Value>> {
        let local = self.settings.harness_enabled;
        let native_search = protocol == crate::provider::ApiProtocol::OpenAiResponses;
        let mut schemas = shared_default_registry().wire_schemas_filtered(|name| {
            if crate::harness::web::is_web_tool(name) {
                !(native_search && name == "web_search")
            } else if name == "update_plan" {
                true
            } else {
                local
            }
        });
        if local {
            // Stable across turns for provider caching. Never send local topic history.
            if self.settings.chat_start_suggestions
                && self.settings.personalized_starters
                && let Some(tool) = schemas
                    .iter_mut()
                    .find(|s| s["function"]["name"] == "manage_suggestions")
                && let Value::String(description) = &mut tool["function"]["description"]
            {
                description.push_str(" Personalized starters are enabled. If the user has independently requested the same kind of work at least three times in this conversation, you may occasionally propose one reusable custom starter via upsert for approval. Only after the task is done, never more than once per conversation, never retry a refusal, and never copy names, paths, code or conversation details.");
            }
            schemas.extend(self.mcp_manager.verified_tool_schemas());
        }
        if native_search {
            schemas.push(json!({ "type": "web_search" }));
        }
        (!schemas.is_empty()).then_some(schemas)
    }

    // ===== Round counting =====

    /// Number of assistant tool-call rounds since the last user message.
    pub fn harness_round_count(&self, chat_id: &str) -> u32 {
        let Some(chat) = self.chats.iter().find(|c| c.id == chat_id) else {
            return 0;
        };
        chat.messages
            .iter()
            .rev()
            .take_while(|m| m.role != Role::User)
            .filter(|m| {
                m.role == Role::Assistant && m.tool_calls.as_ref().is_some_and(|t| !t.is_empty())
            })
            .count() as u32
    }

    // ===== Approval resolution =====

    pub fn resolve_approval(&mut self, outcome: ApprovalOutcome, cx: &mut Context<Self>) {
        self.last_focused_approval_id = None;
        if let Some(pa) = self.pending_approval.take() {
            let _ = pa.responder.send(outcome);
        }
        cx.notify();
    }

    // ===== The agent tool loop =====

    /// Executes one round of tool calls collected on the assistant message,
    /// then re-runs the completion (which streams the model's next turn).
    pub fn run_tool_round(
        &mut self,
        route: crate::provider::Route,
        chat_id: String,
        assistant_id: String,
        cx: &mut Context<Self>,
    ) {
        let Some(chat) = self.chats.iter().find(|c| c.id == chat_id) else {
            return;
        };
        let Some(msg) = chat.messages.iter().find(|m| m.id == assistant_id) else {
            return;
        };
        let Some(calls) = msg.tool_calls.clone() else {
            return;
        };
        if calls.is_empty() {
            return;
        }
        let Some(run) = self.generations.get_mut(&chat_id) else {
            return;
        };
        run.in_tools = true;
        run.status = GenerationStatus::ToolRound;
        run.set_phase(crate::models::AgentPhase::Thinking);
        let cancel = run.cancel.clone();
        let replace_id = run.replace_id.clone();
        // Streams may overlap, but a single approval surface and shared workspaces
        // require serial tool rounds. Always recheck ownership after waiting.
        let lock = self.tool_lock.clone();
        let rt = self.rt.clone();
        let http_client = self.http.clone();
        let shell_timeout = Duration::from_secs(self.settings.shell_timeout_s.clamp(5, 300));
        let needs_web_oauth_refresh = calls.iter().any(|c| c.name == "web_search")
            && self.settings.chatgpt_auth.is_signed_in()
            && self
                .settings
                .chatgpt_auth
                .needs_refresh(chrono::Utc::now().timestamp())
            && self.settings.chatgpt_auth.can_refresh();
        let refresh_auth_snapshot =
            needs_web_oauth_refresh.then(|| self.settings.chatgpt_auth.clone());
        cx.notify();

        cx.spawn(async move |this, cx| {
            let _guard = lock.lock().await;
            // Keep cross-provider OpenAI search side-calls authenticated even
            // when the active chat model is on an API-key provider.
            if let Some(auth) = refresh_auth_snapshot {
                let (tx, rx) = flume::bounded(1);
                let client = http_client.clone();
                rt.spawn(async move {
                    let res = crate::providers::auth::chatgpt::ensure_fresh_auth(
                        &client,
                        &crate::providers::auth::chatgpt::OAuthEndpoints::default(),
                        &auth,
                    )
                    .await;
                    let _ = tx.send(res);
                });
                if let Ok(Ok(Some(updated))) = rx.recv_async().await {
                    let _ = this.update(cx, |this, _| {
                        this.apply_refreshed_chatgpt_auth(updated);
                    });
                }
            }
            let registry = shared_default_registry().clone();
            let mcp_manager = this
                .update(cx, |this, _| this.mcp_manager.clone())
                .unwrap_or_else(|_| {
                    std::sync::Arc::new(crate::harness::McpManager::new(
                        crate::storage::mcp_config_path(),
                    ))
                });
            let mut idx = 0usize;
            while idx < calls.len() {
                // Fast path: execute contiguous auto-allowed read-only / web calls
                // concurrently (bounded to 4 in-flight tasks) while preserving exact
                // card order and cooperative cancellation.
                let mut par_end = idx;
                while par_end < calls.len() && is_parallel_safe_tool(&calls[par_end].name) {
                    par_end += 1;
                }
                if par_end - idx >= 2 {
                    let parsed_slice: Option<Vec<Value>> = calls[idx..par_end]
                        .iter()
                        .map(|c| {
                            serde_json::from_str::<Value>(&c.arguments)
                                .ok()
                                .filter(|v| v.is_object())
                        })
                        .collect();
                    if let Some(parsed_batch) = parsed_slice {
                        let batch_prep = this.update(cx, |this, cx| {
                            if !this.is_current(&chat_id, &cancel) {
                                return None;
                            }
                            let engine = this.chat_permissions(Some(&chat_id));
                            let mut ready: Vec<(String, String, Value)> =
                                Vec::with_capacity(parsed_batch.len());
                            for (c, raw) in calls[idx..par_end].iter().zip(parsed_batch.iter()) {
                                if registry.get(&c.name).is_none()
                                    || !this.tool_enabled_by_settings(&c.name)
                                {
                                    return Some(Err(()));
                                }
                                let mut canonical = raw.clone();
                                if !engine.canonicalize_args(&c.name, &mut canonical)
                                    || !engine.has_required_primary_arg(&c.name, &canonical)
                                    || engine.decide(&c.name, &canonical) != Decision::Allow
                                {
                                    return Some(Err(()));
                                }
                                ready.push((c.id.clone(), c.name.clone(), canonical));
                            }
                            let roots = engine.roots().to_vec();
                            let web_cfg = this.env.build_web_runtime_config(&this.settings);
                            let mut jobs: Vec<(String, String, Value)> =
                                Vec::with_capacity(ready.len());
                            let animate_rows = this.settings.motion.animated();
                            let now_row = Instant::now();
                            let mut appeared_ids: Vec<String> = Vec::new();
                            if let Some(chat) = this.chat_mut(&chat_id) {
                                for (call_id, tool_name, canonical) in ready {
                                    let msg_id = Uuid::new_v4().to_string();
                                    let card_summary = summarize_args(&tool_name, &canonical);
                                    let card_desc = extract_tool_description(&tool_name, &canonical);
                                    if animate_rows {
                                        appeared_ids.push(msg_id.clone());
                                    }
                                    chat.messages.push(Message {
                                        id: msg_id.clone(),
                                        role: Role::Tool,
                                        content: String::new(),
                                        created_at: Some(chrono::Utc::now().timestamp_millis()),
                                        error: None,
                                        interruption: None,
                                        notice: None,
                                        thinking: None,
                                        thought_ms: None,
                                        work_ms: None,
                                        model: None,
                                        usage: None,
                                        reasoning_effort: None,
                                        tokens_per_second: None,
                                        attachments: Vec::new(),
                                        tool_calls: None,
                                        tool_call_id: Some(call_id),
                                        tool_info: Some(ToolInfo {
                                            name: tool_name.clone(),
                                            args: card_summary,
                                            description: card_desc,
                                            running: true,
                                            ..Default::default()
                                        }),
                                    });
                                    jobs.push((msg_id, tool_name, canonical));
                                }
                                chat.updated_at = chrono::Utc::now().timestamp_millis();
                            }
                            for id in appeared_ids {
                                this.activity_appeared_at.insert(id, now_row);
                            }
                            this.follow_live_work_tail(&chat_id, jobs.len());
                            cx.notify();
                            Some(Ok((jobs, roots, web_cfg)))
                        });
                        match batch_prep {
                            Ok(Some(Ok((jobs, roots, web_cfg)))) => {
                                let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(4));
                                let (done_tx, done_rx) = flume::bounded(jobs.len().max(1));
                                for (msg_id, tool_name, args_run) in jobs {
                                    let workspace = workspace_arg(&tool_name, &args_run).map(str::to_owned);
                                    let sem = sem.clone();
                                    let done_tx = done_tx.clone();
                                    let registry = registry.clone();
                                    let cancel = cancel.clone();
                                    let roots = roots.clone();
                                    let web_cfg = web_cfg.clone();
                                    let rt_inner = rt.clone();
                                    rt.spawn(async move {
                                        let Ok(_permit) = sem.acquire_owned().await else {
                                            return;
                                        };
                                        let started = Instant::now();
                                        let ctx = crate::harness::ToolContext {
                                            roots,
                                            cancel,
                                            deadline: Instant::now() + shell_timeout,
                                            shell_timeout,
                                            web: web_cfg,
                                        };
                                        let res = match rt_inner
                                            .spawn_blocking(move || match registry.get(&tool_name) {
                                                Some(tool) => tool.execute(&args_run, &ctx),
                                                None => Ok(crate::harness::ToolResult::err(
                                                    format!("unknown tool: {tool_name}"),
                                                )),
                                            })
                                            .await
                                        {
                                            Ok(Ok(res)) => res,
                                            Ok(Err(e)) => crate::harness::ToolResult::err(format!(
                                                "tool failed: {e}"
                                            )),
                                            Err(_) => crate::harness::ToolResult::err(
                                                "tool task panicked",
                                            ),
                                        };
                                        let duration_ms = started.elapsed().as_millis() as u64;
                                        let _ = done_tx.send((msg_id, duration_ms, res, workspace));
                                    });
                                }
                                drop(done_tx);
                                while let Ok((msg_id, duration_ms, result, workspace)) =
                                    done_rx.recv_async().await
                                {
                                    let still_alive = this
                                        .update(cx, |this, cx| {
                                            if !this.is_current(&chat_id, &cancel) {
                                                return false;
                                            }
                                            if !result.is_error && let Some(path) = workspace {
                                                this.remember_workspace_chat(&chat_id, path.as_ref());
                                            }
                                            if let Some(chat) = this.chat_mut(&chat_id) {
                                                if let Some(m) = chat
                                                    .messages
                                                    .iter_mut()
                                                    .find(|m| m.id == msg_id)
                                                {
                                                    m.content = result.content.clone();
                                                    m.error = Some(result.is_error);
                                                    if let Some(info) = m.tool_info.as_mut() {
                                                        info.running = false;
                                                        info.is_error = result.is_error;
                                                        info.summary = result.summary.clone();
                                                        info.line_range = result.line_range;
                                                        info.exit_code = result.exit_code;
                                                        info.plan = result.plan.clone();
                                                        info.diff = result.diff.clone();
                                                        info.duration_ms = Some(duration_ms);
                                                        info.target_path =
                                                            result.target_path.clone();
                                                        info.backup_path =
                                                            result.backup_path.clone();
                                                        info.pre_write_hash = result.pre_write_hash;
                                                        info.created_file = result.post_write_hash.is_some() && result.pre_write_hash.is_none();
                                                        info.post_write_hash =
                                                            result.post_write_hash;
                                                        info.restored = false;
                                                    }
                                                }
                                                chat.updated_at =
                                                    chrono::Utc::now().timestamp_millis();
                                            }
                                            cx.notify();
                                            true
                                        })
                                        .unwrap_or(false);
                                    if !still_alive {
                                        return;
                                    }
                                }
                                let persisted = this
                                    .update(cx, |this, cx| {
                                        if !this.is_current(&chat_id, &cancel) {
                                            return false;
                                        }
                                        this.persist();
                                        cx.notify();
                                        true
                                    })
                                    .unwrap_or(false);
                                if !persisted {
                                    return;
                                }
                                idx = par_end;
                                continue;
                            }
                            Ok(None) | Err(_) => return,
                            Ok(Some(Err(()))) => {
                                // Fall through to the serial path (handles Ask/Deny/errors cleanly).
                            }
                        }
                    }
                }

                let call = calls[idx].clone();
                idx += 1;
                let alive = this
                    .update(cx, |this, _| this.is_current(&chat_id, &cancel))
                    .unwrap_or(false);
                if !alive {
                    return;
                }
                let is_mcp_call = crate::harness::is_mcp_tool(&call.name);
                let tool_exists = registry.get(&call.name).is_some()
                    || (is_mcp_call && mcp_manager.resolve_tool(&call.name).is_some());
                let parse_res = serde_json::from_str::<Value>(&call.arguments);
                let (parsed, json_invalid) = match parse_res {
                    Ok(v) if v.is_object() => (v, false),
                    Ok(v) => (json!({ "__non_object_arguments": v }), true),
                    Err(_) => (json!({ "__unparsed_arguments": call.arguments }), true),
                };

                // Decide + canonicalize under one update, then summarize canonical args.
                let prep = this.update(cx, |this, cx| {
                    let mut args = parsed.clone();
                    let engine = this.chat_permissions(Some(&chat_id));
                    let capability_enabled = this.tool_enabled_by_settings(&call.name);
                    let in_root = if !tool_exists || json_invalid || !capability_enabled {
                        false
                    } else {
                        engine.canonicalize_args(&call.name, &mut args)
                    };
                    let has_primary = tool_exists
                        && !json_invalid
                        && capability_enabled
                        && in_root
                        && engine.has_required_primary_arg(&call.name, &args);
                    let decision = if !tool_exists || json_invalid || !capability_enabled || !in_root {
                        Decision::Deny
                    } else {
                        engine.decide(&call.name, &args)
                    };
                    let can_allow_session = decision == Decision::Ask
                        && engine.can_grant(&call.name, &args, Scope::Session);
                    let can_allow_always = decision == Decision::Ask
                        && engine.can_grant(&call.name, &args, Scope::Always);
                    let deny_reason = if !tool_exists {
                        Some(format!("unknown tool: {}", call.name))
                    } else if !capability_enabled {
                        if crate::harness::web::is_web_tool(&call.name) {
                            Some("web search and browsing is currently disabled".to_string())
                        } else {
                            Some("local agent harness tools are currently disabled".to_string())
                        }
                    } else if json_invalid {
                        Some("invalid JSON arguments for tool call; pass a valid JSON object matching the tool schema".to_string())
                    } else if !in_root {
                        if call.name == "update_plan" {
                            let reason = crate::harness::plan::parse_turn_plan(&args)
                                .err()
                                .unwrap_or("invalid plan arguments");
                            Some(format!("invalid plan: {reason}"))
                        } else if crate::harness::web::is_web_tool(&call.name) {
                            Some("invalid URL or query for web tool (expected public http:// or https:// URL without credentials)".to_string())
                        } else {
                            Some("path or cwd is outside the configured trusted workspace folders (or no trusted folder is configured)".to_string())
                        }
                    } else if !has_primary {
                        Some("missing required argument for tool call".to_string())
                    } else if decision == Decision::Deny {
                        Some("denied by workspace permission rule".to_string())
                    } else {
                        None
                    };
                    let card_summary = summarize_args(&call.name, &args);
                    let card_desc = extract_tool_description(&call.name, &args);
                    let engine_roots = engine.roots().to_vec();
                    let lang = this.settings.language;

                    // Append the running card.
                    let tool_msg_id = Uuid::new_v4().to_string();
                    if this.settings.motion.animated() {
                        this.activity_appeared_at
                            .insert(tool_msg_id.clone(), Instant::now());
                    }
                    if let Some(chat) = this.chat_mut(&chat_id) {
                        chat.messages.push(Message {
                            id: tool_msg_id.clone(),
                            role: Role::Tool,
                            content: String::new(),
                            created_at: Some(chrono::Utc::now().timestamp_millis()),
                            error: None,
                            interruption: None,
                            notice: None,
                            thinking: None,
                            thought_ms: None,
                            work_ms: None,
                            model: None,
                            usage: None,
                            reasoning_effort: None,
                            tokens_per_second: None,
                            attachments: Vec::new(),
                            tool_calls: None,
                            tool_call_id: Some(call.id.clone()),
                            tool_info: Some(ToolInfo {
                                name: call.name.clone(),
                                args: card_summary,
                                description: card_desc,
                                running: true,
                                ..Default::default()
                            }),
                        });
                        chat.updated_at = chrono::Utc::now().timestamp_millis();
                    }
                    this.follow_live_work_tail(&chat_id, 1);
                    cx.notify();
                    Some((
                        decision,
                        deny_reason,
                        args,
                        tool_msg_id,
                        engine_roots,
                        can_allow_session,
                        can_allow_always,
                        lang,
                    ))
                });
                let Some((
                    decision,
                    deny_reason,
                    args,
                    tool_msg_id,
                    engine_roots,
                    can_allow_session,
                    can_allow_always,
                    lang,
                )) = prep.ok().flatten()
                else {
                    return;
                };

                let outcome = match decision {
                    Decision::Deny => Some(ApprovalOutcome::Deny),
                    Decision::Allow => Some(ApprovalOutcome::AllowOnce),
                    Decision::Ask => {
                        // Compute diff/preview off the GPUI thread so large LCS diffs
                        // never stall UI frames.
                        let requested_timeout_s = args
                            .get("timeout_s")
                            .and_then(Value::as_u64)
                            .map(|t| t.clamp(1, 300));
                        let preview_tool = call.name.clone();
                        let preview_args = args.clone();
                        let default_to = shell_timeout.as_secs();
                        let (args_summary, has_styled_diff) = rt
                            .spawn_blocking(move || {
                                let text = format_approval_preview(
                                    lang,
                                    &preview_tool,
                                    &preview_args,
                                    requested_timeout_s,
                                    default_to,
                                );
                                let styled = matches!(preview_tool.as_str(), "edit" | "write_file")
                                    && text.contains("\n@@ ")
                                    && text.contains("\n+++ ");
                                (SharedString::from(text), styled)
                            })
                            .await
                            .unwrap_or_else(|_| (SharedString::default(), false));
                        if cancel.load(Ordering::Relaxed) {
                            Some(ApprovalOutcome::Deny)
                        } else {
                            // Surface the approval modal and wait for an explicit user
                            // decision (or run cancellation / Stop).
                            let (tx, rx) = flume::bounded(1);
                            let shown = this
                                .update(cx, |this, cx| {
                                    if !this.is_current(&chat_id, &cancel) {
                                        return false;
                                    }
                                    this.pending_approval = Some(PendingApproval {
                                        chat_id: chat_id.clone(),
                                        call: call.clone(),
                                        args_summary,
                                        has_styled_diff,
                                        show_all_diff: false,
                                        can_allow_session,
                                        can_allow_always,
                                        responder: tx,
                                    });
                                    this.approval_opened_at = Instant::now();
                                    cx.notify();
                                    true
                                })
                                .unwrap_or(false);
                            if !shown {
                                Some(ApprovalOutcome::Deny)
                            } else {
                                rx.recv_async().await.ok().or(Some(ApprovalOutcome::Deny))
                            }
                        }
                    }
                };

                let started = Instant::now();
                let denied = matches!(outcome, Some(ApprovalOutcome::Deny) | None);
                let result = match outcome {
                    Some(ApprovalOutcome::Deny) | None => {
                        let msg = if let Some(reason) = deny_reason {
                            format!("denied: {reason}")
                        } else {
                            "denied: the user declined this tool call. Ask how to proceed instead of retrying.".to_string()
                        };
                        crate::harness::ToolResult::err(msg)
                    }
                    Some(outcome) => {
                        // Never remember a grant until the target, turn and rule
                        // decision have been revalidated after the modal closes.
                        let revalidated_args = this
                            .update(cx, |this, _| {
                                let mut fresh = parsed;
                                let engine = this.chat_permissions(Some(&chat_id));
                                let web_cfg = this.env.build_web_runtime_config(&this.settings);
                                let unchanged = this.tool_enabled_by_settings(&call.name)
                                    && this.is_current(&chat_id, &cancel)
                                    && !cancel.load(Ordering::Relaxed)
                                    && engine.roots() == engine_roots.as_slice()
                                    && engine.canonicalize_args(&call.name, &mut fresh)
                                    && fresh == args
                                    && engine.decide(&call.name, &fresh) == decision;
                                let scope = match outcome {
                                    ApprovalOutcome::AllowSession => Some(Scope::Session),
                                    ApprovalOutcome::AllowAlways => Some(Scope::Always),
                                    _ => None,
                                };
                                if unchanged && decision == Decision::Ask
                                    && let Some(scope) = scope
                                {
                                    let granted = match engine {
                                        std::borrow::Cow::Borrowed(_) => this.permission_engine
                                            .grant(&call.name, &fresh, scope).is_some(),
                                        std::borrow::Cow::Owned(project) => project
                                            .grant_rule(&call.name, &fresh, scope)
                                            .map(|rule| this.permission_engine.record_grant(rule, scope))
                                            .is_some(),
                                    };
                                    if granted && scope == Scope::Always {
                                        this.sync_harness_settings_from_engine();
                                    }
                                }
                                (unchanged, fresh, engine_roots, web_cfg)
                            })
                            .unwrap_or_else(|_| (
                                false,
                                args.clone(),
                                Vec::new(),
                                crate::harness::web::WebRuntimeConfig::default(),
                            ));
                        if !revalidated_args.0 {
                            crate::harness::ToolResult::err(
                                "denied: target, permissions or active turn changed before execution",
                            )
                        } else {
                            // The execution deadline must never cut a
                            // model-requested timeout short (the BashTool caps
                            // its own deadline at ctx.deadline), so grant the
                            // larger of the configured default and the request.
                            let requested_s = revalidated_args
                                .1
                                .get("timeout_s")
                                .and_then(|v| v.as_u64())
                                .map(|t| t.clamp(1, 300));
                            let deadline_secs =
                                requested_s.unwrap_or(0).max(shell_timeout.as_secs());
                            // Execute off the UI thread.
                            let ctx = crate::harness::ToolContext {
                                roots: revalidated_args.2,
                                cancel: cancel.clone(),
                                deadline: Instant::now() + Duration::from_secs(deadline_secs),
                                shell_timeout,
                                web: revalidated_args.3,
                            };
                            let tool_name = call.name.clone();
                            let args_run = revalidated_args.1;
                            if is_mcp_call {
                                let mcp = mcp_manager.clone();
                                let cancel_mcp = cancel.clone();
                                let deadline_mcp = ctx.deadline;
                                let (tx, rx) = flume::bounded(1);
                                rt.spawn(async move {
                                    let res = mcp
                                        .call_tool(&tool_name, args_run, cancel_mcp, deadline_mcp)
                                        .await;
                                    let _ = tx.send(res);
                                });
                                rx.recv_async()
                                    .await
                                    .unwrap_or_else(|_| crate::harness::ToolResult::err("MCP tool task ended unexpectedly"))
                            } else {
                                let registry = registry.clone();
                                let handle =
                                    rt.spawn_blocking(move || match registry.get(&tool_name) {
                                        Some(tool) => tool.execute(&args_run, &ctx),
                                        None => Ok(crate::harness::ToolResult::err(format!(
                                            "unknown tool: {tool_name}"
                                        ))),
                                    });
                                match handle.await {
                                    Ok(Ok(res)) => res,
                                    Ok(Err(e)) => {
                                        crate::harness::ToolResult::err(format!("tool failed: {e}"))
                                    }
                                    Err(_) => crate::harness::ToolResult::err("tool task panicked"),
                                }
                            }
                        }
                    }
                };
                let duration_ms = started.elapsed().as_millis() as u64;

                // Write the result into the card + persist.
                let next_alive = this
                    .update(cx, |this, cx| {
                        if !this.is_current(&chat_id, &cancel) {
                            return false;
                        }
                        if !result.is_error && let Some(path) = workspace_arg(&call.name, &args) {
                            this.remember_workspace_chat(&chat_id, path.as_ref());
                        }
                        if let Some(chat) = this.chat_mut(&chat_id) {
                            if let Some(m) =
                                chat.messages.iter_mut().find(|m| m.id == tool_msg_id)
                            {
                                m.content = result.content.clone();
                                m.error = Some(result.is_error);
                                if let Some(info) = m.tool_info.as_mut() {
                                    info.running = false;
                                    info.is_error = result.is_error;
                                    info.summary = result.summary.clone();
                                    info.line_range = result.line_range;
                                    info.exit_code = result.exit_code;
                                    info.plan = result.plan.clone();
                                    info.diff = result.diff.clone();
                                    info.duration_ms = Some(duration_ms);
                                    info.target_path = result.target_path.clone();
                                    info.backup_path = result.backup_path.clone();
                                    info.pre_write_hash = result.pre_write_hash;
                                    info.post_write_hash = result.post_write_hash;
                                    info.created_file = result.post_write_hash.is_some() && result.pre_write_hash.is_none();
                                    info.restored = false;
                                }
                            }
                            chat.updated_at = chrono::Utc::now().timestamp_millis();
                        }
                        if denied && this.chats.iter().find(|c| c.id==chat_id).and_then(|c|c.goal.as_ref()).is_some_and(crate::goal::Goal::active) {
                            this.halt_goal(&chat_id, crate::app_text::Language::English.goal_denied(),cx);
                            return false;
                        }
                        this.persist();
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !next_alive {
                    return;
                }
            }

            let _ = this.update(cx, |this, cx| {
                if !this.is_current(&chat_id, &cancel) {
                    return;
                }
                let is_goal = this.chats.iter().find(|c| c.id==chat_id).and_then(|c|c.goal.as_ref()).is_some_and(crate::goal::Goal::active);
                if is_goal {
                    let chat = this.chat_mut(&chat_id).unwrap();
                    let first = chat.messages.iter().rposition(|m|m.role!=Role::Tool).map_or(0,|i|i+1);
                    let goal = chat.goal.as_mut().unwrap();
                    let stalled = goal.record_round(&chat.messages[first..]);
                    if stalled || goal.exhausted() {
                        let en=crate::app_text::Language::English;
                        this.halt_goal(&chat_id, if stalled {en.goal_stalled()} else {en.goal_limit()},cx);
                        return;
                    }
                    this.persist();
                } else if this.harness_round_count(&chat_id) >= this.settings.harness_max_iterations {
                    let msg = this.settings.language.toast_harness_budget();
                    this.show_toast(msg, None, cx);
                    this.run_completion(
                        crate::ui::app::CompletionOverrides {
                            disable_tools: true,
                            replace_id,
                            target_chat_id: Some(chat_id.clone()),
                            route: Some(route.clone()),
                            ..Default::default()
                        },
                        cx,
                    );
                    return;
                }
                this.run_completion(
                    crate::ui::app::CompletionOverrides {
                        replace_id,
                        target_chat_id: Some(chat_id.clone()),
                        route: Some(route.clone()),
                        ..Default::default()
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    // ===== Approval modal =====

    pub fn render_approval_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = self.settings.language;
        let theme = self.theme();
        let Some((
            call_id,
            pa_chat_id,
            tool,
            args,
            has_styled_diff,
            show_all_diff,
            can_allow_session,
            can_allow_always,
        )) = self.pending_approval.as_ref().map(|pa| {
            (
                pa.call.id.clone(),
                pa.chat_id.clone(),
                pa.call.name.clone(),
                pa.args_summary.clone(),
                pa.has_styled_diff,
                pa.show_all_diff,
                pa.can_allow_session,
                pa.can_allow_always,
            )
        })
        else {
            return div().into_any_element();
        };

        if self.last_focused_approval_id.as_deref() != Some(call_id.as_str()) {
            self.last_focused_approval_id = Some(call_id);
            window.focus(&self.root_focus, cx);
        }

        let bw = theme.border_width();
        let cf = theme.contrast_factor.clamp(0.0, 1.0);
        let is_bash = tool == "bash";
        let modal_fill = theme.composer_card_bg();
        let code_well_bg = hover_mix(theme.code_bg, theme.surface, 0.30);
        let allow_shortcuts = self.active_id.as_deref() == Some(pa_chat_id.as_str());
        let from_other_chat = (!allow_shortcuts)
            .then(|| {
                self.chats
                    .iter()
                    .find(|c| c.id == pa_chat_id)
                    .map(|c| c.title.clone())
            })
            .flatten();

        let hp_once = self.hover_p("appr:once", HOVER_CONTROL, cx);
        let hp_sess = self.hover_p("appr:session", HOVER_CONTROL, cx);
        let hp_always = self.hover_p("appr:always", HOVER_CONTROL, cx);
        let hp_deny = self.hover_p("appr:deny", HOVER_CONTROL, cx);
        let hp_close = self.hover_p("appr:close", HOVER_CONTROL, cx);
        let hp_copy = self.hover_p("appr:copy", HOVER_CONTROL, cx);
        let hp_jump = self.hover_p("appr:jump", HOVER_CONTROL, cx);
        let hp_toggle_diff = self.hover_p("appr:toggle-diff", HOVER_CONTROL, cx);
        let copied_now = self.active_copied_key() == Some("appr:copy");

        let tool_icon = match tool.as_str() {
            "bash" => "icons/terminal.svg",
            "edit" | "write_file" => "icons/edit.svg",
            "grep" | "glob" | "web_search" => "icons/search.svg",
            "web_fetch" => "icons/globe.svg",
            "list_dir" => "icons/folder.svg",
            _ => "icons/file-text.svg",
        };

        let kbd_hint = |key: &str, primary: bool| {
            div()
                .flex()
                .items_center()
                .justify_center()
                .h(px(19.0))
                .min_w(px(20.0))
                .px_1p5()
                .rounded(radius::XS)
                .when(theme.contrast, |el| {
                    el.border(px(bw)).border_color(if primary {
                        with_alpha(theme.on_accent, 0.28)
                    } else {
                        theme.subtle_inner_border(0.5).into()
                    })
                })
                .bg(if primary {
                    with_alpha(theme.on_accent, 0.14)
                } else {
                    with_alpha(theme.surface_2, 0.72)
                })
                .font_family(FONT_MONO)
                .text_size(typography::MICRO)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if primary {
                    theme.on_accent
                } else {
                    theme.muted
                })
                .child(key.to_string())
        };

        let mut actions = div().flex().flex_col().gap_2().flex_shrink_0();

        if can_allow_session || can_allow_always {
            let mut grant_row = div().flex().items_center().gap_2().w_full();
            let glass_grant_btn = |label: String, key: &str, hp: f32| {
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .h(px(34.0))
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .rounded(radius::MD)
                    .border(px(bw))
                    .border_color(theme.subtle_inner_border(hp))
                    .bg(hover_mix(theme.surface, theme.surface_2, 0.28 + 0.72 * hp))
                    .text_size(typography::SM)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(hover_mix(theme.muted, theme.fg, 0.76 + 0.24 * hp))
                    .child(div().min_w_0().truncate().child(label))
                    .when(allow_shortcuts, |el| el.child(kbd_hint(key, false)))
            };
            if can_allow_session {
                grant_row = grant_row.child(
                    glass_grant_btn(text.approval_allow_session().to_string(), "S", hp_sess)
                        .id("approval-allow-session")
                        .cursor_pointer()
                        .on_hover(cx.listener(|this, h: &bool, _, cx| {
                            this.set_hover("appr:session", *h, cx);
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.resolve_approval(ApprovalOutcome::AllowSession, cx);
                            }),
                        ),
                );
            }
            if can_allow_always {
                grant_row = grant_row.child(
                    glass_grant_btn(text.approval_allow_always().to_string(), "A", hp_always)
                        .id("approval-allow-always")
                        .cursor_pointer()
                        .on_hover(cx.listener(|this, h: &bool, _, cx| {
                            this.set_hover("appr:always", *h, cx);
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.resolve_approval(ApprovalOutcome::AllowAlways, cx);
                            }),
                        ),
                );
            }
            actions = actions.child(grant_row);
        } else {
            actions = actions.child(
                div()
                    .text_size(typography::CAPTION)
                    .text_color(theme.muted)
                    .px_1()
                    .child(text.approval_once_only_hint().to_string()),
            );
        }

        // Primary decision row: Deny (left) and Allow once (right)
        let primary_row = div()
            .flex()
            .items_center()
            .gap_2()
            .w_full()
            .child(
                div()
                    .id("approval-deny")
                    .flex()
                    .flex_1()
                    .h(px(38.0))
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .rounded(radius::MD)
                    .border(px(bw))
                    .border_color(hover_mix(
                        theme.subtle_inner_border(hp_deny),
                        theme.danger,
                        (0.32 + 0.28 * cf) * hp_deny,
                    ))
                    .bg(hover_mix(
                        hover_mix(theme.surface, theme.surface_2, 0.25),
                        theme.danger,
                        0.08 * hp_deny,
                    ))
                    .text_size(typography::SM)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hover_mix(theme.muted, theme.danger, 0.65 + 0.35 * hp_deny))
                    .cursor_pointer()
                    .on_hover(cx.listener(|this, h: &bool, _, cx| {
                        this.set_hover("appr:deny", *h, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.resolve_approval(ApprovalOutcome::Deny, cx);
                        }),
                    )
                    .child(div().w(px(20.0)))
                    .child(text.approval_deny().to_string())
                    .child(if allow_shortcuts {
                        kbd_hint("Esc", false).into_any_element()
                    } else {
                        div().w(px(20.0)).into_any_element()
                    }),
            )
            .child(
                div()
                    .id("approval-allow-once")
                    .flex()
                    .flex_1()
                    .h(px(38.0))
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .rounded(radius::MD)
                    .when(theme.contrast, |el| {
                        el.border(px(bw)).border_color(theme.violet)
                    })
                    .bg(hover_mix(theme.accent, theme.accent_hover, hp_once))
                    .shadow(mix_shadows(
                        &theme.shadow_cta(),
                        &theme.shadow_cta_hover(),
                        hp_once,
                    ))
                    .active(|s| s.shadow(theme.shadow_cta_active()))
                    .text_color(theme.on_accent)
                    .text_size(typography::MD)
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .on_hover(cx.listener(|this, h: &bool, _, cx| {
                        this.set_hover("appr:once", *h, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.resolve_approval(ApprovalOutcome::AllowOnce, cx);
                        }),
                    )
                    .child(div().w(px(20.0)))
                    .child(text.approval_allow_once().to_string())
                    .child(if allow_shortcuts {
                        kbd_hint("\u{21B5}", true).into_any_element()
                    } else {
                        div().w(px(20.0)).into_any_element()
                    }),
            );
        actions = actions.child(primary_row);

        let jump_chat_id = pa_chat_id.clone();
        let copy_args = args.clone();
        let diff_line_limit = if show_all_diff { usize::MAX } else { 400 };
        let diff_is_long = has_styled_diff && args.lines().nth(400).is_some();

        let (appr_p, appr_rise) = self.settings.motion.reveal(
            MotionCue::PopoverIn,
            self.motion_age(self.approval_opened_at),
        );
        let appr_travel = self.settings.motion.travel(14.0, 4.0);
        div()
            .id("approval-modal-backdrop")
            .occlude()
            .absolute()
            .top(px(crate::ui::titlebar::TITLEBAR_HEIGHT))
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .bg(with_alpha(theme.overlay, theme.overlay.a * appr_p))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                // Deliberate clicks on Deny / Close / Esc required; stray outside clicks don't silently deny.
                cx.stop_propagation();
            })
            .child(
                // Concentric outer glass bezel (matching Utter's analytical SDF glass surfaces)
                div()
                    .id("approval-modal-bezel")
                    .mt(px(appr_rise * appr_travel))
                    .opacity(appr_p)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .flex()
                    .flex_col()
                    .w(px(548.0))
                    .max_w(relative(0.92))
                    .max_h(relative(0.86))
                    .p(spacing::XS)
                    .rounded(radius::COMPOSER_OUTER)
                    .border(px(bw))
                    .border_color(theme.composer_bezel_border(0.0))
                    .bg(theme.composer_bezel_bg())
                    .shadow(scale_shadows(&theme.shadow_lg(), appr_p))
                    .child(
                        div()
                            .id("approval-modal")
                            .relative()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .gap_3p5()
                            .rounded(radius::COMPOSER_INNER)
                            .border(px(bw))
                            .border_color(theme.composer_card_border(0.0))
                            .bg(modal_fill)
                            .shadow(theme.shadow_glass_card())
                            .overflow_hidden()
                            .p_5()
                            // Subtle 1px curved inner top glass sheen (matches composer)
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .rounded(radius::COMPOSER_INNER - px(bw))
                                    .shadow(theme.shadow_glass_top_sheen(0.0)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .flex_shrink_0()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2p5()
                                            .min_w_0()
                                            .flex_1()
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .size(px(34.0))
                                                    .flex_shrink_0()
                                                    .rounded(radius::MD)
                                                    .border(px(bw))
                                                    .border_color(theme.subtle_inner_border(0.0))
                                                    .bg(if is_bash {
                                                        with_alpha(theme.danger, 0.08)
                                                    } else {
                                                        theme.surface_2.into()
                                                    })
                                                    .child(
                                                        svg()
                                                            .path(tool_icon)
                                                            .size(px(15.0))
                                                            .text_color(if is_bash {
                                                                theme.danger
                                                            } else {
                                                                theme.accent_ink
                                                            }),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .flex_1()
                                                    .flex()
                                                    .flex_col()
                                                    .gap_0p5()
                                                    .child(
                                                        div()
                                                            .truncate()
                                                            .text_size(typography::TITLE)
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(theme.fg)
                                                            .child(text.approval_title().to_string()),
                                                    )
                                                    .when_some(from_other_chat, |el, title| {
                                                        el.child(
                                                            div()
                                                                .flex()
                                                                .items_center()
                                                                .gap_2()
                                                                .min_w_0()
                                                                .child(
                                                                    div()
                                                                        .truncate()
                                                                        .flex_1()
                                                                        .min_w_0()
                                                                        .text_size(typography::CAPTION)
                                                                        .text_color(theme.muted)
                                                                        .child(
                                                                            text.approval_from_chat(
                                                                                &title,
                                                                            ),
                                                                        ),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .id("approval-jump-chat")
                                                                        .flex_shrink_0()
                                                                        .cursor_pointer()
                                                                        .px_1p5()
                                                                        .py_0p5()
                                                                        .rounded(radius::XS)
                                                                        .border(px(bw))
                                                                        .border_color(
                                                                            theme.glass_border_color(
                                                                                hp_jump,
                                                                            ),
                                                                        )
                                                                        .bg(hover_mix(
                                                                            theme.surface_2,
                                                                            theme.accent_soft,
                                                                            hp_jump,
                                                                        ))
                                                                        .text_size(
                                                                            typography::CAPTION,
                                                                        )
                                                                        .font_weight(
                                                                            FontWeight::MEDIUM,
                                                                        )
                                                                        .text_color(
                                                                            theme.accent_ink,
                                                                        )
                                                                        .on_hover(cx.listener(
                                                                            |this,
                                                                             h: &bool,
                                                                             _,
                                                                             cx| {
                                                                                this.set_hover(
                                                                                    "appr:jump",
                                                                                    *h,
                                                                                    cx,
                                                                                );
                                                                            },
                                                                        ))
                                                                        .on_mouse_down(
                                                                            MouseButton::Left,
                                                                            cx.listener(
                                                                                move |this,
                                                                                      _,
                                                                                      _,
                                                                                      cx| {
                                                                                    cx.stop_propagation();
                                                                                    this.select_chat(
                                                                                        jump_chat_id
                                                                                            .clone(),
                                                                                        cx,
                                                                                    );
                                                                                },
                                                                            ),
                                                                        )
                                                                        .child(
                                                                            text.approval_jump_to_chat(),
                                                                        ),
                                                                ),
                                                        )
                                                    }),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id("approval-close")
                                            .cursor_pointer()
                                            .flex()
                                            .flex_shrink_0()
                                            .items_center()
                                            .justify_center()
                                            .size(px(28.0))
                                            .rounded(radius::MD)
                                            .border(px(bw))
                                            .border_color(hover_mix(
                                                gpui::rgba(0x00000000),
                                                theme.subtle_inner_border(1.0),
                                                hp_close,
                                            ))
                                            .bg(hover_mix(
                                                gpui::rgba(0x00000000),
                                                theme.surface_2,
                                                hp_close,
                                            ))
                                            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                                this.set_hover("appr:close", *h, cx);
                                            }))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.resolve_approval(
                                                        ApprovalOutcome::Deny,
                                                        cx,
                                                    );
                                                }),
                                            )
                                            .child(Icon::Close.render(
                                                px(13.0),
                                                hover_mix(theme.muted, theme.fg, hp_close),
                                                hp_close,
                                            )),
                                    ),
                            )
                            .when(is_bash, |el| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .px_3()
                                        .py_2()
                                        .rounded(radius::MD)
                                        .border(px(bw))
                                        .border_color(hover_mix(
                                            theme.subtle_inner_border(0.0),
                                            theme.danger,
                                            0.08 + 0.24 * cf,
                                        ))
                                        .bg(with_alpha(theme.danger, 0.06))
                                        .text_size(typography::CAPTION)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.danger)
                                        .child(
                                            svg()
                                                .path("icons/shield-alert.svg")
                                                .size(px(14.0))
                                                .flex_shrink_0()
                                                .text_color(theme.danger),
                                        )
                                        .child(text.approval_bash_warning().to_string()),
                                )
                            })
                            .child(
                                // Structured low-contrast payload well
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_h_0()
                                    .rounded(radius::LG)
                                    .border(px(bw))
                                    .border_color(theme.subtle_inner_border(0.0))
                                    .bg(code_well_bg)
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap_2()
                                            .px_3()
                                            .py_2()
                                            .flex_shrink_0()
                                            .border_b(px(bw))
                                            .border_color(theme.subtle_inner_border(0.0))
                                            .bg(with_alpha(theme.surface_2, 0.28))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .min_w_0()
                                                    .child(
                                                        div()
                                                            .px_1p5()
                                                            .py_0p5()
                                                            .rounded(radius::XS)
                                                            .bg(theme.accent_soft)
                                                            .font_family(FONT_MONO)
                                                            .text_size(typography::CAPTION)
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(theme.accent_ink)
                                                            .child(tool),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(typography::CAPTION)
                                                            .text_color(theme.muted)
                                                            .child(
                                                                text.approval_args_label()
                                                                    .to_string(),
                                                            ),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_1p5()
                                                    .flex_shrink_0()
                                                    .when(diff_is_long, |el| {
                                                        el.child(
                                                            div()
                                                                .id("approval-toggle-diff")
                                                                .cursor_pointer()
                                                                .px_2()
                                                                .py_0p5()
                                                                .rounded(radius::XS)
                                                                .bg(hover_mix(
                                                                    gpui::rgba(0x00000000),
                                                                    theme.accent_soft,
                                                                    hp_toggle_diff,
                                                                ))
                                                                .text_size(typography::CAPTION)
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .text_color(theme.accent_ink)
                                                                .on_hover(cx.listener(
                                                                    |this, h: &bool, _, cx| {
                                                                        this.set_hover(
                                                                            "appr:toggle-diff",
                                                                            *h,
                                                                            cx,
                                                                        );
                                                                    },
                                                                ))
                                                                .on_mouse_down(
                                                                    MouseButton::Left,
                                                                    cx.listener(|this, _, _, cx| {
                                                                        cx.stop_propagation();
                                                                        if let Some(pa) = this
                                                                            .pending_approval
                                                                            .as_mut()
                                                                        {
                                                                            pa.show_all_diff = !pa
                                                                                .show_all_diff;
                                                                            cx.notify();
                                                                        }
                                                                    }),
                                                                )
                                                                .child(if show_all_diff {
                                                                    text.show_less()
                                                                } else {
                                                                    text.show_all()
                                                                }),
                                                        )
                                                    })
                                                    .child(
                                                        div()
                                                            .id("approval-copy")
                                                            .cursor_pointer()
                                                            .flex()
                                                            .items_center()
                                                            .gap_1()
                                                            .px_2()
                                                            .py_0p5()
                                                            .rounded(radius::SM)
                                                            .border(px(bw))
                                                            .border_color(if copied_now {
                                                                theme.accent_soft_border()
                                                            } else {
                                                                hover_mix(
                                                                    gpui::rgba(0x00000000),
                                                                    theme.subtle_inner_border(1.0),
                                                                    hp_copy.max(cf),
                                                                )
                                                                .into()
                                                            })
                                                            .bg(if copied_now {
                                                                theme.accent_soft
                                                            } else {
                                                                hover_mix(
                                                                    gpui::rgba(0x00000000),
                                                                    theme.surface_2,
                                                                    hp_copy,
                                                                )
                                                            })
                                                            .text_size(typography::CAPTION)
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(if copied_now {
                                                                theme.accent_ink
                                                            } else {
                                                                hover_mix(
                                                                    theme.muted,
                                                                    theme.fg,
                                                                    hp_copy,
                                                                )
                                                            })
                                                            .on_hover(cx.listener(
                                                                |this, h: &bool, _, cx| {
                                                                    this.set_hover(
                                                                        "appr:copy", *h, cx,
                                                                    );
                                                                },
                                                            ))
                                                            .on_mouse_down(
                                                                MouseButton::Left,
                                                                cx.listener(move |this, _, _, cx| {
                                                                    cx.stop_propagation();
                                                                    this.mark_copied(
                                                                        "appr:copy".to_string(),
                                                                        copy_args.to_string(),
                                                                        cx,
                                                                    );
                                                                }),
                                                            )
                                                            .child(
                                                                svg()
                                                                    .path(if copied_now {
                                                                        "icons/check.svg"
                                                                    } else {
                                                                        "icons/copy.svg"
                                                                    })
                                                                    .size(px(11.0))
                                                                    .text_color(if copied_now {
                                                                        theme.accent_ink
                                                                    } else {
                                                                        hover_mix(
                                                                            theme.muted,
                                                                            theme.fg,
                                                                            hp_copy,
                                                                        )
                                                                    }),
                                                            )
                                                            .child(if copied_now {
                                                                text.copied()
                                                            } else {
                                                                text.copy()
                                                            }),
                                                    ),
                                            ),
                                    )
                                    .child(if has_styled_diff {
                                        div()
                                            .id("approval-args-scroll")
                                            .flex_1()
                                            .min_h_0()
                                            .p_3()
                                            .font_family(FONT_MONO)
                                            .text_size(typography::CAPTION)
                                            .max_h(px(260.0))
                                            .overflow_y_scroll()
                                            .overflow_x_scroll()
                                            .child(crate::ui::messages::render_styled_diff_lines(
                                                &args,
                                                &theme,
                                                text,
                                                diff_line_limit,
                                            ))
                                            .into_any_element()
                                    } else {
                                        div()
                                            .id("approval-args-scroll")
                                            .flex_1()
                                            .min_h_0()
                                            .p_3()
                                            .font_family(FONT_MONO)
                                            .text_size(typography::CAPTION)
                                            .line_height(relative(1.5))
                                            .text_color(theme.fg)
                                            .max_h(px(260.0))
                                            .overflow_y_scroll()
                                            .overflow_x_scroll()
                                            .child(args)
                                            .into_any_element()
                                    }),
                            )
                            .child(actions),
                    ),
            )
            .into_any_element()
    }

    // ===== Settings section =====

    pub fn render_harness_settings(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use super::settings::{
            accordion_wrap, group_heading, settings_action_btn, settings_card, settings_row_layout,
            settings_section_group, settings_stagger_el, settings_surface_btn,
        };

        let text = self.settings.language;
        let theme = self.theme();
        let now = Instant::now();
        let motion = self.settings.motion;
        let pane_at = self.settings_ui.pane_opened_at;
        let pane_dir = self.settings_ui.pane_dir;
        let on = self.settings.harness_enabled;
        let harness_p = self.settings_ui.harness_expand;
        let yolo_h = self.settings_ui.harness_yolo_h.clone();
        let extra_h = self.settings_ui.harness_extra_h.clone();
        let rules_h = self.settings_ui.harness_rules_h.clone();
        let iter_pulse = self
            .settings_ui
            .value_pulse_amount("harness:iter", now, motion);
        let timeout_pulse = self
            .settings_ui
            .value_pulse_amount("harness:timeout", now, motion);
        let hp_add_folder = self.hover_p("set:harness-add", HOVER_CONTROL, cx);
        let hp_clear_sess = self.hover_p("set:harness-clear-sess", HOVER_CONTROL, cx);
        let hp_iter_m = self.hover_p("set:harness-iter-m", HOVER_CONTROL, cx);
        let hp_iter_p = self.hover_p("set:harness-iter-p", HOVER_CONTROL, cx);
        let hp_to_m = self.hover_p("set:harness-to-m", HOVER_CONTROL, cx);
        let hp_to_p = self.hover_p("set:harness-to-p", HOVER_CONTROL, cx);

        // Show the raw configured roots — exactly what is persisted and what
        // `remove_root` matches against — so roots that currently fail to
        // canonicalize stay visible and removable here.
        let roots: Vec<String> = self.permission_engine.raw_roots().to_vec();
        let iterations = self.settings.harness_max_iterations;
        let shell_timeout = self.settings.shell_timeout_s;

        let mut agent_rows: Vec<AnyElement> = vec![
            self.settings_toggle_row(
                "harness-toggle",
                text.settings_harness_enable(),
                Some(text.settings_harness_hint().into()),
                on,
                theme,
                cx,
                |this, _next, cx| {
                    this.toggle_harness(cx);
                },
            )
            .into_any_element(),
        ];

        let yolo_row = self
            .settings_toggle_row(
                "harness-yolo-toggle",
                text.settings_harness_yolo(),
                Some(text.settings_harness_yolo_hint().into()),
                self.settings.harness_auto_approve,
                theme,
                cx,
                move |this, next, cx| {
                    if !on {
                        return;
                    }
                    this.settings.harness_auto_approve = next;
                    this.permission_engine.set_auto_approve(next);
                    this.schedule_persist();
                    cx.notify();
                },
            )
            .into_any_element();
        if let Some(acc) = accordion_wrap(harness_p, &yolo_h, 68.0, yolo_row) {
            agent_rows.push(acc);
        }

        let mut stagger_idx = 0usize;
        let mut section = div().flex().flex_col().gap_4().child(settings_stagger_el(
            stagger_idx,
            pane_at,
            pane_dir,
            motion,
            settings_section_group(theme, text.settings_harness(), agent_rows),
        ));
        stagger_idx += 1;

        if harness_p > 0.001 {
            // Execution limits
            let limits_rows: Vec<AnyElement> = vec![
                settings_row_layout(
                    theme,
                    text.settings_max_iterations(),
                    Some(text.settings_max_iterations_desc().into()),
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(stepper_btn(
                            theme,
                            "harness-iter-minus",
                            "−",
                            !on || iterations <= 1,
                            hp_iter_m,
                            cx.listener(|this, h: &bool, _, cx| {
                                this.set_hover("set:harness-iter-m", *h, cx);
                            }),
                            cx.listener(move |this, _, _, cx| {
                                if !this.settings_open || !on {
                                    return;
                                }
                                cx.stop_propagation();
                                this.pending_settings_focus = true;
                                this.harness_adjust_iterations(-1, cx);
                            }),
                        ))
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .text_size(typography::SM)
                                .font_weight(if iter_pulse > 0.1 {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .min_w(px(30.0))
                                .flex()
                                .justify_center()
                                .text_color(hover_mix(theme.fg, theme.accent_ink, iter_pulse))
                                .child(iterations.to_string()),
                        )
                        .child(stepper_btn(
                            theme,
                            "harness-iter-plus",
                            "+",
                            !on || iterations >= 50,
                            hp_iter_p,
                            cx.listener(|this, h: &bool, _, cx| {
                                this.set_hover("set:harness-iter-p", *h, cx);
                            }),
                            cx.listener(move |this, _, _, cx| {
                                if !this.settings_open || !on {
                                    return;
                                }
                                cx.stop_propagation();
                                this.pending_settings_focus = true;
                                this.harness_adjust_iterations(1, cx);
                            }),
                        ))
                        .into_any_element(),
                )
                .into_any_element(),
                settings_row_layout(
                    theme,
                    text.settings_shell_timeout(),
                    Some(text.settings_shell_timeout_desc().into()),
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(stepper_btn(
                            theme,
                            "harness-timeout-minus",
                            "−",
                            !on || shell_timeout <= 5,
                            hp_to_m,
                            cx.listener(|this, h: &bool, _, cx| {
                                this.set_hover("set:harness-to-m", *h, cx);
                            }),
                            cx.listener(move |this, _, _, cx| {
                                if !this.settings_open || !on {
                                    return;
                                }
                                cx.stop_propagation();
                                this.pending_settings_focus = true;
                                this.harness_adjust_timeout(-5, cx);
                            }),
                        ))
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .text_size(typography::SM)
                                .font_weight(if timeout_pulse > 0.1 {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .min_w(px(40.0))
                                .flex()
                                .justify_center()
                                .text_color(hover_mix(theme.fg, theme.accent_ink, timeout_pulse))
                                .child(format!("{shell_timeout}s")),
                        )
                        .child(stepper_btn(
                            theme,
                            "harness-timeout-plus",
                            "+",
                            !on || shell_timeout >= 300,
                            hp_to_p,
                            cx.listener(|this, h: &bool, _, cx| {
                                this.set_hover("set:harness-to-p", *h, cx);
                            }),
                            cx.listener(move |this, _, _, cx| {
                                if !this.settings_open || !on {
                                    return;
                                }
                                cx.stop_propagation();
                                this.pending_settings_focus = true;
                                this.harness_adjust_timeout(5, cx);
                            }),
                        ))
                        .into_any_element(),
                )
                .into_any_element(),
            ];
            if let Some(acc) = accordion_wrap(
                harness_p,
                &extra_h,
                164.0,
                settings_section_group(theme, text.settings_group_limits(), limits_rows)
                    .into_any_element(),
            ) {
                section = section.child(settings_stagger_el(
                    stagger_idx,
                    pane_at,
                    pane_dir,
                    motion,
                    acc,
                ));
                stagger_idx += 1;
            }
        }

        // Trusted folders (stay inspectable & removable when configured even while
        // Agent Harness is off, matching the sidebar's Trusted Folders shortcuts).
        if should_show_trusted_folders(on, &roots) {
            let mut folder_rows: Vec<AnyElement> = Vec::new();
            if roots.is_empty() {
                folder_rows.push(
                    div()
                        .px_4()
                        .py_3()
                        .text_size(typography::SM)
                        .text_color(theme.muted)
                        .child(text.settings_trusted_folders_empty().to_string())
                        .into_any_element(),
                );
            } else {
                for (root_idx, root) in roots.iter().enumerate() {
                    let path = root.clone();
                    let active = self.permission_engine.is_root_active(root);
                    let rm_key = format!("set:harness-rm-folder:{root_idx}");
                    let hp_rm = self.hover_p(&rm_key, HOVER_CONTROL, cx);
                    folder_rows.push(
                        div()
                            .px_4()
                            .py_2p5()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        svg()
                                            .path("icons/folder.svg")
                                            .size(px(14.0))
                                            .flex_shrink_0()
                                            .text_color(if active {
                                                theme.accent_ink
                                            } else {
                                                theme.muted
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .font_family(crate::assets::FONT_MONO)
                                            .text_size(typography::SM)
                                            .text_color(if active { theme.fg } else { theme.muted })
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .child(root.clone()),
                                    )
                                    .when(!active, |el| {
                                        el.child(
                                            div()
                                                .flex_none()
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded(radius::XS)
                                                .bg(with_alpha(theme.danger, 0.12))
                                                .text_size(typography::MICRO)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.danger)
                                                .child(text.settings_folder_offline()),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .id(("harness-remove-folder", root_idx))
                                    .flex_none()
                                    .px_2()
                                    .py_1()
                                    .rounded(radius::SM)
                                    .text_size(typography::CAPTION)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(hover_mix(
                                        theme.muted,
                                        theme.danger,
                                        0.35 + 0.65 * hp_rm,
                                    ))
                                    .bg(hover_mix(
                                        gpui::rgba(0x00000000),
                                        theme.danger,
                                        hp_rm * 0.12,
                                    ))
                                    .cursor_pointer()
                                    .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                                        this.set_hover(&rm_key, *h, cx);
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            if !this.settings_open {
                                                return;
                                            }
                                            cx.stop_propagation();
                                            this.pending_settings_focus = true;
                                            this.harness_remove_folder(path.clone(), cx);
                                        }),
                                    )
                                    .child(text.settings_remove().to_string()),
                            )
                            .into_any_element(),
                    );
                }
            }

            section = section.child(settings_stagger_el(
                stagger_idx,
                pane_at,
                pane_dir,
                motion,
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(group_heading(theme, text.settings_trusted_folders()))
                            .child(settings_action_btn(
                                "harness-add-folder",
                                text.settings_add_folder(),
                                hp_add_folder,
                                true,
                                theme,
                                cx.listener(|this, h: &bool, _, cx| {
                                    this.set_hover("set:harness-add", *h, cx);
                                }),
                                cx.listener(|this, _, _, cx| {
                                    if !this.settings_open {
                                        return;
                                    }
                                    cx.stop_propagation();
                                    this.pending_settings_focus = true;
                                    this.harness_add_folder(cx);
                                }),
                            )),
                    )
                    .child(settings_card(theme, folder_rows)),
            ));
            stagger_idx += 1;
        }

        if harness_p > 0.001 {
            // Saved persistent & session permission rules (inspect & revoke).
            let persistent_rules: Vec<(Effect, String, String)> = self
                .permission_engine
                .persistent_rules()
                .iter()
                .map(|r| (r.effect, r.tool.clone(), r.pattern.clone()))
                .collect();
            let session_rules: Vec<(Effect, String, String)> = self
                .permission_engine
                .session_rules()
                .iter()
                .map(|r| (r.effect, r.tool.clone(), r.pattern.clone()))
                .collect();
            let session_count = session_rules.len();
            if !persistent_rules.is_empty() || session_count > 0 {
                let mut rule_rows: Vec<AnyElement> = Vec::new();
                for (r_idx, (r_eff, r_tool, r_pat)) in persistent_rules.into_iter().enumerate() {
                    let rule_key = format!("set:harness-rm-rule:{r_idx}");
                    let hp_rule = self.hover_p(&rule_key, HOVER_CONTROL, cx);
                    let eff_color = match r_eff {
                        Effect::Deny => theme.danger,
                        Effect::Allow => theme.accent_ink,
                        Effect::Ask => theme.muted,
                    };
                    let eff_bg = match r_eff {
                        Effect::Deny => with_alpha(theme.danger, 0.12),
                        Effect::Allow => theme.accent_soft.into(),
                        Effect::Ask => theme.surface_2.into(),
                    };
                    rule_rows.push(
                        div()
                            .px_4()
                            .py_2p5()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .flex_none()
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded(radius::XS)
                                            .bg(eff_bg)
                                            .text_size(typography::MICRO)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(eff_color)
                                            .child(text.rule_effect_label(r_eff)),
                                    )
                                    .child(
                                        div()
                                            .font_family(FONT_MONO)
                                            .text_size(typography::CAPTION)
                                            .text_color(theme.fg)
                                            .min_w_0()
                                            .flex_1()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .child(format!("{r_tool}: {r_pat}")),
                                    ),
                            )
                            .child(
                                div()
                                    .id(("harness-remove-rule", r_idx))
                                    .flex_none()
                                    .px_2()
                                    .py_1()
                                    .rounded(radius::SM)
                                    .text_size(typography::CAPTION)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(hover_mix(
                                        theme.muted,
                                        theme.danger,
                                        0.35 + 0.65 * hp_rule,
                                    ))
                                    .bg(hover_mix(
                                        gpui::rgba(0x00000000),
                                        theme.danger,
                                        hp_rule * 0.12,
                                    ))
                                    .when(on, |el| el.cursor_pointer())
                                    .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                                        this.set_hover(&rule_key, *h, cx);
                                    }))
                                    .when(on, |el| {
                                        el.on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                if !this.settings_open || !on {
                                                    return;
                                                }
                                                cx.stop_propagation();
                                                this.pending_settings_focus = true;
                                                this.harness_remove_rule(r_idx, cx);
                                            }),
                                        )
                                    })
                                    .child(text.settings_remove().to_string()),
                            )
                            .into_any_element(),
                    );
                }

                if session_count > 0 {
                    rule_rows.push(
                        div()
                            .px_4()
                            .pt_2p5()
                            .pb_1()
                            .text_size(typography::CAPTION)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted)
                            .child(text.settings_session_rules())
                            .into_any_element(),
                    );
                    for (s_idx, (s_eff, s_tool, s_pat)) in session_rules.into_iter().enumerate() {
                        let rule_key = format!("set:harness-rm-srule:{s_idx}");
                        let hp_rule = self.hover_p(&rule_key, HOVER_CONTROL, cx);
                        rule_rows.push(
                            div()
                                .px_4()
                                .py_2p5()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .flex_none()
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded(radius::XS)
                                                .bg(theme.surface_2)
                                                .text_size(typography::MICRO)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.muted)
                                                .child(text.rule_effect_label(s_eff)),
                                        )
                                        .child(
                                            div()
                                                .font_family(FONT_MONO)
                                                .text_size(typography::CAPTION)
                                                .text_color(theme.fg)
                                                .min_w_0()
                                                .flex_1()
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .whitespace_nowrap()
                                                .child(format!("{s_tool}: {s_pat}")),
                                        ),
                                )
                                .child(
                                    div()
                                        .id(("harness-remove-session-rule", s_idx))
                                        .flex_none()
                                        .px_2()
                                        .py_1()
                                        .rounded(radius::SM)
                                        .text_size(typography::CAPTION)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(hover_mix(
                                            theme.muted,
                                            theme.danger,
                                            0.35 + 0.65 * hp_rule,
                                        ))
                                        .bg(hover_mix(
                                            gpui::rgba(0x00000000),
                                            theme.danger,
                                            hp_rule * 0.12,
                                        ))
                                        .when(on, |el| el.cursor_pointer())
                                        .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                                            this.set_hover(&rule_key, *h, cx);
                                        }))
                                        .when(on, |el| {
                                            el.on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    if !this.settings_open || !on {
                                                        return;
                                                    }
                                                    cx.stop_propagation();
                                                    this.pending_settings_focus = true;
                                                    this.harness_remove_session_rule(s_idx, cx);
                                                }),
                                            )
                                        })
                                        .child(text.settings_remove().to_string()),
                                )
                                .into_any_element(),
                        );
                    }
                }

                if let Some(acc) = accordion_wrap(
                    harness_p,
                    &rules_h,
                    120.0,
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(group_heading(theme, text.settings_saved_rules()))
                                .when(session_count > 0, |el| {
                                    el.child(settings_action_btn(
                                        "harness-clear-session-rules",
                                        &text.settings_clear_session(session_count),
                                        hp_clear_sess,
                                        true,
                                        theme,
                                        cx.listener(|this, h: &bool, _, cx| {
                                            this.set_hover("set:harness-clear-sess", *h, cx);
                                        }),
                                        cx.listener(move |this, _, _, cx| {
                                            if !this.settings_open || !on {
                                                return;
                                            }
                                            cx.stop_propagation();
                                            this.pending_settings_focus = true;
                                            this.harness_clear_session_rules(cx);
                                        }),
                                    ))
                                }),
                        )
                        .child(settings_card(theme, rule_rows))
                        .into_any_element(),
                ) {
                    section = section.child(settings_stagger_el(
                        stagger_idx,
                        pane_at,
                        pane_dir,
                        motion,
                        acc,
                    ));
                    stagger_idx += 1;
                }
            }
        }

        // MCP servers (always visible so users can locate mcp.json and verify status).
        let mcp_snapshot = self.mcp_manager.status_snapshot();
        let hp_mcp_open = self.hover_p("set:mcp-open", HOVER_CONTROL, cx);
        let hp_mcp_reload = self.hover_p("set:mcp-reload", HOVER_CONTROL, cx);
        let mcp_path_str = mcp_snapshot.config_path.to_string_lossy().into_owned();

        let mut mcp_inner = div()
            .px_4()
            .py_3()
            .flex()
            .flex_col()
            .gap_2p5()
            .child(
                div()
                    .text_size(typography::SM)
                    .line_height(typography::LEADING_SNUG)
                    .text_color(theme.muted)
                    .child(text.settings_mcp_hint().to_string()),
            )
            .child(
                div()
                    .rounded(radius::SM)
                    .bg(theme.code_bg)
                    .px_2p5()
                    .py_1p5()
                    .font_family(FONT_MONO)
                    .text_size(typography::CAPTION)
                    .text_color(theme.muted)
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(mcp_path_str),
            );

        if let Some(ref cfg_err) = mcp_snapshot.config_error {
            mcp_inner = mcp_inner.child(
                div()
                    .rounded(radius::SM)
                    .bg(with_alpha(theme.danger, 0.1))
                    .px_3()
                    .py_2()
                    .text_size(typography::SM)
                    .text_color(theme.danger)
                    .child(cfg_err.message.clone()),
            );
        } else if mcp_snapshot.servers.is_empty() {
            mcp_inner = mcp_inner.child(
                div()
                    .text_size(typography::SM)
                    .text_color(theme.muted)
                    .child(text.settings_mcp_empty().to_string()),
            );
        } else {
            let mut srv_list = div().flex().flex_col().gap_1p5();
            for srv in &mcp_snapshot.servers {
                let (badge_label, badge_bg, badge_fg, detail): (
                    String,
                    Rgba,
                    Rgba,
                    Option<String>,
                ) = match &srv.lifecycle {
                    crate::harness::McpServerLifecycle::ToolsVerified { tools } => (
                        text.mcp_status_verified(tools.len()),
                        theme.accent_soft,
                        theme.accent_ink,
                        None,
                    ),
                    crate::harness::McpServerLifecycle::StartedUnverified => (
                        text.mcp_status_started().to_string(),
                        theme.surface_2,
                        theme.fg,
                        None,
                    ),
                    crate::harness::McpServerLifecycle::Starting => (
                        text.mcp_status_starting().to_string(),
                        theme.surface_2,
                        theme.muted,
                        None,
                    ),
                    crate::harness::McpServerLifecycle::ConfiguredNotStarted { reason } => (
                        text.mcp_status_not_started().to_string(),
                        theme.surface_2,
                        theme.muted,
                        Some(reason.clone()),
                    ),
                    crate::harness::McpServerLifecycle::Error { message, .. } => (
                        text.mcp_status_error().to_string(),
                        with_alpha(theme.danger, 0.14).into(),
                        theme.danger,
                        Some(message.clone()),
                    ),
                };
                let cmd_summary = if srv.args.is_empty() {
                    srv.command.clone()
                } else {
                    format!("{} {}", srv.command, srv.args.join(" "))
                };
                let is_err = matches!(
                    srv.lifecycle,
                    crate::harness::McpServerLifecycle::Error { .. }
                );
                srv_list = srv_list.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .rounded(radius::MD)
                        .bg(theme.control_track_bg())
                        .border(px(theme.border_width()))
                        .border_color(theme.hairline())
                        .px_3()
                        .py_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(typography::MD)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.fg)
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child(srv.name.clone()),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .px_2()
                                        .py_0p5()
                                        .rounded(radius::XS)
                                        .bg(badge_bg)
                                        .text_size(typography::MICRO)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(badge_fg)
                                        .child(badge_label),
                                ),
                        )
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .text_size(typography::CAPTION)
                                .text_color(theme.muted)
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(cmd_summary),
                        )
                        .when_some(detail, |el, msg| {
                            el.child(
                                div()
                                    .text_size(typography::CAPTION)
                                    .text_color(if is_err { theme.danger } else { theme.muted })
                                    .child(msg),
                            )
                        }),
                );
            }
            mcp_inner = mcp_inner.child(srv_list);
        }

        section = section.child(settings_stagger_el(
            stagger_idx,
            pane_at,
            pane_dir,
            motion,
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(group_heading(theme, text.settings_mcp_servers()))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .child(settings_surface_btn(
                                    "mcp-open-config",
                                    text.settings_mcp_open_config(),
                                    hp_mcp_open,
                                    theme,
                                    cx.listener(|this, h: &bool, _, cx| {
                                        this.set_hover("set:mcp-open", *h, cx);
                                    }),
                                    cx.listener(|this, _, _, cx| {
                                        if !this.settings_open {
                                            return;
                                        }
                                        cx.stop_propagation();
                                        this.pending_settings_focus = true;
                                        this.open_mcp_config(cx);
                                    }),
                                ))
                                .child(settings_action_btn(
                                    "mcp-reload-servers",
                                    text.settings_mcp_reload(),
                                    hp_mcp_reload,
                                    true,
                                    theme,
                                    cx.listener(|this, h: &bool, _, cx| {
                                        this.set_hover("set:mcp-reload", *h, cx);
                                    }),
                                    cx.listener(|this, _, _, cx| {
                                        if !this.settings_open {
                                            return;
                                        }
                                        cx.stop_propagation();
                                        this.pending_settings_focus = true;
                                        this.reload_mcp_servers(cx);
                                    }),
                                )),
                        ),
                )
                .child(settings_card(theme, vec![mcp_inner.into_any_element()])),
        ));

        section.into_any_element()
    }
}

/// Shows the Trusted Folders section whenever Agent Harness is enabled or any
/// configured roots exist, so sidebar folder entries never land on a hidden list.
fn should_show_trusted_folders(harness_enabled: bool, raw_roots: &[String]) -> bool {
    harness_enabled || !raw_roots.is_empty()
}

/// Small +/- stepper button for settings rows.
#[allow(clippy::too_many_arguments)]
pub(super) fn stepper_btn<H, V>(
    theme: crate::theme::UtterTheme,
    id: &'static str,
    label: &'static str,
    disabled: bool,
    hp: f32,
    on_hover: V,
    handler: H,
) -> impl IntoElement
where
    H: Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    V: Fn(&bool, &mut Window, &mut App) + 'static,
{
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .size(px(22.0))
        .rounded(radius::SM)
        .border(px(theme.border_width()))
        .border_color(if disabled {
            theme.hairline()
        } else {
            hover_mix(theme.border_strong(), theme.accent, hp * 0.7)
        })
        .bg(if disabled {
            theme.control_track_bg()
        } else {
            hover_mix(theme.control_track_bg(), theme.surface_2, hp)
        })
        .text_size(typography::SM)
        .text_color(if disabled { theme.muted } else { theme.fg })
        .opacity(if disabled { 0.45 } else { 1.0 })
        .when(!disabled, |el| {
            el.cursor_pointer()
                .on_hover(on_hover)
                .on_mouse_down(MouseButton::Left, handler)
        })
        .child(label.to_string())
}

// Only canonical arguments from successful built-in local tools identify workspaces.
fn workspace_arg<'a>(tool: &str, args: &'a Value) -> Option<&'a str> {
    let key = match tool {
        "bash" => "cwd",
        "read_file" | "list_dir" | "glob" | "grep" | "write_file" | "edit" => "path",
        _ => return None,
    };
    args.get(key)?.as_str()
}

/// Read-only and web tools that may run concurrently within a single tool batch
/// when auto-approved (never mutating file or shell tools).
fn is_parallel_safe_tool(tool: &str) -> bool {
    matches!(
        tool,
        "web_search"
            | "web_fetch"
            | "read_file"
            | "list_dir"
            | "glob"
            | "grep"
            | "read_skill"
            | "update_plan"
    )
}

/// Optional concise human-readable action description (e.g. `bash.description`).
fn extract_tool_description(tool: &str, args: &Value) -> Option<String> {
    if tool != "bash" {
        return None;
    }
    let raw = args.get("description").and_then(Value::as_str)?;
    let cleaned = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() {
        return None;
    }
    let mut chars = cleaned.chars();
    let short: String = chars.by_ref().take(100).collect();
    Some(if chars.next().is_some() {
        format!("{short}…")
    } else {
        short
    })
}

/// Appends synthetic `"cancelled by user"` `Role::Tool` replies for any
/// unexecuted calls so OpenAI-compatible APIs never fail with orphaned `tool_calls`.
fn tool_reply_ids(messages: &[Message], assistant_pos: usize) -> HashSet<String> {
    messages
        .iter()
        .skip(assistant_pos.saturating_add(1))
        .filter(|message| message.role == Role::Tool)
        .filter_map(|message| message.tool_call_id.as_deref())
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .collect()
}

pub(super) fn append_cancelled_tool_results(
    app: &mut UtterApp,
    chat_id: &str,
    remaining: &[crate::models::ToolCallData],
    assistant_pos: usize,
) {
    let Some(chat) = app.chat_mut(chat_id) else {
        return;
    };
    let mut answered = tool_reply_ids(&chat.messages, assistant_pos);
    for call in remaining {
        let id = call.id.trim();
        if id.is_empty() || !answered.insert(id.to_string()) {
            continue;
        }
        chat.messages.push(Message {
            id: Uuid::new_v4().to_string(),
            role: Role::Tool,
            content: Language::English.harness_cancelled().to_string(),
            created_at: Some(chrono::Utc::now().timestamp_millis()),
            error: Some(true),
            interruption: None,
            notice: Some(Notice::ToolCancelled),
            thinking: None,
            thought_ms: None,
            work_ms: None,
            model: None,
            usage: None,
            reasoning_effort: None,
            tokens_per_second: None,
            attachments: Vec::new(),
            tool_calls: None,
            // Keep the original ID byte-for-byte for UI card pairing; the
            // trimmed form is used only for dedupe and wire normalization.
            tool_call_id: Some(call.id.clone()),
            tool_info: Some(ToolInfo {
                name: call.name.clone(),
                args: call.arguments.chars().take(120).collect(),
                running: false,
                is_error: true,
                summary: Some(Language::English.harness_cancelled().to_string()),
                duration_ms: Some(0),
                ..Default::default()
            }),
        });
    }
    chat.updated_at = chrono::Utc::now().timestamp_millis();
}

/// Full, untruncated preview for the approval modal (never silently hides command tails
/// or file-write payloads from the approving user). `requested_timeout_s` is the
/// model-requested `timeout_s` (already clamped to 1..=300); the preview shows the
/// timeout the tool will actually run with, not the raw request.
fn format_approval_preview(
    text: Language,
    tool: &str,
    args: &Value,
    requested_timeout_s: Option<u64>,
    default_timeout_s: u64,
) -> String {
    let get = |k: &str| args.get(k).and_then(|v| v.as_str()).map(|s| s.to_string());
    match tool {
        "bash" => {
            let cmd = get("command").unwrap_or_default();
            let mut out = cmd;
            if let Some(cwd) = get("cwd").filter(|s| !s.trim().is_empty()) {
                out.push_str(&format!("\n[cwd: {cwd}]"));
            }
            let effective_timeout = requested_timeout_s.unwrap_or(default_timeout_s);
            let timeout = term!(text, "approval.timeout_label", "timeout");
            out.push_str(&format!(" [{timeout}: {effective_timeout}s]"));
            out
        }
        "edit" => {
            let path = get("path").unwrap_or_default();
            let old = get("old_string").unwrap_or_default();
            let new = get("new_string").unwrap_or_default();
            let scope = text.edit_scope(
                args.get("replace_all")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            );
            if let Some(diff) = crate::harness::fs_write::preview_unified_diff(&path, &old, &new) {
                return format!("{scope}\n{diff}");
            }
            format!("{scope}\n{path}\n--- old_string ---\n{old}\n+++ new_string +++\n{new}")
        }
        "write_file" => {
            let path = get("path").unwrap_or_default();
            let content = get("content").unwrap_or_default();
            let meta = text.lines_and_bytes(content.lines().count(), content.len());
            let target = std::path::Path::new(&path);
            if let Ok(existing_meta) = std::fs::symlink_metadata(target)
                && existing_meta.is_file()
                && existing_meta.len() <= 256 * 1024
                && let Ok(old) = std::fs::read_to_string(target)
                && let Some(diff) =
                    crate::harness::fs_write::preview_unified_diff(&path, &old, &content)
            {
                return format!("Overwrite {path} {meta}\n{diff}");
            }
            format!("{path} {meta}\n---\n{content}")
        }
        "web_search" => {
            let mut out = get("query").unwrap_or_default();
            if let Some(domains) = args.get("domains").and_then(Value::as_array) {
                let list: Vec<&str> = domains.iter().filter_map(Value::as_str).collect();
                if !list.is_empty() {
                    out.push_str(&format!("\n[domains: {}]", list.join(", ")));
                }
            }
            if let Some(recency) = get("recency") {
                out.push_str(&format!(" [recency: {recency}]"));
            }
            out
        }
        "web_fetch" => {
            let mut out = get("url").unwrap_or_default();
            if let Some(q) = get("query").filter(|s| !s.trim().is_empty()) {
                out.push_str(&format!("\n[query: {q}]"));
            }
            out
        }
        other
            if other == "manage_suggestions"
                || other == "update_plan"
                || crate::harness::is_mcp_tool(other) =>
        {
            let pretty = serde_json::to_string_pretty(args).unwrap_or_else(|_| args.to_string());
            crate::harness::executor::truncate_output(&pretty, 8_000)
        }
        _ => summarize_args(tool, args),
    }
}

/// Human-readable single-line summary of tool arguments for cards.
pub fn summarize_args(tool: &str, args: &Value) -> String {
    let get = |k: &str| args.get(k).and_then(|v| v.as_str()).map(|s| s.to_string());
    let root = || Language::English.root_label().to_string();
    match tool {
        "read_file" => get("path").unwrap_or_default(),
        "read_skill" => get("name").unwrap_or_else(|| "list".to_string()),
        "update_plan" => {
            if let Some(status) = get("status").filter(|s| !s.trim().is_empty()) {
                status
            } else {
                let count = args
                    .get("steps")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                format!("{count} steps")
            }
        }
        "manage_suggestions" => format!(
            "{} · {} {}",
            get("action").unwrap_or_default(),
            get("pack").unwrap_or_default(),
            get("id").unwrap_or_default()
        ),
        "list_dir" => get("path").unwrap_or_else(root),
        "glob" => format!(
            "{} in {}",
            get("pattern").unwrap_or_default(),
            get("path").unwrap_or_else(root)
        ),
        "grep" => format!(
            "/{}/ {}",
            get("pattern").unwrap_or_default(),
            get("path").unwrap_or_else(root)
        ),
        "write_file" => get("path").unwrap_or_default(),
        "edit" => get("path").unwrap_or_default(),
        "web_search" => {
            let q = get("query").unwrap_or_default();
            if let Some(domains) = args.get("domains").and_then(Value::as_array) {
                let list: Vec<&str> = domains.iter().filter_map(Value::as_str).take(3).collect();
                if !list.is_empty() {
                    return format!("{q} ({})", list.join(", "));
                }
            }
            q
        }
        "web_fetch" => {
            let url = get("url").unwrap_or_default();
            let count = url.chars().count();
            let short_url = if count > 100 {
                let s: String = url.chars().take(100).collect();
                format!("{s}…")
            } else {
                url
            };
            if let Some(q) = get("query").filter(|s| !s.trim().is_empty()) {
                format!("{short_url} · {q}")
            } else {
                short_url
            }
        }
        "bash" => {
            let cmd = get("command").unwrap_or_default();
            let count = cmd.chars().count();
            if count > 120 {
                let short: String = cmd.chars().take(120).collect();
                format!(
                    "{short}… {}",
                    Language::English.more_chars_paren(count - 120)
                )
            } else {
                cmd
            }
        }
        _ => {
            let mut parts: Vec<String> = Vec::new();
            if let Some(obj) = args.as_object() {
                for (k, v) in obj.iter().take(4) {
                    // Cap every rendered value like the `bash` arm: a
                    // malformed/hallucinated call can carry a ~4 MiB argument
                    // string, and the summary is persisted into `tool_info`
                    // (included in every chat export).
                    let rendered = match v {
                        Value::String(sv) => sv.clone(),
                        other => other.to_string(),
                    };
                    let count = rendered.chars().count();
                    let rendered = if count > 120 {
                        let short: String = rendered.chars().take(120).collect();
                        format!(
                            "{short}… {}",
                            Language::English.more_chars_paren(count - 120)
                        )
                    } else {
                        rendered
                    };
                    parts.push(format!("{k}={rendered}"));
                }
            }
            parts.join(" ")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{format_approval_preview, should_show_trusted_folders, tool_reply_ids};
    use crate::app_text::Language;
    use crate::models::Message;
    use serde_json::json;

    #[test]
    fn trusted_folders_remain_visible_when_configured_with_harness_off() {
        assert!(!should_show_trusted_folders(false, &[]));
        assert!(should_show_trusted_folders(true, &[]));
        let configured = vec!["C:\\work\\repo".to_string()];
        assert!(should_show_trusted_folders(false, &configured));
        assert!(should_show_trusted_folders(true, &configured));
    }

    #[test]
    fn cancelled_reply_dedupe_scans_the_whole_originating_turn() {
        let messages: Vec<Message> = serde_json::from_value(json!([
            {"id":"a","role":"assistant","content":""},
            {"id":"t1","role":"tool","content":"done","toolCallId":"c1"},
            {"id":"later","role":"assistant","content":"text"},
            {"id":"t2","role":"tool","content":"done","toolCallId":"c2"}
        ]))
        .unwrap();
        let ids = tool_reply_ids(&messages, 0);
        assert!(ids.contains("c1") && ids.contains("c2"));
        let later = tool_reply_ids(&messages, 2);
        assert!(!later.contains("c1") && later.contains("c2"));
    }

    #[test]
    fn approval_shows_entire_payload_and_replace_scope() {
        let payload = format!("{}END", "long line\n".repeat(2500));
        let write_args = json!({"path":"work file.txt","content":payload});
        let edit_args = json!({
            "path": "work file.txt",
            "old_string": "old",
            "new_string": payload,
            "replace_all": true,
        });
        for language in [Language::English, Language::DevTerms] {
            let write = format_approval_preview(language, "write_file", &write_args, None, 30);
            assert!(write.starts_with("work file.txt ") && write.ends_with(&payload));
            let edit = format_approval_preview(language, "edit", &edit_args, None, 30);
            assert!(edit.starts_with(language.edit_scope(true)));
            assert!(edit.contains("work file.txt") && edit.contains("END"));
        }
    }
}
