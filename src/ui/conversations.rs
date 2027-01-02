//! Conversation and tab lifetime, selection, rename, deletion and undo.

use super::app::{TabDraftKey, ToastAction, UtterApp};
use super::tabs::TabTarget;
use crate::models::{Conversation, ForkOrigin, Role, SkillId};
use chrono::Utc;
use gpui::{Context, FollowMode};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

/// Strips any existing ` (branch)` / ` (branch N)` suffix from a title so
/// branching a branch stays readable (`Foo (branch 2)`, not `Foo (branch) (branch)`).
fn strip_branch_suffix(title: &str) -> &str {
    let trimmed = title.trim();
    if let Some(stem) = trimmed.strip_suffix(" (branch)") {
        return stem.trim_end();
    }
    if let Some(open) = trimmed.rfind(" (branch ")
        && let Some(rest) = trimmed[open + " (branch ".len()..].strip_suffix(')')
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return trimmed[..open].trim_end();
    }
    trimmed
}

/// Computes a collision-free branch title based on `parent_title`.
pub(crate) fn fork_title<'a>(
    parent_title: &str,
    existing_titles: impl IntoIterator<Item = &'a str>,
) -> String {
    let existing: HashSet<String> = existing_titles
        .into_iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .collect();
    let base = strip_branch_suffix(parent_title);
    let base = if base.is_empty() { "New chat" } else { base };
    let first = format!("{base} (branch)");
    if !existing.contains(&first.to_ascii_lowercase()) {
        return first;
    }
    for n in 2..=9999 {
        let candidate = format!("{base} (branch {n})");
        if !existing.contains(&candidate.to_ascii_lowercase()) {
            return candidate;
        }
    }
    format!("{base} (branch {})", Uuid::new_v4().simple())
}

/// Creates a standalone branched conversation containing `source`'s history up
/// through `message_id` (extending past any trailing tool results if `message_id`
/// requested tool calls so tool-call pairing stays valid).
///
/// Every cloned message receives a fresh UUID, compaction boundaries within the
/// kept prefix are remapped to the new IDs (boundaries beyond it are dropped),
/// active/paused goals are cleared, and sidebar folder/tags are inherited.
pub(crate) fn fork_conversation_at(
    source: &Conversation,
    message_id: &str,
    title: String,
    now_ms: i64,
) -> Option<Conversation> {
    let pos = source.messages.iter().position(|m| m.id == message_id)?;
    let mut end_pos = pos;
    // Never split an assistant tool-call message from its immediate tool replies.
    if source.messages[pos]
        .tool_calls
        .as_ref()
        .is_some_and(|calls| !calls.is_empty())
    {
        while source
            .messages
            .get(end_pos + 1)
            .is_some_and(|m| m.role == Role::Tool)
        {
            end_pos += 1;
        }
    }

    let mut id_map: HashMap<&str, String> = HashMap::with_capacity(end_pos + 1);
    let mut cloned_messages = Vec::with_capacity(end_pos + 1);
    for msg in &source.messages[..=end_pos] {
        let mut copy = msg.clone();
        let new_id = Uuid::new_v4().to_string();
        id_map.insert(msg.id.as_str(), new_id.clone());
        copy.id = new_id;
        // Clear transient running flags if any existed.
        if let Some(info) = copy.tool_info.as_mut() {
            info.running = false;
        }
        cloned_messages.push(copy);
    }

    let compaction = source.compaction.as_ref().and_then(|comp| {
        let mapped_id = id_map.get(comp.through_message_id.as_str())?;
        let mut c = comp.clone();
        c.through_message_id = mapped_id.clone();
        Some(c)
    });

    let skill = match source.skill {
        Some(SkillId::Goal) => None,
        other => other,
    };

    Some(Conversation {
        id: Uuid::new_v4().to_string(),
        title,
        messages: cloned_messages,
        created_at: now_ms,
        updated_at: now_ms,
        skill,
        goal: None,
        compaction,
        prediction_usage: Vec::new(),
        pinned: false,
        folder: source.folder.clone(),
        tags: source.tags.clone(),
        model_pick: source.model_pick.clone(),
        auto_approve: None,
        forked_from: Some(ForkOrigin {
            parent_chat_id: source.id.clone(),
            parent_title: source.title.clone(),
            from_message_id: message_id.to_owned(),
            message_count: end_pos + 1,
        }),
        unloaded_meta: None,
    })
}

/// Deduplicates `pinned_tabs`, removes IDs not present in `open_tabs`, and stably
/// partitions `open_tabs` so pinned tabs always precede unpinned tabs.
pub(crate) fn normalize_tab_order(open_tabs: &mut Vec<String>, pinned_tabs: &mut Vec<String>) {
    let open_set: HashSet<String> = open_tabs.iter().cloned().collect();
    let mut seen_pin = HashSet::new();
    pinned_tabs.retain(|id| open_set.contains(id) && seen_pin.insert(id.clone()));

    let pin_set: HashSet<String> = pinned_tabs.iter().cloned().collect();
    let mut pinned = Vec::with_capacity(pin_set.len());
    let mut unpinned = Vec::with_capacity(open_tabs.len());
    for id in open_tabs.drain(..) {
        if pin_set.contains(&id) {
            pinned.push(id);
        } else {
            unpinned.push(id);
        }
    }
    // Keep `pinned_tabs` in the exact strip order of pinned tabs.
    *pinned_tabs = pinned.clone();
    open_tabs.extend(pinned);
    open_tabs.extend(unpinned);
}

