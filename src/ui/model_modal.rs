//! Centered glass modal for browsing, searching, and switching models across
//! all connected providers, adjusting reasoning effort, and disconnecting or
//! signing out of providers.

use crate::assets::FONT_MONO;
use crate::models::{MotionMode, ProviderMode, ProviderModel, is_loopback_provider};
use crate::provider::{ApiProtocol, Connection};
use crate::theme::{
    UtterTheme, ease_glide, hover_mix, radius, reveal, scale_shadows, spacing, typography,
    with_alpha,
};
use crate::ui::animations::{HOVER_CONTROL, HOVER_ICON, MotionCue, MotionTrack};
use crate::ui::app::UtterApp;
use crate::ui::settings::{SettingsTab, static_input_preview};
use crate::ui::titlebar::TITLEBAR_HEIGHT;
use crate::ui::tooltip::ControlHint;
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::time::Instant;

const EFFORT_OPTIONS: &[&str] = &["", "minimal", "low", "medium", "high", "xhigh", "max"];
const FALLBACK_EFFORTS: &[&str] = &["", "low", "medium", "high", "xhigh"];

#[derive(Default)]
pub struct ModelModalState {
    pub open: bool,
    pub query: String,
    pub provider_filter: Option<Connection>,
    pub selected: usize,
    pub scroll: ScrollHandle,
    pub reveal_selection: bool,
    pub confirm_disconnect: Option<Connection>,
    pub(super) anim: Option<(MotionTrack, MotionCue)>,
}

impl ModelModalState {
    pub fn progress(&self, now: Instant, mode: MotionMode) -> f32 {
        if let Some((track, cue)) = self.anim {
            track.sample(now, mode, cue)
        } else if self.open {
            1.0
        } else {
            0.0
        }
    }

    pub fn is_visible(&self, now: Instant, mode: MotionMode) -> bool {
        self.open || self.progress(now, mode) > 0.001
    }

    pub fn begin_open(&mut self, now: Instant, mode: MotionMode) {
        let from = self.progress(now, mode);
        self.open = true;
        self.selected = 0;
        self.reveal_selection = true;
        self.confirm_disconnect = None;
        self.scroll.set_offset(point(px(0.0), px(0.0)));
        self.anim = mode.animated().then(|| {
            (
                MotionTrack::retarget(None, from, 1.0, now, mode, MotionCue::PopoverIn),
                MotionCue::PopoverIn,
            )
        });
    }

    pub fn begin_close(&mut self, now: Instant, mode: MotionMode) {
        let from = self.progress(now, mode);
        self.open = false;
        self.confirm_disconnect = None;
        self.anim = (mode.animated() && from > 0.0).then(|| {
            (
                MotionTrack::retarget(None, from, 0.0, now, mode, MotionCue::PopoverOut),
                MotionCue::PopoverOut,
            )
        });
    }

    pub fn advance(&mut self, now: Instant, mode: MotionMode) -> bool {
        if let Some((track, cue)) = self.anim {
            if track.running(now, mode, cue) {
                return true;
            }
            self.anim = None;
        }
        false
    }

    pub fn move_selection(&mut self, backwards: bool, count: usize) {
        if count == 0 {
            self.selected = 0;
            return;
        }
        if backwards {
            self.selected = if self.selected == 0 {
                count - 1
            } else {
                self.selected - 1
            };
        } else {
            self.selected = (self.selected + 1) % count;
        }
        self.reveal_selection = true;
    }
}

#[derive(Debug, Clone)]
pub(super) struct ConnectedProviderInfo {
    pub connection: Connection,
    pub label: String,
    pub detail: Option<String>,
    pub base_url: String,
    pub is_chatgpt: bool,
    pub is_local: bool,
    pub env_only: bool,
    pub loading: bool,
    pub needs_key: bool,
}

#[derive(Debug, Clone)]
pub(super) struct ModelModalEntry {
    pub connection: Connection,
    pub provider_label: String,
    pub model_id: String,
    pub display_name: Option<String>,
    pub context_window: Option<u64>,
    pub reasoning: Option<bool>,
    pub is_custom: bool,
}

fn is_subsequence(haystack: &str, needle: &str) -> bool {
    let mut chars = needle.chars();
    let Some(mut target) = chars.next() else {
        return true;
    };
    for c in haystack.chars() {
        if c == target {
            match chars.next() {
                Some(next) => target = next,
                None => return true,
            }
        }
    }
    false
}

fn is_word_boundary_match(haystack: &str, needle: &str) -> bool {
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        if abs == 0 {
            return true;
        }
        if let Some(prev) = haystack[..abs].chars().next_back()
            && !prev.is_alphanumeric()
        {
            return true;
        }
        start = abs + needle.len().max(1);
    }
    false
}

pub(super) fn score_model_entry(entry: &ModelModalEntry, query: &str) -> Option<i32> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return Some(0);
    }
    let id = entry.model_id.to_ascii_lowercase();
    let name = entry
        .display_name
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let provider = entry.provider_label.to_ascii_lowercase();
    let mut total = 0i32;
    for token in &tokens {
        let score = if id == *token || (!name.is_empty() && name == *token) {
            140
        } else if id.starts_with(token.as_str()) || name.starts_with(token.as_str()) {
            95
        } else if is_word_boundary_match(&id, token) || is_word_boundary_match(&name, token) {
            65
        } else if id.contains(token.as_str()) || name.contains(token.as_str()) {
            42
        } else if provider.contains(token.as_str()) {
            24
        } else if token.chars().count() >= 2 && is_subsequence(&id, token) {
            12
        } else {
            return None;
        };
        total += score;
    }
    Some(total)
}

pub(super) fn filter_model_entries(
    entries: Vec<ModelModalEntry>,
    filter: Option<&Connection>,
    raw_query: &str,
) -> Vec<ModelModalEntry> {
    let query = raw_query.trim();
    let filtered: Vec<ModelModalEntry> = entries
        .into_iter()
        .filter(|e| filter.is_none_or(|f| &e.connection == f))
        .collect();
    if query.is_empty() {
        return filtered;
    }
    let mut scored: Vec<(i32, usize, ModelModalEntry)> = filtered
        .into_iter()
        .enumerate()
        .filter_map(|(idx, entry)| score_model_entry(&entry, query).map(|s| (s, idx, entry)))
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, entry)| entry).collect()
}

