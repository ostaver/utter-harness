//! Conversation and tab lifetime, selection, rename, deletion and undo.

use super::app::{ToastAction, UtterApp};
use chrono::Utc;
use gpui::{Context, FollowMode};
use std::time::Instant;

impl UtterApp {
    fn reset_chat_motion(&mut self) {
        self.reply_reveal = None;
        self.thinking_panel = None;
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
        self.reset_chat_motion();
        self.active_id = None;
        // The unsent new chat shows as a transient "New chat" tab until the
        // first message gives it an id.
        self.new_tab_pending = true;
        // Mid-edit Ctrl+K / New chat behaves like a chat switch: give the
        // stashed pre-edit draft back rather than leaving the composer
        // holding the abandoned edit text. Staged attachments are composer
        // state (like the draft itself) and survive a new chat, exactly as
        // they survive `select_chat`.
        self.restore_edit_draft(cx);
        // Do not leave the previous chat's inline rename editor (or its
        // focus) active over the transient new-chat tab.
        self.renaming_chat_id = None;
        self.pending_composer_focus = true;
        self.pending_skill = None;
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

    /// Closes a tab (the chat itself stays in the sidebar). Activates the
    /// neighbor that slides into its position, else the previous one.
    pub fn close_tab(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(pos) = self.open_tabs.iter().position(|t| t == id) else {
            return;
        };
        let was_active = self.active_id.as_deref() == Some(id);
        self.open_tabs.remove(pos);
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
                    // Last tab closed: empty state, no pseudo-tab.
                    self.reset_chat_motion();
                    self.active_id = None;
                    self.restore_edit_draft(cx);
                    self.renaming_chat_id = None;
                    self.pending_skill = None;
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
            if self.open_tabs.is_empty() {
                self.new_tab_pending = false;
                self.restore_edit_draft(cx);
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
        if self.active_id.as_deref() == Some(id.as_str()) {
            return;
        }
        self.ensure_chat_loaded(&id, cx);
        self.reset_chat_motion();
        self.active_id = Some(id.clone());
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
        // The composer persists across chat switches; an edit session ended by
        // switching must give the stashed draft back, not swallow it.
        self.restore_edit_draft(cx);
        self.pending_skill = None;
        self.close_settings_silent(cx);
        self.details_open = false;
        self.close_slash_palette();
        self.thread_find_open = false;
        self.thread_find_query.clear();
        self.thread_find_input.update(cx, |ti, cx| ti.clear(cx));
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
            self.chats_rev += 1;
            self.recent_chats.retain(|cid| cid != id);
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
            let tab_pos = self.open_tabs.iter().position(|t| t == id);
            if let Some(tp) = tab_pos {
                self.open_tabs.remove(tp);
            }
            if deleting_active {
                self.reset_chat_motion();
                self.restore_edit_draft(cx);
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
                    self.record_recent_chat(a);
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
        let idx = pos.min(self.chats.len());
        let id = chat.id.clone();
        if chat.messages.is_empty() {
            self.empty_opened_at = Instant::now();
        }
        self.chats.insert(idx, chat);
        self.chats_rev += 1;
        self.active_id = Some(id.clone());
        self.record_recent_chat(&id);
        self.restore_prediction();
        // Undo re-opens the restored chat as a tab.
        if !self.open_tabs.contains(&id) {
            self.open_tabs.push(id);
        }
        self.new_tab_pending = false;
        self.restore_edit_draft(cx);
        self.renaming_chat_id = None;
        self.pending_skill = None;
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