/// Pins `id` (moving it to the end of the pinned prefix) or unpins it (moving it
/// to the start of the unpinned suffix). Returns the new pinned state.
pub(super) fn toggle_pin_in_lists(
    open_tabs: &mut Vec<String>,
    pinned_tabs: &mut Vec<String>,
    id: &str,
) -> bool {
    let Some(pos) = open_tabs.iter().position(|t| t == id) else {
        return false;
    };
    normalize_tab_order(open_tabs, pinned_tabs);
    let was_pinned = pinned_tabs.iter().any(|p| p == id);
    let removed = open_tabs.remove(pos);
    let pinned_count = pinned_tabs.len();
    if was_pinned {
        pinned_tabs.retain(|p| p != id);
        let insert_at = pinned_count.saturating_sub(1).min(open_tabs.len());
        open_tabs.insert(insert_at, removed);
        false
    } else {
        let insert_at = pinned_count.min(open_tabs.len());
        open_tabs.insert(insert_at, removed.clone());
        pinned_tabs.push(removed);
        true
    }
}

/// Closes all unpinned tabs except `target_chat` (if provided). Pinned tabs are kept.
pub(super) fn close_other_tabs_in_lists(
    open_tabs: &mut Vec<String>,
    pinned_tabs: &[String],
    target_chat: Option<&str>,
) {
    let pin_set: HashSet<&str> = pinned_tabs.iter().map(String::as_str).collect();
    open_tabs.retain(|id| pin_set.contains(id.as_str()) || target_chat == Some(id.as_str()));
}

/// Closes all unpinned tabs strictly to the right of `target_chat`.
pub(super) fn close_right_tabs_in_lists(
    open_tabs: &mut Vec<String>,
    pinned_tabs: &[String],
    target_chat: &str,
) {
    let Some(pivot) = open_tabs.iter().position(|id| id == target_chat) else {
        return;
    };
    let pin_set: HashSet<&str> = pinned_tabs.iter().map(String::as_str).collect();
    let mut idx = 0usize;
    open_tabs.retain(|id| {
        let keep = idx <= pivot || pin_set.contains(id.as_str());
        idx += 1;
        keep
    });
}

/// Closes all unpinned tabs strictly to the left of `target_chat`, or all unpinned
/// tabs when `target_chat` is `None` (the rightmost pending "New chat" tab).
pub(super) fn close_left_tabs_in_lists(
    open_tabs: &mut Vec<String>,
    pinned_tabs: &[String],
    target_chat: Option<&str>,
) {
    let pin_set: HashSet<&str> = pinned_tabs.iter().map(String::as_str).collect();
    match target_chat {
        Some(target) => {
            let Some(pivot) = open_tabs.iter().position(|id| id == target) else {
                return;
            };
            let mut idx = 0usize;
            open_tabs.retain(|id| {
                let keep = idx >= pivot || pin_set.contains(id.as_str());
                idx += 1;
                keep
            });
        }
        None => {
            open_tabs.retain(|id| pin_set.contains(id.as_str()));
        }
    }
}

/// Closes all unpinned tabs and any pending tab; if only pinned tabs remain, closes
/// all of them including pinned.
pub(super) fn close_all_tabs_in_lists(
    open_tabs: &mut Vec<String>,
    pinned_tabs: &mut Vec<String>,
    new_tab_pending: &mut bool,
) {
    let pin_set: HashSet<&str> = pinned_tabs.iter().map(String::as_str).collect();
    let has_unpinned = open_tabs.iter().any(|id| !pin_set.contains(id.as_str()));
    if has_unpinned || *new_tab_pending {
        open_tabs.retain(|id| pin_set.contains(id.as_str()));
        *new_tab_pending = false;
    } else {
        open_tabs.clear();
        pinned_tabs.clear();
        *new_tab_pending = false;
    }
}

impl UtterApp {
    fn reset_chat_motion(&mut self) {
        self.changes = None;
        self.approvals.opened = None;
        self.context_popover_opened = None;
        self.reply_reveal = None;
        self.activity_accordions.clear();
        self.activity_appeared_at.clear();
        self.live_work_scroll
            .set_offset(gpui::point(gpui::px(0.0), gpui::px(0.0)));
        self.timeline_hovered = None;
        self.timeline_last_hovered = None;
        self.timeline_hover_anim = 0.0;
        self.timeline_pressed = None;
        self.timeline_click_ripple = None;
        self.timeline_active_track = None;
        self.timeline_active_target = None;
        self.timeline_card_y = None;
        self.timeline_card_y_target = None;
        self.timeline_card_swap = None;
        self.sticky_prompt_anim = 0.0;
        self.sticky_prompt_last = None;
        self.prompt_jump_highlight = None;
        self.regen_settled = None;
        self.regen_restored = None;
        self.cancel_prediction();
        self.star_border.set_hovered(false);
        self.star_border.settle();
        self.cancel_tail_glide();
        self.cancel_prompt_glide();
    }