fn short_host_detail(base_url: &str) -> Option<String> {
    let url = reqwest::Url::parse(base_url.trim()).ok()?;
    let host = url.host_str()?;
    Some(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

fn modal_scrim(overlay: Rgba, progress: f32) -> Hsla {
    with_alpha(overlay, overlay.a * progress.clamp(0.0, 1.0))
}

impl UtterApp {
    pub(super) fn connected_providers_for_modal(&self) -> Vec<ConnectedProviderInfo> {
        let settings = &self.settings;
        let text = settings.language;
        let mut providers = Vec::new();

        if settings.chatgpt_auth.is_signed_in() {
            let conn = Connection::ChatGpt;
            let detail = settings.chatgpt_auth.account_label().map(str::to_owned);
            providers.push(ConnectedProviderInfo {
                loading: self.catalog_requests.contains_key(&conn),
                connection: conn,
                label: text.chatgpt_mode().to_owned(),
                detail,
                base_url: crate::providers::auth::chatgpt::CHATGPT_API_BASE_URL.to_owned(),
                is_chatgpt: true,
                is_local: false,
                env_only: false,
                needs_key: false,
            });
        }

        // Active API profile
        let active_base = self.env.effective_api_base_url(settings);
        let active_effective_key = self.env.effective_api_key(settings);
        let active_saved_key = !settings.api_key.trim().is_empty();
        let active_loopback = is_loopback_provider(active_base);
        let active_connected = !active_effective_key.is_empty()
            || active_saved_key
            || (active_loopback && !settings.api_base_url.trim().is_empty())
            || is_loopback_provider(&self.env.api_base_url);
        if active_connected {
            let conn = Connection::Api(settings.api_profile_id.clone());
            let env_only = !active_saved_key
                && settings.api_base_url.trim().is_empty()
                && (!self.env.api_key.trim().is_empty()
                    || is_loopback_provider(&self.env.api_base_url));
            let label = self.api_label(active_base);
            let detail = short_host_detail(active_base).filter(|h| !h.eq_ignore_ascii_case(&label));
            providers.push(ConnectedProviderInfo {
                loading: self.catalog_requests.contains_key(&conn),
                connection: conn,
                label,
                detail,
                base_url: active_base.to_owned(),
                is_chatgpt: false,
                is_local: false,
                env_only,
                needs_key: active_saved_key && active_effective_key.is_empty(),
            });
        }

        // Other saved API profiles
        for profile in &settings.api_profiles {
            let base = if profile.base_url.trim().is_empty() {
                self.env.api_base_url.trim()
            } else {
                profile.base_url.trim()
            };
            let effective_key = self.env.effective_profile_key(profile);
            let saved_key = !profile.api_key.trim().is_empty();
            let loopback = is_loopback_provider(base);
            if effective_key.is_empty() && !saved_key && !loopback {
                continue;
            }
            let conn = Connection::Api(profile.id.clone());
            let label = self.api_label(base);
            let detail = short_host_detail(base).filter(|h| !h.eq_ignore_ascii_case(&label));
            providers.push(ConnectedProviderInfo {
                loading: self.catalog_requests.contains_key(&conn),
                connection: conn,
                label,
                detail,
                base_url: base.to_owned(),
                is_chatgpt: false,
                is_local: false,
                env_only: false,
                needs_key: saved_key && effective_key.is_empty(),
            });
        }

        // Local runtime
        if settings.local_enabled
            || self.effective_provider_mode() == ProviderMode::Local
            || !settings.local_model.trim().is_empty()
        {
            let conn = Connection::Local;
            providers.push(ConnectedProviderInfo {
                loading: self.local_loading || self.catalog_requests.contains_key(&conn),
                connection: conn,
                label: settings.local_runtime.label().to_owned(),
                detail: short_host_detail(settings.local_runtime.base_url()),
                base_url: settings.local_runtime.base_url().to_owned(),
                is_chatgpt: false,
                is_local: true,
                env_only: false,
                needs_key: false,
            });
        }

        // Disambiguate multiple API accounts sharing a provider label without exposing keys.
        let labels: Vec<String> = providers.iter().map(|p| p.label.clone()).collect();
        for (i, provider) in providers.iter_mut().enumerate() {
            if labels
                .iter()
                .enumerate()
                .any(|(j, other)| i != j && other == &labels[i])
                && let Connection::Api(id) = &provider.connection
            {
                provider.label.push_str(" · ");
                provider.label.extend(id.chars().take(6));
            }
        }

        providers
    }

    fn models_for_connected_provider(
        &self,
        provider: &ConnectedProviderInfo,
    ) -> Vec<ProviderModel> {
        let live = if provider.connection.is_current(&self.settings, &self.env) {
            &self.models
        } else {
            self.inactive_catalogs
                .get(&provider.connection)
                .map_or(&[][..], Vec::as_slice)
        };
        if !live.is_empty() {
            return live.to_vec();
        }
        if provider.is_local {
            let saved = self.settings.local_model.trim();
            if !saved.is_empty() {
                return vec![ProviderModel {
                    id: saved.to_owned(),
                    ..Default::default()
                }];
            }
            return Vec::new();
        }

        let protocol = if provider.is_chatgpt {
            ApiProtocol::OpenAiResponses
        } else {
            crate::providers::registry::protocol_for_base(&provider.base_url)
        };
        let saved = provider
            .connection
            .saved_model(&self.settings, &self.env)
            .trim();
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();

        if !saved.is_empty() && seen.insert(saved.to_owned()) {
            out.push(crate::catalog::model(
                &provider.base_url,
                protocol,
                saved,
                &serde_json::Value::Null,
            ));
        }

        if let Some(reg) = crate::providers::registry::for_route(&provider.base_url, protocol) {
            if !reg.default_model.is_empty() && seen.insert(reg.default_model.to_owned()) {
                out.push(crate::catalog::model(
                    &provider.base_url,
                    protocol,
                    reg.default_model,
                    &serde_json::Value::Null,
                ));
            }
            let mut ids: Vec<&str> = reg
                .models()
                .keys()
                .map(String::as_str)
                .filter(|id| crate::model_filter::is_chat_capable_model(id))
                .collect();
            ids.sort_unstable();
            for id in ids {
                if seen.insert(id.to_owned()) {
                    out.push(crate::catalog::model(
                        &provider.base_url,
                        protocol,
                        id,
                        &serde_json::Value::Null,
                    ));
                }
            }
        }
        out
    }

    pub(super) fn build_model_modal_entries(
        &self,
        providers: &[ConnectedProviderInfo],
    ) -> Vec<ModelModalEntry> {
        let mut entries = Vec::new();
        let mut subq_added = false;
        for provider in providers {
            let models = self.models_for_connected_provider(provider);
            for m in models {
                let is_subq = !provider.is_local && crate::provider::is_subq(&self.env, &m.id);
                if is_subq {
                    if subq_added {
                        continue;
                    }
                    subq_added = true;
                }
                let display_name = m
                    .metadata
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|name| !name.is_empty() && !name.eq_ignore_ascii_case(&m.id))
                    .map(str::to_owned);
                entries.push(ModelModalEntry {
                    connection: provider.connection.clone(),
                    provider_label: if is_subq {
                        "SubQ".to_owned()
                    } else {
                        provider.label.clone()
                    },
                    model_id: m.id,
                    display_name,
                    context_window: m.metadata.context_window.filter(|&w| w > 0),
                    reasoning: m.metadata.reasoning,
                    is_custom: false,
                });
            }
        }
        entries
    }

    pub(super) fn filtered_model_modal_entries(
        &self,
        providers: &[ConnectedProviderInfo],
    ) -> Vec<ModelModalEntry> {
        let all = self.build_model_modal_entries(providers);
        let filter = self
            .model_modal
            .provider_filter
            .as_ref()
            .filter(|f| providers.iter().any(|p| &p.connection == *f));
        let mut matched = filter_model_entries(all, filter, &self.model_modal.query);

        // If the user typed a custom model ID not listed by an OpenAI-compatible/API/local
        // gateway, let them select it directly on the filtered (or first API/local) provider.
        let query = self.model_modal.query.trim();
        if !query.is_empty()
            && !query.contains(char::is_whitespace)
            && !matched
                .iter()
                .any(|e| e.model_id.eq_ignore_ascii_case(query))
            && let Some(target) = filter
                .and_then(|f| providers.iter().find(|p| &p.connection == f))
                .or_else(|| providers.iter().find(|p| !p.is_chatgpt))
                .or_else(|| providers.first())
        {
            matched.push(ModelModalEntry {
                connection: target.connection.clone(),
                provider_label: target.label.clone(),
                model_id: query.to_owned(),
                display_name: None,
                context_window: None,
                reasoning: None,
                is_custom: true,
            });
        }
        matched
    }

    pub fn open_model_modal(&mut self, cx: &mut Context<Self>) {
        self.tab_context_menu = None;
        self.sidebar_chat_menu = None;
        self.approvals.opened = None;
        self.context_popover_opened = None;
        self.details_open = false;
        self.close_slash_palette();
        self.close_settings_silent(cx);
        self.close_usage_modal_silent();
        self.close_book_index_modal_silent(cx);
        self.command_palette.open = false;
        self.command_palette.anim = None;

        self.model_modal.query.clear();
        self.model_modal.provider_filter = None;
        self.model_modal.confirm_disconnect = None;
        self.model_modal_input.update(cx, |ti, cx| ti.clear(cx));
        self.model_modal
            .begin_open(Instant::now(), self.settings.motion);
        self.pending_model_modal_focus = true;

        // Refresh connected providers that don't have a live catalog loaded yet.
        let connected = self.connected_providers_for_modal();
        for provider in connected {
            if provider.needs_key {
                continue;
            }
            let has_live = if provider.connection.is_current(&self.settings, &self.env) {
                !self.models.is_empty()
            } else {
                self.inactive_catalogs
                    .get(&provider.connection)
                    .is_some_and(|m| !m.is_empty())
            };
            if !has_live && !self.catalog_requests.contains_key(&provider.connection) {
                self.refresh_catalog(provider.connection, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn close_model_modal(&mut self, restore_composer: bool, cx: &mut Context<Self>) {
        if self.model_modal.open {
            self.model_modal
                .begin_close(Instant::now(), self.settings.motion);
            self.model_modal.query.clear();
            self.model_modal.confirm_disconnect = None;
            self.model_modal_input.update(cx, |ti, cx| ti.clear(cx));
            self.pending_model_modal_focus = false;
            if restore_composer {
                self.pending_composer_focus = true;
            }
            cx.notify();
        }
    }

    pub(super) fn close_model_modal_silent(&mut self, cx: &mut Context<Self>) {
        self.model_modal.open = false;
        self.model_modal.anim = None;
        self.model_modal.query.clear();
        self.model_modal.confirm_disconnect = None;
        self.model_modal_input.update(cx, |ti, cx| ti.clear(cx));
        self.pending_model_modal_focus = false;
    }

    pub(super) fn refresh_all_connected_catalogs(&mut self, cx: &mut Context<Self>) {
        let connected = self.connected_providers_for_modal();
        for provider in connected {
            if !provider.needs_key {
                self.refresh_catalog(provider.connection, cx);
            }
        }
        let msg = self.settings.language.toast_refreshing_models();
        self.show_toast(msg, None, cx);
        cx.notify();
    }

    pub(super) fn select_model_from_modal(
        &mut self,
        connection: Connection,
        model_id: String,
        cx: &mut Context<Self>,
    ) {
        self.choose_chat_model(connection, Some(model_id), cx);
        self.close_model_modal(true, cx);
    }

    pub(super) fn disconnect_provider(&mut self, connection: &Connection, cx: &mut Context<Self>) {
        if self.model_modal.provider_filter.as_ref() == Some(connection) {
            self.model_modal.provider_filter = None;
        }
        if self.model_modal.confirm_disconnect.as_ref() == Some(connection) {
            self.model_modal.confirm_disconnect = None;
        }

        match connection {
            Connection::ChatGpt => {
                self.sign_out_chatgpt(cx);
            }
            Connection::Local => {
                let label = self.settings.local_runtime.label().to_owned();
                let was_active = self.effective_provider_mode() == ProviderMode::Local;
                self.settings.local_enabled = false;
                self.settings.local_model.clear();
                self.local_loading = false;
                self.local_offline = false;
                self.catalog_requests.remove(&Connection::Local);
                self.inactive_catalogs.remove(&Connection::Local);
                if was_active {
                    self.models.clear();
                    self.settings.model.clear();
                    self.fallback_default_provider_mode(cx);
                }
                self.cancel_prediction();
                self.on_usage_scope_changed();
                self.persist();
                let msg = self.settings.language.provider_toast_disconnected(&label);
                self.show_toast(msg, None, cx);
                cx.notify();
            }
            Connection::Api(id) => {
                if let Some(index) = self.settings.api_profiles.iter().position(|p| &p.id == id) {
                    let base = if self.settings.api_profiles[index].base_url.trim().is_empty() {
                        self.env.api_base_url.clone()
                    } else {
                        self.settings.api_profiles[index].base_url.clone()
                    };
                    let label = self.api_label(&base);
                    let key = self
                        .env
                        .effective_profile_key(&self.settings.api_profiles[index])
                        .to_owned();
                    let old_scope =
                        crate::usage::Scope::for_selection(ProviderMode::ApiKey, &base, &key, None);
                    self.remove_api_profile(index, cx);
                    if let Some(scope) = old_scope {
                        self.usage_cache.remove(&scope);
                        self.persist_usage_cache();
                    }
                    let msg = self.settings.language.provider_toast_disconnected(&label);
                    self.show_toast(msg, None, cx);
                    return;
                }
                if id == &self.settings.api_profile_id {
                    self.disconnect_active_api_profile(cx);
                }
            }
        }
    }

    pub(super) fn disconnect_active_api_profile(&mut self, cx: &mut Context<Self>) {
        let env_only = self.settings.api_key.trim().is_empty()
            && self.settings.api_base_url.trim().is_empty()
            && (!self.env.api_key.trim().is_empty()
                || is_loopback_provider(&self.env.api_base_url));
        if env_only {
            let msg = self.settings.language.provider_env_only_notice();
            self.show_toast(msg, None, cx);
            return;
        }

        let old_id = self.settings.api_profile_id.clone();
        let old_base = self.env.effective_api_base_url(&self.settings).to_owned();
        let old_key = self.env.effective_api_key(&self.settings).to_owned();
        let label = self.api_label(&old_base);
        let old_conn = Connection::Api(old_id);
        let was_active = self.effective_provider_mode() == ProviderMode::ApiKey;
        let old_scope =
            crate::usage::Scope::for_selection(ProviderMode::ApiKey, &old_base, &old_key, None);

        self.catalog_requests.remove(&old_conn);
        self.inactive_catalogs.remove(&old_conn);
        if let Some(scope) = old_scope {
            self.usage_cache.remove(&scope);
            self.persist_usage_cache();
        }

        if !self.settings.api_profiles.is_empty() {
            let next = self.settings.api_profiles.remove(0);
            let next_conn = Connection::Api(next.id.clone());
            self.settings.api_profile_id = next.id;
            self.settings.api_base_url = next.base_url;
            self.settings.api_key = next.api_key;
            self.settings.api_origin = next.api_origin;
            if was_active {
                self.settings.model = next.model;
                self.models = self
                    .inactive_catalogs
                    .remove(&next_conn)
                    .unwrap_or_default();
            } else {
                self.settings.api_model = next.model;
            }
        } else {
            self.settings.api_profile_id = crate::models::new_api_profile_id();
            self.settings.api_base_url.clear();
            self.settings.api_key.clear();
            self.settings.api_origin = None;
            self.settings.api_model.clear();
            if was_active {
                self.models.clear();
                self.settings.model.clear();
                self.fallback_default_provider_mode(cx);
            }
        }

        self.api_base_url_input
            .update(cx, |ti, cx| ti.set_value(&self.settings.api_base_url, cx));
        self.api_key_input
            .update(cx, |ti, cx| ti.set_value(&self.settings.api_key, cx));
        self.settings_ui.cancel_reset();
        self.on_usage_scope_changed();
        self.cancel_prediction();
        self.persist();
        if self.effective_provider_mode() == ProviderMode::ApiKey
            && (!self.env.effective_api_key(&self.settings).is_empty()
                || is_loopback_provider(self.env.effective_api_base_url(&self.settings)))
        {
            self.refresh_models(cx);
        }
        let msg = self.settings.language.provider_toast_disconnected(&label);
        self.show_toast(msg, None, cx);
        cx.notify();
    }

    /// When the active default provider is disconnected, switch default mode to
    /// another connected provider if available, or clear the explicit override.
    pub(super) fn fallback_default_provider_mode(&mut self, cx: &mut Context<Self>) {
        if self.settings.chatgpt_auth.is_signed_in() {
            Connection::ChatGpt.activate(&mut self.settings, &self.env);
            self.models = self
                .inactive_catalogs
                .remove(&Connection::ChatGpt)
                .unwrap_or_default();
            if self.models.is_empty() {
                self.refresh_models(cx);
            }
        } else if !self.env.effective_api_key(&self.settings).is_empty()
            || is_loopback_provider(self.env.effective_api_base_url(&self.settings))
        {
            let conn = Connection::Api(self.settings.api_profile_id.clone());
            conn.activate(&mut self.settings, &self.env);
            self.models = self.inactive_catalogs.remove(&conn).unwrap_or_default();
            if self.models.is_empty() {
                self.refresh_models(cx);
            }
        } else if let Some(first) = self.settings.api_profiles.first().cloned() {
            let conn = Connection::Api(first.id);
            conn.activate(&mut self.settings, &self.env);
            self.models = self.inactive_catalogs.remove(&conn).unwrap_or_default();
            if self.models.is_empty() {
                self.refresh_models(cx);
            }
        } else if self.settings.local_enabled {
            Connection::Local.activate(&mut self.settings, &self.env);
            self.models = self
                .inactive_catalogs
                .remove(&Connection::Local)
                .unwrap_or_default();
            if self.models.is_empty() {
                self.refresh_models(cx);
            }
        } else {
            self.settings.provider_mode = None;
        }
    }

    fn modal_effort_choices(&self) -> Vec<String> {
        let selection = self.model_selection();
        if let Some(meta) = selection.metadata(self.chat_models()) {
            if meta.reasoning == Some(false) {
                return Vec::new();
            }
            if !meta.efforts.is_empty() {
                let mut opts = vec![String::new()];
                for e in &meta.efforts {
                    if !opts.iter().any(|existing| existing == e) {
                        opts.push(e.clone());
                    }
                }
                return opts;
            }
        }
        let current = self.effective_reasoning_effort();
        let mut opts: Vec<String> = FALLBACK_EFFORTS.iter().map(|&s| s.to_owned()).collect();
        if !current.is_empty()
            && EFFORT_OPTIONS.contains(&current.as_str())
            && !opts.iter().any(|e| e == &current)
        {
            opts.push(current);
        }
        opts
    }

    pub fn render_model_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme();
        let text = self.settings.language;
        let bw = theme.border_width();
        let modal_fill = theme.composer_card_bg();
        let caret = self.caret_on();
        let interactive = self.model_modal.open;
        let raw_p = self
            .model_modal
            .progress(Instant::now(), self.settings.motion);
        let (p, rise) = reveal(raw_p);
        let travel = self.settings.motion.travel(14.0, 4.0);

        let providers = self.connected_providers_for_modal();
        let active_filter = self
            .model_modal
            .provider_filter
            .as_ref()
            .filter(|f| providers.iter().any(|p| &p.connection == *f));
        let entries = self.filtered_model_modal_entries(&providers);
        let total_models = entries.len();
        if self.model_modal.selected >= total_models && total_models > 0 {
            self.model_modal.selected = total_models - 1;
        }
        let mut selected_scroll_child: Option<usize> = None;
        let mut list_child_count = 0usize;

        let active_conn = self.chat_provider();
        let active_model = self.effective_model().to_owned();
        let active_effort = self
            .chat_pick()
            .map_or(self.settings.reasoning_effort.as_str(), |p| {
                p.effort.as_str()
            })
            .trim()
            .to_owned();
        let has_chat_override = self.chat_pick().is_some();
        let effort_choices = self.modal_effort_choices();
        let is_searching = !self.model_modal.query.trim().is_empty();

        let search_fp = ease_glide(self.model_modal_search_focus_anim);
        let search_view = if interactive {
            self.model_modal_input.update(cx, |ti, cx| {
                ti.render_styled(theme, window, cx, px(30.0), typography::SM, caret)
                    .into_any_element()
            })
        } else {
            static_input_preview(&self.model_modal_input, px(30.0), typography::SM, theme, cx)
        };

        let hp_close = self.hover_p("mm:close", HOVER_ICON, cx);
        let hp_refresh = self.hover_p("mm:refresh", HOVER_ICON, cx);
        let hp_providers = self.hover_p("mm:providers", HOVER_CONTROL, cx);
        let hp_search_clear = self.hover_p("mm:search-clear", HOVER_ICON, cx);
        let hp_reset = self.hover_p("mm:reset-default", HOVER_CONTROL, cx);

        let subtitle = if providers.is_empty() {
            text.model_modal_no_providers().to_owned()
        } else {
            text.model_modal_subtitle(total_models, providers.len())
        };

        let kbd_hint = |key: &str| {
            div()
                .flex_shrink_0()
                .px_1p5()
                .py_0p5()
                .rounded(radius::XS)
                .bg(with_alpha(theme.surface_2, 0.85))
                .font_family(FONT_MONO)
                .text_size(typography::MICRO)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted)
                .child(key.to_owned())
        };

        // Build provider filter pills when at least one provider is connected.
        let mut filter_strip = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1p5()
            .flex_shrink_0();
        if !providers.is_empty() {
            let all_selected = active_filter.is_none();
            let hp_all = if all_selected {
                0.0
            } else {
                self.hover_p("mm:filter:all", HOVER_CONTROL, cx)
            };
            filter_strip = filter_strip.child(
                div()
                    .id("mm-filter-all")
                    .role(Role::Button)
                    .when(interactive, |el| el.cursor_pointer())
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2p5()
                    .py_1()
                    .rounded(radius::MD)
                    .border(px(bw))
                    .border_color(if all_selected {
                        theme.subtle_inner_border(0.75)
                    } else {
                        hover_mix(
                            gpui::rgba(0x00000000),
                            theme.subtle_inner_border(0.45),
                            hp_all,
                        )
                    })
                    .bg(if all_selected {
                        theme.accent_soft
                    } else {
                        hover_mix(gpui::rgba(0x00000000), theme.surface_2, hp_all)
                    })
                    .text_size(typography::CAPTION)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if all_selected {
                        theme.accent_ink
                    } else {
                        hover_mix(theme.muted, theme.fg, hp_all)
                    })
                    .on_hover(cx.listener(|this, h: &bool, _, cx| {
                        this.set_hover("mm:filter:all", *h, cx);
                    }))
                    .when(interactive, |el| {
                        el.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.model_modal.provider_filter = None;
                                this.model_modal.selected = 0;
                                this.model_modal.scroll.set_offset(point(px(0.0), px(0.0)));
                                cx.notify();
                            }),
                        )
                    })
                    .child(text.model_modal_all_providers()),
            );

            for (idx, provider) in providers.iter().enumerate() {
                let selected = active_filter == Some(&provider.connection);
                let hover_key = format!("mm:filter:{idx}");
                let hp = if selected {
                    0.0
                } else {
                    self.hover_p(&hover_key, HOVER_CONTROL, cx)
                };
                let conn_click = provider.connection.clone();
                let hk_hover = hover_key.clone();
                let dot_color = if provider.needs_key {
                    theme.danger
                } else {
                    theme.accent
                };
                filter_strip = filter_strip.child(
                    div()
                        .id(("mm-filter-provider", idx))
                        .role(Role::Button)
                        .when(interactive, |el| el.cursor_pointer())
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .px_2p5()
                        .py_1()
                        .rounded(radius::MD)
                        .border(px(bw))
                        .border_color(if selected {
                            theme.subtle_inner_border(0.75)
                        } else {
                            hover_mix(gpui::rgba(0x00000000), theme.subtle_inner_border(0.45), hp)
                        })
                        .bg(if selected {
                            theme.accent_soft
                        } else {
                            hover_mix(gpui::rgba(0x00000000), theme.surface_2, hp)
                        })
                        .text_size(typography::CAPTION)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if selected {
                            theme.accent_ink
                        } else {
                            hover_mix(theme.muted, theme.fg, hp)
                        })
                        .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                            this.set_hover(&hk_hover, *h, cx);
                        }))
                        .when(interactive, |el| {
                            el.on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if this.model_modal.provider_filter.as_ref()
                                        == Some(&conn_click)
                                    {
                                        this.model_modal.provider_filter = None;
                                    } else {
                                        this.model_modal.provider_filter = Some(conn_click.clone());
                                    }
                                    this.model_modal.selected = 0;
                                    this.model_modal.scroll.set_offset(point(px(0.0), px(0.0)));
                                    cx.notify();
                                }),
                            )
                        })
                        .child(div().size(px(6.0)).rounded_full().bg(dot_color))
                        .child(provider.label.clone()),
                );
            }
        }

        // Build scrollable body: either empty states, flat ranked search list, or grouped by provider.
        let mut body_list = div()
            .id("model-modal-list")
            .track_scroll(&self.model_modal.scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1()
            .pr_1();

        if providers.is_empty() {
            let hp_connect = self.hover_p("mm:connect-empty", HOVER_CONTROL, cx);
            body_list = body_list.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2p5()
                    .py_8()
                    .px_4()
                    .child(
                        div()
                            .size(px(36.0))
                            .rounded(radius::MD)
                            .border(px(bw))
                            .border_color(theme.subtle_inner_border(0.0))
                            .bg(theme.surface_2)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                svg()
                                    .path("icons/key.svg")
                                    .size(px(16.0))
                                    .text_color(theme.accent_ink),
                            ),
                    )
                    .child(
                        div()
                            .text_size(typography::MD)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg)
                            .child(text.model_modal_no_providers()),
                    )
                    .child(
                        div()
                            .max_w(px(360.0))
                            .text_center()
                            .text_size(typography::SM)
                            .line_height(typography::LEADING_SNUG)
                            .text_color(theme.muted)
                            .child(text.model_modal_no_providers_hint()),
                    )
                    .child(
                        div()
                            .id("mm-connect-provider-empty")
                            .role(Role::Button)
                            .when(interactive, |el| el.cursor_pointer())
                            .mt_1()
                            .px_4()
                            .py_2()
                            .rounded(radius::MD)
                            .bg(hover_mix(theme.accent, theme.accent_hover, hp_connect))
                            .shadow(theme.shadow_cta())
                            .text_size(typography::SM)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.on_accent)
                            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                this.set_hover("mm:connect-empty", *h, cx);
                            }))
                            .when(interactive, |el| {
                                el.on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.close_model_modal(false, cx);
                                        this.open_settings(Some(SettingsTab::Providers), cx);
                                    }),
                                )
                            })
                            .child(text.model_modal_connect_provider()),
                    ),
            );
        } else if is_searching && entries.is_empty() {
            let hp_clear = self.hover_p("mm:clear-empty", HOVER_CONTROL, cx);
            body_list = body_list.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .py_8()
                    .child(
                        div()
                            .text_size(typography::MD)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted)
                            .child(text.model_modal_no_matches()),
                    )
                    .child(
                        div()
                            .id("mm-clear-search-empty")
                            .role(Role::Button)
                            .when(interactive, |el| el.cursor_pointer())
                            .px_3()
                            .py_1()
                            .rounded(radius::MD)
                            .border(px(bw))
                            .border_color(theme.subtle_inner_border(hp_clear))
                            .bg(hover_mix(theme.surface, theme.surface_2, hp_clear))
                            .text_size(typography::SM)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.fg)
                            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                this.set_hover("mm:clear-empty", *h, cx);
                            }))
                            .when(interactive, |el| {
                                el.on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.model_modal.query.clear();
                                        this.model_modal.selected = 0;
                                        this.model_modal_input.update(cx, |ti, cx| ti.clear(cx));
                                        cx.notify();
                                    }),
                                )
                            })
                            .child(text.model_modal_clear_search()),
                    ),
            );
        } else if !is_searching {
            // Grouped view by connected provider (with per-provider Disconnect / Sign out controls)
            let visible_providers: Vec<&ConnectedProviderInfo> = providers
                .iter()
                .filter(|p| active_filter.is_none_or(|f| &p.connection == f))
                .collect();
            let mut global_row_idx = 0usize;

            for (p_idx, provider) in visible_providers.iter().enumerate() {
                let confirming =
                    self.model_modal.confirm_disconnect.as_ref() == Some(&provider.connection);
                let header_el = self.render_model_modal_provider_header(
                    provider,
                    p_idx,
                    confirming,
                    interactive,
                    theme,
                    cx,
                );
                body_list = body_list.child(div().when(p_idx > 0, |el| el.mt_2()).child(header_el));
                list_child_count += 1;

                let group_entries: Vec<(usize, &ModelModalEntry)> = entries
                    .iter()
                    .filter(|e| e.connection == provider.connection)
                    .map(|e| {
                        let idx = global_row_idx;
                        global_row_idx += 1;
                        (idx, e)
                    })
                    .collect();

                if group_entries.is_empty() {
                    let empty_msg = if provider.loading {
                        text.model_modal_loading()
                    } else if provider.is_local {
                        self.local_status().unwrap_or_else(|| text.local_empty())
                    } else if provider.needs_key {
                        text.provider_key_unbound()
                    } else {
                        text.model_modal_no_listed()
                    };
                    body_list = body_list.child(
                        div()
                            .px_3()
                            .py_2()
                            .text_size(typography::SM)
                            .text_color(if provider.needs_key {
                                theme.danger
                            } else {
                                theme.muted
                            })
                            .child(empty_msg),
                    );
                    list_child_count += 1;
                } else {
                    for (row_idx, entry) in group_entries {
                        if row_idx == self.model_modal.selected {
                            selected_scroll_child = Some(list_child_count);
                        }
                        body_list = body_list.child(self.render_model_modal_row(
                            entry,
                            row_idx,
                            row_idx == self.model_modal.selected,
                            entry.connection == active_conn
                                && entry.model_id == active_model
                                && !entry.is_custom,
                            false,
                            interactive,
                            theme,
                            cx,
                        ));
                        list_child_count += 1;
                    }
                }
            }
        } else {
            // Flat search results across connected providers (showing provider badge on each row)
            for (row_idx, entry) in entries.iter().enumerate() {
                if row_idx == self.model_modal.selected {
                    selected_scroll_child = Some(list_child_count);
                }
                body_list = body_list.child(self.render_model_modal_row(
                    entry,
                    row_idx,
                    row_idx == self.model_modal.selected,
                    entry.connection == active_conn
                        && entry.model_id == active_model
                        && !entry.is_custom,
                    true,
                    interactive,
                    theme,
                    cx,
                ));
                list_child_count += 1;
            }
        }

        if self.model_modal.reveal_selection
            && let Some(scroll_idx) = selected_scroll_child
        {
            self.model_modal.reveal_selection = false;
            self.model_modal.scroll.scroll_to_item(scroll_idx);
        }

        // Reasoning effort footer strip
        let effort_row = (!effort_choices.is_empty()).then(|| {
            let mut pills = div().flex().flex_wrap().items_center().gap_1();
            for (idx, val) in effort_choices.iter().enumerate() {
                let selected = active_effort.eq_ignore_ascii_case(val)
                    || (val.is_empty()
                        && (active_effort.is_empty()
                            || active_effort.eq_ignore_ascii_case("auto")));
                let hover_key = format!("mm:effort:{idx}");
                let hp = if selected {
                    0.0
                } else {
                    self.hover_p(&hover_key, HOVER_CONTROL, cx)
                };
                let label = if val.is_empty() {
                    text.reasoning_auto()
                } else {
                    text.reasoning_effort_label(val)
                };
                let val_click = val.clone();
                let hk_hover = hover_key.clone();
                pills = pills.child(
                    div()
                        .id(("mm-effort", idx))
                        .role(Role::Button)
                        .when(interactive, |el| el.cursor_pointer())
                        .px_2()
                        .py_0p5()
                        .rounded(radius::SM)
                        .border(px(bw))
                        .border_color(if selected {
                            theme.subtle_inner_border(0.75)
                        } else {
                            hover_mix(gpui::rgba(0x00000000), theme.subtle_inner_border(0.4), hp)
                        })
                        .bg(if selected {
                            theme.accent_soft
                        } else {
                            hover_mix(gpui::rgba(0x00000000), theme.surface_2, hp)
                        })
                        .text_size(typography::CAPTION)
                        .font_weight(if selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if selected {
                            theme.accent_ink
                        } else {
                            hover_mix(theme.muted, theme.fg, hp)
                        })
                        .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                            this.set_hover(&hk_hover, *h, cx);
                        }))
                        .when(interactive, |el| {
                            el.on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.set_chat_effort(&val_click, cx);
                                }),
                            )
                        })
                        .child(label),
                );
            }
            pills
        });

        div()
            .id("model-modal-backdrop")
            .absolute()
            .top(px(TITLEBAR_HEIGHT))
            .left_0()
            .right_0()
            .bottom_0()
            .when(interactive, |el| el.occlude())
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .bg(modal_scrim(theme.overlay, p))
            .when(interactive, |el| {
                el.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_model_modal(true, cx);
                    }),
                )
            })
            .child(
                // Concentric outer glass bezel (matches Approval Modal & Composer)
                div()
                    .id("model-modal-bezel")
                    .mt(px(rise * travel))
                    .opacity(p)
                    .when(interactive, |el| {
                        el.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    })
                    .flex()
                    .flex_col()
                    .w(px(580.0))
                    .max_w(relative(0.92))
                    .h(
                        (window.viewport_size().height - px(TITLEBAR_HEIGHT + 56.0))
                            .max(px(320.0))
                            .min(px(620.0)),
                    )
                    .p(spacing::XS)
                    .rounded(radius::COMPOSER_OUTER)
                    .border(px(bw))
                    .border_color(theme.composer_bezel_border(0.0))
                    .bg(theme.composer_bezel_bg())
                    .shadow(scale_shadows(&theme.shadow_lg(), p))
                    .child(
                        div()
                            .id("model-modal")
                            .relative()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .gap_3()
                            .rounded(radius::COMPOSER_INNER)
                            .border(px(bw))
                            .border_color(theme.composer_card_border(0.0))
                            .bg(modal_fill)
                            .shadow(theme.shadow_glass_card())
                            .overflow_hidden()
                            .p_5()
                            // Subtle 1px curved inner top glass sheen (matches composer & approval)
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .rounded(radius::COMPOSER_INNER - px(bw))
                                    .shadow(theme.shadow_glass_top_sheen(0.0)),
                            )
                            // Header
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
                                                    .bg(theme.surface_2)
                                                    .child(
                                                        svg()
                                                            .path("utter-swirl.svg")
                                                            .size(px(15.0))
                                                            .text_color(theme.accent_ink),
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
                                                            .child(text.model_modal_title()),
                                                    )
                                                    .child(
                                                        div()
                                                            .truncate()
                                                            .text_size(typography::CAPTION)
                                                            .text_color(theme.muted)
                                                            .child(subtitle),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .flex_shrink_0()
                                            .when(!providers.is_empty(), |el| {
                                                el.child(
                                                    div()
                                                        .id("model-modal-refresh")
                                                        .role(Role::Button)
                                                        .modal_hint(text.refresh_models(), cx)
                                                        .when(interactive, |el| {
                                                            el.cursor_pointer()
                                                        })
                                                        .flex()
                                                        .size(px(28.0))
                                                        .items_center()
                                                        .justify_center()
                                                        .rounded(radius::SM)
                                                        .border(px(bw))
                                                        .border_color(hover_mix(
                                                            gpui::rgba(0x00000000),
                                                            theme.subtle_inner_border(0.5),
                                                            hp_refresh,
                                                        ))
                                                        .bg(hover_mix(
                                                            gpui::rgba(0x00000000),
                                                            theme.surface_2,
                                                            hp_refresh,
                                                        ))
                                                        .on_hover(cx.listener(
                                                            |this, h: &bool, _, cx| {
                                                                this.set_hover(
                                                                    "mm:refresh",
                                                                    *h,
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                        .when(interactive, |el| {
                                                            el.on_mouse_down(
                                                                MouseButton::Left,
                                                                cx.listener(|this, _, _, cx| {
                                                                    cx.stop_propagation();
                                                                    this.refresh_all_connected_catalogs(cx);
                                                                }),
                                                            )
                                                        })
                                                        .child(
                                                            svg()
                                                                .path("icons/regenerate.svg")
                                                                .size(px(13.0))
                                                                .text_color(hover_mix(
                                                                    theme.muted,
                                                                    theme.fg,
                                                                    hp_refresh,
                                                                )),
                                                        ),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .id("model-modal-manage-providers")
                                                    .role(Role::Button)
                                                    .when(interactive, |el| el.cursor_pointer())
                                                    .flex()
                                                    .items_center()
                                                    .gap_1()
                                                    .h(px(28.0))
                                                    .px_2p5()
                                                    .rounded(radius::SM)
                                                    .border(px(bw))
                                                    .border_color(theme.subtle_inner_border(
                                                        hp_providers * 0.6,
                                                    ))
                                                    .bg(hover_mix(
                                                        theme.surface,
                                                        theme.surface_2,
                                                        hp_providers,
                                                    ))
                                                    .text_size(typography::CAPTION)
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(hover_mix(
                                                        theme.muted,
                                                        theme.fg,
                                                        0.55 + 0.45 * hp_providers,
                                                    ))
                                                    .on_hover(cx.listener(
                                                        |this, h: &bool, _, cx| {
                                                            this.set_hover("mm:providers", *h, cx);
                                                        },
                                                    ))
                                                    .when(interactive, |el| {
                                                        el.on_mouse_down(
                                                            MouseButton::Left,
                                                            cx.listener(|this, _, _, cx| {
                                                                cx.stop_propagation();
                                                                this.close_model_modal(false, cx);
                                                                this.open_settings(
                                                                    Some(SettingsTab::Providers),
                                                                    cx,
                                                                );
                                                            }),
                                                        )
                                                    })
                                                    .child(
                                                        svg()
                                                            .path("icons/settings.svg")
                                                            .size(px(12.0))
                                                            .text_color(hover_mix(
                                                                theme.muted,
                                                                theme.fg,
                                                                0.55 + 0.45 * hp_providers,
                                                            )),
                                                    )
                                                    .child(text.model_modal_manage_providers()),
                                            )
                                            .child(
                                                div()
                                                    .id("model-modal-close")
                                                    .role(Role::Button)
                                                    .modal_hint(text.close_panel(), cx)
                                                    .when(interactive, |el| el.cursor_pointer())
                                                    .flex()
                                                    .size(px(28.0))
                                                    .items_center()
                                                    .justify_center()
                                                    .rounded(radius::SM)
                                                    .border(px(bw))
                                                    .border_color(hover_mix(
                                                        gpui::rgba(0x00000000),
                                                        theme.subtle_inner_border(0.5),
                                                        hp_close,
                                                    ))
                                                    .bg(hover_mix(
                                                        gpui::rgba(0x00000000),
                                                        theme.surface_2,
                                                        hp_close,
                                                    ))
                                                    .on_hover(cx.listener(
                                                        |this, h: &bool, _, cx| {
                                                            this.set_hover("mm:close", *h, cx);
                                                        },
                                                    ))
                                                    .when(interactive, |el| {
                                                        el.on_mouse_down(
                                                            MouseButton::Left,
                                                            cx.listener(|this, _, _, cx| {
                                                                cx.stop_propagation();
                                                                this.close_model_modal(true, cx);
                                                            }),
                                                        )
                                                    })
                                                    .child(
                                                        svg()
                                                            .path("icons/close.svg")
                                                            .size(px(13.0))
                                                            .text_color(hover_mix(
                                                                theme.muted,
                                                                theme.fg,
                                                                hp_close,
                                                            )),
                                                    ),
                                            ),
                                    ),
                            )
                            // Search bar
                            .when(!providers.is_empty(), |el| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .px_2p5()
                                        .py_1()
                                        .rounded(radius::MD)
                                        .border(px(bw))
                                        .border_color(hover_mix(
                                            theme.subtle_inner_border(0.15),
                                            theme.accent,
                                            search_fp * 0.7,
                                        ))
                                        .bg(theme.focus_fill(theme.code_bg, search_fp))
                                        .child(
                                            svg()
                                                .path("icons/search.svg")
                                                .size(px(14.0))
                                                .flex_shrink_0()
                                                .text_color(hover_mix(
                                                    theme.muted,
                                                    theme.accent_ink,
                                                    search_fp,
                                                )),
                                        )
                                        .child(div().flex_1().min_w_0().child(search_view))
                                        .when(is_searching, |row| {
                                            row.child(
                                                div()
                                                    .id("model-modal-search-clear")
                                                    .role(Role::Button)
                                                    .modal_hint(text.model_modal_clear_search(), cx)
                                                    .when(interactive, |el| el.cursor_pointer())
                                                    .flex()
                                                    .size(px(22.0))
                                                    .flex_shrink_0()
                                                    .items_center()
                                                    .justify_center()
                                                    .rounded(radius::SM)
                                                    .bg(hover_mix(
                                                        gpui::rgba(0x00000000),
                                                        theme.surface_2,
                                                        hp_search_clear,
                                                    ))
                                                    .on_hover(cx.listener(
                                                        |this, h: &bool, _, cx| {
                                                            this.set_hover(
                                                                "mm:search-clear",
                                                                *h,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                    .when(interactive, |el| {
                                                        el.on_mouse_down(
                                                            MouseButton::Left,
                                                            cx.listener(|this, _, _, cx| {
                                                                cx.stop_propagation();
                                                                this.model_modal.query.clear();
                                                                this.model_modal.selected = 0;
                                                                this.model_modal_input.update(
                                                                    cx,
                                                                    |ti, cx| ti.clear(cx),
                                                                );
                                                                cx.notify();
                                                            }),
                                                        )
                                                    })
                                                    .child(
                                                        svg()
                                                            .path("icons/close.svg")
                                                            .size(px(11.0))
                                                            .text_color(hover_mix(
                                                                theme.muted,
                                                                theme.fg,
                                                                hp_search_clear,
                                                            )),
                                                    ),
                                            )
                                        }),
                                )
                            })
                            // Connected provider filter pills
                            .when(providers.len() > 1, |el| el.child(filter_strip))
                            // Scrollable model list
                            .child(body_list)
                            // Footer: reasoning effort selector + reset override + shortcuts
                            .when(!providers.is_empty(), |el| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .pt_2p5()
                                        .border_t(px(bw))
                                        .border_color(theme.subtle_inner_border(0.0))
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .child(
                                            div()
                                                .flex()
                                                .flex_wrap()
                                                .items_center()
                                                .gap_1p5()
                                                .when_some(effort_row, |row, pills| {
                                                    row.child(
                                                        div()
                                                            .text_size(typography::CAPTION)
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(theme.muted)
                                                            .child(text.reasoning_effort()),
                                                    )
                                                    .child(pills)
                                                }),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .when(has_chat_override, |row| {
                                                    row.child(
                                                        div()
                                                            .id("model-modal-reset-default")
                                                            .role(Role::Button)
                                                            .when(interactive, |el| {
                                                                el.cursor_pointer()
                                                            })
                                                            .px_2()
                                                            .py_0p5()
                                                            .rounded(radius::SM)
                                                            .bg(hover_mix(
                                                                gpui::rgba(0x00000000),
                                                                theme.surface_2,
                                                                hp_reset,
                                                            ))
                                                            .text_size(typography::CAPTION)
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(hover_mix(
                                                                theme.muted,
                                                                theme.accent_ink,
                                                                hp_reset,
                                                            ))
                                                            .on_hover(cx.listener(
                                                                |this, h: &bool, _, cx| {
                                                                    this.set_hover(
                                                                        "mm:reset-default",
                                                                        *h,
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                            .when(interactive, |el| {
                                                                el.on_mouse_down(
                                                                    MouseButton::Left,
                                                                    cx.listener(|this, _, _, cx| {
                                                                        cx.stop_propagation();
                                                                        this.set_chat_pick(None, cx);
                                                                    }),
                                                                )
                                                            })
                                                            .child(
                                                                text.settings_session_override_reset(),
                                                            ),
                                                    )
                                                })
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap_1()
                                                        .child(kbd_hint("↑↓"))
                                                        .child(kbd_hint("↵"))
                                                        .child(kbd_hint("Esc")),
                                                ),
                                        ),
                                )
                            }),
                    ),
            )
    }

    fn render_model_modal_provider_header(
        &self,
        provider: &ConnectedProviderInfo,
        idx: usize,
        confirming: bool,
        interactive: bool,
        theme: UtterTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = self.settings.language;
        let bw = theme.border_width();
        let icon_path = if provider.is_chatgpt {
            "icons/sparkles.svg"
        } else if provider.is_local {
            "icons/monitor.svg"
        } else {
            "icons/key.svg"
        };

        let right_controls: AnyElement = if provider.env_only {
            div()
                .flex_shrink_0()
                .px_2()
                .py_0p5()
                .rounded(radius::XS)
                .bg(theme.surface_2)
                .font_family(FONT_MONO)
                .text_size(typography::MICRO)
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.muted)
                .child(text.provider_env_only_badge())
                .into_any_element()
        } else if confirming {
            let hk_yes = format!("mm:disc-yes:{idx}");
            let hk_no = format!("mm:disc-no:{idx}");
            let hp_yes = self.hover_p(&hk_yes, HOVER_CONTROL, cx);
            let hp_no = self.hover_p(&hk_no, HOVER_CONTROL, cx);
            let conn_yes = provider.connection.clone();
            let hk_yes_hover = hk_yes.clone();
            let hk_no_hover = hk_no.clone();
            let action_label = if provider.is_chatgpt {
                text.chatgpt_sign_out_btn()
            } else {
                text.provider_disconnect()
            };
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .flex_shrink_0()
                .child(
                    div()
                        .text_size(typography::CAPTION)
                        .text_color(theme.danger)
                        .child(text.provider_disconnect_confirm(&provider.label)),
                )
                .child(
                    div()
                        .id(("mm-disc-yes", idx))
                        .role(Role::Button)
                        .when(interactive, |el| el.cursor_pointer())
                        .px_2()
                        .py_0p5()
                        .rounded(radius::SM)
                        .border(px(bw))
                        .border_color(hover_mix(
                            theme.subtle_inner_border(0.35),
                            theme.danger,
                            hp_yes * 0.5,
                        ))
                        .bg(hover_mix(
                            with_alpha(theme.danger, 0.12).into(),
                            with_alpha(theme.danger, 0.22).into(),
                            hp_yes,
                        ))
                        .text_size(typography::CAPTION)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.danger)
                        .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                            this.set_hover(&hk_yes_hover, *h, cx);
                        }))
                        .when(interactive, |el| {
                            el.on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.disconnect_provider(&conn_yes, cx);
                                }),
                            )
                        })
                        .child(action_label),
                )
                .child(
                    div()
                        .id(("mm-disc-no", idx))
                        .role(Role::Button)
                        .when(interactive, |el| el.cursor_pointer())
                        .px_2()
                        .py_0p5()
                        .rounded(radius::SM)
                        .bg(hover_mix(gpui::rgba(0x00000000), theme.surface_2, hp_no))
                        .text_size(typography::CAPTION)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hover_mix(theme.muted, theme.fg, hp_no))
                        .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                            this.set_hover(&hk_no_hover, *h, cx);
                        }))
                        .when(interactive, |el| {
                            el.on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.model_modal.confirm_disconnect = None;
                                    cx.notify();
                                }),
                            )
                        })
                        .child(text.cancel()),
                )
                .into_any_element()
        } else {
            let hk = format!("mm:disc:{idx}");
            let hp = self.hover_p(&hk, HOVER_CONTROL, cx);
            let conn = provider.connection.clone();
            let hk_hover = hk.clone();
            let label = if provider.is_chatgpt {
                text.chatgpt_sign_out_btn()
            } else {
                text.provider_disconnect()
            };
            div()
                .id(("mm-disc", idx))
                .role(Role::Button)
                .when(interactive, |el| el.cursor_pointer())
                .flex_shrink_0()
                .px_2()
                .py_0p5()
                .rounded(radius::SM)
                .bg(hover_mix(
                    gpui::rgba(0x00000000),
                    with_alpha(theme.danger, 0.12).into(),
                    hp,
                ))
                .text_size(typography::CAPTION)
                .font_weight(FontWeight::MEDIUM)
                .text_color(hover_mix(theme.muted, theme.danger, hp))
                .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                    this.set_hover(&hk_hover, *h, cx);
                }))
                .when(interactive, |el| {
                    el.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.model_modal.confirm_disconnect = Some(conn.clone());
                            cx.notify();
                        }),
                    )
                })
                .child(label)
                .into_any_element()
        };

        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2()
            .py_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .min_w_0()
                    .flex_1()
                    .child(
                        svg()
                            .path(icon_path)
                            .size(px(12.0))
                            .flex_shrink_0()
                            .text_color(theme.accent_ink),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(typography::CAPTION)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg)
                            .child(provider.label.clone()),
                    )
                    .when_some(provider.detail.as_ref(), |row, detail| {
                        row.child(
                            div()
                                .truncate()
                                .text_size(typography::CAPTION)
                                .text_color(theme.muted)
                                .child(detail.clone()),
                        )
                    })
                    .when(provider.loading, |row| {
                        row.child(
                            div()
                                .flex_shrink_0()
                                .text_size(typography::MICRO)
                                .text_color(theme.muted)
                                .child(text.model_modal_loading()),
                        )
                    }),
            )
            .child(right_controls)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_model_modal_row(
        &self,
        entry: &ModelModalEntry,
        row_idx: usize,
        keyboard_selected: bool,
        is_active: bool,
        show_provider_badge: bool,
        interactive: bool,
        theme: UtterTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = self.settings.language;
        let bw = theme.border_width();
        let hover_key = format!("mm:row:{row_idx}");
        let hp = self.hover_p(&hover_key, HOVER_CONTROL, cx);
        let hk_hover = hover_key.clone();
        let conn = entry.connection.clone();
        let model_id = entry.model_id.clone();

        let base_bg = if is_active {
            theme.accent_soft
        } else if keyboard_selected {
            theme.surface_2
        } else {
            gpui::rgba(0x00000000)
        };
        let row_bg = hover_mix(
            base_bg,
            if is_active {
                theme.accent_soft
            } else {
                theme.surface_2
            },
            hp,
        );

        let title_text = if entry.is_custom {
            text.model_modal_use_custom(&entry.model_id, &entry.provider_label)
        } else {
            entry.model_id.clone()
        };

        div()
            .id(("mm-row", row_idx))
            .role(Role::Button)
            .when(interactive, |el| el.cursor_pointer())
            .flex()
            .items_center()
            .justify_between()
            .gap_2p5()
            .px_2p5()
            .py_2()
            .rounded(radius::MD)
            .border(px(bw))
            .border_color(if is_active || keyboard_selected {
                theme.subtle_inner_border(if is_active { 0.65 } else { 0.35 })
            } else {
                hover_mix(gpui::rgba(0x00000000), theme.subtle_inner_border(0.25), hp)
            })
            .bg(row_bg)
            .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                if *h {
                    this.model_modal.selected = row_idx;
                }
                this.set_hover(&hk_hover, *h, cx);
            }))
            .when(interactive, |el| {
                el.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.select_model_from_modal(conn.clone(), model_id.clone(), cx);
                    }),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .size(px(14.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(is_active, |el| {
                                el.child(
                                    svg()
                                        .path("icons/check.svg")
                                        .size(px(12.5))
                                        .text_color(theme.accent_ink),
                                )
                            })
                            .when(!is_active && entry.is_custom, |el| {
                                el.child(
                                    svg()
                                        .path("icons/plus.svg")
                                        .size(px(12.0))
                                        .text_color(theme.accent_ink),
                                )
                            }),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .items_baseline()
                            .gap_2()
                            .child(
                                div()
                                    .truncate()
                                    .when(!entry.is_custom, |el| el.font_family(FONT_MONO))
                                    .text_size(typography::SM)
                                    .font_weight(if is_active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(if is_active {
                                        theme.accent_ink
                                    } else {
                                        theme.fg
                                    })
                                    .child(title_text),
                            )
                            .when_some(entry.display_name.as_ref(), |row, name| {
                                row.child(
                                    div()
                                        .truncate()
                                        .text_size(typography::CAPTION)
                                        .text_color(theme.muted)
                                        .child(name.clone()),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .flex_shrink_0()
                    .when(entry.is_custom, |row| {
                        row.child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded(radius::XS)
                                .bg(theme.surface_2)
                                .font_family(FONT_MONO)
                                .text_size(typography::MICRO)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.muted)
                                .child(text.model_modal_custom_badge()),
                        )
                    })
                    .when(entry.reasoning == Some(true), |row| {
                        row.child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded(radius::XS)
                                .bg(with_alpha(theme.accent_soft, 0.7))
                                .text_size(typography::MICRO)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.accent_ink)
                                .child(text.model_modal_reasoning_badge()),
                        )
                    })
                    .when_some(entry.context_window, |row, limit| {
                        row.child(
                            div()
                                .font_family(FONT_MONO)
                                .text_size(typography::CAPTION)
                                .text_color(theme.muted)
                                .child(crate::usage::format_compact_tokens(limit)),
                        )
                    })
                    .when(show_provider_badge, |row| {
                        row.child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded(radius::XS)
                                .bg(theme.surface_2)
                                .text_size(typography::MICRO)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.muted)
                                .child(entry.provider_label.clone()),
                        )
                    }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{ModelModalEntry, filter_model_entries, score_model_entry};
    use crate::provider::Connection;

    fn entry(conn: Connection, provider: &str, id: &str, name: Option<&str>) -> ModelModalEntry {
        ModelModalEntry {
            connection: conn,
            provider_label: provider.to_owned(),
            model_id: id.to_owned(),
            display_name: name.map(str::to_owned),
            context_window: Some(128_000),
            reasoning: Some(true),
            is_custom: false,
        }
    }

    #[test]
    fn filter_ranks_exact_and_prefix_matches_and_filters_by_provider() {
        let openai = Connection::Api("oa".into());
        let anthropic = Connection::Api("an".into());
        let rows = vec![
            entry(
                openai.clone(),
                "OpenAI",
                "gpt-5.4-mini",
                Some("GPT-5.4 mini"),
            ),
            entry(openai.clone(), "OpenAI", "gpt-5.4", Some("GPT-5.4")),
            entry(
                anthropic.clone(),
                "Anthropic",
                "claude-sonnet-4-5",
                Some("Claude Sonnet 4.5"),
            ),
            entry(
                Connection::ChatGpt,
                "ChatGPT plan",
                "gpt-6.2-sol",
                Some("GPT-6.2 Sol"),
            ),
        ];

        let exact = filter_model_entries(rows.clone(), None, "gpt-5.4");
        assert_eq!(exact[0].model_id, "gpt-5.4");
        assert_eq!(exact[1].model_id, "gpt-5.4-mini");

        let by_provider_query = filter_model_entries(rows.clone(), None, "anthropic sonnet");
        assert_eq!(by_provider_query.len(), 1);
        assert_eq!(by_provider_query[0].model_id, "claude-sonnet-4-5");

        let scoped = filter_model_entries(rows, Some(&Connection::ChatGpt), "");
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].model_id, "gpt-6.2-sol");
    }

    #[test]
    fn score_rejects_unmatched_tokens_and_supports_subsequence() {
        let row = entry(
            Connection::Api("oa".into()),
            "OpenAI",
            "gpt-6.2-sol",
            Some("GPT-6.2 Sol"),
        );
        assert!(score_model_entry(&row, "g62").is_some());
        assert!(score_model_entry(&row, "claude").is_none());
    }

    #[test]
    fn api_key_default_endpoint_is_openai_compatible() {
        assert_eq!(
            crate::models::DEFAULT_API_BASE_URL,
            "https://api.openai.com/v1"
        );
        assert_eq!(
            crate::providers::registry::protocol_for_base(crate::models::DEFAULT_API_BASE_URL),
            crate::provider::ApiProtocol::ChatCompletions
        );
        assert_eq!(
            crate::providers::registry::protocol_for_base("https://custom.gateway.test/v1"),
            crate::provider::ApiProtocol::ChatCompletions
        );
    }
}
