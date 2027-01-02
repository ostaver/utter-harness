//! Anchored floating glass popover for browsing, searching, and switching
//! models across all connected providers, choosing per-model thinking effort
//! in a floating side submenu, and disconnecting or signing out of providers.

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
use crate::ui::tooltip::ControlHint;
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

const FALLBACK_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffortSubmenuTarget {
    pub connection: Connection,
    pub model_id: String,
    pub efforts: Vec<String>,
}

pub struct ModelModalState {
    pub open: bool,
    pub query: String,
    pub provider_filter: Option<Connection>,
    pub selected: usize,
    pub scroll: ScrollHandle,
    pub reveal_selection: bool,
    pub confirm_disconnect: Option<Connection>,
    pub effort_target: Option<EffortSubmenuTarget>,
    pub anchor: Rc<Cell<Bounds<Pixels>>>,
    pub(super) anim: Option<(MotionTrack, MotionCue)>,
}

impl Default for ModelModalState {
    fn default() -> Self {
        Self {
            open: false,
            query: String::new(),
            provider_filter: None,
            selected: 0,
            scroll: ScrollHandle::new(),
            reveal_selection: false,
            confirm_disconnect: None,
            effort_target: None,
            anchor: Rc::new(Cell::new(Bounds::default())),
            anim: None,
        }
    }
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
        self.effort_target = None;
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
        self.effort_target = None;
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

/// Picks the monochrome brand SVG icon for a model/provider (tinted via `text_color`).
pub(super) fn provider_brand_icon(
    is_chatgpt: bool,
    is_local: bool,
    base_url: &str,
    model_id: &str,
) -> &'static str {
    if is_chatgpt {
        return "icons/provider-openai.svg";
    }
    if is_local {
        return "icons/monitor.svg";
    }
    let id = model_id.to_ascii_lowercase();
    let base = base_url.to_ascii_lowercase();
    if id.contains("claude") || base.contains("anthropic") {
        "icons/provider-claude.svg"
    } else if id.contains("gemini") || base.contains("googleapis.com") {
        "icons/provider-gemini.svg"
    } else if base.contains("openai.com")
        || base.contains("chatgpt.com")
        || id.starts_with("gpt-")
        || id.starts_with("openai/")
        || id.starts_with("o1")
        || id.starts_with("o3")
        || id.starts_with("o4")
        || id.contains("codex")
    {
        "icons/provider-openai.svg"
    } else {
        "utter-swirl.svg"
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
    pub base_url: String,
    pub is_chatgpt: bool,
    pub is_local: bool,
    pub model_id: String,
    pub display_name: Option<String>,
    pub context_window: Option<u64>,
    pub max_tokens: Option<u64>,
    pub rates: Option<String>,
    pub reasoning: Option<bool>,
    pub efforts: Vec<String>,
    pub is_custom: bool,
}

impl ModelModalEntry {
    fn supports_effort(&self) -> bool {
        if self.is_custom || self.reasoning == Some(false) {
            return false;
        }
        self.reasoning == Some(true) || !self.efforts.is_empty()
    }

    fn effective_efforts(&self) -> Vec<String> {
        if !self.supports_effort() {
            return Vec::new();
        }
        if !self.efforts.is_empty() {
            return self.efforts.clone();
        }
        FALLBACK_EFFORTS.iter().map(|&s| s.to_owned()).collect()
    }