    pub fn new_chat(&mut self, cx: &mut Context<Self>) {
        self.pending_project = match &self.sidebar_filter {
            super::sidebar::SidebarFilter::Folder(name) => Some(name.clone()),
            _ => None,
        };
        self.tab_context_menu = None;
        self.reset_chat_motion();
        if self.active_id.is_some() {
            // Preserve the outgoing chat's composer draft and attachments
            // before activating the transient "New chat" tab.
            self.save_current_tab_draft(cx);
            self.active_id = None;
            self.new_tab_pending = true;
            self.load_tab_draft(&TabDraftKey::Pending, cx);
        } else {
            // Already on the empty / pending tab: unwind any edit without
            // discarding the pending draft already in the composer.
            self.new_tab_pending = true;
            self.restore_edit_draft(cx);
        }
        // Do not leave the previous chat's inline rename editor (or its
        // focus) active over the transient new-chat tab.
        self.renaming_chat_id = None;
        self.pending_composer_focus = true;
        self.close_settings_silent(cx);
        self.details_open = false;
        self.close_slash_palette();
        self.thread_find_open = false;
        self.thread_find_query.clear();
        self.thread_find_input.update(cx, |ti, cx| ti.clear(cx));
        if let Some(cache) = self.books_cache.as_mut() {
            cache.clear_current();
        }
        self.empty_opened_at = Instant::now();
        self.trim_markdown_cache();
        self.unload_inactive_chats();
        self.persist();
        cx.notify();
    }

    pub fn is_tab_pinned(&self, id: &str) -> bool {
        self.pinned_tabs.iter().any(|p| p == id)
    }

    pub fn toggle_pin_tab(&mut self, id: &str, cx: &mut Context<Self>) {
        self.tab_context_menu = None;
        if !self.open_tabs.iter().any(|t| t == id) {
            return;
        }
        toggle_pin_in_lists(&mut self.open_tabs, &mut self.pinned_tabs, id);
        self.persist();
        cx.notify();
    }

    fn reset_to_empty_state(&mut self, cx: &mut Context<Self>) {
        self.reset_chat_motion();
        if self.active_id.is_some() {
            self.save_current_tab_draft(cx);
            self.active_id = None;
            self.load_tab_draft(&TabDraftKey::Pending, cx);
        } else {
            self.restore_edit_draft(cx);
        }
        self.renaming_chat_id = None;
        self.close_settings_silent(cx);
        self.details_open = false;
        self.close_slash_palette();
        self.thread_find_open = false;
        self.thread_find_query.clear();
        self.thread_find_input.update(cx, |ti, cx| ti.clear(cx));
        if let Some(cache) = self.books_cache.as_mut() {
            cache.clear_current();
        }
        self.empty_opened_at = Instant::now();
    }

    fn reconcile_active_after_bulk_close(
        &mut self,
        preferred: Option<String>,
        cx: &mut Context<Self>,
    ) {
        normalize_tab_order(&mut self.open_tabs, &mut self.pinned_tabs);
        if self.new_tab_pending {
            self.trim_markdown_cache();
            self.unload_inactive_chats();
            self.persist();
            cx.notify();
            return;
        }
        self.approvals.pending = None;
        let active_still_open = self
            .active_id
            .as_deref()
            .is_some_and(|id| self.open_tabs.iter().any(|t| t == id));
        if active_still_open {
            self.trim_markdown_cache();
            self.unload_inactive_chats();
            self.persist();
            cx.notify();
            return;
        }
        let next = preferred
            .filter(|id| self.open_tabs.iter().any(|t| t == id))
            .or_else(|| self.open_tabs.last().cloned());
        match next {
            Some(nid) => {
                self.select_chat(nid, cx);
            }
            None => {
                self.reset_to_empty_state(cx);
                self.trim_markdown_cache();
                self.unload_inactive_chats();
                self.persist();
                cx.notify();
            }
        }
    }

    pub fn close_other_tabs(&mut self, target: &TabTarget, cx: &mut Context<Self>) {
        self.tab_context_menu = None;
        match target {
            TabTarget::Chat(id) => {
                close_other_tabs_in_lists(&mut self.open_tabs, &self.pinned_tabs, Some(id));
                self.new_tab_pending = false;
                self.reconcile_active_after_bulk_close(Some(id.clone()), cx);
            }
            TabTarget::Pending => {
                close_other_tabs_in_lists(&mut self.open_tabs, &self.pinned_tabs, None);
                if self.active_id.is_some() {
                    self.save_current_tab_draft(cx);
                    self.active_id = None;
                    self.load_tab_draft(&TabDraftKey::Pending, cx);
                }
                self.new_tab_pending = true;
                self.reconcile_active_after_bulk_close(None, cx);
            }
        }
    }

