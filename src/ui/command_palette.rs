//! Unified keyboard command palette (`Ctrl+Shift+P` / `⌘⇧P`) for switching chats,
//! running slash commands, toggling themes/contrast, and jumping to Settings.

use crate::app_text::Language;
use crate::assets::FONT_MONO;
use crate::commands::{SLASH_COMMANDS, SlashCommandId};
use crate::models::MotionMode;
use crate::provider::Connection;
use crate::theme::{
    ThemeMode, ease_glide, ease_reveal, hover_mix, radius, scale_shadows, with_alpha,
};
use crate::ui::animations::{HOVER_CONTROL, MotionCue, MotionTrack};
use crate::ui::app::UtterApp;
use crate::ui::icons::Icon;
use crate::ui::settings::SettingsTab;
use crate::ui::titlebar::TITLEBAR_HEIGHT;
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::time::Instant;

const MAX_IDLE_CHATS: usize = 8;
const MAX_TOTAL_RESULTS: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteCategory {
    Chats,
    Providers,
    Models,
    Actions,
    Commands,
    Themes,
    Settings,
}

impl PaletteCategory {
    fn label(self, text: Language) -> &'static str {
        match self {
            Self::Chats => text.palette_cat_chats(),
            Self::Providers => text.settings_tab_providers(),
            Self::Models => text.settings_tab_model(),
            Self::Actions => text.palette_cat_actions(),
            Self::Commands => text.palette_cat_commands(),
            Self::Themes => text.palette_cat_themes(),
            Self::Settings => text.palette_cat_settings(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteAction {
    SwitchChat(String),
    SelectProvider(Connection, Option<String>),
    SlashCommand(SlashCommandId),
    SetTheme(ThemeMode),
    ToggleTheme,
    ToggleContrast,
    OpenSettings(SettingsTab),
    NewChat,
    ForkActiveChat,
    ToggleSidebar,
    ToggleSidebarSearch,
    OpenThreadFind,
    ExportMarkdown,
    CloseActiveTab,
    TogglePinActiveChat,
    CheckForUpdates,
}

#[derive(Debug, Clone)]
pub struct PaletteItem {
    pub id: String,
    pub category: PaletteCategory,
    pub icon: &'static str,
    pub title: String,
    pub subtitle: Option<String>,
    pub badge: Option<String>,
    pub keywords: String,
    pub action: PaletteAction,
}

#[derive(Default)]
pub struct CommandPaletteState {
    pub open: bool,
    pub query: String,
    pub selected: usize,
    pub scroll: ScrollHandle,
    pub reveal_selection: bool,
    pub(super) anim: Option<(MotionTrack, MotionCue)>,
}

impl CommandPaletteState {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaletteFilterMode {
    All,
    CommandsOnly,
    ChatsOnly,
}

fn parse_palette_query(raw: &str) -> (PaletteFilterMode, &str) {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix('>') {
        (PaletteFilterMode::CommandsOnly, rest.trim())
    } else if let Some(rest) = trimmed
        .strip_prefix('@')
        .or_else(|| trimmed.strip_prefix('#'))
    {
        (PaletteFilterMode::ChatsOnly, rest.trim())
    } else {
        (PaletteFilterMode::All, trimmed)
    }
}

/// Ordered subsequence check (case-folded lowercase inputs).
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

fn score_token(
    title: &str,
    badge: &str,
    subtitle: &str,
    keywords: &str,
    token: &str,
) -> Option<i32> {
    if title == token || badge == token {
        return Some(120);
    }
    if title.starts_with(token) || badge.starts_with(token) {
        return Some(85);
    }
    if is_word_boundary_match(title, token) || is_word_boundary_match(badge, token) {
        return Some(60);
    }
    if title.contains(token) || badge.contains(token) {
        return Some(40);
    }
    if subtitle.contains(token) || keywords.contains(token) {
        return Some(22);
    }
    if token.chars().count() >= 2 && is_subsequence(title, token) {
        return Some(12);
    }
    None
}

/// Filters and ranks palette entries against `raw_query`.
///
/// Supports optional mode prefixes:
/// - `>` filters to commands, actions, themes, and settings
/// - `@` or `#` filters to conversations (matching titles, folders, and tags)
pub fn filter_palette_items(items: Vec<PaletteItem>, raw_query: &str) -> Vec<PaletteItem> {
    let (mode, body) = parse_palette_query(raw_query);
    let mode_ok = |item: &PaletteItem| match mode {
        PaletteFilterMode::All => true,
        PaletteFilterMode::CommandsOnly => item.category != PaletteCategory::Chats,
        PaletteFilterMode::ChatsOnly => item.category == PaletteCategory::Chats,
    };

    if body.is_empty() {
        let mut chat_count = 0usize;
        let mut out = Vec::with_capacity(items.len().min(MAX_TOTAL_RESULTS));
        for item in items {
            if !mode_ok(&item) {
                continue;
            }
            if item.category == PaletteCategory::Chats && mode == PaletteFilterMode::All {
                if chat_count >= MAX_IDLE_CHATS {
                    continue;
                }
                chat_count += 1;
            }
            out.push(item);
            if out.len() >= MAX_TOTAL_RESULTS {
                break;
            }
        }
        return out;
    }

    let tokens: Vec<String> = body
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return Vec::new();
    }

    let mut scored: Vec<(i32, usize, PaletteItem)> = Vec::new();
    for (idx, item) in items.into_iter().enumerate() {
        if !mode_ok(&item) {
            continue;
        }
        let title_l = item.title.to_lowercase();
        let badge_l = item
            .badge
            .as_deref()
            .map(str::to_lowercase)
            .unwrap_or_default();
        let subtitle_l = item
            .subtitle
            .as_deref()
            .map(str::to_lowercase)
            .unwrap_or_default();
        let keywords_l = item.keywords.to_lowercase();

        let mut total = 0i32;
        let mut matched_all = true;
        for tok in &tokens {
            if let Some(pts) = score_token(&title_l, &badge_l, &subtitle_l, &keywords_l, tok) {
                total += pts;
            } else {
                matched_all = false;
                break;
            }
        }
        if matched_all {
            scored.push((total, idx, item));
        }
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored
        .into_iter()
        .take(MAX_TOTAL_RESULTS)
        .map(|(_, _, item)| item)
        .collect()
}

fn slash_command_meta(id: SlashCommandId, text: Language) -> (&'static str, &'static str) {
    match id {
        SlashCommandId::Book => ("icons/book.svg", text.command_book_desc()),
        SlashCommandId::Goal => ("icons/bolt.svg", text.command_goal_desc()),
        SlashCommandId::Switch => ("icons/sparkles.svg", text.command_switch_desc()),
        SlashCommandId::Effort => ("icons/atom.svg", text.command_effort_desc()),
        SlashCommandId::Usage => ("icons/chart.svg", text.command_usage_desc()),
        SlashCommandId::Compact => ("icons/compact.svg", text.command_compact_desc()),
        SlashCommandId::New => ("icons/plus.svg", text.command_new_desc()),
        SlashCommandId::Export => ("icons/download.svg", text.command_export_desc()),
        SlashCommandId::Theme => ("icons/palette.svg", text.command_theme_desc()),
        SlashCommandId::Rename => ("icons/edit.svg", text.command_rename_desc()),
        SlashCommandId::Fork => ("icons/git-branch.svg", text.command_fork_desc()),
        SlashCommandId::Stats => ("icons/chart.svg", text.command_stats_desc()),
        SlashCommandId::Settings => ("icons/settings.svg", text.command_settings_desc()),
    }
}

fn settings_tab_meta(
    tab: SettingsTab,
    text: Language,
) -> (&'static str, &'static str, &'static str, &'static str) {
    match tab {
        SettingsTab::General => (
            "icons/settings.svg",
            text.settings_tab_general(),
            text.settings_sub_general(),
            "general language greeting predictions enter version",
        ),
        SettingsTab::Appearance => (
            "icons/palette.svg",
            text.settings_tab_appearance(),
            text.settings_sub_appearance(),
            "appearance theme palette light dark midnight cursor auto contrast motion",
        ),
        SettingsTab::Shortcuts => (
            "icons/keyboard.svg",
            text.settings_tab_shortcuts(),
            text.settings_sub_shortcuts(),
            "shortcuts keys keybindings keyboard hotkeys",
        ),
        SettingsTab::Model => (
            "icons/sparkles.svg",
            text.settings_tab_model(),
            text.settings_sub_model(),
            "model reasoning effort temperature system prompt",
        ),
        SettingsTab::Providers => (
            "icons/globe.svg",
            text.settings_tab_providers(),
            text.settings_sub_providers(),
            "providers api key chatgpt oauth local ollama llama web search searxng",
        ),
        SettingsTab::Harness => (
            "icons/shield.svg",
            text.settings_tab_harness(),
            text.settings_sub_harness(),
            "harness agent tools trusted folders permissions mcp shell",
        ),
        SettingsTab::Usage => (
            "icons/chart.svg",
            text.settings_tab_usage(),
            text.settings_sub_usage(),
            "usage quota heatmap tokens spend activity",
        ),
        SettingsTab::Performance => (
            "icons/monitor.svg",
            text.settings_tab_performance(),
            text.settings_sub_performance(),
            "performance metrics cpu ram memory gpu vram resource diagnostics",
        ),
        SettingsTab::Data => (
            "icons/database.svg",
            text.settings_tab_data(),
            text.settings_sub_data(),
            "data export import backup reset defaults",
        ),
    }
}

impl UtterApp {
    pub fn open_command_palette(&mut self, cx: &mut Context<Self>) {
        self.tab_context_menu = None;
        self.sidebar_chat_menu = None;
        self.sidebar_org_prompt = None;
        self.close_settings_silent(cx);
        self.close_model_modal_silent(cx);
        self.close_usage_modal_silent();
        self.close_book_index_modal_silent(cx);
        self.details_open = false;
        self.close_slash_palette();
        self.prediction_ui.close();
        self.command_palette.query.clear();
        self.command_palette_input.update(cx, |ti, cx| ti.clear(cx));
        self.command_palette
            .begin_open(Instant::now(), self.settings.motion);
        self.pending_command_palette_focus = true;
        cx.notify();
    }

    pub fn close_command_palette(&mut self, restore_composer: bool, cx: &mut Context<Self>) {
        if self.command_palette.open {
            self.command_palette
                .begin_close(Instant::now(), self.settings.motion);
            self.pending_command_palette_focus = false;
            if restore_composer {
                self.pending_composer_focus = true;
            }
            cx.notify();
        }
    }

    pub fn toggle_command_palette(&mut self, cx: &mut Context<Self>) {
        if self.command_palette.open {
            self.close_command_palette(true, cx);
        } else {
            self.open_command_palette(cx);
        }
    }

    fn provider_palette_items(&self, items: &mut Vec<PaletteItem>) {
        let (mode, query) = parse_palette_query(&self.command_palette.query);
        if mode == PaletteFilterMode::ChatsOnly {
            return;
        }
        let current = self.current_provider();
        let settings = &self.settings;
        let tokens: Vec<_> = query.split_whitespace().collect();
        let mut subq_added = false;
        for (connection, label) in self.provider_choices() {
            let active = current == connection;
            let (base, saved) = match &connection {
                Connection::ChatGpt => (
                    crate::providers::auth::chatgpt::CHATGPT_API_BASE_URL,
                    settings.chatgpt_model.as_str(),
                ),
                Connection::Local => (
                    settings.local_runtime.base_url(),
                    settings.local_model.as_str(),
                ),
                Connection::Api(id) if id == &settings.api_profile_id => (
                    self.env.effective_api_base_url(settings),
                    settings.api_model.as_str(),
                ),
                Connection::Api(id) => {
                    let Some(profile) = settings.api_profiles.iter().find(|p| p.id == *id) else {
                        continue;
                    };
                    let base = if profile.base_url.trim().is_empty() {
                        self.env.api_base_url.as_str()
                    } else {
                        profile.base_url.as_str()
                    };
                    (base, profile.model.as_str())
                }
            };
            let saved = if active {
                self.global_selection().model
            } else {
                saved
            };
            items.push(PaletteItem {
                id: format!("cp:provider:{connection:?}"),
                category: PaletteCategory::Providers,
                icon: "icons/sparkles.svg",
                title: label.clone(),
                subtitle: (!saved.is_empty()).then(|| saved.to_owned()),
                badge: None,
                keywords: "switch provider account connection".into(),
                action: PaletteAction::SelectProvider(connection.clone(), None),
            });
            if tokens.is_empty() {
                continue;
            }
            let catalog = if active {
                Some(&self.models)
            } else {
                self.inactive_catalogs.get(&connection)
            };
            let mut push_model = |id: &str| {
                let subq =
                    connection != Connection::Local && crate::provider::is_subq(&self.env, id);
                let provider = if subq { "SubQ" } else { &label };
                if id.is_empty()
                    || (subq && (subq_added || !active))
                    || !tokens.iter().all(|token| {
                        [id, provider, "model"].iter().any(|s| {
                            s.as_bytes()
                                .windows(token.len())
                                .any(|w| w.eq_ignore_ascii_case(token.as_bytes()))
                        })
                    })
                {
                    return;
                }
                subq_added |= subq;
                items.push(PaletteItem {
                    id: format!("cp:model:{connection:?}:{id}"),
                    category: PaletteCategory::Models,
                    icon: "icons/sparkles.svg",
                    title: id.to_owned(),
                    subtitle: Some(provider.to_owned()),
                    badge: None,
                    keywords: "model".into(),
                    action: PaletteAction::SelectProvider(connection.clone(), Some(id.to_owned())),
                });
            };
            if let Some(models) = catalog.filter(|list| !list.is_empty()) {
                for model in models {
                    push_model(&model.id);
                }
            } else {
                push_model(saved);
                let protocol = if connection == Connection::ChatGpt {
                    crate::provider::ApiProtocol::OpenAiResponses
                } else {
                    crate::providers::registry::protocol_for_base(base)
                };
                if connection != Connection::Local
                    && let Some(provider) = crate::providers::registry::for_route(base, protocol)
                {
                    for id in provider.models().keys() {
                        if id != saved && crate::model_filter::is_chat_capable_model(id) {
                            push_model(id);
                        }
                    }
                }
            }
        }
    }

    pub(super) fn build_command_palette_items(&self) -> Vec<PaletteItem> {
        let text = self.settings.language;
        let mod_key = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl+"
        };
        let mut items = Vec::with_capacity(self.chats.len() + 36);

        // 1. Conversations (pinned first, then recency order as stored in `self.chats`)
        let mut chat_order: Vec<usize> = (0..self.chats.len()).collect();
        chat_order.sort_by_key(|&i| (!self.chats[i].pinned, i));
        for idx in chat_order {
            let chat = &self.chats[idx];
            let is_active = self.active_id.as_deref() == Some(chat.id.as_str());
            let mut sub_parts = Vec::new();
            if let Some(folder) = chat.folder.as_deref().filter(|s| !s.trim().is_empty()) {
                sub_parts.push(folder.to_string());
            }
            for tag in &chat.tags {
                sub_parts.push(format!("#{tag}"));
            }
            if let Some(origin) = &chat.forked_from {
                sub_parts.push(text.forked_from_parent(&origin.parent_title));
            }
            let badge = if is_active {
                Some(text.palette_badge_active().to_owned())
            } else if chat.pinned {
                Some(text.sidebar_pinned_badge().to_owned())
            } else {
                None
            };
            let mut keywords = String::from("chat switch conversation open");
            if chat.pinned {
                keywords.push_str(" pinned");
            }
            if let Some(folder) = &chat.folder {
                keywords.push(' ');
                keywords.push_str(folder);
            }
            for tag in &chat.tags {
                keywords.push_str(" #");
                keywords.push_str(tag);
            }
            items.push(PaletteItem {
                id: format!("cp:chat:{}", chat.id),
                category: PaletteCategory::Chats,
                icon: if chat.forked_from.is_some() {
                    "icons/git-branch.svg"
                } else if chat.pinned {
                    "icons/pin.svg"
                } else {
                    "icons/chat-bubble.svg"
                },
                title: chat.title.clone(),
                subtitle: (!sub_parts.is_empty()).then(|| sub_parts.join(" · ")),
                badge,
                keywords,
                action: PaletteAction::SwitchChat(chat.id.clone()),
            });
        }

        // 2. Quick Actions
        let has_active_messages = self.active_chat().is_some_and(|c| !c.messages.is_empty());
        let active_pinned = self.active_chat().is_some_and(|c| c.pinned);

        items.push(PaletteItem {
            id: "cp:act:new".into(),
            category: PaletteCategory::Actions,
            icon: "icons/plus.svg",
            title: text.new_chat().to_owned(),
            subtitle: Some(text.command_new_desc().to_owned()),
            badge: Some(format!("{mod_key}K")),
            keywords: "new chat tab fresh conversation".into(),
            action: PaletteAction::NewChat,
        });

        if has_active_messages {
            items.push(PaletteItem {
                id: "cp:act:fork".into(),
                category: PaletteCategory::Actions,
                icon: "icons/git-branch.svg",
                title: text.fork_chat().to_owned(),
                subtitle: Some(text.command_fork_desc().to_owned()),
                badge: Some("/fork".into()),
                keywords: "fork branch duplicate clone thread".into(),
                action: PaletteAction::ForkActiveChat,
            });
            items.push(PaletteItem {
                id: "cp:act:find".into(),
                category: PaletteCategory::Actions,
                icon: "icons/search.svg",
                title: text.shortcut_find_chat().to_owned(),
                subtitle: None,
                badge: Some(format!("{mod_key}F")),
                keywords: "find search messages thread".into(),
                action: PaletteAction::OpenThreadFind,
            });
            items.push(PaletteItem {
                id: "cp:act:export".into(),
                category: PaletteCategory::Actions,
                icon: "icons/download.svg",
                title: text.command_export_desc().to_owned(),
                subtitle: None,
                badge: Some("/export".into()),
                keywords: "export markdown save chat file".into(),
                action: PaletteAction::ExportMarkdown,
            });
        }

        if self.active_id.is_some() {
            items.push(PaletteItem {
                id: "cp:act:pin-chat".into(),
                category: PaletteCategory::Actions,
                icon: if active_pinned {
                    "icons/pin-off.svg"
                } else {
                    "icons/pin.svg"
                },
                title: if active_pinned {
                    text.sidebar_unpin_chat().to_owned()
                } else {
                    text.sidebar_pin_chat().to_owned()
                },
                subtitle: None,
                badge: None,
                keywords: "pin unpin sidebar favorite chat".into(),
                action: PaletteAction::TogglePinActiveChat,
            });
        }

        items.push(PaletteItem {
            id: "cp:act:contrast".into(),
            category: PaletteCategory::Actions,
            icon: "icons/palette.svg",
            title: text.palette_toggle_contrast().to_owned(),
            subtitle: Some(text.settings_contrast_desc().to_owned()),
            badge: Some(if self.settings.contrast {
                text.contrast_strong().to_owned()
            } else {
                text.contrast_default().to_owned()
            }),
            keywords: "contrast strong borders visibility accessibility".into(),
            action: PaletteAction::ToggleContrast,
        });

        items.push(PaletteItem {
            id: "cp:act:sidebar".into(),
            category: PaletteCategory::Actions,
            icon: "icons/sidebar-open.svg",
            title: if self.sidebar_collapsed {
                text.expand_sidebar().to_owned()
            } else {
                text.collapse_sidebar().to_owned()
            },
            subtitle: None,
            badge: None,
            keywords: "sidebar toggle expand collapse panel".into(),
            action: PaletteAction::ToggleSidebar,
        });

        items.push(PaletteItem {
            id: "cp:act:sidebar-search".into(),
            category: PaletteCategory::Actions,
            icon: "icons/search.svg",
            title: text.search_chats().to_owned(),
            subtitle: None,
            badge: None,
            keywords: "search chats sidebar filter books".into(),
            action: PaletteAction::ToggleSidebarSearch,
        });

        items.push(PaletteItem {
            id: "cp:act:check-updates".into(),
            category: PaletteCategory::Actions,
            icon: "icons/download.svg",
            title: text.palette_check_updates().to_owned(),
            subtitle: None,
            badge: None,
            keywords: "update updates upgrade version release latest check".into(),
            action: PaletteAction::CheckForUpdates,
        });

        if !self.open_tabs.is_empty() || self.new_tab_pending {
            items.push(PaletteItem {
                id: "cp:act:close-tab".into(),
                category: PaletteCategory::Actions,
                icon: "icons/close.svg",
                title: text.shortcut_close_tab().to_owned(),
                subtitle: None,
                badge: Some(format!("{mod_key}W")),
                keywords: "close tab active".into(),
                action: PaletteAction::CloseActiveTab,
            });
        }

        self.provider_palette_items(&mut items);

        // 3. Slash Commands
        for cmd in SLASH_COMMANDS {
            let (icon, desc) = slash_command_meta(cmd.id, text);
            items.push(PaletteItem {
                id: format!("cp:cmd:{}", cmd.slug),
                category: PaletteCategory::Commands,
                icon,
                title: cmd.name.to_owned(),
                subtitle: Some(desc.to_owned()),
                badge: Some(cmd.trigger.to_owned()),
                keywords: format!("slash command {} {}", cmd.slug, cmd.trigger),
                action: PaletteAction::SlashCommand(cmd.id),
            });
        }

        // 4. Themes
        items.push(PaletteItem {
            id: "cp:theme:toggle".into(),
            category: PaletteCategory::Themes,
            icon: if self.theme_mode.quick_toggle(self.system_dark) == ThemeMode::Light {
                "icons/sun.svg"
            } else {
                "icons/moon.svg"
            },
            title: if self.theme_mode.quick_toggle(self.system_dark) == ThemeMode::Light {
                text.switch_light().to_owned()
            } else {
                text.switch_dark().to_owned()
            },
            subtitle: None,
            badge: None,
            keywords: "theme toggle light dark switch".into(),
            action: PaletteAction::ToggleTheme,
        });
        for (mode, label, desc, icon) in [
            (
                ThemeMode::Light,
                text.theme_light(),
                text.theme_light_desc(),
                "icons/sun.svg",
            ),
            (
                ThemeMode::Paper,
                text.theme_paper(),
                text.theme_paper_desc(),
                "icons/sun.svg",
            ),
            (
                ThemeMode::Stone,
                text.theme_stone(),
                text.theme_stone_desc(),
                "icons/sun.svg",
            ),
            (
                ThemeMode::Dark,
                text.theme_dark(),
                text.theme_dark_desc(),
                "icons/moon.svg",
            ),
            (
                ThemeMode::Midnight,
                text.theme_midnight(),
                text.theme_midnight_desc(),
                "icons/moon.svg",
            ),
            (
                ThemeMode::Cursor,
                text.theme_cursor(),
                text.theme_cursor_desc(),
                "icons/moon.svg",
            ),
            (
                ThemeMode::Graphite,
                text.theme_graphite(),
                text.theme_graphite_desc(),
                "icons/moon.svg",
            ),
            (
                ThemeMode::Espresso,
                text.theme_espresso(),
                text.theme_espresso_desc(),
                "icons/moon.svg",
            ),
            (
                ThemeMode::Pine,
                text.theme_pine(),
                text.theme_pine_desc(),
                "icons/moon.svg",
            ),
            (
                ThemeMode::Arctic,
                text.theme_arctic(),
                text.theme_arctic_desc(),
                "icons/moon.svg",
            ),
            (
                ThemeMode::Obsidian,
                text.theme_obsidian(),
                text.theme_obsidian_desc(),
                "icons/moon.svg",
            ),
            (
                ThemeMode::Auto,
                text.theme_auto(),
                text.theme_auto_desc(),
                "icons/monitor.svg",
            ),
        ] {
            items.push(PaletteItem {
                id: format!("cp:theme:{mode:?}"),
                category: PaletteCategory::Themes,
                icon,
                title: text.palette_theme_item(label),
                subtitle: Some(desc.to_owned()),
                badge: (self.theme_mode == mode).then(|| text.palette_badge_active().to_owned()),
                keywords: format!("theme palette appearance {label}"),
                action: PaletteAction::SetTheme(mode),
            });
        }

        // 5. Settings sections
        for tab in SettingsTab::ALL {
            let (icon, label, desc, kw) = settings_tab_meta(tab, text);
            items.push(PaletteItem {
                id: format!("cp:set:{tab:?}"),
                category: PaletteCategory::Settings,
                icon,
                title: text.palette_settings_item(label),
                subtitle: Some(desc.to_owned()),
                badge: (tab == SettingsTab::General).then(|| format!("{mod_key},")),
                keywords: format!("settings preferences {kw}"),
                action: PaletteAction::OpenSettings(tab),
            });
        }

        items
    }

    pub(super) fn filtered_command_palette_items(&self) -> Vec<PaletteItem> {
        filter_palette_items(
            self.build_command_palette_items(),
            &self.command_palette.query,
        )
    }

    pub(super) fn execute_palette_action(&mut self, action: PaletteAction, cx: &mut Context<Self>) {
        let restores_composer = !matches!(
            action,
            PaletteAction::OpenSettings(_)
                | PaletteAction::OpenThreadFind
                | PaletteAction::ToggleSidebarSearch
                | PaletteAction::SlashCommand(
                    SlashCommandId::Settings | SlashCommandId::Usage | SlashCommandId::Stats
                )
        );
        self.close_command_palette(restores_composer, cx);

        match action {
            PaletteAction::SelectProvider(connection, model) => {
                self.choose_chat_model(connection, model, cx);
            }
            PaletteAction::SwitchChat(id) => {
                self.select_chat(id, cx);
                self.pending_composer_focus = true;
            }
            PaletteAction::SlashCommand(cmd_id) => {
                if cmd_id == SlashCommandId::Goal
                    && self.active_chat().is_none_or(|c| c.goal.is_none())
                {
                    self.composer_input
                        .update(cx, |ti, cx| ti.set_value("/goal ".to_string(), cx));
                    self.pending_composer_focus = true;
                    cx.notify();
                } else {
                    self.submit_slash_command(cmd_id, "", cx);
                }
            }
            PaletteAction::SetTheme(mode) => {
                let lang = self.settings.language;
                let label = match mode {
                    ThemeMode::Light => lang.theme_light(),
                    ThemeMode::Paper => lang.theme_paper(),
                    ThemeMode::Stone => lang.theme_stone(),
                    ThemeMode::Dark => lang.theme_dark(),
                    ThemeMode::Midnight => lang.theme_midnight(),
                    ThemeMode::Cursor => lang.theme_cursor(),
                    ThemeMode::Graphite => lang.theme_graphite(),
                    ThemeMode::Espresso => lang.theme_espresso(),
                    ThemeMode::Pine => lang.theme_pine(),
                    ThemeMode::Arctic => lang.theme_arctic(),
                    ThemeMode::Obsidian => lang.theme_obsidian(),
                    ThemeMode::Auto => lang.theme_auto(),
                };
                self.set_theme_mode(mode, cx);
                self.show_toast(lang.toast_theme(label), None, cx);
            }
            PaletteAction::ToggleTheme => {
                self.toggle_theme(cx);
            }
            PaletteAction::ToggleContrast => {
                let next = !self.settings.contrast;
                self.set_contrast(next, cx);
                let msg = if next {
                    self.settings.language.toast_contrast_strong()
                } else {
                    self.settings.language.toast_contrast_default()
                };
                self.show_toast(msg, None, cx);
            }
            PaletteAction::OpenSettings(tab) => {
                self.open_settings(Some(tab), cx);
            }
            PaletteAction::NewChat => {
                self.new_chat(cx);
            }
            PaletteAction::ForkActiveChat => {
                if let Some(id) = self.active_id.clone() {
                    self.fork_chat_latest(&id, None, cx);
                }
            }
            PaletteAction::ToggleSidebar => {
                self.sidebar_collapsed = !self.sidebar_collapsed;
                self.persist();
                cx.notify();
            }
            PaletteAction::ToggleSidebarSearch => {
                self.sidebar_collapsed = false;
                self.search_open = true;
                self.pending_sidebar_search_focus = true;
                self.persist();
                cx.notify();
            }
            PaletteAction::OpenThreadFind => {
                if self.active_chat().is_some_and(|c| !c.messages.is_empty()) {
                    self.thread_find_open = true;
                    self.pending_thread_find_focus = true;
                    cx.notify();
                }
            }
            PaletteAction::ExportMarkdown => {
                self.export_active_markdown(cx);
            }
            PaletteAction::CloseActiveTab => {
                self.close_active_tab(cx);
            }
            PaletteAction::TogglePinActiveChat => {
                if let Some(id) = self.active_id.clone() {
                    self.toggle_pin_chat(&id, cx);
                }
            }
            PaletteAction::CheckForUpdates => {
                self.open_settings(Some(SettingsTab::General), cx);
                self.check_for_app_updates(cx);
            }
        }
    }

    pub fn render_command_palette(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme();
        let text = self.settings.language;
        let mode = self.settings.motion;
        let now = Instant::now();
        let p = self.command_palette.progress(now, mode);
        let alpha = ease_reveal(p);
        let eased = ease_glide(p);
        let travel = mode.travel(12.0, 4.0);
        let caret = self.caret_on();
        let open = self.command_palette.open;

        let items = self.filtered_command_palette_items();
        if !items.is_empty() && self.command_palette.selected >= items.len() {
            self.command_palette.selected = items.len() - 1;
        }
        let selected_idx = self.command_palette.selected;
        if open && std::mem::take(&mut self.command_palette.reveal_selection) {
            // Account for category header items preceding `selected_idx`.
            let mut visual_row = 0usize;
            let mut prev_cat = None;
            for (i, item) in items.iter().enumerate() {
                if prev_cat != Some(item.category) {
                    visual_row += 1;
                    prev_cat = Some(item.category);
                }
                if i == selected_idx {
                    break;
                }
                visual_row += 1;
            }
            self.command_palette.scroll.scroll_to_item(visual_row);
        }

        let has_query = !self.command_palette.query.is_empty();
        let hp_clear = self.hover_p("cp:clear", HOVER_CONTROL, cx);
        let input_el = if open {
            self.command_palette_input.update(cx, |ti, cx| {
                ti.render_styled(theme, window, cx, px(34.0), px(14.0), caret)
                    .into_any_element()
            })
        } else {
            super::settings::static_input_preview(
                &self.command_palette_input,
                px(34.0),
                px(14.0),
                theme,
                cx,
            )
        };

        let mut rows: Vec<AnyElement> = Vec::with_capacity(items.len() + 6);
        let mut last_cat: Option<PaletteCategory> = None;
        for (idx, item) in items.into_iter().enumerate() {
            if last_cat != Some(item.category) {
                last_cat = Some(item.category);
                let cat_label = item.category.label(text);
                rows.push(
                    div()
                        .px_3()
                        .pt(if rows.is_empty() { px(6.0) } else { px(10.0) })
                        .pb_1()
                        .font_family(FONT_MONO)
                        .text_size(px(10.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.muted)
                        .child(if text == Language::English {
                            cat_label.to_uppercase()
                        } else {
                            cat_label.to_owned()
                        })
                        .into_any_element(),
                );
            }
            let is_selected = idx == selected_idx;
            let row_key = format!("cp:row:{}", item.id);
            let hp = self.hover_p(&row_key, HOVER_CONTROL, cx);
            let action = item.action;
            let row_id = SharedString::from(format!("cp-row-{idx}"));

            rows.push(
                div()
                    .id(row_id)
                    .relative()
                    .mx_1p5()
                    .px_2p5()
                    .py_2()
                    .rounded(radius::MD)
                    .border(px(theme.border_width()))
                    .border_color(if is_selected {
                        if theme.contrast {
                            Hsla::from(theme.accent)
                        } else {
                            with_alpha(theme.accent, 0.35)
                        }
                    } else {
                        Hsla::from(gpui::rgba(0x00000000))
                    })
                    .bg(if is_selected {
                        theme.accent_soft
                    } else {
                        hover_mix(gpui::rgba(0x00000000), theme.surface_2, hp)
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2p5()
                    .when(open, |el| {
                        el.cursor_pointer()
                            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                this.set_hover(&row_key, *hovered, cx);
                                if *hovered && this.command_palette.selected != idx {
                                    this.command_palette.selected = idx;
                                    cx.notify();
                                }
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.execute_palette_action(action.clone(), cx);
                                }),
                            )
                    })
                    .when(is_selected, |el| {
                        el.child(
                            div()
                                .absolute()
                                .left(px(3.0))
                                .top(px(7.0))
                                .bottom(px(7.0))
                                .w(px(2.5))
                                .rounded_full()
                                .bg(theme.accent),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap_2p5()
                            .pl_1()
                            .child(
                                svg()
                                    .path(item.icon)
                                    .size(px(15.0))
                                    .flex_shrink_0()
                                    .text_color(if is_selected {
                                        theme.accent_ink
                                    } else {
                                        hover_mix(theme.muted, theme.fg, hp)
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.0))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(13.0))
                                            .font_weight(if is_selected {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::MEDIUM
                                            })
                                            .text_color(theme.fg)
                                            .child(item.title),
                                    )
                                    .when_some(item.subtitle, |el, sub| {
                                        el.child(
                                            div()
                                                .truncate()
                                                .text_size(px(11.5))
                                                .text_color(theme.muted)
                                                .child(sub),
                                        )
                                    }),
                            ),
                    )
                    .when_some(item.badge, |el, badge| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .px_1p5()
                                .py(px(2.0))
                                .rounded(radius::XS)
                                .border(px(1.0))
                                .border_color(if is_selected {
                                    with_alpha(theme.accent, 0.35)
                                } else {
                                    Hsla::from(theme.hairline())
                                })
                                .bg(if is_selected {
                                    theme.surface
                                } else {
                                    theme.surface_2
                                })
                                .font_family(FONT_MONO)
                                .text_size(px(10.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if is_selected {
                                    theme.accent_ink
                                } else {
                                    theme.muted
                                })
                                .child(badge),
                        )
                    })
                    .into_any_element(),
            );
        }

        div()
            .id("command-palette-backdrop")
            .when(open, |el| el.occlude())
            .absolute()
            .top(px(TITLEBAR_HEIGHT))
            .left_0()
            .right_0()
            .bottom_0()
            .bg(with_alpha(theme.overlay, alpha * 0.52))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(52.0))
            .px_4()
            .when(open, |el| {
                el.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_command_palette(true, cx);
                    }),
                )
            })
            .child(
                div()
                    .id("command-palette-card")
                    .occlude()
                    .relative()
                    .top(px((1.0 - eased) * -travel))
                    .opacity(alpha)
                    .w(px(560.0))
                    .max_w_full()
                    .rounded(radius::XL)
                    .border(px(theme.border_width()))
                    .border_color(theme.border_strong())
                    .bg(theme.surface)
                    .shadow(scale_shadows(&theme.shadow_lg(), alpha))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    // Search header
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2p5()
                            .px_4()
                            .py_2p5()
                            .border_b(px(theme.border_width()))
                            .border_color(theme.hairline())
                            .child(Icon::Search.render(px(16.0), theme.accent_ink, eased * 0.5))
                            .child(div().flex_1().min_w_0().child(input_el))
                            .when(has_query && open, |el| {
                                el.child(
                                    div()
                                        .id("cp-clear-btn")
                                        .cursor_pointer()
                                        .flex()
                                        .size(px(22.0))
                                        .items_center()
                                        .justify_center()
                                        .rounded(radius::SM)
                                        .bg(hover_mix(
                                            gpui::rgba(0x00000000),
                                            theme.surface_2,
                                            hp_clear,
                                        ))
                                        .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                            this.set_hover("cp:clear", *h, cx);
                                        }))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.command_palette.query.clear();
                                                this.command_palette.selected = 0;
                                                this.command_palette_input
                                                    .update(cx, |ti, cx| ti.clear(cx));
                                                cx.notify();
                                            }),
                                        )
                                        .child(Icon::Close.render(
                                            px(12.0),
                                            hover_mix(theme.muted, theme.fg, hp_clear),
                                            hp_clear,
                                        )),
                                )
                            })
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px_1p5()
                                    .py(px(2.0))
                                    .rounded(radius::XS)
                                    .border(px(1.0))
                                    .border_color(theme.hairline())
                                    .bg(theme.surface_2)
                                    .font_family(FONT_MONO)
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(theme.muted)
                                    .child("Esc"),
                            ),
                    )
                    // Results body
                    .child(if rows.is_empty() {
                        div()
                            .py_8()
                            .px_4()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_1p5()
                            .text_size(px(13.0))
                            .text_color(theme.muted)
                            .child(text.palette_no_matches())
                            .into_any_element()
                    } else {
                        div()
                            .id("command-palette-list")
                            .max_h(px(380.0))
                            .overflow_y_scroll()
                            .track_scroll(&self.command_palette.scroll)
                            .py_1p5()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .children(rows)
                            .into_any_element()
                    })
                    // Footer hints
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .px_4()
                            .py_2()
                            .border_t(px(theme.border_width()))
                            .border_color(theme.hairline())
                            .bg(theme.bg)
                            .font_family(FONT_MONO)
                            .text_size(px(10.0))
                            .text_color(theme.muted)
                            .child(text.palette_footer_nav())
                            .child(text.palette_footer_prefixes()),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{PaletteAction, PaletteCategory, PaletteItem, filter_palette_items};
    use crate::commands::SlashCommandId;
    use crate::theme::ThemeMode;
    use crate::ui::settings::SettingsTab;

    fn sample_items() -> Vec<PaletteItem> {
        vec![
            PaletteItem {
                id: "chat-1".into(),
                category: PaletteCategory::Chats,
                icon: "icons/chat-bubble.svg",
                title: "Rust Async Architecture".into(),
                subtitle: Some("Work · #rust".into()),
                badge: None,
                keywords: "chat Work #rust".into(),
                action: PaletteAction::SwitchChat("c1".into()),
            },
            PaletteItem {
                id: "chat-2".into(),
                category: PaletteCategory::Chats,
                icon: "icons/chat-bubble.svg",
                title: "Weekend Recipes".into(),
                subtitle: Some("Personal".into()),
                badge: None,
                keywords: "chat Personal".into(),
                action: PaletteAction::SwitchChat("c2".into()),
            },
            PaletteItem {
                id: "cmd-compact".into(),
                category: PaletteCategory::Commands,
                icon: "icons/compact.svg",
                title: "Compact".into(),
                subtitle: Some("Summarize older messages".into()),
                badge: Some("/compact".into()),
                keywords: "slash command compact".into(),
                action: PaletteAction::SlashCommand(SlashCommandId::Compact),
            },
            PaletteItem {
                id: "theme-cursor".into(),
                category: PaletteCategory::Themes,
                icon: "icons/moon.svg",
                title: "Theme: Cursor".into(),
                subtitle: Some("Matte obsidian".into()),
                badge: None,
                keywords: "theme palette cursor".into(),
                action: PaletteAction::SetTheme(ThemeMode::Cursor),
            },
            PaletteItem {
                id: "act-contrast".into(),
                category: PaletteCategory::Actions,
                icon: "icons/palette.svg",
                title: "Toggle Strong Contrast".into(),
                subtitle: None,
                badge: Some("Default".into()),
                keywords: "contrast borders".into(),
                action: PaletteAction::ToggleContrast,
            },
            PaletteItem {
                id: "set-model".into(),
                category: PaletteCategory::Settings,
                icon: "icons/sparkles.svg",
                title: "Settings: Model".into(),
                subtitle: Some("Choose default model".into()),
                badge: None,
                keywords: "settings model temperature".into(),
                action: PaletteAction::OpenSettings(SettingsTab::Model),
            },
        ]
    }

    #[test]
    fn palette_filters_across_categories_and_supports_mode_prefixes() {
        let all = filter_palette_items(sample_items(), "");
        assert_eq!(all.len(), 6);

        let commands_only = filter_palette_items(sample_items(), ">");
        assert!(
            commands_only
                .iter()
                .all(|i| i.category != PaletteCategory::Chats)
        );
        assert_eq!(commands_only.len(), 4);

        let chats_only = filter_palette_items(sample_items(), "#rust");
        assert_eq!(chats_only.len(), 1);
        assert_eq!(chats_only[0].id, "chat-1");

        let by_slash = filter_palette_items(sample_items(), "/comp");
        assert_eq!(by_slash.len(), 1);
        assert_eq!(by_slash[0].id, "cmd-compact");

        let contrast = filter_palette_items(sample_items(), "strong contrast");
        assert_eq!(contrast.len(), 1);
        assert_eq!(contrast[0].id, "act-contrast");

        let settings = filter_palette_items(sample_items(), "temperature");
        assert_eq!(settings.len(), 1);
        assert_eq!(settings[0].id, "set-model");
    }

    #[test]
    fn palette_ranks_prefix_matches_ahead_of_keyword_matches() {
        let hits = filter_palette_items(sample_items(), "cur");
        assert_eq!(hits[0].id, "theme-cursor");

        let hits = filter_palette_items(sample_items(), "rust");
        assert_eq!(hits[0].id, "chat-1");
    }
}