    fn default_effort_hint(&self) -> Option<&str> {
        if !self.supports_effort() {
            return None;
        }
        if self.efforts.iter().any(|e| e == "medium") {
            Some("medium")
        } else {
            self.efforts.first().map(String::as_str).or(Some("medium"))
        }
    }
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

impl UtterApp {
    pub(super) fn active_composer_brand_icon(&self) -> &'static str {
        let sel = self.model_selection();
        provider_brand_icon(
            sel.mode == ProviderMode::ChatGpt,
            sel.mode == ProviderMode::Local,
            sel.base_url,
            sel.model,
        )
    }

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
                let rates = m
                    .metadata
                    .pricing
                    .and_then(|p| p.base_rates())
                    .map(|(i, o)| format!("{i} / {o}"));
                entries.push(ModelModalEntry {
                    connection: provider.connection.clone(),
                    provider_label: if is_subq {
                        "SubQ".to_owned()
                    } else {
                        provider.label.clone()
                    },
                    base_url: provider.base_url.clone(),
                    is_chatgpt: provider.is_chatgpt && !is_subq,
                    is_local: provider.is_local,
                    model_id: m.id,
                    display_name,
                    context_window: m.metadata.context_window.filter(|&w| w > 0),
                    max_tokens: m.metadata.max_tokens.filter(|&w| w > 0),
                    rates,
                    reasoning: m.metadata.reasoning,
                    efforts: m.metadata.efforts,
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
                base_url: target.base_url.clone(),
                is_chatgpt: target.is_chatgpt,
                is_local: target.is_local,
                model_id: query.to_owned(),
                display_name: None,
                context_window: None,
                max_tokens: None,
                rates: None,
                reasoning: None,
                efforts: Vec::new(),
                is_custom: true,
            });
        }
        matched
    }

    pub fn open_model_modal(&mut self, cx: &mut Context<Self>) {
        if self.model_modal.open {
            self.close_model_modal(true, cx);
            return;
        }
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

        // Pre-open the Thinking effort submenu for the active model when it supports reasoning.
        let connected = self.connected_providers_for_modal();
        let entries = self.filtered_model_modal_entries(&connected);
        let active_conn = self.chat_provider();
        let active_model = self.effective_model().to_owned();
        if let Some(entry) = entries
            .iter()
            .find(|e| e.connection == active_conn && e.model_id == active_model)
            .filter(|e| e.supports_effort())
        {
            self.model_modal.effort_target = Some(EffortSubmenuTarget {
                connection: entry.connection.clone(),
                model_id: entry.model_id.clone(),
                efforts: entry.effective_efforts(),
            });
        }

        // Refresh connected providers that don't have a live catalog loaded yet.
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
        self.model_modal.effort_target = None;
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

    pub(super) fn sync_model_modal_effort_target(&mut self, entries: &[ModelModalEntry]) {
        self.model_modal.effort_target = entries
            .get(self.model_modal.selected)
            .filter(|e| e.supports_effort())
            .map(|e| EffortSubmenuTarget {
                connection: e.connection.clone(),
                model_id: e.model_id.clone(),
                efforts: e.effective_efforts(),
            });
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

    pub(super) fn select_model_and_effort_from_modal(
        &mut self,
        connection: Connection,
        model_id: String,
        effort: String,
        cx: &mut Context<Self>,
    ) {
        self.choose_chat_model(connection, Some(model_id), cx);
        self.set_chat_effort(&effort, cx);
        self.close_model_modal(true, cx);
    }

    pub(super) fn disconnect_provider(&mut self, connection: &Connection, cx: &mut Context<Self>) {
        if self.model_modal.provider_filter.as_ref() == Some(connection) {
            self.model_modal.provider_filter = None;
        }
        if self.model_modal.confirm_disconnect.as_ref() == Some(connection) {
            self.model_modal.confirm_disconnect = None;
        }
        if self
            .model_modal
            .effort_target
            .as_ref()
            .is_some_and(|t| &t.connection == connection)
        {
            self.model_modal.effort_target = None;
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

    fn model_info_tooltip(&self, entry: &ModelModalEntry) -> String {
        let text = self.settings.language;
        let mut parts = vec![format!("{} · {}", entry.provider_label, entry.model_id)];
        if let Some(limit) = entry.context_window {
            parts.push(format!(
                "{}: {}",
                text.context_window(),
                crate::usage::format_compact_tokens(limit)
            ));
        }
        if let Some(limit) = entry.max_tokens {
            parts.push(format!(
                "{}: {}",
                text.model_output_limit(),
                crate::usage::format_compact_tokens(limit)
            ));
        }
        if let Some(rates) = entry.rates.as_deref() {
            parts.push(format!("{}: {rates}", text.model_rates()));
        }
        parts.join("  ·  ")
    }

    pub fn render_model_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme();
        let text = self.settings.language;
        let motion = self.settings.motion;
        let bw = theme.border_width();
        let modal_fill = theme.composer_card_bg();
        let caret = self.caret_on();
        let interactive = self.model_modal.open;
        let raw_p = self.model_modal.progress(Instant::now(), motion);
        let (p, rise) = reveal(raw_p);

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
        let active_effort = self.effective_reasoning_effort();
        let has_chat_override = self.chat_pick().is_some();
        let is_searching = !self.model_modal.query.trim().is_empty();

        // Keep the effort submenu valid for the currently visible entries.
        let effort_target = self.model_modal.effort_target.clone().filter(|t| {
            !t.efforts.is_empty()
                && entries
                    .iter()
                    .any(|e| e.connection == t.connection && e.model_id == t.model_id)
        });

        let search_fp = ease_glide(self.model_modal_search_focus_anim);
        let search_view = if interactive {
            self.model_modal_input.update(cx, |ti, cx| {
                ti.render_styled(theme, window, cx, px(26.0), typography::SM, caret)
                    .into_any_element()
            })
        } else {
            static_input_preview(&self.model_modal_input, px(26.0), typography::SM, theme, cx)
        };

        let hp_refresh = self.hover_p("mm:refresh", HOVER_ICON, cx);
        let hp_providers = self.hover_p("mm:providers", HOVER_ICON, cx);
        let hp_search_clear = self.hover_p("mm:search-clear", HOVER_ICON, cx);
        let hp_reset = self.hover_p("mm:reset-default", HOVER_CONTROL, cx);

        // Compact provider filter pills (shown when > 1 provider is connected)
        let mut filter_strip = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .flex_shrink_0();
        if providers.len() > 1 {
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
                    .px_2()
                    .py_0p5()
                    .rounded(radius::SM)
                    .border(px(bw))
                    .border_color(if all_selected {
                        theme.subtle_inner_border(0.6)
                    } else {
                        hover_mix(
                            gpui::rgba(0x00000000),
                            theme.subtle_inner_border(0.4),
                            hp_all,
                        )
                    })
                    .bg(if all_selected {
                        theme.surface_2
                    } else {
                        hover_mix(gpui::rgba(0x00000000), theme.surface_2, hp_all)
                    })
                    .text_size(typography::CAPTION)
                    .font_weight(if all_selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if all_selected {
                        theme.fg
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
                let icon_path = provider_brand_icon(
                    provider.is_chatgpt,
                    provider.is_local,
                    &provider.base_url,
                    "",
                );
                filter_strip = filter_strip.child(
                    div()
                        .id(("mm-filter-provider", idx))
                        .role(Role::Button)
                        .when(interactive, |el| el.cursor_pointer())
                        .flex()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .py_0p5()
                        .rounded(radius::SM)
                        .border(px(bw))
                        .border_color(if selected {
                            theme.subtle_inner_border(0.6)
                        } else {
                            hover_mix(gpui::rgba(0x00000000), theme.subtle_inner_border(0.4), hp)
                        })
                        .bg(if selected {
                            theme.surface_2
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
                            theme.fg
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
                        .child(
                            svg()
                                .path(icon_path)
                                .size(px(11.0))
                                .flex_shrink_0()
                                .text_color(if selected {
                                    theme.accent_ink
                                } else {
                                    theme.muted
                                }),
                        )
                        .child(provider.label.clone()),
                );
            }
        }

        // Scrollable model list
        let mut body_list = div()
            .id("model-modal-list")
            .track_scroll(&self.model_modal.scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_0p5()
            .pr_0p5();

        if providers.is_empty() {
            let hp_connect = self.hover_p("mm:connect-empty", HOVER_CONTROL, cx);
            body_list = body_list.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .py_6()
                    .px_3()
                    .child(
                        div()
                            .text_size(typography::MD)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg)
                            .child(text.model_modal_no_providers()),
                    )
                    .child(
                        div()
                            .text_center()
                            .text_size(typography::CAPTION)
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
                            .px_3()
                            .py_1p5()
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
                    .py_6()
                    .child(
                        div()
                            .text_size(typography::SM)
                            .text_color(theme.muted)
                            .child(text.model_modal_no_matches()),
                    )
                    .child(
                        div()
                            .id("mm-clear-search-empty")
                            .role(Role::Button)
                            .when(interactive, |el| el.cursor_pointer())
                            .px_2p5()
                            .py_1()
                            .rounded(radius::SM)
                            .border(px(bw))
                            .border_color(theme.subtle_inner_border(hp_clear))
                            .bg(hover_mix(theme.surface, theme.surface_2, hp_clear))
                            .text_size(typography::CAPTION)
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
                body_list = body_list.child(
                    div()
                        .when(p_idx > 0, |el| {
                            el.mt_1p5()
                                .pt_1p5()
                                .border_t(px(bw))
                                .border_color(theme.subtle_inner_border(0.0))
                        })
                        .child(header_el),
                );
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
                            .px_2p5()
                            .py_1p5()
                            .text_size(typography::CAPTION)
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
                        let is_active = entry.connection == active_conn
                            && entry.model_id == active_model
                            && !entry.is_custom;
                        let is_effort_targeted = effort_target.as_ref().is_some_and(|t| {
                            t.connection == entry.connection && t.model_id == entry.model_id
                        });
                        body_list = body_list.child(self.render_model_modal_row(
                            entry,
                            row_idx,
                            row_idx == self.model_modal.selected,
                            is_active,
                            is_effort_targeted,
                            &active_effort,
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
            for (row_idx, entry) in entries.iter().enumerate() {
                if row_idx == self.model_modal.selected {
                    selected_scroll_child = Some(list_child_count);
                }
                let is_active = entry.connection == active_conn
                    && entry.model_id == active_model
                    && !entry.is_custom;
                let is_effort_targeted = effort_target.as_ref().is_some_and(|t| {
                    t.connection == entry.connection && t.model_id == entry.model_id
                });
                body_list = body_list.child(self.render_model_modal_row(
                    entry,
                    row_idx,
                    row_idx == self.model_modal.selected,
                    is_active,
                    is_effort_targeted,
                    &active_effort,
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

        // Left panel: Main Model card (same concentric glass border style)
        let main_card = div()
            .id("model-modal-bezel")
            .occlude()
            .when(interactive, |el| {
                el.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            })
            .flex()
            .flex_col()
            .w(px(368.0))
            .max_w(window.viewport_size().width - px(24.0))
            .max_h(
                (window.viewport_size().height - px(120.0))
                    .max(px(240.0))
                    .min(px(452.0)),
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
                    .gap_2()
                    .rounded(radius::COMPOSER_INNER)
                    .border(px(bw))
                    .border_color(theme.composer_card_border(0.0))
                    .bg(modal_fill)
                    .shadow(theme.shadow_glass_card())
                    .overflow_hidden()
                    .px_2p5()
                    .py_2p5()
                    // 1px curved inner top glass sheen matching composer & permissions modal
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .rounded(radius::COMPOSER_INNER - px(bw))
                            .shadow(theme.shadow_glass_top_sheen(0.0)),
                    )
                    // Header row: "Model" on left + Refresh / Providers icons on right
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .px_1p5()
                            .flex_shrink_0()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_size(typography::SM)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.muted)
                                            .child(text.model_modal_title()),
                                    )
                                    .when(has_chat_override, |row| {
                                        row.child(
                                            div()
                                                .id("model-modal-reset-default")
                                                .role(Role::Button)
                                                .when(interactive, |el| el.cursor_pointer())
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded(radius::XS)
                                                .bg(hover_mix(
                                                    gpui::rgba(0x00000000),
                                                    theme.surface_2,
                                                    hp_reset,
                                                ))
                                                .text_size(typography::MICRO)
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(hover_mix(
                                                    theme.muted,
                                                    theme.accent_ink,
                                                    hp_reset,
                                                ))
                                                .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                                    this.set_hover("mm:reset-default", *h, cx);
                                                }))
                                                .when(interactive, |el| {
                                                    el.on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.set_chat_pick(None, cx);
                                                        }),
                                                    )
                                                })
                                                .child(text.settings_session_override_reset()),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .when(!providers.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .id("model-modal-refresh")
                                                .role(Role::Button)
                                                .modal_hint(text.refresh_models(), cx)
                                                .when(interactive, |el| el.cursor_pointer())
                                                .flex()
                                                .size(px(24.0))
                                                .items_center()
                                                .justify_center()
                                                .rounded(radius::SM)
                                                .bg(hover_mix(
                                                    gpui::rgba(0x00000000),
                                                    theme.surface_2,
                                                    hp_refresh,
                                                ))
                                                .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                                    this.set_hover("mm:refresh", *h, cx);
                                                }))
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
                                                        .size(px(12.5))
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
                                            .modal_hint(text.model_modal_manage_providers(), cx)
                                            .when(interactive, |el| el.cursor_pointer())
                                            .flex()
                                            .size(px(24.0))
                                            .items_center()
                                            .justify_center()
                                            .rounded(radius::SM)
                                            .bg(hover_mix(
                                                gpui::rgba(0x00000000),
                                                theme.surface_2,
                                                hp_providers,
                                            ))
                                            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                                this.set_hover("mm:providers", *h, cx);
                                            }))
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
                                                    .size(px(12.5))
                                                    .text_color(hover_mix(
                                                        theme.muted,
                                                        theme.fg,
                                                        hp_providers,
                                                    )),
                                            ),
                                    ),
                            ),
                    )
                    // Compact search bar
                    .when(!providers.is_empty(), |el| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .px_2()
                                .py_0p5()
                                .rounded(radius::MD)
                                .border(px(bw))
                                .border_color(hover_mix(
                                    theme.subtle_inner_border(0.1),
                                    theme.accent,
                                    search_fp * 0.65,
                                ))
                                .bg(theme.focus_fill(theme.code_bg, search_fp))
                                .child(
                                    svg()
                                        .path("icons/search.svg")
                                        .size(px(13.0))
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
                                            .size(px(20.0))
                                            .flex_shrink_0()
                                            .items_center()
                                            .justify_center()
                                            .rounded(radius::SM)
                                            .bg(hover_mix(
                                                gpui::rgba(0x00000000),
                                                theme.surface_2,
                                                hp_search_clear,
                                            ))
                                            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                                this.set_hover("mm:search-clear", *h, cx);
                                            }))
                                            .when(interactive, |el| {
                                                el.on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(|this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        this.model_modal.query.clear();
                                                        this.model_modal.selected = 0;
                                                        this.model_modal_input
                                                            .update(cx, |ti, cx| ti.clear(cx));
                                                        cx.notify();
                                                    }),
                                                )
                                            })
                                            .child(
                                                svg()
                                                    .path("icons/close.svg")
                                                    .size(px(10.5))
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
                    .when(providers.len() > 1, |el| el.child(filter_strip))
                    .child(body_list),
            );

        // Right floating submenu: "Thinking effort" card (matching screenshot)
        let effort_card = effort_target.map(|target| {
            let is_target_active =
                target.connection == active_conn && target.model_id == active_model;
            let current_eff = if is_target_active {
                active_effort.as_str()
            } else {
                ""
            };
            let mut options = div().flex().flex_col().gap_0p5();
            for (idx, effort) in target.efforts.iter().enumerate() {
                let is_selected = is_target_active
                    && (current_eff.eq_ignore_ascii_case(effort)
                        || (current_eff.is_empty() && effort == "medium"));
                let hk = format!("mm:eff-opt:{idx}");
                let hp = self.hover_p(&hk, HOVER_CONTROL, cx);
                let hk_hover = hk.clone();
                let conn_click = target.connection.clone();
                let model_click = target.model_id.clone();
                let eff_click = effort.clone();

                options = options.child(
                    div()
                        .id(("mm-eff-opt", idx))
                        .role(Role::Button)
                        .when(interactive, |el| el.cursor_pointer())
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .px_2p5()
                        .py_1p5()
                        .rounded(radius::MD)
                        .bg(hover_mix(gpui::rgba(0x00000000), theme.surface_2, hp))
                        .text_size(typography::SM)
                        .font_weight(if is_selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if is_selected {
                            theme.fg
                        } else {
                            hover_mix(theme.muted, theme.fg, 0.65 + 0.35 * hp)
                        })
                        .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                            this.set_hover(&hk_hover, *h, cx);
                        }))
                        .when(interactive, |el| {
                            el.on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.select_model_and_effort_from_modal(
                                        conn_click.clone(),
                                        model_click.clone(),
                                        eff_click.clone(),
                                        cx,
                                    );
                                }),
                            )
                        })
                        .child(text.reasoning_effort_full_label(effort))
                        .when(is_selected, |row| {
                            row.child(
                                svg()
                                    .path("icons/check.svg")
                                    .size(px(13.0))
                                    .flex_shrink_0()
                                    .text_color(theme.fg),
                            )
                        }),
                );
            }

            div()
                .id("model-modal-effort-bezel")
                .occlude()
                .when(interactive, |el| {
                    el.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                })
                .mt_8()
                .flex()
                .flex_col()
                .w(px(196.0))
                .p(spacing::XS)
                .rounded(radius::COMPOSER_OUTER)
                .border(px(bw))
                .border_color(theme.composer_bezel_border(0.0))
                .bg(theme.composer_bezel_bg())
                .shadow(scale_shadows(&theme.shadow_lg(), p))
                .child(
                    div()
                        .id("model-modal-effort-card")
                        .relative()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .rounded(radius::COMPOSER_INNER)
                        .border(px(bw))
                        .border_color(theme.composer_card_border(0.0))
                        .bg(modal_fill)
                        .shadow(theme.shadow_glass_card())
                        .overflow_hidden()
                        .p_2p5()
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
                                .px_1p5()
                                .py_0p5()
                                .child(
                                    div()
                                        .text_size(typography::SM)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.muted)
                                        .child(text.model_modal_thinking_effort()),
                                )
                                .child(
                                    div()
                                        .id("mm-effort-info")
                                        .modal_hint(text.settings_reasoning_desc(), cx)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .size(px(18.0))
                                        .child(
                                            svg()
                                                .path("icons/info.svg")
                                                .size(px(13.0))
                                                .text_color(theme.muted),
                                        ),
                                ),
                        )
                        .child(options),
                )
        });

        let popover_group = div()
            .flex()
            .items_start()
            .gap_1p5()
            .opacity(p)
            .child(main_card)
            .when_some(effort_card, |el, card| el.child(card));

        let anchor_bounds = self.model_modal.anchor.get();
        let has_anchor = anchor_bounds.size.width > px(1.0) && anchor_bounds.size.height > px(1.0);
        let rise_offset = rise * motion.travel(6.0, 2.0);

        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .id("model-modal-backdrop")
                    .absolute()
                    .inset_0()
                    .when(interactive, |el| el.occlude())
                    .when(interactive, |el| {
                        el.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.close_model_modal(true, cx);
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|this, _, _, cx| {
                                this.close_model_modal(true, cx);
                            }),
                        )
                    }),
            )
            .child(if has_anchor {
                anchored()
                    .attach(anchor_bounds, Anchor::TopLeft)
                    .anchor(Anchor::BottomLeft)
                    .offset(point(px(-8.0), px(-10.0 + rise_offset)))
                    .snap_to_window_with_margin(px(12.0))
                    .child(popover_group)
                    .into_any_element()
            } else {
                div()
                    .absolute()
                    .left_6()
                    .bottom(px(88.0 - rise_offset))
                    .child(popover_group)
                    .into_any_element()
            })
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
        let icon_path = provider_brand_icon(
            provider.is_chatgpt,
            provider.is_local,
            &provider.base_url,
            "",
        );

        let right_controls: AnyElement = if provider.env_only {
            div()
                .flex_shrink_0()
                .px_1p5()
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
                .gap_1()
                .flex_shrink_0()
                .child(
                    div()
                        .id(("mm-disc-yes", idx))
                        .role(Role::Button)
                        .when(interactive, |el| el.cursor_pointer())
                        .px_1p5()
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
                        .text_size(typography::MICRO)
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
                        .px_1p5()
                        .py_0p5()
                        .rounded(radius::SM)
                        .bg(hover_mix(gpui::rgba(0x00000000), theme.surface_2, hp_no))
                        .text_size(typography::MICRO)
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
                .px_1p5()
                .py_0p5()
                .rounded(radius::SM)
                .bg(hover_mix(
                    gpui::rgba(0x00000000),
                    with_alpha(theme.danger, 0.12).into(),
                    hp,
                ))
                .text_size(typography::MICRO)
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
            .py_0p5()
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
                            .size(px(11.0))
                            .flex_shrink_0()
                            .text_color(theme.muted),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(typography::MICRO)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted)
                            .child(provider.label.clone()),
                    )
                    .when_some(provider.detail.as_ref(), |row, detail| {
                        row.child(
                            div()
                                .truncate()
                                .text_size(typography::MICRO)
                                .text_color(with_alpha(theme.muted, 0.72))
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
        is_effort_targeted: bool,
        active_effort: &str,
        show_provider_badge: bool,
        interactive: bool,
        theme: UtterTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = self.settings.language;
        let hover_key = format!("mm:row:{row_idx}");
        let hp = self.hover_p(&hover_key, HOVER_CONTROL, cx);
        let hk_hover = hover_key.clone();
        let conn = entry.connection.clone();
        let model_id = entry.model_id.clone();
        let supports_effort = entry.supports_effort();
        let efforts_for_hover = entry.effective_efforts();
        let conn_hover = entry.connection.clone();
        let model_hover = entry.model_id.clone();

        let highlighted = is_active || is_effort_targeted || keyboard_selected;
        let row_bg = hover_mix(
            if highlighted {
                theme.surface_2
            } else {
                gpui::rgba(0x00000000)
            },
            theme.surface_2,
            hp,
        );

        let icon_path = provider_brand_icon(
            entry.is_chatgpt,
            entry.is_local,
            &entry.base_url,
            &entry.model_id,
        );

        let primary_label = if entry.is_custom {
            text.model_modal_use_custom(&entry.model_id, &entry.provider_label)
        } else {
            entry
                .display_name
                .clone()
                .unwrap_or_else(|| entry.model_id.clone())
        };

        let effort_label = if supports_effort {
            let eff = if is_active && !active_effort.trim().is_empty() {
                active_effort.trim()
            } else {
                entry.default_effort_hint().unwrap_or("medium")
            };
            Some(text.reasoning_effort_full_label(eff))
        } else {
            None
        };

        let info_tip = self.model_info_tooltip(entry);

        div()
            .id(("mm-row", row_idx))
            .role(Role::Button)
            .when(interactive, |el| el.cursor_pointer())
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2p5()
            .py_1p5()
            .rounded(radius::MD)
            .bg(row_bg)
            .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                if *h {
                    this.model_modal.selected = row_idx;
                    if supports_effort {
                        this.model_modal.effort_target = Some(EffortSubmenuTarget {
                            connection: conn_hover.clone(),
                            model_id: model_hover.clone(),
                            efforts: efforts_for_hover.clone(),
                        });
                    } else {
                        this.model_modal.effort_target = None;
                    }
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
                        svg()
                            .path(icon_path)
                            .size(px(14.0))
                            .flex_shrink_0()
                            .text_color(if is_active {
                                theme.accent_ink
                            } else {
                                hover_mix(theme.muted, theme.fg, 0.45 + 0.55 * hp)
                            }),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(typography::SM)
                            .font_weight(if is_active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(if is_active {
                                theme.fg
                            } else {
                                hover_mix(theme.muted, theme.fg, 0.72 + 0.28 * hp)
                            })
                            .child(primary_label),
                    )
                    .when_some(effort_label, |row, eff| {
                        row.child(
                            div()
                                .flex_shrink_0()
                                .text_size(typography::SM)
                                .text_color(theme.muted)
                                .child(eff),
                        )
                    })
                    .when(!entry.is_custom, |row| {
                        row.child(
                            div()
                                .id(("mm-row-info", row_idx))
                                .modal_hint_text(info_tip, cx)
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(16.0))
                                .child(
                                    svg()
                                        .path("icons/info.svg")
                                        .size(px(12.0))
                                        .text_color(with_alpha(theme.muted, 0.75)),
                                ),
                        )
                    }),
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
                    })
                    .when(supports_effort, |row| {
                        row.child(
                            svg()
                                .path("icons/chevron-right.svg")
                                .size(px(11.0))
                                .flex_shrink_0()
                                .text_color(if is_effort_targeted {
                                    theme.fg.into()
                                } else {
                                    with_alpha(theme.muted, 0.72)
                                }),
                        )
                    })
                    .when(!supports_effort && is_active, |row| {
                        row.child(
                            svg()
                                .path("icons/check.svg")
                                .size(px(12.5))
                                .flex_shrink_0()
                                .text_color(theme.accent_ink),
                        )
                    }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{ModelModalEntry, filter_model_entries, provider_brand_icon, score_model_entry};
    use crate::provider::Connection;

    fn entry(conn: Connection, provider: &str, id: &str, name: Option<&str>) -> ModelModalEntry {
        ModelModalEntry {
            connection: conn,
            provider_label: provider.to_owned(),
            base_url: "https://api.openai.com/v1".to_owned(),
            is_chatgpt: false,
            is_local: false,
            model_id: id.to_owned(),
            display_name: name.map(str::to_owned),
            context_window: Some(128_000),
            max_tokens: Some(16_384),
            rates: None,
            reasoning: Some(true),
            efforts: vec!["low".into(), "medium".into(), "high".into()],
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
    fn provider_brand_icon_maps_chatgpt_openai_claude_gemini_and_local() {
        assert_eq!(
            provider_brand_icon(
                true,
                false,
                "https://chatgpt.com/backend-api/codex",
                "gpt-6.2-sol"
            ),
            "icons/provider-openai.svg"
        );
        assert_eq!(
            provider_brand_icon(false, false, "https://api.openai.com/v1", "gpt-5.4"),
            "icons/provider-openai.svg"
        );
        assert_eq!(
            provider_brand_icon(
                false,
                false,
                "https://openrouter.ai/api/v1",
                "anthropic/claude-sonnet-4-5"
            ),
            "icons/provider-claude.svg"
        );
        assert_eq!(
            provider_brand_icon(
                false,
                false,
                "https://openrouter.ai/api/v1",
                "google/gemini-2.5-pro"
            ),
            "icons/provider-gemini.svg"
        );
        assert_eq!(
            provider_brand_icon(false, true, "http://localhost:11434/v1", "llama3"),
            "icons/monitor.svg"
        );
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