    pub fn close_tabs_to_right(&mut self, target: &TabTarget, cx: &mut Context<Self>) {
        self.tab_context_menu = None;
        let TabTarget::Chat(id) = target else {
            return;
        };
        close_right_tabs_in_lists(&mut self.open_tabs, &self.pinned_tabs, id);
        self.new_tab_pending = false;
        self.reconcile_active_after_bulk_close(Some(id.clone()), cx);
    }

    pub fn close_tabs_to_left(&mut self, target: &TabTarget, cx: &mut Context<Self>) {
        self.tab_context_menu = None;
        match target {
            TabTarget::Chat(id) => {
                close_left_tabs_in_lists(&mut self.open_tabs, &self.pinned_tabs, Some(id));
                self.reconcile_active_after_bulk_close(Some(id.clone()), cx);
            }
            TabTarget::Pending => {
                close_left_tabs_in_lists(&mut self.open_tabs, &self.pinned_tabs, None);
                self.reconcile_active_after_bulk_close(None, cx);
            }
        }
    }

    pub fn close_all_tabs(&mut self, cx: &mut Context<Self>) {
        self.tab_context_menu = None;
        close_all_tabs_in_lists(
            &mut self.open_tabs,
            &mut self.pinned_tabs,
            &mut self.new_tab_pending,
        );
        self.reconcile_active_after_bulk_close(None, cx);
    }

    pub fn open_tab_markdown_preview(&mut self, id: &str, cx: &mut Context<Self>) {
        self.tab_context_menu = None;
        if !self.ensure_chat_loaded(id, cx) {
            return;
        }
        let Some(chat) = self.chats.iter().find(|c| c.id == id).cloned() else {
            return;
        };
        if chat.messages.is_empty() {
            let msg = self.settings.language.export_empty_chat();
            self.show_toast(msg, None, cx);
            return;
        }
        let title = chat.title.clone();
        let theme = self.theme();
        let rt = self.rt.clone();
        cx.spawn(async move |this, cx| {
            let result = rt
                .spawn_blocking(move || -> std::io::Result<std::path::PathBuf> {
                    let md = crate::storage::export_conversation_markdown(&chat);
                    let html = super::markdown::render_conversation_markdown_preview_html(
                        &title, &md, theme,
                    );
                    super::markdown::create_preview_file("conversation.html", &html)
                })
                .await
                .unwrap_or_else(|err| Err(std::io::Error::other(err)));
            let path = match result {
                Ok(path) => path,
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        let msg = this
                            .settings
                            .language
                            .toast_markdown_preview_failed(&err.to_string());
                        this.show_toast(msg, None, cx);
                    });
                    return;
                }
            };
            let open_res = crate::theme::open_local_file(path.clone()).await;
            if let Err(err) = open_res {
                super::markdown::expire_preview_file(&path);
                let _ = this.update(cx, |this, cx| {
                    let msg = this
                        .settings
                        .language
                        .toast_markdown_preview_failed(&err.to_string());
                    this.show_toast(msg, None, cx);
                });
                return;
            }
            smol::Timer::after(super::markdown::PREVIEW_LIFETIME).await;
            super::markdown::expire_preview_file(&path);
        })
        .detach();
    }

    pub fn reveal_tab_in_file_explorer(&mut self, target: &TabTarget, cx: &mut Context<Self>) {
        self.tab_context_menu = None;
        let path = match target {
            TabTarget::Chat(id) => crate::storage::conversation_file_path(id)
                .filter(|p| p.is_file())
                .or_else(|| {
                    let dir = crate::storage::conversations_dir_path();
                    dir.is_dir().then_some(dir)
                })
                .unwrap_or_else(crate::storage::data_dir),
            TabTarget::Pending => {
                let dir = crate::storage::conversations_dir_path();
                if dir.is_dir() {
                    dir
                } else {
                    crate::storage::data_dir()
                }
            }
        };
        cx.spawn(async move |this, cx| {
            if let Err(err) = crate::theme::reveal_in_file_explorer(path).await {
                let _ = this.update(cx, |this, cx| {
                    let msg = this
                        .settings
                        .language
                        .toast_reveal_file_failed(&err.to_string());
                    this.show_toast(msg, None, cx);
                });
            }
        })
        .detach();
    }

    pub fn open_tab_in_terminal(&mut self, cx: &mut Context<Self>) {
        self.tab_context_menu = None;
        let dir = self
            .chat_permissions(self.active_id.as_deref())
            .roots()
            .iter()
            .find(|p| p.is_dir())
            .cloned()
            .or_else(|| {
                let d = crate::storage::conversations_dir_path();
                d.is_dir().then_some(d)
            })
            .unwrap_or_else(crate::storage::data_dir);
        cx.spawn(async move |this, cx| {
            if let Err(err) = crate::theme::open_in_terminal(dir).await {
                let _ = this.update(cx, |this, cx| {
                    let msg = this
                        .settings
                        .language
                        .toast_open_terminal_failed(&err.to_string());
                    this.show_toast(msg, None, cx);
                });
            }
        })
        .detach();
    }

    /// Closes a tab (the chat itself stays in the sidebar). Activates the
    /// neighbor that slides into its position, else the previous one.
    pub fn close_tab(&mut self, id: &str, cx: &mut Context<Self>) {
        self.tab_context_menu = None;
        let Some(pos) = self.open_tabs.iter().position(|t| t == id) else {
            return;
        };
        let was_active = self.active_id.as_deref() == Some(id);
        self.open_tabs.remove(pos);
        self.pinned_tabs.retain(|p| p != id);
        if was_active {
            let next = self
                .open_tabs
                .get(pos)
                .or_else(|| self.open_tabs.last())
                .cloned();
            match next {
                Some(nid) => {
                    self.select_chat(nid, cx);
                    self.persist();
                    return;
                }
                None => {
                    self.reset_to_empty_state(cx);
                }
            }
        }
        self.trim_markdown_cache();
        self.unload_inactive_chats();
        self.persist();
        cx.notify();
    }

    /// Ctrl+W: closes the active tab (or the pending "New chat" pseudo-tab).
    pub fn close_active_tab(&mut self, cx: &mut Context<Self>) {
        if self.new_tab_pending {
            self.approvals.pending = None;
            self.pending_project = None;
            self.clear_current_composer_draft(cx);
            self.tab_drafts.remove(&TabDraftKey::Pending);
            if self.open_tabs.is_empty() {
                self.new_tab_pending = false;
                self.persist();
                cx.notify();
            } else {
                // The transient tab is always the rightmost tab.
                self.cycle_tab(true, cx);
            }
        } else if let Some(id) = self.active_id.clone() {
            self.close_tab(&id, cx);
        }
    }

    /// Ctrl+Tab / Ctrl+Shift+Tab: cycles through the open tabs.
    pub fn cycle_tab(&mut self, backward: bool, cx: &mut Context<Self>) {
        if let Some(id) =
            super::tabs::cycle_target(&self.open_tabs, self.active_id.as_deref(), backward)
        {
            self.select_chat(id.to_owned(), cx);
        }
    }

    pub fn select_chat(&mut self, id: String, cx: &mut Context<Self>) {
        self.tab_context_menu = None;
        if self.active_id.as_deref() == Some(id.as_str()) {
            return;
        }
        self.ensure_chat_loaded(&id, cx);
        self.reset_chat_motion();
        self.save_current_tab_draft(cx);
        self.active_id = Some(id.clone());
        self.load_tab_draft(&TabDraftKey::Chat(id.clone()), cx);
        self.record_recent_chat(&id);
        self.restore_prediction();
        if self
            .active_chat()
            .is_some_and(|chat| chat.messages.is_empty())
        {
            self.empty_opened_at = Instant::now();
        }
        // Sidebar clicks open the chat as a tab (or activate its existing tab).
        if !self.open_tabs.iter().any(|t| t == &id) {
            self.open_tabs.push(id);
        }
        self.new_tab_pending = false;
        // A rename left open on the previous chat must not linger: its Esc/Enter
        // handlers would act on a chat that is no longer displayed.
        self.renaming_chat_id = None;
        self.close_settings_silent(cx);
        self.details_open = false;
        self.close_slash_palette();
        self.thread_find_open = false;
        self.thread_find_query.clear();
        self.thread_find_input.update(cx, |ti, cx| ti.clear(cx));
        if let Some(cache) = self.books_cache.as_mut() {
            cache.clear_current();
        }
        self.messages_scroll.set_follow_mode(FollowMode::Tail);
        self.trim_markdown_cache();
        self.unload_inactive_chats();
        self.persist();
        cx.notify();
    }

    pub fn delete_chat(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(pos) = self.chats.iter().position(|c| c.id == id) {
            if self.chats[pos].is_unloaded() {
                // Load before removal so UndoDelete holds the full conversation body.
                self.ensure_chat_loaded_sync(id);
            }
            let deleting_active = self.active_id.as_deref() == Some(id);
            self.cancel_run(id);
            if self.renaming_chat_id.as_deref() == Some(id) {
                self.renaming_chat_id = None;
            }
            let removed = self.chats.remove(pos);
            self.terminal_cwds.remove(id);
            self.inspector.forget(id);
            self.chats_rev += 1;
            self.recent_chats.retain(|cid| cid != id);
            self.settings
                .recent_workspace_chats
                .retain(|(_, cid)| cid != id);
            self.expanded_compaction.remove(&removed.id);
            super::markdown::evict_markdown_messages(
                removed.messages.iter().map(|m| m.id.as_str()),
            );
            for m in &removed.messages {
                self.expanded_thinking.remove(&m.id);
                self.expanded_tools.remove(&m.id);
                self.expanded_groups.remove(&m.id);
            }
            // Drop its tab; remember whether it was open to pick a neighbor.
            self.tab_context_menu = None;
            let tab_pos = self.open_tabs.iter().position(|t| t == id);
            if let Some(tp) = tab_pos {
                self.open_tabs.remove(tp);
            }
            self.pinned_tabs.retain(|p| p != id);
            self.tab_drafts.remove(&TabDraftKey::Chat(id.to_owned()));
            if deleting_active {
                self.reset_chat_motion();
                self.clear_current_composer_draft(cx);
                self.thread_find_open = false;
                self.thread_find_query.clear();
                self.thread_find_input.update(cx, |ti, cx| ti.clear(cx));
                if let Some(cache) = self.books_cache.as_mut() {
                    cache.clear_current();
                }
                // Activate the neighboring tab, else fall back to the first
                // chat in the sidebar (opened as a tab), else the empty state.
                let neighbor = tab_pos
                    .and_then(|tp| {
                        self.open_tabs
                            .get(tp)
                            .or_else(|| self.open_tabs.last())
                            .cloned()
                    })
                    .or_else(|| self.chats.first().map(|c| c.id.clone()));
                self.active_id = neighbor;
                if let Some(a) = &self.active_id.clone() {
                    self.ensure_chat_loaded(a, cx);
                    self.load_tab_draft(&TabDraftKey::Chat(a.clone()), cx);
                    self.record_recent_chat(a);
                } else {
                    self.load_tab_draft(&TabDraftKey::Pending, cx);
                }
                self.restore_prediction();
                if let Some(a) = &self.active_id
                    && !self.open_tabs.iter().any(|t| t == a)
                {
                    self.open_tabs.push(a.clone());
                }
                if self
                    .active_chat()
                    .is_none_or(|chat| chat.messages.is_empty())
                {
                    self.empty_opened_at = Instant::now();
                }
                self.messages_scroll.set_follow_mode(FollowMode::Tail);
            }
            self.trim_markdown_cache();
            self.persist();
            let text = self.settings.language;
            let msg = text.toast_deleted(&removed.title);
            self.show_toast(msg, Some(ToastAction::UndoDelete(removed, pos)), cx);
        }
    }

    pub(super) fn undo_delete(
        &mut self,
        chat: std::sync::Arc<crate::models::Conversation>,
        pos: usize,
        cx: &mut Context<Self>,
    ) {
        self.reset_chat_motion();
        self.save_current_tab_draft(cx);
        let idx = pos.min(self.chats.len());
        let id = chat.id.clone();
        if chat.messages.is_empty() {
            self.empty_opened_at = Instant::now();
        }
        self.chats.insert(idx, chat);
        self.chats_rev += 1;
        self.active_id = Some(id.clone());
        self.load_tab_draft(&TabDraftKey::Chat(id.clone()), cx);
        self.record_recent_chat(&id);
        self.restore_prediction();
        // Undo re-opens the restored chat as a tab.
        if !self.open_tabs.contains(&id) {
            self.open_tabs.push(id);
        }
        self.new_tab_pending = false;
        self.renaming_chat_id = None;
        self.close_settings_silent(cx);
        self.details_open = false;
        self.close_slash_palette();
        self.thread_find_open = false;
        self.thread_find_query.clear();
        self.thread_find_input.update(cx, |ti, cx| ti.clear(cx));
        self.messages_scroll.set_follow_mode(FollowMode::Tail);
        self.trim_markdown_cache();
        self.persist();
        cx.notify();
    }

    /// Branches `chat_id` up through `message_id` into a new standalone
    /// conversation opened in a neighboring tab.
    pub fn fork_from_message(
        &mut self,
        chat_id: &str,
        message_id: &str,
        custom_title: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let lang = self.settings.language;
        if self.is_generating(chat_id) {
            self.show_toast(lang.toast_stop_before_fork(), None, cx);
            return;
        }
        if !self.ensure_chat_loaded(chat_id, cx) {
            return;
        }
        let Some(source) = self.chats.iter().find(|c| c.id == chat_id).cloned() else {
            return;
        };
        let title = custom_title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                fork_title(&source.title, self.chats.iter().map(|c| c.title.as_str()))
            });
        let now_ms = Utc::now().timestamp_millis();
        let Some(forked) = fork_conversation_at(&source, message_id, title.clone(), now_ms) else {
            self.show_toast(lang.toast_fork_empty(), None, cx);
            return;
        };
        let new_id = forked.id.clone();

        self.save_current_tab_draft(cx);
        self.reset_chat_motion();
        self.chats.insert(0, Arc::new(forked));
        self.chats_rev += 1;

        // Place the branch tab right beside the parent tab when open (respecting pinned prefix).
        let insert_pos = self
            .open_tabs
            .iter()
            .position(|t| t == chat_id)
            .map(|p| {
                (p + 1)
                    .max(self.pinned_tabs.len())
                    .min(self.open_tabs.len())
            })
            .unwrap_or(self.open_tabs.len());
        self.open_tabs.insert(insert_pos, new_id.clone());
        normalize_tab_order(&mut self.open_tabs, &mut self.pinned_tabs);

        self.active_id = Some(new_id.clone());
        self.new_tab_pending = false;
        self.load_tab_draft(&TabDraftKey::Chat(new_id.clone()), cx);
        self.record_recent_chat(&new_id);
        self.renaming_chat_id = None;
        self.close_settings_silent(cx);
        self.details_open = false;
        self.close_slash_palette();
        self.thread_find_open = false;
        self.thread_find_query.clear();
        self.thread_find_input.update(cx, |ti, cx| ti.clear(cx));
        if let Some(cache) = self.books_cache.as_mut() {
            cache.clear_current();
        }
        self.messages_scroll.set_follow_mode(FollowMode::Tail);
        self.pending_composer_focus = true;
        self.trim_markdown_cache();
        self.unload_inactive_chats();
        self.persist();
        let msg = lang.toast_forked(&title);
        self.show_toast(msg, None, cx);
        cx.notify();
    }

    /// Branches a chat from its latest message (used by `/fork`, sidebar menu,
    /// and Command Palette).
    pub fn fork_chat_latest(
        &mut self,
        chat_id: &str,
        custom_title: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let lang = self.settings.language;
        if self.is_generating(chat_id) {
            self.show_toast(lang.toast_stop_before_fork(), None, cx);
            return;
        }
        if !self.ensure_chat_loaded(chat_id, cx) {
            return;
        }
        let last_msg_id = self
            .chats
            .iter()
            .find(|c| c.id == chat_id)
            .and_then(|c| c.messages.last())
            .map(|m| m.id.clone());
        match last_msg_id {
            Some(msg_id) => self.fork_from_message(chat_id, &msg_id, custom_title, cx),
            None => self.show_toast(lang.toast_fork_empty(), None, cx),
        }
    }

    /// Toggles sidebar pinning for `id` (independent of tab-strip pinning).
    pub fn toggle_pin_chat(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(c) = self.chat_mut(id) else {
            return;
        };
        c.pinned = !c.pinned;
        self.persist();
        cx.notify();
    }

    /// Counts direct child branches created from `chat_id`.
    pub fn child_branches_of(&self, chat_id: &str) -> Vec<(String, String)> {
        self.chats
            .iter()
            .filter(|c| {
                c.forked_from
                    .as_ref()
                    .is_some_and(|origin| origin.parent_chat_id == chat_id)
            })
            .map(|c| (c.id.clone(), c.title.clone()))
            .collect()
    }

    /// Starts the inline rename flow. Returns `false` (and shows a toast) while a
    /// response is streaming; callers must only steal focus to the rename input
    /// when this returns `true`.
    pub fn start_rename(
        &mut self,
        id: String,
        current_title: String,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_generating(&id) {
            let text = self.settings.language;
            let msg = text.toast_stop_before_edit();
            self.show_toast(msg, None, cx);
            return false;
        }
        self.renaming_chat_id = Some(id);
        self.rename_input.update(cx, |ti, cx| {
            ti.set_value(current_title, cx);
            ti.select_all();
            cx.notify();
        });
        cx.notify();
        true
    }

    pub fn commit_rename(&mut self, new_title: String, cx: &mut Context<Self>) {
        if let Some(id) = self.renaming_chat_id.take() {
            let trimmed = new_title.trim();
            if !trimmed.is_empty() {
                if let Some(c) = self.chat_mut(&id) {
                    c.title = trimmed.to_string();
                    c.updated_at = Utc::now().timestamp_millis();
                }
                self.persist();
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        close_all_tabs_in_lists, close_left_tabs_in_lists, close_other_tabs_in_lists,
        close_right_tabs_in_lists, fork_conversation_at, fork_title, normalize_tab_order,
        toggle_pin_in_lists,
    };

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn normalize_tab_order_partitions_pinned_first_and_prunes_missing() {
        let mut open = v(&["a", "b", "c", "d"]);
        let mut pinned = v(&["c", "missing", "a", "c"]);
        normalize_tab_order(&mut open, &mut pinned);
        assert_eq!(open, v(&["a", "c", "b", "d"]));
        assert_eq!(pinned, v(&["a", "c"]));
    }

    #[test]
    fn toggle_pin_moves_tab_between_pinned_prefix_and_unpinned_suffix() {
        let mut open = v(&["a", "b", "c", "d"]);
        let mut pinned = Vec::new();
        assert!(toggle_pin_in_lists(&mut open, &mut pinned, "c"));
        assert_eq!(open, v(&["c", "a", "b", "d"]));
        assert_eq!(pinned, v(&["c"]));

        assert!(toggle_pin_in_lists(&mut open, &mut pinned, "d"));
        assert_eq!(open, v(&["c", "d", "a", "b"]));
        assert_eq!(pinned, v(&["c", "d"]));

        assert!(!toggle_pin_in_lists(&mut open, &mut pinned, "c"));
        assert_eq!(open, v(&["d", "c", "a", "b"]));
        assert_eq!(pinned, v(&["d"]));

        assert!(!toggle_pin_in_lists(&mut open, &mut pinned, "nope"));
    }

    #[test]
    fn close_others_left_and_right_preserve_pinned_tabs() {
        let mut open = v(&["p1", "a", "b", "c", "d"]);
        let pinned = v(&["p1"]);
        close_other_tabs_in_lists(&mut open, &pinned, Some("c"));
        assert_eq!(open, v(&["p1", "c"]));

        let mut open = v(&["p1", "a", "b", "c", "d"]);
        close_right_tabs_in_lists(&mut open, &pinned, "b");
        assert_eq!(open, v(&["p1", "a", "b"]));

        let mut open = v(&["p1", "a", "b", "c", "d"]);
        close_left_tabs_in_lists(&mut open, &pinned, Some("c"));
        assert_eq!(open, v(&["p1", "c", "d"]));

        // Pending tab is rightmost: close left removes all unpinned tabs.
        let mut open = v(&["p1", "a", "b"]);
        close_left_tabs_in_lists(&mut open, &pinned, None);
        assert_eq!(open, v(&["p1"]));

        // Close others from pending tab keeps only pinned tabs.
        let mut open = v(&["p1", "a", "b"]);
        close_other_tabs_in_lists(&mut open, &pinned, None);
        assert_eq!(open, v(&["p1"]));
    }

    #[test]
    fn close_all_closes_unpinned_first_then_pinned_when_only_pinned_remain() {
        let mut open = v(&["p1", "a", "b"]);
        let mut pinned = v(&["p1"]);
        let mut pending = true;
        close_all_tabs_in_lists(&mut open, &mut pinned, &mut pending);
        assert_eq!(open, v(&["p1"]));
        assert_eq!(pinned, v(&["p1"]));
        assert!(!pending);

        // Now only pinned tabs remain: a second close all clears them too.
        close_all_tabs_in_lists(&mut open, &mut pinned, &mut pending);
        assert!(open.is_empty());
        assert!(pinned.is_empty());
        assert!(!pending);
    }

    #[test]
    fn fork_title_increments_and_avoids_nested_branch_suffixes() {
        assert_eq!(fork_title("Design Review", []), "Design Review (branch)");
        assert_eq!(
            fork_title("Design Review", ["Design Review (branch)"]),
            "Design Review (branch 2)"
        );
        assert_eq!(
            fork_title(
                "Design Review (branch)",
                ["Design Review (branch)", "Design Review (branch 2)"]
            ),
            "Design Review (branch 3)"
        );
        assert_eq!(
            fork_title("Design Review (branch 2)", ["design review (branch)"]),
            "Design Review (branch 2)"
        );
    }

    #[test]
    fn fork_conversation_slices_remaps_ids_compaction_and_preserves_tool_pairs() {
        use crate::models::{CompactionState, Conversation, SkillId};
        let source: Conversation = serde_json::from_value(serde_json::json!({
            "id": "parent-1",
            "title": "Architecture",
            "createdAt": 10,
            "updatedAt": 20,
            "skill": "book",
            "pinned": true,
            "folder": "Work",
            "tags": ["rust", "design"],
            "compaction": {
                "summary": "Earlier summary",
                "throughMessageId": "m2",
                "createdAt": 15,
                "savedTokens": 500
            },
            "messages": [
                {"id": "m1", "role": "user", "content": "Q1"},
                {"id": "m2", "role": "assistant", "content": "A1"},
                {"id": "m3", "role": "assistant", "content": "", "toolCalls": [
                    {"id": "tc1", "callType": "function", "name": "read_file", "arguments": "{}"}
                ]},
                {"id": "m4", "role": "tool", "content": "file body", "toolCallId": "tc1"},
                {"id": "m5", "role": "assistant", "content": "A2"},
                {"id": "m6", "role": "user", "content": "Q3"}
            ]
        }))
        .unwrap();

        // Forking before the compaction boundary drops compaction.
        let early = fork_conversation_at(&source, "m1", "Branch 1".into(), 99).unwrap();
        assert_ne!(early.id, source.id);
        assert_eq!(early.messages.len(), 1);
        assert_ne!(early.messages[0].id, "m1");
        assert!(early.compaction.is_none());
        assert!(!early.pinned);
        assert_eq!(early.folder.as_deref(), Some("Work"));
        assert_eq!(early.tags, vec!["rust", "design"]);
        assert_eq!(early.skill, Some(SkillId::Book));
        let origin = early.forked_from.as_ref().unwrap();
        assert_eq!(origin.parent_chat_id, "parent-1");
        assert_eq!(origin.from_message_id, "m1");
        assert_eq!(origin.message_count, 1);

        // Forking on an assistant tool-call message extends past its tool result
        // so tool pairing stays valid, and remaps compaction through_message_id.
        let mid = fork_conversation_at(&source, "m3", "Branch 2".into(), 100).unwrap();
        assert_eq!(mid.messages.len(), 4);
        assert_eq!(mid.messages[3].content, "file body");
        let comp: &CompactionState = mid.compaction.as_ref().unwrap();
        assert_eq!(comp.through_message_id, mid.messages[1].id);
        assert_ne!(comp.through_message_id, "m2");

        // Missing message ID yields None.
        assert!(fork_conversation_at(&source, "missing", "x".into(), 101).is_none());
    }
}
