//! Centered two-pane Settings modal: live search, categorized sidebar navigation,
//! visual option cards, animated toggles, Escape-dismissal logic, and section panes.

use crate::app_text::Language;
use crate::assets::FONT_MONO;
use crate::models::{MIN_PREDICTION_TIMEOUT_MS, MotionMode, ProviderMode};
use crate::theme::{
    ThemeLook, ThemeMode, UtterTheme, color_mix, ease_glide, ease_reveal, ease_spring, hover_mix,
    mix_shadows, radius, reveal, scale_shadows, spacing, typography, with_alpha,
};
use crate::ui::animations::{HOVER_CARD, HOVER_CONTROL, HOVER_ICON, MotionCue, MotionTrack};
use crate::ui::app::{UpdateState, UtterApp};
use crate::ui::icons::Icon;
use crate::ui::performance_metrics::PerformancePane;
use crate::ui::text_input::TextInput;
use crate::ui::titlebar::TITLEBAR_HEIGHT;
use crate::ui::tooltip::ControlHint;
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::cell::Cell;
use std::collections::HashMap;
use std::f32::consts::PI;
use std::rc::Rc;
use std::time::Instant;

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Sections inside the Settings modal, grouped by category in the left rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    General,
    Appearance,
    Shortcuts,
    Model,
    Providers,
    Harness,
    Usage,
    Performance,
    Data,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsCategory {
    Preferences,
    Agent,
    Workspace,
}

impl SettingsTab {
    /// All settings sections in left-sidebar display order.
    pub const ALL: [Self; 9] = [
        Self::General,
        Self::Appearance,
        Self::Shortcuts,
        Self::Model,
        Self::Providers,
        Self::Harness,
        Self::Usage,
        Self::Performance,
        Self::Data,
    ];

    /// Parses a `/settings <section>` argument into a tab.
    pub fn from_arg(arg: &str) -> Option<Self> {
        match arg.trim().to_ascii_lowercase().as_str() {
            "general" | "gen" | "input" | "language" | "composer" | "predictions" | "tray"
            | "overlay" | "hotkey" => Some(Self::General),
            "appearance" | "theme" | "motion" | "contrast" | "look" => Some(Self::Appearance),
            "shortcuts" | "shortcut" | "keys" | "keybindings" | "keyboard" => Some(Self::Shortcuts),
            "model" | "models" | "prompt" | "reasoning" | "temperature" => Some(Self::Model),
            "provider" | "providers" | "api" | "chatgpt" | "search" | "web" | "account"
            | "accounts" => Some(Self::Providers),
            "harness" | "tools" | "tool" | "permissions" | "permission" | "mcp" | "folders"
            | "agent" => Some(Self::Harness),
            "usage" | "quota" | "activity" | "cost" => Some(Self::Usage),
            "performance" | "performance & metrics" | "metrics" | "cpu" | "ram" | "gpu" => {
                Some(Self::Performance)
            }
            "data" | "reset" | "export" | "import" | "backup" => Some(Self::Data),
            _ => None,
        }
    }

    /// Steps to the next or previous section in display order (wraps around).
    pub fn step(self, delta: isize) -> Self {
        let idx = Self::ALL.iter().position(|&t| t == self).unwrap_or(0) as isize;
        let len = Self::ALL.len() as isize;
        Self::ALL[(idx + delta).rem_euclid(len) as usize]
    }

    fn category(self) -> SettingsCategory {
        match self {
            Self::General | Self::Appearance | Self::Shortcuts => SettingsCategory::Preferences,
            Self::Model | Self::Providers | Self::Harness | Self::Usage => SettingsCategory::Agent,
            Self::Performance | Self::Data => SettingsCategory::Workspace,
        }
    }

    fn icon_path(self) -> &'static str {
        match self {
            Self::General => "icons/settings.svg",
            Self::Appearance => "icons/palette.svg",
            Self::Shortcuts => "icons/keyboard.svg",
            Self::Model => "icons/sparkles.svg",
            Self::Providers => "icons/globe.svg",
            Self::Harness => "icons/shield.svg",
            Self::Usage => "icons/chart.svg",
            Self::Performance => "icons/monitor.svg",
            Self::Data => "icons/database.svg",
        }
    }

    fn label(self, text: Language) -> &'static str {
        match self {
            Self::General => text.settings_tab_general(),
            Self::Appearance => text.settings_tab_appearance(),
            Self::Shortcuts => text.settings_tab_shortcuts(),
            Self::Model => text.settings_tab_model(),
            Self::Providers => text.settings_tab_providers(),
            Self::Harness => text.settings_tab_harness(),
            Self::Usage => text.settings_tab_usage(),
            Self::Performance => text.settings_tab_performance(),
            Self::Data => text.settings_tab_data(),
        }
    }

    fn subtitle(self, text: Language) -> &'static str {
        match self {
            Self::General => text.settings_sub_general(),
            Self::Appearance => text.settings_sub_appearance(),
            Self::Shortcuts => text.settings_sub_shortcuts(),
            Self::Model => text.settings_sub_model(),
            Self::Providers => text.settings_sub_providers(),
            Self::Harness => text.settings_sub_harness(),
            Self::Usage => text.settings_sub_usage(),
            Self::Performance => text.settings_sub_performance(),
            Self::Data => text.settings_sub_data(),
        }
    }
}

type NavRectCell = Rc<Cell<Option<(f32, f32)>>>;

/// Ephemeral UI state for the Settings modal (not persisted to disk).
pub struct SettingsUiState {
    pub active_tab: SettingsTab,
    pub confirm_reset: bool,
    pub confirm_profile_removal: Option<usize>,
    pub confirm_active_api_disconnect: bool,
    modal_anim: Option<(MotionTrack, MotionCue)>,
    pub(super) pane_opened_at: Option<Instant>,
    pub(super) pane_dir: f32,
    search_results_opened_at: Option<Instant>,
    last_search_sig: String,
    provider_editor: Option<ProviderMode>,
    provider_body_opened_at: Option<Instant>,
    usage_bars_opened_at: Option<Instant>,
    nav_container_top: Rc<Cell<f32>>,
    nav_rects: [NavRectCell; SettingsTab::ALL.len()],
    nav_pill_y: Option<MotionTrack>,
    nav_pill_h: Option<MotionTrack>,
    nav_pill_alpha: f32,
    tab_active_p: [f32; SettingsTab::ALL.len()],
    tab_dim_p: [f32; SettingsTab::ALL.len()],
    performance: Option<PerformancePane>,
    folders_dim_p: f32,
    search_mode_p: f32,
    search_clear_p: f32,
    selections: [Option<MotionTrack>; 6],
    toggle_tracks: HashMap<&'static str, MotionTrack>,
    card_select: HashMap<&'static str, f32>,
    pill_active: HashMap<&'static str, f32>,
    input_focus: HashMap<&'static str, f32>,
    value_pulses: HashMap<&'static str, Instant>,
    predictions_expand: f32,
    predictions_h: Rc<Cell<f32>>,
    quick_overlay_expand: f32,
    quick_overlay_h: Rc<Cell<f32>>,
    pub(super) recording_quick_hotkey: bool,
    pub(super) quick_hotkey_record_hint: Option<&'static str>,
    model_menu_p: f32,
    theme_menu_p: f32,
    override_banner_p: f32,
    override_banner_label: Option<String>,
    override_banner_h: Rc<Cell<f32>>,
    pub(super) harness_expand: f32,
    pub(super) harness_yolo_h: Rc<Cell<f32>>,
    pub(super) harness_extra_h: Rc<Cell<f32>>,
    pub(super) harness_rules_h: Rc<Cell<f32>>,
    reset_confirm_p: f32,
    reset_bar_h: Rc<Cell<f32>>,
    temp_display: Option<MotionTrack>,
    temp_drag_p: f32,
    initialized_live: bool,
    body_scroll: ScrollHandle,
    body_viewport_bottom: Rc<Cell<f32>>,
    scroll_theme_menu_into_view: Rc<Cell<bool>>,
}

impl Default for SettingsUiState {
    fn default() -> Self {
        let mut tab_active_p = [0.0; SettingsTab::ALL.len()];
        tab_active_p[0] = 1.0;
        Self {
            active_tab: SettingsTab::default(),
            confirm_reset: false,
            confirm_profile_removal: None,
            confirm_active_api_disconnect: false,
            modal_anim: None,
            pane_opened_at: None,
            pane_dir: 0.0,
            search_results_opened_at: None,
            last_search_sig: String::new(),
            provider_editor: None,
            provider_body_opened_at: None,
            usage_bars_opened_at: None,
            nav_container_top: Rc::new(Cell::new(0.0)),
            nav_rects: std::array::from_fn(|_| Rc::new(Cell::new(None))),
            nav_pill_y: None,
            nav_pill_h: None,
            nav_pill_alpha: 1.0,
            tab_active_p,
            tab_dim_p: [1.0; SettingsTab::ALL.len()],
            performance: None,
            folders_dim_p: 1.0,
            search_mode_p: 0.0,
            search_clear_p: 0.0,
            selections: [None; 6],
            toggle_tracks: HashMap::new(),
            card_select: HashMap::new(),
            pill_active: HashMap::new(),
            input_focus: HashMap::new(),
            value_pulses: HashMap::new(),
            predictions_expand: 0.0,
            predictions_h: Rc::new(Cell::new(0.0)),
            quick_overlay_expand: 0.0,
            quick_overlay_h: Rc::new(Cell::new(0.0)),
            recording_quick_hotkey: false,
            quick_hotkey_record_hint: None,
            model_menu_p: 0.0,
            theme_menu_p: 0.0,
            override_banner_p: 0.0,
            override_banner_label: None,
            override_banner_h: Rc::new(Cell::new(0.0)),
            harness_expand: 0.0,
            harness_yolo_h: Rc::new(Cell::new(0.0)),
            harness_extra_h: Rc::new(Cell::new(0.0)),
            harness_rules_h: Rc::new(Cell::new(0.0)),
            reset_confirm_p: 0.0,
            reset_bar_h: Rc::new(Cell::new(0.0)),
            temp_display: None,
            temp_drag_p: 0.0,
            initialized_live: false,
            body_scroll: ScrollHandle::default(),
            body_viewport_bottom: Rc::new(Cell::new(0.0)),
            scroll_theme_menu_into_view: Rc::new(Cell::new(false)),
        }
    }
}

impl SettingsUiState {
    /// Begins opening the Settings modal from its current painted progress.
    pub fn begin_open(&mut self, now: Instant, mode: MotionMode) {
        let from = self.modal_progress(false, now, mode);
        self.modal_anim = mode.animated().then(|| {
            (
                MotionTrack::retarget(None, from, 1.0, now, mode, MotionCue::PopoverIn),
                MotionCue::PopoverIn,
            )
        });
        self.pane_opened_at = mode.animated().then_some(now);
        self.pane_dir = if mode.animated() { 1.0 } else { 0.0 };
        self.usage_bars_opened_at =
            (mode.animated() && self.active_tab == SettingsTab::Usage).then_some(now);
        self.provider_editor = None;
        self.provider_body_opened_at = None;
        self.search_results_opened_at = None;
        self.initialized_live = false;
        self.nav_pill_y = None;
        self.nav_pill_h = None;
        self.nav_pill_alpha = 1.0;
        let active_idx = self.active_tab as usize;
        for (i, v) in self.tab_active_p.iter_mut().enumerate() {
            *v = if i == active_idx { 1.0 } else { 0.0 };
        }
        self.tab_dim_p.fill(1.0);
        self.folders_dim_p = 1.0;
        self.search_mode_p = 0.0;
        self.search_clear_p = 0.0;
        self.model_menu_p = 0.0;
        self.theme_menu_p = 0.0;
        self.scroll_theme_menu_into_view.set(false);
        self.reset_confirm_p = 0.0;
        self.temp_drag_p = 0.0;
        self.temp_display = None;
        self.value_pulses.clear();
        self.input_focus.clear();
    }

    /// Begins closing the Settings modal from its current painted progress.
    pub fn begin_close(&mut self, now: Instant, mode: MotionMode) {
        let from = self.modal_progress(true, now, mode);
        self.on_close();
        self.modal_anim = (mode.animated() && from > 0.0).then(|| {
            (
                MotionTrack::retarget(None, from, 0.0, now, mode, MotionCue::PopoverOut),
                MotionCue::PopoverOut,
            )
        });
    }

    /// Current normalized visibility `0.0..=1.0` for modal entrance, rest, and exit.
    pub fn modal_progress(&self, open: bool, now: Instant, mode: MotionMode) -> f32 {
        if let Some((track, cue)) = self.modal_anim {
            track.sample(now, mode, cue)
        } else if open {
            1.0
        } else {
            0.0
        }
    }

    /// True while Settings is open or still playing its exit fade.
    pub fn is_visible(&self, open: bool, now: Instant, mode: MotionMode) -> bool {
        open || self.modal_progress(false, now, mode) > 0.0
    }

    /// True while the modal open/close transition is actively running.
    pub fn is_modal_animating(&self, now: Instant, mode: MotionMode) -> bool {
        self.modal_anim
            .is_some_and(|(track, cue)| track.running(now, mode, cue))
    }

    /// Drops settled animation tracks so idle frames do zero work.
    pub fn prune_settled(&mut self, now: Instant, mode: MotionMode) {
        if let Some((track, cue)) = self.modal_anim
            && !track.running(now, mode, cue)
        {
            self.modal_anim = None;
        }
        for slot in &mut self.selections {
            if let Some(track) = *slot
                && !track.running(now, mode, MotionCue::SettingsSelection)
            {
                *slot = None;
            }
        }
        self.toggle_tracks
            .retain(|_, track| track.running(now, mode, MotionCue::SettingsSelection));
        if let Some(track) = self.nav_pill_y
            && !track.running(now, mode, MotionCue::SettingsNav)
        {
            self.nav_pill_y = None;
        }
        if let Some(track) = self.nav_pill_h
            && !track.running(now, mode, MotionCue::SettingsNav)
        {
            self.nav_pill_h = None;
        }
        if let Some(track) = self.temp_display
            && !track.running(now, mode, MotionCue::SettingsSelection)
        {
            self.temp_display = None;
        }
        let pane_span = mode.duration(MotionCue::SettingsPane) + mode.travel(0.032, 0.0) * 4.0;
        let bar_span = mode.duration(MotionCue::SettingsBar) + mode.travel(0.06, 0.0) * 4.0;
        if let Some(at) = self.pane_opened_at
            && now.saturating_duration_since(at).as_secs_f32() >= pane_span
        {
            self.pane_opened_at = None;
        }
        if let Some(at) = self.search_results_opened_at
            && now.saturating_duration_since(at).as_secs_f32() >= pane_span
        {
            self.search_results_opened_at = None;
        }
        if let Some(at) = self.provider_body_opened_at
            && mode.progress(
                MotionCue::SettingsPane,
                now.saturating_duration_since(at).as_secs_f32(),
            ) >= 1.0
        {
            self.provider_body_opened_at = None;
        }
        if let Some(at) = self.usage_bars_opened_at
            && now.saturating_duration_since(at).as_secs_f32() >= bar_span
        {
            self.usage_bars_opened_at = None;
        }
        self.value_pulses.retain(|_, at| {
            mode.progress(
                MotionCue::ValuePulse,
                now.saturating_duration_since(*at).as_secs_f32(),
            ) < 1.0
        });
        if self.override_banner_p <= 0.0 {
            self.override_banner_label = None;
        }
    }

    /// Switches the active Settings section, resets scroll to top, and clears armed reset confirmation.
    #[cfg(test)]
    pub fn select_tab(&mut self, tab: SettingsTab) {
        self.select_tab_animated(tab, Instant::now(), MotionMode::Full);
    }

    /// Switches the active Settings section with directional choreography and sliding nav pill retarget.
    pub fn select_tab_animated(&mut self, tab: SettingsTab, now: Instant, mode: MotionMode) {
        let old = self.active_tab;
        if old != tab {
            let old_idx = old as usize;
            let new_idx = tab as usize;
            self.pane_dir = if new_idx > old_idx { 1.0 } else { -1.0 };
            self.pane_opened_at = mode.animated().then_some(now);
            self.provider_body_opened_at = None;
            if tab == SettingsTab::Usage {
                self.usage_bars_opened_at = mode.animated().then_some(now);
            }
            if mode.animated()
                && let (Some((old_y, old_h)), Some((new_y, new_h))) =
                    (self.nav_rects[old_idx].get(), self.nav_rects[new_idx].get())
            {
                self.nav_pill_y = Some(MotionTrack::retarget(
                    self.nav_pill_y,
                    old_y,
                    new_y,
                    now,
                    mode,
                    MotionCue::SettingsNav,
                ));
                self.nav_pill_h = Some(MotionTrack::retarget(
                    self.nav_pill_h,
                    old_h,
                    new_h,
                    now,
                    mode,
                    MotionCue::SettingsNav,
                ));
            } else {
                self.nav_pill_y = None;
                self.nav_pill_h = None;
            }
            self.body_scroll.set_offset(point(px(0.0), px(0.0)));
            self.scroll_theme_menu_into_view.set(false);
        }
        self.active_tab = tab;
        self.cancel_reset();
    }

    pub(super) fn trigger_provider_body(&mut self, now: Instant, mode: MotionMode) {
        self.confirm_profile_removal = None;
        self.provider_body_opened_at = mode.animated().then_some(now);
    }

    pub(super) fn trigger_value_pulse(
        &mut self,
        key: &'static str,
        now: Instant,
        mode: MotionMode,
    ) {
        if mode.animated() {
            self.value_pulses.insert(key, now);
        }
    }

    pub(super) fn value_pulse_amount(
        &self,
        key: &'static str,
        now: Instant,
        mode: MotionMode,
    ) -> f32 {
        if !mode.animated() {
            return 0.0;
        }
        let Some(at) = self.value_pulses.get(key) else {
            return 0.0;
        };
        let p = mode.progress(
            MotionCue::ValuePulse,
            now.saturating_duration_since(*at).as_secs_f32(),
        );
        if p >= 1.0 { 0.0 } else { (1.0 - p) * (1.0 - p) }
    }

    pub(super) fn start_temp_glide(&mut self, from: f32, to: f32, now: Instant, mode: MotionMode) {
        if !mode.animated() || (from - to).abs() < 0.001 {
            self.temp_display = None;
            return;
        }
        self.temp_display = Some(MotionTrack::retarget(
            self.temp_display,
            from,
            to,
            now,
            mode,
            MotionCue::SettingsSelection,
        ));
    }

    pub(super) fn clear_temp_glide(&mut self) {
        self.temp_display = None;
    }

    pub(super) fn display_temperature(&self, actual: f32, now: Instant, mode: MotionMode) -> f32 {
        if !mode.animated() {
            return actual;
        }
        self.temp_display
            .filter(|t| (t.to_value() - actual).abs() < 0.005)
            .map_or(actual, |t| {
                t.sample(now, mode, MotionCue::SettingsSelection)
            })
    }

    pub(super) fn card_p(&self, key: &'static str, selected: bool) -> f32 {
        self.card_select
            .get(key)
            .copied()
            .unwrap_or(if selected { 1.0 } else { 0.0 })
    }

    pub(super) fn pill_p(&self, key: &'static str, selected: bool) -> f32 {
        self.pill_active
            .get(key)
            .copied()
            .unwrap_or(if selected { 1.0 } else { 0.0 })
    }

    pub(super) fn input_focus_p(&self, key: &'static str, focused: bool) -> f32 {
        self.input_focus
            .get(key)
            .copied()
            .unwrap_or(if focused { 1.0 } else { 0.0 })
    }

    pub(super) fn invalidate_layout_caches(&mut self) {
        self.nav_pill_y = None;
        self.nav_pill_h = None;
        for cell in &self.nav_rects {
            cell.set(None);
        }
        self.predictions_h.set(0.0);
        self.override_banner_h.set(0.0);
        self.harness_yolo_h.set(0.0);
        self.harness_extra_h.set(0.0);
        self.harness_rules_h.set(0.0);
        self.reset_bar_h.set(0.0);
    }

    pub(super) fn start_toggle(
        &mut self,
        key: &'static str,
        from_on: bool,
        to_on: bool,
        now: Instant,
        mode: MotionMode,
    ) {
        if !mode.animated() || from_on == to_on {
            self.toggle_tracks.remove(key);
            return;
        }
        let existing = self.toggle_tracks.get(key).copied();
        let track = MotionTrack::retarget(
            existing,
            if from_on { 1.0 } else { 0.0 },
            if to_on { 1.0 } else { 0.0 },
            now,
            mode,
            MotionCue::SettingsSelection,
        );
        self.toggle_tracks.insert(key, track);
    }

    pub(super) fn toggle_progress(
        &self,
        key: &'static str,
        on: bool,
        now: Instant,
        mode: MotionMode,
    ) -> f32 {
        let target = if on { 1.0 } else { 0.0 };
        self.toggle_tracks
            .get(key)
            .filter(|t| t.to_value() == target)
            .map_or(target, |t| {
                t.sample(now, mode, MotionCue::SettingsSelection)
            })
    }

    pub(super) fn motion_changed(&mut self, _old: MotionMode, new: MotionMode, _now: Instant) {
        self.selections.fill(None);
        self.toggle_tracks.clear();
        self.pane_opened_at = None;
        self.search_results_opened_at = None;
        self.provider_body_opened_at = None;
        self.usage_bars_opened_at = None;
        self.nav_pill_y = None;
        self.nav_pill_h = None;
        self.value_pulses.clear();
        self.temp_display = None;
        if !new.animated() {
            self.modal_anim = None;
            self.initialized_live = false;
        }
    }

    /// Arms the two-step "Reset defaults" confirmation.
    pub fn arm_reset(&mut self) {
        self.confirm_reset = true;
    }

    /// Dismiss the pending destructive action on Escape, search or navigation.
    pub fn cancel_reset(&mut self) -> bool {
        let removing = self.confirm_profile_removal.take().is_some();
        let disconnecting = std::mem::take(&mut self.confirm_active_api_disconnect);
        std::mem::take(&mut self.confirm_reset) || removing || disconnecting
    }

    pub(super) fn sync_performance(&mut self, style: Option<(UtterTheme, Language)>, cx: &mut App) {
        if let Some((theme, language)) = style {
            self.performance
                .get_or_insert_with(|| PerformancePane::new(theme, language, cx));
        } else {
            self.performance = None;
        }
    }

    /// Resets transient confirmation and animation state when Settings closes while preserving `active_tab`.
    pub fn on_close(&mut self) {
        self.performance = None;
        self.cancel_reset();
        self.recording_quick_hotkey = false;
        self.quick_hotkey_record_hint = None;
        self.modal_anim = None;
        self.pane_opened_at = None;
        self.search_results_opened_at = None;
        self.provider_body_opened_at = None;
        self.usage_bars_opened_at = None;
        self.nav_pill_y = None;
        self.nav_pill_h = None;
        self.selections.fill(None);
        self.toggle_tracks.clear();
        self.value_pulses.clear();
        self.temp_display = None;
        self.temp_drag_p = 0.0;
        self.model_menu_p = 0.0;
        self.theme_menu_p = 0.0;
        self.scroll_theme_menu_into_view.set(false);
        self.reset_confirm_p = 0.0;
        self.initialized_live = false;
        self.last_search_sig.clear();
    }
}

#[derive(Clone, Copy)]
enum Selector {
    Language,
    SendKey,
    Contrast,
    Reasoning,
    Motion,
    ThemeGroup,
}

impl Selector {
    fn min_item_w(self, language: Language) -> f32 {
        match self {
            Self::Language => 92.0,
            Self::SendKey => match language {
                Language::English => 98.0,
                Language::DevTerms => 0.0,
            },
            Self::Contrast => match language {
                Language::English => 74.0,
                Language::DevTerms => 136.0,
            },
            Self::Reasoning => 0.0,
            Self::Motion => match language {
                Language::English => 84.0,
                Language::DevTerms => 0.0,
            },
            Self::ThemeGroup => 34.0,
        }
    }
}

struct Choice<T> {
    value: T,
    id: &'static str,
    label: &'static str,
}

impl<T> Choice<T> {
    fn new(value: T, id: &'static str, label: &'static str) -> Self {
        Self { value, id, label }
    }
}

/// Next dismissal step when pressing `Escape` while Settings-related UI may be open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsDismissStep {
    CloseModelDropdown,
    CancelResetConfirm,
    ClearSearch,
    CloseSettings,
    None,
}

/// Resolves Settings Escape precedence without search:
/// model dropdown -> reset confirmation -> modal.
#[cfg(test)]
pub fn dismiss_step(
    model_dropdown_open: bool,
    confirm_reset: bool,
    settings_open: bool,
) -> SettingsDismissStep {
    dismiss_step_with_search(model_dropdown_open, confirm_reset, false, settings_open)
}

/// Resolves Settings Escape precedence including live search:
/// active search filter -> model dropdown -> reset confirmation -> close modal.
/// When search is active, Search Results replaces the active tab pane so hidden
/// model dropdowns or reset confirmations must not intercept Escape.
pub fn dismiss_step_with_search(
    model_dropdown_open: bool,
    confirm_reset: bool,
    search_active: bool,
    settings_open: bool,
) -> SettingsDismissStep {
    if settings_open && search_active {
        SettingsDismissStep::ClearSearch
    } else if model_dropdown_open {
        SettingsDismissStep::CloseModelDropdown
    } else if settings_open && confirm_reset {
        SettingsDismissStep::CancelResetConfirm
    } else if settings_open {
        SettingsDismissStep::CloseSettings
    } else {
        SettingsDismissStep::None
    }
}

/// One searchable setting entry for the Settings modal's live search bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsSearchEntry {
    pub id: &'static str,
    pub tab: SettingsTab,
    pub title: &'static str,
    pub description: &'static str,
    pub keywords: &'static str,
}

fn tray_description(text: Language, available: bool) -> &'static str {
    if !available {
        text.settings_minimize_to_tray_unavailable()
    } else if cfg!(target_os = "macos") {
        text.settings_minimize_to_tray_desc_macos()
    } else {
        text.settings_minimize_to_tray_desc()
    }
}

fn overlay_description(text: Language) -> &'static str {
    if crate::tray::GLOBAL_HOTKEY_SUPPORTED {
        text.settings_quick_overlay_desc()
    } else {
        text.settings_quick_overlay_unavailable()
    }
}

/// Returns all searchable settings entries in display order.
pub fn settings_search_catalog(text: Language) -> Vec<SettingsSearchEntry> {
    vec![
        SettingsSearchEntry {
            id: "language",
            tab: SettingsTab::General,
            title: text.settings_language(),
            description: text.settings_language_desc(),
            keywords: "language locale english devterms translation i18n",
        },
        SettingsSearchEntry {
            id: "greeting-name",
            tab: SettingsTab::General,
            title: text.greeting_label(),
            description: text.greeting_description(),
            keywords: "welcome personal name greeting new chat",
        },
        SettingsSearchEntry {
            id: "greeting-clock",
            tab: SettingsTab::General,
            title: text.greeting_clock(),
            description: text.greeting_clock_desc(),
            keywords: "welcome greeting morning afternoon evening local time new chat",
        },
        SettingsSearchEntry {
            id: "send-message",
            tab: SettingsTab::General,
            title: text.settings_send_on_enter(),
            description: text.settings_send_on_enter_desc(),
            keywords: "enter ctrl+enter cmd+enter send key composer input box newline",
        },
        SettingsSearchEntry {
            id: "chat-start-suggestions",
            tab: SettingsTab::General,
            title: text.settings_chat_starters(),
            description: text.settings_chat_starters_desc(),
            keywords: "welcome new chat starters suggestions ideas",
        },
        SettingsSearchEntry {
            id: "personalized-starters",
            tab: SettingsTab::General,
            title: text.settings_personalized_starters(),
            description: text.settings_personalized_starters_desc(),
            keywords: "welcome new chat starters suggestions personalization history",
        },
        SettingsSearchEntry {
            id: "predictive-typing-suggestions",
            tab: SettingsTab::General,
            title: text.settings_predictions(),
            description: text.settings_predictions_hint(),
            keywords: "predict autocomplete suggestion next message ghost tab",
        },
        SettingsSearchEntry {
            id: "prediction-alternatives",
            tab: SettingsTab::General,
            title: text.settings_prediction_alternatives(),
            description: text.settings_prediction_alternatives_desc(),
            keywords: "predict alternatives four choices multiple suggestions tab",
        },
        SettingsSearchEntry {
            id: "prediction-timeout",
            tab: SettingsTab::General,
            title: text.settings_prediction_timeout(),
            description: text.settings_prediction_timeout_desc(),
            keywords: "predict timeout ms milliseconds latency",
        },
        SettingsSearchEntry {
            id: "minimize-to-tray",
            tab: SettingsTab::General,
            title: text.settings_minimize_to_tray(),
            description: tray_description(text, cfg!(any(windows, target_os = "macos"))),
            keywords: "tray minimize close background hide dock taskbar efficiency",
        },
        SettingsSearchEntry {
            id: "quick-overlay",
            tab: SettingsTab::General,
            title: text.settings_quick_overlay(),
            description: overlay_description(text),
            keywords: "quick composer overlay global hotkey shortcut always on top alt+space option+space ctrl+space",
        },
        SettingsSearchEntry {
            id: "version",
            tab: SettingsTab::General,
            title: text.settings_app_version(),
            description: text.settings_updates_desc(),
            keywords: "version update updates upgrade check latest release about build utter harness",
        },
        SettingsSearchEntry {
            id: "theme",
            tab: SettingsTab::Appearance,
            title: text.settings_theme(),
            description: text.settings_theme_desc(),
            keywords: "theme palette preset cursor light dark midnight auto system color appearance background foreground accent",
        },
        SettingsSearchEntry {
            id: "contrast",
            tab: SettingsTab::Appearance,
            title: text.settings_contrast(),
            description: text.settings_contrast_desc(),
            keywords: "contrast default strong borders strokes hairlines outlines dividers edges focus ring",
        },
        SettingsSearchEntry {
            id: "motion",
            tab: SettingsTab::Appearance,
            title: text.settings_motion(),
            description: text.motion_description(MotionMode::Full),
            keywords: "motion animation reduced full balanced none transitions",
        },
        SettingsSearchEntry {
            id: "shortcuts",
            tab: SettingsTab::Shortcuts,
            title: text.settings_tab_shortcuts(),
            description: text.settings_sub_shortcuts(),
            keywords: "keyboard shortcuts hotkeys keybindings ctrl cmd alt tab find slash escape prompt jump navigate",
        },
        SettingsSearchEntry {
            id: "model",
            tab: SettingsTab::Model,
            title: text.model(),
            description: text.settings_sub_model(),
            keywords: "model default catalog switch provider connection refresh gpt claude deepseek mistral ollama",
        },
        SettingsSearchEntry {
            id: "reasoning",
            tab: SettingsTab::Model,
            title: text.reasoning_effort(),
            description: text.settings_reasoning_desc(),
            keywords: "reasoning effort deep think auto low medium high max",
        },
        SettingsSearchEntry {
            id: "temperature",
            tab: SettingsTab::Model,
            title: text.temperature(),
            description: text.settings_temperature_desc(),
            keywords: "temperature sampling randomness creativity slider",
        },
        SettingsSearchEntry {
            id: "system-prompt",
            tab: SettingsTab::Model,
            title: text.system_prompt(),
            description: text.changes_next_message(),
            keywords: "system prompt instructions persona custom context",
        },
        SettingsSearchEntry {
            id: "provider-connection",
            tab: SettingsTab::Providers,
            title: text.provider_connection(),
            description: text.settings_sub_providers(),
            keywords: "provider subscriptions plans profiles saved connections add switch remove chatgpt oauth sign in api key openai anthropic claude gemini google xai grok mistral openrouter deepseek groq moonshot kimi zai minimax together fireworks cerebras nvidia github copilot opencode go zen subq coding token plan alibaba qwen volcengine stepfun tencent xiaomi synthetic ollama cloud poe chutes perplexity cohere deepinfra huggingface siliconflow venice sambanova novita baseten nebius inception vercel requesty kilo nanogpt helicone aimlapi zenmux digitalocean scaleway ovhcloud friendli upstage arcee morph vultr local ollama llama.cpp custom base url preset",
        },
        SettingsSearchEntry {
            id: "web-search",
            tab: SettingsTab::Providers,
            title: text.label_web_search_backend(),
            description: text.label_searxng_url(),
            keywords: "web search backend duckduckgo bing wikipedia tavily exa brave perplexity kagi firecrawl jina searxng",
        },
        SettingsSearchEntry {
            id: "agent-tools",
            tab: SettingsTab::Harness,
            title: text.settings_harness_enable(),
            description: text.settings_harness_hint(),
            keywords: "agent harness tools bash shell file edit read write code",
        },
        SettingsSearchEntry {
            id: "yolo",
            tab: SettingsTab::Harness,
            title: text.settings_harness_yolo(),
            description: text.settings_harness_yolo_hint(),
            keywords: "yolo auto approve approval permissions safety prompt",
        },
        SettingsSearchEntry {
            id: "trusted-folders",
            tab: SettingsTab::Harness,
            title: text.settings_trusted_folders(),
            description: text.settings_trusted_folders_empty(),
            keywords: "trusted folders workspace roots directory project path",
        },
        SettingsSearchEntry {
            id: "limits",
            tab: SettingsTab::Harness,
            title: text.settings_group_limits(),
            description: text.settings_max_iterations_desc(),
            keywords: "max tool rounds iterations shell timeout seconds limit",
        },
        SettingsSearchEntry {
            id: "rules",
            tab: SettingsTab::Harness,
            title: text.settings_saved_rules(),
            description: text.settings_session_rules(),
            keywords: "permission rules allow deny ask session persistent",
        },
        SettingsSearchEntry {
            id: "mcp",
            tab: SettingsTab::Harness,
            title: text.settings_mcp_servers(),
            description: text.settings_mcp_hint(),
            keywords: "mcp model context protocol servers json stdio reload",
        },
        SettingsSearchEntry {
            id: "usage",
            tab: SettingsTab::Usage,
            title: text.settings_tab_usage(),
            description: text.settings_sub_usage(),
            keywords: "usage tokens quota balance rate limits heatmap activity spend cost rolling 5h 7d",
        },
        SettingsSearchEntry {
            id: "performance",
            tab: SettingsTab::Performance,
            title: text.settings_tab_performance(),
            description: text.settings_sub_performance(),
            keywords: "performance metrics cpu ram memory gpu vram resource diagnostics",
        },
        SettingsSearchEntry {
            id: "export-import",
            tab: SettingsTab::Data,
            title: text.settings_group_conversations(),
            description: text.settings_export_all_desc(),
            keywords: "export import backup json archive conversations chats restore",
        },
        SettingsSearchEntry {
            id: "reset",
            tab: SettingsTab::Data,
            title: text.reset_defaults(),
            description: text.settings_reset_desc(),
            keywords: "reset defaults restore factory clear settings",
        },
    ]
}

/// Filters settings entries by whitespace-separated case-insensitive query tokens.
pub fn search_settings(text: Language, query: &str) -> Vec<SettingsSearchEntry> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return Vec::new();
    }
    settings_search_catalog(text)
        .into_iter()
        .filter(|entry| {
            let tab_label = entry.tab.label(text).to_ascii_lowercase();
            let title = entry.title.to_ascii_lowercase();
            let desc = entry.description.to_ascii_lowercase();
            let kw = entry.keywords;
            tokens.iter().all(|tok| {
                title.contains(tok)
                    || desc.contains(tok)
                    || tab_label.contains(tok)
                    || kw.contains(tok)
            })
        })
        .collect()
}

fn folder_display_name(raw: &str) -> String {
    let trimmed = raw.trim_end_matches(['/', '\\']);
    if trimmed.is_empty()
        || (trimmed.len() == 2
            && trimmed.as_bytes()[0].is_ascii_alphabetic()
            && trimmed.as_bytes()[1] == b':')
    {
        return raw.to_string();
    }
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(raw)
        .to_string()
}

/// Right-side indicator rendered on a Settings left-rail navigation tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavTabIndicator {
    None,
    MatchBadge(usize),
    StatusDot(NavDotKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavDotKind {
    Active,
    Attention,
}

fn nav_tab_indicator(
    tab: SettingsTab,
    searching: bool,
    match_count: usize,
    harness_enabled: bool,
    providers_attention: bool,
) -> NavTabIndicator {
    if searching {
        if match_count > 0 {
            NavTabIndicator::MatchBadge(match_count)
        } else {
            NavTabIndicator::None
        }
    } else {
        match tab {
            SettingsTab::Harness if harness_enabled => {
                NavTabIndicator::StatusDot(NavDotKind::Active)
            }
            SettingsTab::Providers if providers_attention => {
                NavTabIndicator::StatusDot(NavDotKind::Attention)
            }
            _ => NavTabIndicator::None,
        }
    }
}

fn should_dim_trusted_folders(searching: bool, results: &[SettingsSearchEntry]) -> bool {
    searching && !results.iter().any(|r| r.tab == SettingsTab::Harness)
}

/// Computes `(top_px, left_px, width_px)` for the 16 px squircle toggle knob inside the
/// 38×21 px switch pill, compensating for the 1 px border-box stroke drawn in Contrast mode
/// and adding subtle tactile squish in Full mode mid-transition.
fn toggle_knob_geometry(contrast: bool, progress: f32, expressive: bool) -> (f32, f32, f32) {
    let p = progress.clamp(0.0, 1.0);
    let inset = if contrast { 1.5 } else { 2.5 };
    let extra = if expressive {
        3.5 * (PI * p).sin()
    } else {
        0.0
    };
    let width = 16.0 + extra;
    let left = inset + (17.0 - extra) * p;
    (inset, left, width)
}

/// Computes normalized stroke progress `0.0..=1.0` for the self-drawing checkmark inside
/// an animated selection badge (`sel` in `0.0..=1.0`).
fn checkmark_stroke_progress(sel: f32, mode: MotionMode) -> f32 {
    if !mode.animated() {
        return if sel >= 0.5 { 1.0 } else { 0.0 };
    }
    ((sel - 0.22) / 0.78).clamp(0.0, 1.0)
}

/// Circular Blurple selection badge with spring-scaled disc and self-drawing vector checkmark.
fn render_animated_check_badge(
    size_px: f32,
    sel: f32,
    motion: MotionMode,
    theme: UtterTheme,
) -> Div {
    let s = sel.clamp(0.0, 1.0);
    let disc_scale = if !motion.animated() {
        if s >= 0.5 { 1.0 } else { 0.0 }
    } else if motion.expressive() {
        ease_spring(s).max(0.0)
    } else {
        ease_glide(s)
    };
    let check_p = checkmark_stroke_progress(s, motion);
    let disc_c = theme.accent;
    let check_c = theme.on_accent;

    div().size(px(size_px)).flex_shrink_0().relative().child(
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                if disc_scale <= 0.01 {
                    return;
                }
                let ox: f32 = bounds.origin.x.into();
                let oy: f32 = bounds.origin.y.into();
                let w: f32 = bounds.size.width.into();
                let h: f32 = bounds.size.height.into();
                let r = (w.min(h) * 0.5) * disc_scale;
                let cx = ox + w * 0.5;
                let cy = oy + h * 0.5;
                window.paint_quad(
                    fill(
                        Bounds::new(
                            point(px(cx - r), px(cy - r)),
                            size(px(r * 2.0), px(r * 2.0)),
                        ),
                        with_alpha(disc_c, s.clamp(0.0, 1.0)),
                    )
                    .corner_radii(px(r)),
                );
                if check_p <= 0.01 {
                    return;
                }
                // Three checkmark vertices in unit `[0, 1]` space.
                let k = disc_scale.min(1.12);
                let pt = |ux: f32, uy: f32| {
                    point(px(cx + (ux - 0.5) * w * k), px(cy + (uy - 0.5) * h * k))
                };
                let p0 = pt(0.28, 0.52);
                let p1 = pt(0.44, 0.68);
                let p2 = pt(0.73, 0.34);
                let len1 = 0.226_f32;
                let len2 = 0.447_f32;
                let total = len1 + len2;
                let draw_len = total * ease_glide(check_p);
                let stroke_w = (w * 0.13).max(1.5);
                let mut pb = PathBuilder::stroke(px(stroke_w));
                if let PathStyle::Stroke(style) = &mut pb.style {
                    style.line_cap = LineCap::Round;
                    style.line_join = LineJoin::Round;
                }
                pb.move_to(p0);
                if draw_len <= len1 {
                    let u = (draw_len / len1).clamp(0.0, 1.0);
                    pb.line_to(point(p0.x + (p1.x - p0.x) * u, p0.y + (p1.y - p0.y) * u));
                } else {
                    pb.line_to(p1);
                    let u = ((draw_len - len1) / len2).clamp(0.0, 1.0);
                    pb.line_to(point(p1.x + (p2.x - p1.x) * u, p1.y + (p2.y - p1.y) * u));
                }
                if let Ok(path) = pb.build() {
                    window.paint_path(path, with_alpha(check_c, s.clamp(0.0, 1.0)));
                }
            },
        )
        .absolute()
        .inset_0(),
    )
}

/// Measured-height smooth accordion wrapper. Unconstrained once settled (`progress >= 0.999`)
/// so wrapped English/DevTerms content is never clipped.
pub(super) fn accordion_wrap(
    progress: f32,
    measured_h: &Rc<Cell<f32>>,
    fallback_h: f32,
    child: AnyElement,
) -> Option<AnyElement> {
    if progress <= 0.001 {
        return None;
    }
    let cell = measured_h.clone();
    let inner = div().relative().w_full().child(child).child(
        canvas(
            move |bounds, _, _| {
                let h: f32 = bounds.size.height.into();
                if h > 1.0 {
                    cell.set(h);
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0(),
    );
    if progress >= 0.999 {
        return Some(inner.into_any_element());
    }
    let eased = ease_glide(progress);
    let fade = ease_reveal(progress);
    let est = if measured_h.get() > 1.0 {
        measured_h.get()
    } else {
        fallback_h.max(1.0)
    };
    Some(
        div()
            .w_full()
            .h(px(est * eased))
            .overflow_hidden()
            .opacity(fade)
            .child(div().w_full().mt(px(-6.0 * (1.0 - eased))).child(inner))
            .into_any_element(),
    )
}

/// Wraps a pane section with bounded directional entrance stagger (`Full` staggers;
/// `Balanced` glides gently together; `None` renders immediately at rest).
pub(super) fn settings_stagger_el(
    index: usize,
    opened_at: Option<Instant>,
    dir: f32,
    motion: MotionMode,
    child: impl IntoElement,
) -> AnyElement {
    let Some(at) = opened_at else {
        return child.into_any_element();
    };
    if !motion.animated() {
        return child.into_any_element();
    }
    let age = at.elapsed().as_secs_f32();
    let delay = motion.travel(0.032, 0.0) * index.min(4) as f32;
    let p = motion.progress(MotionCue::SettingsPane, (age - delay).max(0.0));
    if p >= 1.0 {
        return child.into_any_element();
    }
    let (op, rest) = reveal(p);
    let travel = motion.travel(10.0, 4.0) * if dir == 0.0 { 1.0 } else { dir };
    div()
        .w_full()
        .opacity(op)
        .mt(px(rest * travel))
        .child(child)
        .into_any_element()
}

fn bar_fill_progress(opened_at: Option<Instant>, index: usize, motion: MotionMode) -> f32 {
    if !motion.animated() {
        return 1.0;
    }
    let Some(at) = opened_at else {
        return 1.0;
    };
    let delay = motion.travel(0.06, 0.0) * index.min(4) as f32;
    let age = (at.elapsed().as_secs_f32() - delay).max(0.0);
    ease_glide(motion.progress(MotionCue::SettingsBar, age))
}

/// Computes the Settings left-rail width, tightening slightly on narrow viewports
/// (such as the 820×600 minimum window) so the right pane has room for controls.
fn settings_sidebar_width(language: Language, modal_width_px: f32) -> f32 {
    let compact = modal_width_px < 840.0;
    match (language, compact) {
        (Language::English, true) => 216.0,
        (Language::English, false) => 222.0,
        (Language::DevTerms, true) => 214.0,
        (Language::DevTerms, false) => 244.0,
    }
}

/// Non-interactive visual mirror of a `TextInput` used while the Settings modal is
/// playing its exit fade so clicks pass through and cannot steal focus.
pub(super) fn static_input_preview(
    input: &Entity<TextInput>,
    height: Pixels,
    font_size: Pixels,
    theme: UtterTheme,
    cx: &App,
) -> AnyElement {
    let ti = input.read(cx);
    let empty = ti.buffer.value.is_empty();
    let text = if empty {
        ti.placeholder.clone()
    } else {
        ti.buffer.display_text()
    };
    div()
        .w_full()
        .h(height)
        .px_2p5()
        .flex()
        .items_center()
        .overflow_hidden()
        .text_size(font_size)
        .text_color(if empty { theme.muted } else { theme.fg })
        .child(div().w_full().truncate().child(text))
        .into_any_element()
}

impl UtterApp {
    /// Advances continuous Settings modal animations and returns `true` while any track is live.
    pub(super) fn advance_settings_motion(
        &mut self,
        window: &Window,
        dt: f32,
        now: Instant,
        cx: &Context<Self>,
    ) -> bool {
        let mode = self.settings.motion;
        let show_pick = self.editing_chat_model && self.chat_pick().is_some();
        if !mode.animated() {
            self.settings_ui.prune_settled(now, mode);
            self.settings_ui.predictions_expand = if self.settings.composer.predictions {
                1.0
            } else {
                0.0
            };
            self.settings_ui.quick_overlay_expand = if self.settings.quick_overlay_enabled {
                1.0
            } else {
                0.0
            };
            self.settings_ui.model_menu_p = if self.model_dropdown_open { 1.0 } else { 0.0 };
            self.settings_ui.theme_menu_p = if self.theme_dropdown_open { 1.0 } else { 0.0 };
            self.settings_ui.override_banner_p = if show_pick { 1.0 } else { 0.0 };
            if !show_pick {
                self.settings_ui.override_banner_label = None;
            }
            self.settings_ui.harness_expand = if self.settings.harness_enabled {
                1.0
            } else {
                0.0
            };
            self.settings_ui.reset_confirm_p = if self.settings_ui.confirm_reset {
                1.0
            } else {
                0.0
            };
            self.settings_ui.temp_drag_p = if self.temp_slider_dragging { 1.0 } else { 0.0 };
            self.settings_ui.nav_pill_alpha = if self.settings_search_query.trim().is_empty() {
                1.0
            } else {
                0.0
            };
            let active_idx = self.settings_ui.active_tab as usize;
            for (i, v) in self.settings_ui.tab_active_p.iter_mut().enumerate() {
                *v = if i == active_idx { 1.0 } else { 0.0 };
            }
            return false;
        }

        let mut running = self.settings_ui.is_modal_animating(now, mode);
        if !self.settings_open {
            self.settings_ui.prune_settled(now, mode);
            return running;
        }

        let text = self.settings.language;
        let search_trimmed = self.settings_search_query.trim();
        let searching = !search_trimmed.is_empty();
        let search_results = if searching {
            search_settings(text, search_trimmed)
        } else {
            Vec::new()
        };
        let search_sig = if searching {
            search_trimmed.to_ascii_lowercase()
        } else {
            String::new()
        };
        if search_sig != self.settings_ui.last_search_sig {
            if searching {
                self.settings_ui.search_results_opened_at = Some(now);
            } else {
                self.settings_ui.search_results_opened_at = None;
                self.settings_ui.pane_opened_at = Some(now);
                self.settings_ui.pane_dir = 0.0;
            }
            self.settings_ui.last_search_sig = search_sig;
        }

        // First-frame sync on open so existing ON states don't replay accordion expansions.
        if !self.settings_ui.initialized_live {
            self.settings_ui.initialized_live = true;
            self.settings_ui.predictions_expand = if self.settings.composer.predictions {
                1.0
            } else {
                0.0
            };
            self.settings_ui.quick_overlay_expand = if self.settings.quick_overlay_enabled {
                1.0
            } else {
                0.0
            };
            self.settings_ui.harness_expand = if self.settings.harness_enabled {
                1.0
            } else {
                0.0
            };
            self.settings_ui.override_banner_p = if show_pick { 1.0 } else { 0.0 };
            self.settings_ui.override_banner_label =
                show_pick.then(|| self.effective_model().to_owned());
            self.settings_ui.search_mode_p = if searching { 1.0 } else { 0.0 };
            self.settings_ui.search_clear_p = if self.settings_search_query.is_empty() {
                0.0
            } else {
                1.0
            };
            self.settings_ui.nav_pill_alpha = if searching { 0.0 } else { 1.0 };
            let active_idx = self.settings_ui.active_tab as usize;
            for (i, v) in self.settings_ui.tab_active_p.iter_mut().enumerate() {
                *v = if !searching && i == active_idx {
                    1.0
                } else {
                    0.0
                };
            }
            self.settings_ui.card_select.clear();
            self.settings_ui.pill_active.clear();
            self.settings_ui.input_focus.clear();
        }

        if show_pick
            && self.settings_ui.override_banner_label.as_deref() != Some(self.effective_model())
        {
            self.settings_ui.override_banner_label = Some(self.effective_model().to_owned());
        }

        let prov_mode = self
            .settings_ui
            .provider_editor
            .unwrap_or_else(|| self.effective_provider_mode());
        let usage_checking = self.usage_checking_any();
        let ui = &mut self.settings_ui;
        running |= mode.approach(
            MotionCue::SettingsNav,
            &mut ui.nav_pill_alpha,
            !searching,
            dt,
        );
        running |= mode.approach(
            MotionCue::SettingsPane,
            &mut ui.search_mode_p,
            searching,
            dt,
        );
        running |= mode.approach(
            MotionCue::Tooltip,
            &mut ui.search_clear_p,
            !self.settings_search_query.is_empty(),
            dt,
        );
        let active_idx = ui.active_tab as usize;
        for tab in SettingsTab::ALL {
            let idx = tab as usize;
            let is_active = !searching && idx == active_idx;
            running |= mode.approach(
                MotionCue::SettingsNav,
                &mut ui.tab_active_p[idx],
                is_active,
                dt,
            );
            let dimmed = searching && !search_results.iter().any(|r| r.tab == tab);
            running |= mode.approach(MotionCue::SettingsPane, &mut ui.tab_dim_p[idx], !dimmed, dt);
        }
        let folders_dimmed = should_dim_trusted_folders(searching, &search_results);
        running |= mode.approach(
            MotionCue::SettingsPane,
            &mut ui.folders_dim_p,
            !folders_dimmed,
            dt,
        );

        running |= mode.approach(
            MotionCue::SettingsAccordion,
            &mut ui.predictions_expand,
            self.settings.composer.predictions,
            dt,
        );
        running |= mode.approach(
            MotionCue::SettingsAccordion,
            &mut ui.quick_overlay_expand,
            self.settings.quick_overlay_enabled,
            dt,
        );
        running |= mode.approach(
            MotionCue::SettingsDropdown,
            &mut ui.model_menu_p,
            self.model_dropdown_open,
            dt,
        );
        running |= mode.approach(
            MotionCue::SettingsDropdown,
            &mut ui.theme_menu_p,
            self.theme_dropdown_open,
            dt,
        );
        running |= mode.approach(
            MotionCue::SettingsAccordion,
            &mut ui.override_banner_p,
            show_pick,
            dt,
        );
        running |= mode.approach(
            MotionCue::SettingsAccordion,
            &mut ui.harness_expand,
            self.settings.harness_enabled,
            dt,
        );
        running |= mode.approach(
            MotionCue::SettingsAccordion,
            &mut ui.reset_confirm_p,
            ui.confirm_reset,
            dt,
        );
        running |= mode.approach(
            MotionCue::ComposerPress,
            &mut ui.temp_drag_p,
            self.temp_slider_dragging,
            dt,
        );

        // Selection cards (Theme, Motion, Provider)
        for (key, target) in [
            ("theme:light", self.theme_mode == ThemeMode::Light),
            ("theme:paper", self.theme_mode == ThemeMode::Paper),
            ("theme:stone", self.theme_mode == ThemeMode::Stone),
            ("theme:dark", self.theme_mode == ThemeMode::Dark),
            ("theme:midnight", self.theme_mode == ThemeMode::Midnight),
            ("theme:cursor", self.theme_mode == ThemeMode::Cursor),
            ("theme:graphite", self.theme_mode == ThemeMode::Graphite),
            ("theme:espresso", self.theme_mode == ThemeMode::Espresso),
            ("theme:pine", self.theme_mode == ThemeMode::Pine),
            ("theme:arctic", self.theme_mode == ThemeMode::Arctic),
            ("theme:obsidian", self.theme_mode == ThemeMode::Obsidian),
            ("theme:auto", self.theme_mode == ThemeMode::Auto),
            ("motion:full", self.settings.motion == MotionMode::Full),
            (
                "motion:balanced",
                self.settings.motion == MotionMode::Balanced,
            ),
            ("motion:none", self.settings.motion == MotionMode::None),
            ("prov:chatgpt", prov_mode == ProviderMode::ChatGpt),
            ("prov:local", prov_mode == ProviderMode::Local),
            ("prov:apikey", prov_mode == ProviderMode::ApiKey),
        ] {
            let entry = ui
                .card_select
                .entry(key)
                .or_insert(if target { 1.0 } else { 0.0 });
            running |= mode.approach(MotionCue::SettingsSelection, entry, target, dt);
        }

        // Provider presets & Web search backend pills
        let effective_base = self.env.effective_api_base_url(&self.settings);
        let resolved_preset = crate::providers::registry::resolve(effective_base).map(|p| p.id);
        for provider in crate::providers::registry::api_presets() {
            let target = resolved_preset == Some(provider.id);
            let entry = ui
                .pill_active
                .entry(provider.id)
                .or_insert(if target { 1.0 } else { 0.0 });
            running |= mode.approach(MotionCue::SettingsSelection, entry, target, dt);
        }
        let active_web = self
            .settings
            .web_search_provider
            .trim()
            .to_ascii_lowercase();
        let web_auto = active_web.is_empty() || active_web == "auto";
        for (key, target) in [
            ("web:auto", web_auto),
            ("web:tavily", active_web == "tavily"),
            ("web:exa", active_web == "exa"),
            ("web:brave", active_web == "brave"),
            ("web:perplexity", active_web == "perplexity"),
            ("web:kagi", active_web == "kagi"),
            ("web:firecrawl", active_web == "firecrawl"),
            ("web:jina", active_web == "jina"),
            ("web:searxng", active_web == "searxng"),
            ("web:ollama", active_web == "ollama"),
            ("web:openai", active_web == "openai"),
            ("web:anthropic", active_web == "anthropic"),
            ("web:gemini", active_web == "gemini"),
            ("web:ddg", active_web == "duckduckgo"),
            ("web:bing", active_web == "bing"),
            ("web:wiki", active_web == "wikipedia"),
        ] {
            let entry = ui
                .pill_active
                .entry(key)
                .or_insert(if target { 1.0 } else { 0.0 });
            running |= mode.approach(MotionCue::SettingsSelection, entry, target, dt);
        }

        // Smooth input focus transitions
        for (key, input) in [
            ("input:search", &self.settings_search_input),
            ("input:greeting", &self.greeting_input),
            ("input:sys_prompt", &self.system_prompt_input),
            ("input:api_url", &self.api_base_url_input),
            ("input:api_key", &self.api_key_input),
            ("input:searxng", &self.searxng_endpoint_input),
        ] {
            let focused = input.read(cx).focus_handle.is_focused(window);
            let entry = ui
                .input_focus
                .entry(key)
                .or_insert(if focused { 1.0 } else { 0.0 });
            running |= mode.approach(MotionCue::ComposerFocus, entry, focused, dt);
        }

        ui.prune_settled(now, mode);

        let tracks_running = ui
            .selections
            .iter()
            .flatten()
            .any(|t| t.running(now, mode, MotionCue::SettingsSelection))
            || ui
                .toggle_tracks
                .values()
                .any(|t| t.running(now, mode, MotionCue::SettingsSelection))
            || ui
                .nav_pill_y
                .is_some_and(|t| t.running(now, mode, MotionCue::SettingsNav))
            || ui
                .nav_pill_h
                .is_some_and(|t| t.running(now, mode, MotionCue::SettingsNav))
            || ui
                .temp_display
                .is_some_and(|t| t.running(now, mode, MotionCue::SettingsSelection))
            || ui.pane_opened_at.is_some()
            || ui.search_results_opened_at.is_some()
            || ui.provider_body_opened_at.is_some()
            || ui.usage_bars_opened_at.is_some()
            || !ui.value_pulses.is_empty()
            || (usage_checking && ui.active_tab == SettingsTab::Usage)
            || (matches!(
                self.update_state,
                UpdateState::Checking | UpdateState::Verifying | UpdateState::Installing
            ) && ui.active_tab == SettingsTab::General);

        running || tracks_running
    }

    /// Compact segmented selector with a sliding inset highlight.
    fn inline_selector<T: Copy + PartialEq + 'static, const N: usize>(
        &mut self,
        group: Selector,
        current: impl Into<Option<T>>,
        choices: [Choice<T>; N],
        select: fn(&mut Self, T, &mut Context<Self>),
        theme: UtterTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let min_item_w = group.min_item_w(self.settings.language);
        let compact_reasoning =
            matches!(group, Selector::Reasoning) && self.settings.language == Language::DevTerms;
        let slot = group as usize;
        let selected = current
            .into()
            .and_then(|v| choices.iter().position(|c| c.value == v));
        let mode = self.settings.motion;
        let track = self.settings_ui.selections[slot];
        let position = selected.map(|index| {
            let target = index as f32;
            track
                .filter(|t| t.to_value() == target)
                .map_or(target, |t| {
                    t.sample(Instant::now(), mode, MotionCue::SettingsSelection)
                })
        });
        let pill_border = hover_mix(
            theme.border_strong(),
            theme.fg,
            0.14 * theme.contrast_factor.clamp(0.0, 1.0),
        );

        let mut row = div().relative().flex().when_some(position, |row, x| {
            row.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(relative(x / N as f32))
                    .w(relative(1.0 / N as f32))
                    .px(px(1.0))
                    .child(
                        div()
                            .size_full()
                            .rounded(radius::SM)
                            .border_1()
                            .border_color(pill_border)
                            .bg(theme.control_active_bg())
                            .shadow(scale_shadows(&theme.shadow_sm(), 0.72)),
                    ),
            )
        });
        for (index, Choice { value, id, label }) in choices.into_iter().enumerate() {
            let hp = self.hover_p(id, HOVER_CONTROL, cx);
            let coverage = position.map_or(0.0, |x| (1.0 - (x - index as f32).abs()).max(0.0));
            let ink = ((coverage - 0.4) * 5.0).clamp(0.0, 1.0);
            row = row.child(
                div()
                    .id(id)
                    .cursor_pointer()
                    .flex_1()
                    .when(min_item_w > 0.0, |el| el.min_w(px(min_item_w)))
                    .when(min_item_w == 0.0, |el| el.min_w_0())
                    .flex()
                    .items_center()
                    .justify_center()
                    .mx(px(1.0))
                    .py_1p5()
                    .px(if compact_reasoning {
                        spacing::XS
                    } else if N >= 3 {
                        spacing::MD
                    } else {
                        spacing::LG
                    })
                    .rounded(radius::SM)
                    .bg(with_alpha(theme.surface_2, hp * 0.65 * (1.0 - coverage)))
                    .text_size(if compact_reasoning {
                        typography::MICRO
                    } else {
                        typography::SM
                    })
                    .font_weight(FontWeight::SEMIBOLD)
                    .whitespace_nowrap()
                    .text_color(hover_mix(
                        hover_mix(theme.muted, theme.fg, hp),
                        theme.fg,
                        ink,
                    ))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.set_hover(id, *hovered, cx)
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if !this.settings_open {
                                return;
                            }
                            cx.stop_propagation();
                            this.pending_settings_focus = true;
                            this.model_dropdown_open = false;
                            this.theme_dropdown_open = false;
                            if let Some(from) = selected
                                && from != index
                                && mode.animated()
                            {
                                this.settings_ui.selections[slot] = Some(MotionTrack::retarget(
                                    track.filter(|t| t.to_value() == from as f32),
                                    from as f32,
                                    index as f32,
                                    Instant::now(),
                                    mode,
                                    MotionCue::SettingsSelection,
                                ));
                            }
                            select(this, value, cx);
                        }),
                    )
                    .child(div().min_w_0().truncate().child(label)),
            );
        }
        div()
            .p_0p5()
            .rounded(radius::MD)
            .border(px(theme.border_width()))
            .border_color(theme.hairline())
            .bg(theme.control_track_bg())
            .child(row)
    }

    /// Icon-only segmented selector for Auto / Light / Dark appearance.
    fn inline_icon_selector<T: Copy + PartialEq + 'static, const N: usize>(
        &mut self,
        group: Selector,
        current: impl Into<Option<T>>,
        choices: [(T, &'static str, &'static str, &'static str); N],
        select: fn(&mut Self, T, &mut Context<Self>),
        theme: UtterTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let min_item_w = group.min_item_w(self.settings.language);
        let slot = group as usize;
        let selected = current
            .into()
            .and_then(|v| choices.iter().position(|(c, _, _, _)| *c == v));
        let mode = self.settings.motion;
        let track = self.settings_ui.selections[slot];
        let position = selected.map(|index| {
            let target = index as f32;
            track
                .filter(|t| t.to_value() == target)
                .map_or(target, |t| {
                    t.sample(Instant::now(), mode, MotionCue::SettingsSelection)
                })
        });
        let pill_border = hover_mix(
            theme.border_strong(),
            theme.fg,
            0.14 * theme.contrast_factor.clamp(0.0, 1.0),
        );

        let mut row = div().relative().flex().when_some(position, |row, x| {
            row.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(relative(x / N as f32))
                    .w(relative(1.0 / N as f32))
                    .px(px(1.0))
                    .child(
                        div()
                            .size_full()
                            .rounded(radius::SM)
                            .border_1()
                            .border_color(pill_border)
                            .bg(theme.control_active_bg())
                            .shadow(scale_shadows(&theme.shadow_sm(), 0.72)),
                    ),
            )
        });
        for (index, (value, id, icon_path, hint)) in choices.into_iter().enumerate() {
            let hp = self.hover_p(id, HOVER_CONTROL, cx);
            let coverage = position.map_or(0.0, |x| (1.0 - (x - index as f32).abs()).max(0.0));
            let ink = ((coverage - 0.4) * 5.0).clamp(0.0, 1.0);
            row = row.child(
                div()
                    .id(id)
                    .modal_hint(hint, cx)
                    .cursor_pointer()
                    .flex_1()
                    .min_w(px(min_item_w))
                    .h(px(26.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .mx(px(1.0))
                    .rounded(radius::SM)
                    .bg(with_alpha(theme.surface_2, hp * 0.65 * (1.0 - coverage)))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.set_hover(id, *hovered, cx)
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if !this.settings_open {
                                return;
                            }
                            cx.stop_propagation();
                            this.pending_settings_focus = true;
                            this.model_dropdown_open = false;
                            this.theme_dropdown_open = false;
                            if let Some(from) = selected
                                && from != index
                                && mode.animated()
                            {
                                this.settings_ui.selections[slot] = Some(MotionTrack::retarget(
                                    track.filter(|t| t.to_value() == from as f32),
                                    from as f32,
                                    index as f32,
                                    Instant::now(),
                                    mode,
                                    MotionCue::SettingsSelection,
                                ));
                            }
                            select(this, value, cx);
                        }),
                    )
                    .child(svg().path(icon_path).size(px(14.0)).text_color(hover_mix(
                        hover_mix(theme.muted, theme.fg, hp),
                        theme.fg,
                        ink,
                    ))),
            );
        }
        div()
            .p_0p5()
            .rounded(radius::MD)
            .border(px(theme.border_width()))
            .border_color(theme.hairline())
            .bg(theme.control_track_bg())
            .child(row)
    }

    /// Clickable setting row with title, optional description, and smooth animated toggle switch.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn settings_toggle_row(
        &self,
        id: &'static str,
        title: impl Into<SharedString>,
        description: Option<SharedString>,
        on: bool,
        theme: UtterTheme,
        cx: &mut Context<Self>,
        change: impl Fn(&mut Self, bool, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let hp = self.hover_p(id, HOVER_CONTROL, cx);
        let now = Instant::now();
        let mode = self.settings.motion;
        let t = self.settings_ui.toggle_progress(id, on, now, mode);
        let (knob_top, knob_left, knob_w) =
            toggle_knob_geometry(theme.contrast, t, mode.expressive());

        div()
            .id(id)
            .cursor_pointer()
            .w_full()
            .px_4()
            .py_2p5()
            .bg(with_alpha(theme.surface_2, hp * 0.42))
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                this.set_hover(id, *hovered, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    if !this.settings_open {
                        return;
                    }
                    cx.stop_propagation();
                    this.pending_settings_focus = true;
                    this.model_dropdown_open = false;
                    this.theme_dropdown_open = false;
                    let next = !on;
                    this.settings_ui.start_toggle(
                        id,
                        on,
                        next,
                        Instant::now(),
                        this.settings.motion,
                    );
                    change(this, next, cx);
                }),
            )
            .child(setting_row_copy(theme, title, description))
            .child(
                div()
                    .relative()
                    .flex_shrink_0()
                    .w(px(38.0))
                    .h(px(21.0))
                    .rounded(radius::SM)
                    .bg(hover_mix(
                        hover_mix(theme.surface_2, theme.line_strong, 0.45),
                        theme.accent,
                        t,
                    ))
                    .when(theme.contrast, |el| {
                        el.border_1()
                            .border_color(hover_mix(theme.line_strong, theme.violet, t))
                    })
                    .child(
                        div()
                            .absolute()
                            .top(px(knob_top))
                            .left(px(knob_left))
                            .w(px(knob_w))
                            .h(px(16.0))
                            .rounded(radius::XS)
                            .bg(hover_mix(theme.cloud, theme.on_accent, t))
                            .shadow(mix_shadows(
                                &theme.shadow_sm(),
                                &theme.shadow_md(),
                                hp * 0.5,
                            )),
                    ),
            )
    }

    /// Renders the centered floating two-pane Settings modal.
    pub fn render_settings_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let now = Instant::now();
        let theme = self.theme();
        let text = self.settings.language;
        let motion = self.settings.motion;
        let raw_p = self
            .settings_ui
            .modal_progress(self.settings_open, now, motion);
        let (p, rise) = reveal(raw_p);
        let travel = motion.travel(16.0, 5.0);
        let header_opened = if self.settings_search_query.trim().is_empty() {
            self.settings_ui.pane_opened_at
        } else {
            self.settings_ui.search_results_opened_at
        };
        let (header_op, header_rest) = header_opened.map_or((1.0, 0.0), |at| {
            motion.reveal(MotionCue::SettingsPane, self.motion_age(at))
        });
        let header_shift = header_rest
            * motion.travel(6.0, 2.5)
            * if self.settings_ui.pane_dir == 0.0 {
                1.0
            } else {
                self.settings_ui.pane_dir
            };

        let primary_key_reenter = self.effective_provider_mode() == ProviderMode::ApiKey
            && (!self.settings.api_key.is_empty() || !self.env.api_key.is_empty())
            && self.env.effective_api_key(&self.settings).is_empty();
        let providers_attention = self.settings.secrets_unavailable || primary_key_reenter;

        let search_trimmed = self.settings_search_query.trim().to_string();
        let searching = !search_trimmed.is_empty();
        let search_results = if searching {
            search_settings(text, &search_trimmed)
        } else {
            Vec::new()
        };

        let preferred_w = match text {
            Language::English => 880.0,
            Language::DevTerms => 960.0,
        };
        let modal_w = (window.viewport_size().width - px(48.0))
            .min(px(preferred_w))
            .max(px(600.0));
        let modal_h = (window.viewport_size().height - px(TITLEBAR_HEIGHT + 44.0))
            .min(px(648.0))
            .max(px(360.0));

        let sidebar = self.render_settings_sidebar(
            theme,
            modal_w,
            window,
            cx,
            providers_attention,
            searching.then_some(search_results.as_slice()),
        );

        let (header_title, header_subtitle): (SharedString, SharedString) = if searching {
            (
                text.settings_search_title().into(),
                text.settings_search_count(search_results.len(), &search_trimmed)
                    .into(),
            )
        } else {
            let tab = self.settings_ui.active_tab;
            (tab.label(text).into(), tab.subtitle(text).into())
        };

        let body_content = if searching {
            self.render_settings_search_results(theme, &search_trimmed, search_results, cx)
        } else {
            match self.settings_ui.active_tab {
                SettingsTab::General => self.render_settings_general_pane(theme, window, cx),
                SettingsTab::Appearance => self.render_settings_appearance_pane(theme, cx),
                SettingsTab::Shortcuts => self.render_settings_shortcuts_pane(theme),
                SettingsTab::Model => self.render_settings_model_pane(theme, window, cx),
                SettingsTab::Providers => {
                    self.render_settings_providers_pane(theme, window, cx, primary_key_reenter)
                }
                SettingsTab::Harness => self.render_harness_settings(window, cx),
                SettingsTab::Usage => self.render_settings_usage_pane(theme, cx),
                SettingsTab::Performance => self.settings_ui.performance.as_ref().map_or_else(
                    || div().into_any_element(),
                    |pane| pane.element(theme, text, cx),
                ),
                SettingsTab::Data => self.render_settings_data_pane(theme, cx),
            }
        };

        let modal_inner_r = (radius::XL - px(theme.border_width())).max(px(0.0));
        let hp_close = self.hover_p("set:close", HOVER_ICON, cx);
        let interactive = self.settings_open;

        div()
            .id("settings-modal-backdrop")
            .absolute()
            .top(px(TITLEBAR_HEIGHT))
            .left_0()
            .right_0()
            .bottom_0()
            .when(interactive, |el| el.occlude())
            .bg(with_alpha(theme.overlay, theme.overlay.a * p))
            .flex()
            .items_center()
            .justify_center()
            .p_5()
            .when(interactive, |el| {
                el.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_settings(cx);
                        this.pending_composer_focus = true;
                        cx.notify();
                    }),
                )
            })
            .child(
                div()
                    .id("settings-modal-card")
                    .track_focus(&self.settings_focus)
                    .tab_group()
                    .aria_label(text.settings())
                    .mt(px(rise * travel))
                    .opacity(p)
                    .w(modal_w)
                    .h(modal_h)
                    .rounded(radius::XL)
                    .border(px(theme.border_width()))
                    .border_color(theme.border_strong())
                    .bg(theme.bg)
                    .shadow(scale_shadows(&theme.shadow_lg(), p))
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    .when(interactive, |el| {
                        el.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.pending_settings_focus = true;
                                if this.model_dropdown_open || this.theme_dropdown_open {
                                    this.model_dropdown_open = false;
                                    this.theme_dropdown_open = false;
                                }
                                cx.notify();
                            }),
                        )
                    })
                    // Left categorized navigation sidebar
                    .child(sidebar)
                    // Right header + scrollable content pane
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .rounded_tr(modal_inner_r)
                            .rounded_br(modal_inner_r)
                            .flex()
                            .flex_col()
                            .bg(theme.bg)
                            .when(theme.has_gradient(), |el| {
                                el.child(
                                    div()
                                        .absolute()
                                        .inset_0()
                                        .rounded_tr(modal_inner_r)
                                        .rounded_br(modal_inner_r)
                                        .overflow_hidden()
                                        .child(crate::ui::animations::render_stage_gradient(theme)),
                                )
                            })
                            // Pinned section title + subtitle + close button
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px_6()
                                    .pt_4()
                                    .pb_3()
                                    .flex()
                                    .items_start()
                                    .justify_between()
                                    .gap_4()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .opacity(header_op)
                                            .mt(px(header_shift))
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .text_size(typography::HEADING)
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(theme.fg)
                                                    .child(header_title),
                                            )
                                            .child(
                                                div()
                                                    .text_size(typography::MD)
                                                    .line_height(typography::LEADING_SNUG)
                                                    .text_color(theme.muted)
                                                    .child(header_subtitle),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id("settings-close")
                                            .modal_hint(text.close_panel(), cx)
                                            .flex_none()
                                            .cursor_pointer()
                                            .flex()
                                            .size(px(28.0))
                                            .items_center()
                                            .justify_center()
                                            .rounded(radius::SM)
                                            .bg(hover_mix(
                                                gpui::rgba(0x00000000),
                                                theme.surface_2,
                                                hp_close,
                                            ))
                                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                                this.set_hover("set:close", *hovered, cx);
                                            }))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    if !this.settings_open {
                                                        return;
                                                    }
                                                    cx.stop_propagation();
                                                    this.close_settings(cx);
                                                    this.pending_composer_focus = true;
                                                    cx.notify();
                                                }),
                                            )
                                            .child(Icon::Close.render(
                                                px(15.0),
                                                hover_mix(theme.muted, theme.fg, hp_close),
                                                hp_close,
                                            )),
                                    ),
                            )
                            // Scrollable pane body
                            .child({
                                let viewport_bottom = self.settings_ui.body_viewport_bottom.clone();
                                div()
                                    .relative()
                                    .flex_1()
                                    .min_h_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        canvas(
                                            move |bounds, _, _| {
                                                viewport_bottom.set(f32::from(bounds.bottom()));
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .inset_0(),
                                    )
                                    .child(
                                        div()
                                            .id("settings-tab-body")
                                            .track_scroll(&self.settings_ui.body_scroll)
                                            .flex_1()
                                            .min_h_0()
                                            .overflow_y_scroll()
                                            .px_6()
                                            .pb_5()
                                            .pt_0p5()
                                            .flex()
                                            .flex_col()
                                            .gap_4()
                                            .child(body_content),
                                    )
                            }),
                    ),
            )
    }

    fn render_settings_sidebar(
        &mut self,
        theme: UtterTheme,
        modal_w: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
        providers_attention: bool,
        search_results: Option<&[SettingsSearchEntry]>,
    ) -> Div {
        let searching = search_results.is_some();
        let search_results = search_results.unwrap_or(&[]);
        let now = Instant::now();
        let motion = self.settings.motion;
        let text = self.settings.language;
        let caret = self.caret_on();
        let interactive = self.settings_open;
        let sidebar_w = px(settings_sidebar_width(text, f32::from(modal_w)));
        let search_focused = interactive
            && self
                .settings_search_input
                .read(cx)
                .focus_handle
                .is_focused(window);
        let search_focus_p = self
            .settings_ui
            .input_focus_p("input:search", search_focused);
        let search_mode_p = self.settings_ui.search_mode_p;
        let search_clear_p = self.settings_ui.search_clear_p;
        let search_view = if interactive {
            self.settings_search_input.update(cx, |ti, cx| {
                ti.render_styled(theme, window, cx, px(28.0), typography::SM, caret)
                    .into_any_element()
            })
        } else {
            static_input_preview(
                &self.settings_search_input,
                px(28.0),
                typography::SM,
                theme,
                cx,
            )
        };
        let hp_search_clear = self.hover_p("set:search-clear", HOVER_ICON, cx);

        let category_label = |label: &'static str| -> SharedString {
            if text == Language::English {
                label.to_uppercase().into()
            } else {
                label.into()
            }
        };

        let container_top_cell = self.settings_ui.nav_container_top.clone();
        let active_idx = self.settings_ui.active_tab as usize;
        let measured_active = self.settings_ui.nav_rects[active_idx].get();
        let pill_alpha = self.settings_ui.nav_pill_alpha;
        let has_sliding_pill = measured_active.is_some();
        let pill_rect = measured_active.map(|(target_y, target_h)| {
            let y = self
                .settings_ui
                .nav_pill_y
                .map_or(target_y, |t| t.sample(now, motion, MotionCue::SettingsNav));
            let h = self
                .settings_ui
                .nav_pill_h
                .map_or(target_h, |t| t.sample(now, motion, MotionCue::SettingsNav));
            (y, h)
        });

        let mut nav_inner = div()
            .relative()
            .w_full()
            .flex()
            .flex_col()
            .gap_2p5()
            .child(
                canvas(
                    move |bounds, _, _| {
                        container_top_cell.set(bounds.origin.y.into());
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .when_some(pill_rect, |el, (pill_y, pill_h)| {
                el.when(pill_alpha > 0.005, |el| {
                    el.child(
                        div()
                            .id("settings-nav-active-pill")
                            .absolute()
                            .left_0()
                            .right_0()
                            .top(px(pill_y))
                            .h(px(pill_h))
                            .opacity(pill_alpha)
                            .rounded(radius::SM)
                            .bg(theme.control_active_bg())
                            .border(px(theme.border_width()))
                            .border_color(theme.hairline()),
                    )
                })
            });

        for (cat, cat_title) in [
            (
                SettingsCategory::Preferences,
                text.settings_cat_preferences(),
            ),
            (SettingsCategory::Agent, text.settings_cat_agent()),
            (SettingsCategory::Workspace, text.settings_cat_workspace()),
        ] {
            let mut group = div().flex().flex_col().gap_0p5().child(
                div()
                    .px_2p5()
                    .pb_0p5()
                    .font_family(FONT_MONO)
                    .text_size(typography::MICRO)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted)
                    .child(category_label(cat_title)),
            );

            for tab in SettingsTab::ALL.into_iter().filter(|t| t.category() == cat) {
                let tab_idx = tab as usize;
                let active = !searching && self.settings_ui.active_tab == tab;
                let active_p = self.settings_ui.tab_active_p[tab_idx];
                let dim_p = 0.48 + 0.52 * self.settings_ui.tab_dim_p[tab_idx];
                let match_count = if searching {
                    search_results.iter().filter(|r| r.tab == tab).count()
                } else {
                    0
                };
                let key = match tab {
                    SettingsTab::General => "set:nav:general",
                    SettingsTab::Appearance => "set:nav:appearance",
                    SettingsTab::Shortcuts => "set:nav:shortcuts",
                    SettingsTab::Model => "set:nav:model",
                    SettingsTab::Providers => "set:nav:providers",
                    SettingsTab::Harness => "set:nav:harness",
                    SettingsTab::Usage => "set:nav:usage",
                    SettingsTab::Performance => "set:nav:performance",
                    SettingsTab::Data => "set:nav:data",
                };
                let id = match tab {
                    SettingsTab::General => "settings-tab-general",
                    SettingsTab::Appearance => "settings-tab-appearance",
                    SettingsTab::Shortcuts => "settings-tab-shortcuts",
                    SettingsTab::Model => "settings-tab-model",
                    SettingsTab::Providers => "settings-tab-providers",
                    SettingsTab::Harness => "settings-tab-harness",
                    SettingsTab::Usage => "settings-tab-usage",
                    SettingsTab::Performance => "settings-tab-performance",
                    SettingsTab::Data => "settings-tab-data",
                };
                let status_dot = nav_tab_indicator(
                    tab,
                    false,
                    0,
                    self.settings.harness_enabled,
                    providers_attention,
                );
                let indicator = nav_tab_indicator(
                    tab,
                    searching,
                    match_count,
                    self.settings.harness_enabled,
                    providers_attention,
                );
                let hp = self.hover_p(key, HOVER_CONTROL, cx);
                let tab_rect_cell = self.settings_ui.nav_rects[tab_idx].clone();
                let parent_top_cell = self.settings_ui.nav_container_top.clone();
                let fallback_active = active && !has_sliding_pill;
                group = group.child(
                    div()
                        .id(id)
                        .relative()
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_2p5()
                        .py_1p5()
                        .rounded(radius::SM)
                        .when(fallback_active, |el| {
                            el.border(px(theme.border_width()))
                                .border_color(theme.hairline())
                        })
                        .bg(if fallback_active {
                            theme.control_active_bg()
                        } else {
                            hover_mix(
                                gpui::rgba(0x00000000),
                                theme.surface_2,
                                hp * 0.52 * (1.0 - active_p),
                            )
                        })
                        .opacity(dim_p)
                        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                            this.set_hover(key, *hovered, cx);
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                if !this.settings_open {
                                    return;
                                }
                                cx.stop_propagation();
                                this.select_settings_tab(tab, cx);
                            }),
                        )
                        .child(
                            canvas(
                                move |bounds, _, _| {
                                    let rel_y = f32::from(bounds.origin.y) - parent_top_cell.get();
                                    let h = f32::from(bounds.size.height);
                                    if h > 1.0 {
                                        tab_rect_cell.set(Some((rel_y, h)));
                                    }
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    svg()
                                        .path(tab.icon_path())
                                        .size(px(14.5))
                                        .flex_shrink_0()
                                        .text_color(hover_mix(
                                            hover_mix(theme.muted, theme.fg, hp),
                                            theme.fg,
                                            active_p,
                                        )),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(typography::MD)
                                        .font_weight(if active_p > 0.45 {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::MEDIUM
                                        })
                                        .text_color(hover_mix(
                                            hover_mix(theme.muted, theme.fg, hp),
                                            theme.fg,
                                            active_p,
                                        ))
                                        .child(tab.label(text)),
                                ),
                        )
                        .map(|el| match indicator {
                            NavTabIndicator::MatchBadge(count) => el.child(
                                div()
                                    .flex_shrink_0()
                                    .opacity(search_mode_p.max(if searching { 0.01 } else { 0.0 }))
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(radius::XS)
                                    .bg(theme.accent_soft)
                                    .font_family(FONT_MONO)
                                    .text_size(typography::MICRO)
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(theme.accent_ink)
                                    .child(count.to_string()),
                            ),
                            NavTabIndicator::StatusDot(kind) => {
                                let color = match kind {
                                    NavDotKind::Active => theme.accent,
                                    NavDotKind::Attention => theme.danger,
                                };
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .size(px(6.0))
                                        .rounded_full()
                                        .opacity((1.0 - search_mode_p).clamp(0.0, 1.0))
                                        .bg(color),
                                )
                            }
                            NavTabIndicator::None => {
                                if let NavTabIndicator::StatusDot(kind) = status_dot
                                    && search_mode_p < 0.99
                                {
                                    let color = match kind {
                                        NavDotKind::Active => theme.accent,
                                        NavDotKind::Attention => theme.danger,
                                    };
                                    el.child(
                                        div()
                                            .flex_shrink_0()
                                            .size(px(6.0))
                                            .rounded_full()
                                            .opacity((1.0 - search_mode_p).clamp(0.0, 1.0))
                                            .bg(color),
                                    )
                                } else {
                                    el
                                }
                            }
                        }),
                );
            }
            nav_inner = nav_inner.child(group);
        }

        // Real configured trusted folders (echoes the concept's project list).
        let raw_roots: Vec<String> = self.permission_engine.raw_roots().to_vec();
        if !raw_roots.is_empty() {
            let folder_base_opacity = 0.48 + 0.52 * self.settings_ui.folders_dim_p;
            let mut folders_group = div().flex().flex_col().gap_0p5().child(
                div()
                    .px_2p5()
                    .pb_0p5()
                    .font_family(FONT_MONO)
                    .text_size(typography::MICRO)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted)
                    .child(category_label(text.settings_cat_folders())),
            );
            for (idx, root) in raw_roots.iter().enumerate() {
                let active_root = self.permission_engine.is_root_active(root);
                let name = folder_display_name(root);
                let hover_key = format!("set:nav:folder:{idx}");
                let hp = self.hover_p(&hover_key, HOVER_CONTROL, cx);
                let row_op = if active_root {
                    folder_base_opacity
                } else {
                    folder_base_opacity.min(0.68)
                };
                folders_group = folders_group.child(
                    div()
                        .id(("settings-nav-folder", idx))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_1p5()
                        .px_2p5()
                        .py_1p5()
                        .rounded(radius::SM)
                        .bg(hover_mix(gpui::rgba(0x00000000), theme.surface, hp * 0.72))
                        .opacity(row_op)
                        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                            this.set_hover(&hover_key, *hovered, cx);
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                if !this.settings_open {
                                    return;
                                }
                                cx.stop_propagation();
                                this.select_settings_tab(SettingsTab::Harness, cx);
                            }),
                        )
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
                                        .size(px(13.5))
                                        .flex_shrink_0()
                                        .text_color(hover_mix(theme.muted, theme.fg, hp)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(typography::SM)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(hover_mix(theme.muted, theme.fg, hp))
                                        .child(name),
                                ),
                        )
                        .when(!active_root, |el| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(radius::XS)
                                    .bg(with_alpha(theme.danger, 0.14))
                                    .font_family(FONT_MONO)
                                    .text_size(typography::MICRO)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.danger)
                                    .child(text.settings_folder_offline()),
                            )
                        }),
                );
            }
            nav_inner = nav_inner.child(folders_group);
        }

        let nav_sections = div()
            .id("settings-nav-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_2p5()
            .py_1()
            .child(nav_inner);

        // Bottom identity & provider card
        let provider_subtitle = match self.effective_provider_mode() {
            ProviderMode::ChatGpt => self
                .settings
                .chatgpt_auth
                .account_label()
                .map(str::to_string)
                .unwrap_or_else(|| text.provider_not_configured().to_string()),
            ProviderMode::Local => self.settings.local_runtime.label().to_string(),
            ProviderMode::ApiKey => {
                if self.env.effective_api_key(&self.settings).trim().is_empty() {
                    text.provider_not_configured().to_string()
                } else {
                    let base = self.env.effective_api_base_url(&self.settings);
                    reqwest::Url::parse(base)
                        .ok()
                        .and_then(|u| u.host_str().map(str::to_owned))
                        .unwrap_or_else(|| text.api_key_mode().to_string())
                }
            }
        };
        let hp_identity = self.hover_p("set:nav:identity", HOVER_CONTROL, cx);

        let modal_inner_r = (radius::XL - px(theme.border_width())).max(px(0.0));
        div()
            .relative()
            .w(sidebar_w)
            .flex_shrink_0()
            .h_full()
            .rounded_tl(modal_inner_r)
            .rounded_bl(modal_inner_r)
            .bg(theme.sidebar)
            .when(theme.has_gradient(), |el| {
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded_tl(modal_inner_r)
                        .rounded_bl(modal_inner_r)
                        .overflow_hidden()
                        .child(crate::ui::animations::render_chrome_gradient(theme)),
                )
            })
            .border_r(px(theme.border_width()))
            .border_color(theme.hairline())
            .flex()
            .flex_col()
            // Search box
            .child(
                div().flex_shrink_0().px_3().pt_3().pb_1p5().child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .pl_3()
                        .pr_1p5()
                        .rounded(radius::MD)
                        .border(px(theme.border_width()))
                        .border_color(hover_mix(theme.hairline(), theme.accent, search_focus_p))
                        .bg(theme.focus_fill(
                            color_mix(
                                hover_mix(theme.sidebar, theme.surface_2, 0.72),
                                theme.surface,
                                theme.dark_factor,
                            ),
                            search_focus_p,
                        ))
                        .child(Icon::Search.render(
                            px(13.5),
                            hover_mix(theme.muted, theme.fg, search_focus_p),
                            search_focus_p,
                        ))
                        .child(div().flex_1().min_w_0().child(search_view))
                        .when(
                            search_clear_p > 0.01 || !self.settings_search_query.is_empty(),
                            |el| {
                                let clear_live = !self.settings_search_query.is_empty();
                                el.child(
                                    div()
                                        .id("settings-search-clear")
                                        .modal_hint(text.clear_search(), cx)
                                        .when(clear_live, |el| el.cursor_pointer())
                                        .opacity(search_clear_p)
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
                                            this.set_hover("set:search-clear", *h, cx);
                                        }))
                                        .when(clear_live, |el| {
                                            el.on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    if !this.settings_open {
                                                        return;
                                                    }
                                                    cx.stop_propagation();
                                                    this.clear_settings_search(cx);
                                                    this.pending_settings_focus = true;
                                                }),
                                            )
                                        })
                                        .child(Icon::Close.render_scaled(
                                            px(11.0),
                                            0.72 + 0.28 * search_clear_p,
                                            hover_mix(theme.muted, theme.fg, hp_search_clear),
                                            hp_search_clear,
                                        )),
                                )
                            },
                        ),
                ),
            )
            // Navigation list
            .child(nav_sections)
            // Bottom identity / provider footer
            .child(
                div()
                    .flex_shrink_0()
                    .px_2p5()
                    .py_2()
                    .border_t(px(theme.border_width()))
                    .border_color(theme.hairline())
                    .child(
                        div()
                            .id("settings-identity-card")
                            .cursor_pointer()
                            .px_2p5()
                            .py_1p5()
                            .rounded(radius::MD)
                            .bg(hover_mix(
                                gpui::rgba(0x00000000),
                                theme.surface_2,
                                hp_identity * 0.65,
                            ))
                            .flex()
                            .items_center()
                            .gap_2p5()
                            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                this.set_hover("set:nav:identity", *h, cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    if !this.settings_open {
                                        return;
                                    }
                                    cx.stop_propagation();
                                    this.select_settings_tab(SettingsTab::Providers, cx);
                                }),
                            )
                            .child(
                                div()
                                    .size(px(28.0))
                                    .flex_shrink_0()
                                    .rounded(radius::LOGO)
                                    .bg(theme.accent)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        svg()
                                            .path("utter-swirl.svg")
                                            .size(px(18.0))
                                            .text_color(theme.on_accent),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .flex()
                                            .items_baseline()
                                            .gap_1p5()
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(typography::SM)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme.fg)
                                                    .child("Utter Harness"),
                                            )
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .font_family(FONT_MONO)
                                                    .text_size(typography::MICRO)
                                                    .text_color(theme.muted)
                                                    .child(format!("v{APP_VERSION}")),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(typography::CAPTION)
                                            .text_color(theme.muted)
                                            .child(provider_subtitle),
                                    ),
                            ),
                    ),
            )
    }

    fn render_settings_search_results(
        &mut self,
        theme: UtterTheme,
        query: &str,
        results: Vec<SettingsSearchEntry>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = self.settings.language;
        if results.is_empty() {
            let hp_clear = self.hover_p("set:search-empty-clear", HOVER_CONTROL, cx);
            return div()
                .rounded(radius::LG)
                .bg(theme.card_bg)
                .shadow(theme.settings_card_shadow())
                .border(px(theme.border_width()))
                .border_color(theme.hairline())
                .px_6()
                .py_8()
                .flex()
                .flex_col()
                .items_center()
                .gap_3()
                .child(
                    svg()
                        .path("icons/search.svg")
                        .size(px(22.0))
                        .text_color(theme.muted),
                )
                .child(
                    div()
                        .text_size(typography::MD)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted)
                        .child(text.settings_search_empty(query)),
                )
                .child(settings_action_btn(
                    "settings-search-empty-clear",
                    text.settings_search_clear(),
                    hp_clear,
                    false,
                    theme,
                    cx.listener(|this, h: &bool, _, cx| {
                        this.set_hover("set:search-empty-clear", *h, cx);
                    }),
                    cx.listener(|this, _, _, cx| {
                        if !this.settings_open {
                            return;
                        }
                        cx.stop_propagation();
                        this.clear_settings_search(cx);
                        this.pending_settings_focus = true;
                    }),
                ))
                .into_any_element();
        }

        let motion = self.settings.motion;
        let search_opened = self.settings_ui.search_results_opened_at;
        let mut rows = Vec::with_capacity(results.len());
        for (i, entry) in results.into_iter().enumerate() {
            let key = format!("set:search-hit:{}", entry.id);
            let hp = self.hover_p(&key, HOVER_CONTROL, cx);
            let target_tab = entry.tab;
            rows.push(settings_stagger_el(
                i,
                search_opened,
                1.0,
                motion,
                div()
                    .id(("settings-search-hit", i))
                    .cursor_pointer()
                    .w_full()
                    .px_4()
                    .py_3()
                    .bg(with_alpha(theme.surface_2, hp * 0.55))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                        this.set_hover(&key, *h, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if !this.settings_open {
                                return;
                            }
                            cx.stop_propagation();
                            this.select_settings_tab(target_tab, cx);
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .size(px(30.0))
                                    .flex_shrink_0()
                                    .rounded(radius::MD)
                                    .border(px(theme.border_width()))
                                    .border_color(theme.hairline())
                                    .bg(theme.control_track_bg())
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        svg()
                                            .path(target_tab.icon_path())
                                            .size(px(14.5))
                                            .text_color(theme.accent_ink),
                                    ),
                            )
                            .child(setting_row_copy(
                                theme,
                                entry.title,
                                Some(entry.description.into()),
                            )),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .rounded(radius::XS)
                                    .bg(theme.accent_soft)
                                    .text_size(typography::CAPTION)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.accent_ink)
                                    .child(target_tab.label(text)),
                            )
                            .child(
                                svg()
                                    .path("icons/chevron-right.svg")
                                    .size(px(13.0))
                                    .text_color(hover_mix(theme.muted, theme.fg, hp)),
                            ),
                    ),
            ));
        }

        settings_card(theme, rows).into_any_element()
    }

    pub(super) fn greeting_field(
        &self,
        theme: UtterTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let intro = self.intro.is_some();
        let text = self.settings.language;
        settings_text_field(
            &self.greeting_input,
            &self.settings_ui,
            "input:greeting",
            if intro {
                text.intro_name()
            } else {
                text.greeting_label()
            },
            theme,
            self.caret_on(),
            intro || self.settings_open,
            window,
            cx,
        )
    }

    fn render_settings_general_pane(
        &mut self,
        theme: UtterTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = self.settings.language;
        let composer = self.settings.composer;

        let language_control = self.inline_selector(
            Selector::Language,
            text,
            [
                Choice::new(Language::English, "language-english", "English"),
                Choice::new(Language::DevTerms, "language-dev-terms", "DevTerms"),
            ],
            Self::set_language,
            theme,
            cx,
        );

        let send_key_control = self.inline_selector(
            Selector::SendKey,
            self.settings.send_on_enter,
            [
                Choice::new(true, "send-key-enter", "Enter"),
                Choice::new(
                    false,
                    "send-key-mod-enter",
                    text.settings_send_key_mod_enter(),
                ),
            ],
            Self::set_send_on_enter,
            theme,
            cx,
        );

        let motion = self.settings.motion;
        let pane_at = self.settings_ui.pane_opened_at;
        let pane_dir = self.settings_ui.pane_dir;
        let pred_expand = self.settings_ui.predictions_expand;
        let pred_h = self.settings_ui.predictions_h.clone();
        let pred_live = composer.predictions;

        let send_key_row = if text == Language::DevTerms {
            div()
                .px_4()
                .py_2p5()
                .flex()
                .flex_col()
                .gap_2()
                .child(setting_row_copy(
                    theme,
                    text.settings_send_on_enter(),
                    Some(text.settings_send_on_enter_desc().into()),
                ))
                .child(send_key_control)
                .into_any_element()
        } else {
            settings_row_layout(
                theme,
                text.settings_send_on_enter(),
                Some(text.settings_send_on_enter_desc().into()),
                send_key_control.into_any_element(),
            )
            .into_any_element()
        };

        let mut input_rows: Vec<AnyElement> = vec![
            send_key_row,
            self.settings_toggle_row(
                "predictive-typing-suggestions",
                text.settings_predictions(),
                Some(text.settings_predictions_hint().into()),
                composer.predictions,
                theme,
                cx,
                |this, on, cx| {
                    this.settings.composer.predictions = on;
                    this.sync_predictions();
                    this.persist();
                    cx.notify();
                },
            )
            .into_any_element(),
        ];

        let alt_row = self.settings_toggle_row(
            "prediction-alternatives-toggle",
            text.settings_prediction_alternatives(),
            Some(text.settings_prediction_alternatives_desc().into()),
            composer.prediction_alternatives,
            theme,
            cx,
            move |this, on, cx| {
                if !pred_live {
                    return;
                }
                this.settings.composer.prediction_alternatives = on;
                this.sync_predictions();
                this.persist();
                cx.notify();
            },
        );
        let timeout_row = self.prediction_timeout_row(theme, cx);
        let pred_sub_block = div()
            .flex()
            .flex_col()
            .child(alt_row)
            .child(
                div()
                    .border_t(px(theme.border_width()))
                    .border_color(theme.hairline())
                    .child(timeout_row),
            )
            .into_any_element();
        if let Some(acc) = accordion_wrap(pred_expand, &pred_h, 124.0, pred_sub_block) {
            input_rows.push(acc);
        }

        let can_hide = self.tray.can_hide_to_tray();
        let tray_desc = tray_description(text, can_hide);
        let overlay_desc = overlay_description(text);
        let overlay_expand = self.settings_ui.quick_overlay_expand;
        let bw = px(theme.border_width());
        let hp_open = self.hover_p("gen:overlay_open", HOVER_CONTROL, cx);
        let open_now = div()
            .id("quick-overlay-open-now-btn")
            .role(Role::Button)
            .tab_index(0)
            .px_2p5()
            .py_1()
            .rounded(radius::MD)
            .border(bw)
            .border_color(hover_mix(theme.hairline(), theme.border_strong(), hp_open))
            .bg(hover_mix(
                theme.control_track_bg(),
                theme.surface_2,
                hp_open,
            ))
            .text_size(typography::SM)
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.fg)
            .cursor_pointer()
            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                this.set_hover("gen:overlay_open", *h, cx);
            }))
            .on_click(cx.listener(|this, _, _, cx| {
                if this.settings_open {
                    cx.stop_propagation();
                    let _ = this
                        .tray_events_tx
                        .send(crate::tray::TrayEvent::ToggleQuickOverlay);
                }
            }))
            .child(text.settings_quick_overlay_open_now());

        let mut desktop_rows = vec![if can_hide {
            self.settings_toggle_row(
                "minimize-to-tray",
                text.settings_minimize_to_tray(),
                Some(tray_desc.into()),
                self.settings.minimize_to_tray,
                theme,
                cx,
                |this, on, cx| {
                    this.settings.minimize_to_tray = on;
                    this.persist();
                    cx.notify();
                },
            )
            .into_any_element()
        } else {
            settings_row_layout(
                theme,
                text.settings_minimize_to_tray(),
                Some(tray_desc.into()),
                div().into_any_element(),
            )
            .into_any_element()
        }];
        if crate::tray::GLOBAL_HOTKEY_SUPPORTED {
            desktop_rows.push(
                self.settings_toggle_row(
                    "quick-overlay-toggle",
                    text.settings_quick_overlay(),
                    Some(overlay_desc.into()),
                    self.settings.quick_overlay_enabled,
                    theme,
                    cx,
                    |this, on, cx| {
                        this.settings.quick_overlay_enabled = on;
                        if !on {
                            this.settings_ui.recording_quick_hotkey = false;
                            this.settings_ui.quick_hotkey_record_hint = None;
                        }
                        this.sync_quick_overlay_hotkey();
                        this.persist();
                        cx.notify();
                    },
                )
                .into_any_element(),
            );
        }
        if !crate::tray::GLOBAL_HOTKEY_SUPPORTED {
            desktop_rows.push(
                settings_row_layout(
                    theme,
                    text.settings_quick_overlay(),
                    Some(overlay_desc.into()),
                    open_now.into_any_element(),
                )
                .into_any_element(),
            );
        } else if overlay_expand > 0.001 {
            let hotkey_pulse =
                self.settings_ui
                    .value_pulse_amount("gen:quick_hotkey", Instant::now(), motion);
            let recording = self.settings_ui.recording_quick_hotkey;
            let record_hint = self.settings_ui.quick_hotkey_record_hint;
            let current_hotkey = self.settings.quick_overlay_hotkey.clone();
            let parsed = crate::tray::GlobalHotkey::parse(&current_hotkey);
            let hotkey_keys = parsed.map(|hk| hk.display_keys()).unwrap_or_default();
            let status = self.tray.hotkey_status();
            let hp_record = self.hover_p("gen:hotkey_record", HOVER_CONTROL, cx);
            let preset_pills = crate::tray::PRESET_QUICK_OVERLAY_HOTKEYS
                .into_iter()
                .enumerate()
                .map(|(idx, preset)| {
                    let is_active = current_hotkey.eq_ignore_ascii_case(preset);
                    let label = crate::tray::GlobalHotkey::parse(preset)
                        .map(|hk| hk.display_keys().join("+"))
                        .unwrap_or_else(|| preset.to_string());
                    let key_id: &'static str = match idx {
                        0 => "gen:hk_preset_0",
                        1 => "gen:hk_preset_1",
                        2 => "gen:hk_preset_2",
                        _ => "gen:hk_preset_3",
                    };
                    let hp = self.hover_p(key_id, HOVER_CONTROL, cx);
                    div()
                        .id(key_id)
                        .role(Role::Button)
                        .tab_index(0)
                        .px_2p5()
                        .py_1()
                        .rounded(radius::MD)
                        .border(bw)
                        .border_color(if is_active {
                            theme.accent
                        } else {
                            hover_mix(theme.hairline(), theme.border_strong(), hp)
                        })
                        .bg(if is_active {
                            theme.accent_soft
                        } else {
                            hover_mix(theme.control_track_bg(), theme.surface_2, hp)
                        })
                        .text_size(typography::CAPTION)
                        .font_family(FONT_MONO)
                        .font_weight(if is_active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if is_active {
                            theme.accent_ink
                        } else {
                            hover_mix(theme.muted, theme.fg, hp)
                        })
                        .cursor_pointer()
                        .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                            this.set_hover(key_id, *h, cx);
                        }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.settings_open {
                                return;
                            }
                            cx.stop_propagation();
                            this.pending_settings_focus = true;
                            this.settings_ui.recording_quick_hotkey = false;
                            this.settings_ui.quick_hotkey_record_hint = None;
                            this.settings.quick_overlay_hotkey = preset.to_string();
                            this.sync_quick_overlay_hotkey();
                            this.settings_ui.trigger_value_pulse(
                                "gen:quick_hotkey",
                                Instant::now(),
                                this.settings.motion,
                            );
                            this.persist();
                            cx.notify();
                        }))
                        .child(label)
                })
                .collect::<Vec<_>>();

            let overlay_sub_block = div()
                .px_4()
                .py_3()
                .flex()
                .flex_col()
                .gap_2p5()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_4()
                        .child(setting_row_copy(
                            theme,
                            text.settings_quick_overlay_hotkey(),
                            Some(text.settings_quick_overlay_hotkey_desc().into()),
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .when(hotkey_pulse > 0.01, |el| {
                                            el.bg(with_alpha(theme.accent_soft, hotkey_pulse * 0.8))
                                                .rounded(radius::SM)
                                        })
                                        .children(
                                            hotkey_keys
                                                .into_iter()
                                                .map(|k| shortcut_cap(&k, theme)),
                                        ),
                                )
                                .child(
                                    div()
                                        .id("quick-overlay-record-btn")
                                        .role(Role::Button)
                                        .tab_index(0)
                                        .px_2p5()
                                        .py_1()
                                        .rounded(radius::MD)
                                        .border(bw)
                                        .border_color(if recording {
                                            theme.accent
                                        } else {
                                            hover_mix(
                                                theme.hairline(),
                                                theme.border_strong(),
                                                hp_record,
                                            )
                                        })
                                        .bg(if recording {
                                            theme.accent_soft
                                        } else {
                                            hover_mix(
                                                theme.control_track_bg(),
                                                theme.surface_2,
                                                hp_record,
                                            )
                                        })
                                        .text_size(typography::SM)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if recording {
                                            theme.accent_ink
                                        } else {
                                            theme.fg
                                        })
                                        .cursor_pointer()
                                        .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                            this.set_hover("gen:hotkey_record", *h, cx);
                                        }))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if !this.settings_open {
                                                return;
                                            }
                                            cx.stop_propagation();
                                            this.pending_settings_focus = true;
                                            let next = !this.settings_ui.recording_quick_hotkey;
                                            this.settings_ui.recording_quick_hotkey = next;
                                            this.settings_ui.quick_hotkey_record_hint = None;
                                            this.sync_quick_overlay_hotkey();
                                            cx.notify();
                                        }))
                                        .child(if recording {
                                            text.settings_quick_overlay_recording()
                                        } else {
                                            text.settings_quick_overlay_record()
                                        }),
                                )
                                .child(open_now),
                        ),
                )
                .child(
                    div()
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
                                .children(preset_pills),
                        )
                        .when(self.settings.quick_overlay_enabled, |el| {
                            let status_text = if let Some(hint) = record_hint {
                                (hint.to_string(), theme.danger)
                            } else if recording || parsed.is_none() {
                                (
                                    text.settings_quick_overlay_need_mod().to_string(),
                                    theme.muted,
                                )
                            } else if status == crate::tray::HotkeyStatus::Registered {
                                (
                                    text.settings_quick_overlay_active().to_string(),
                                    theme.accent_ink,
                                )
                            } else if status == crate::tray::HotkeyStatus::Failed {
                                (
                                    text.settings_quick_overlay_conflict(&current_hotkey),
                                    theme.danger,
                                )
                            } else {
                                (
                                    text.settings_quick_overlay_pending().to_string(),
                                    theme.muted,
                                )
                            };
                            el.child(
                                div()
                                    .text_size(typography::CAPTION)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(status_text.1)
                                    .child(status_text.0),
                            )
                        }),
                )
                .into_any_element();
            if let Some(acc) = accordion_wrap(
                overlay_expand,
                &self.settings_ui.quick_overlay_h,
                112.0,
                overlay_sub_block,
            ) {
                desktop_rows.push(acc);
            }
        }

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(settings_stagger_el(
                0,
                pane_at,
                pane_dir,
                motion,
                settings_section_group(
                    theme,
                    text.settings_group_interface(),
                    vec![
                        settings_row_layout(
                            theme,
                            text.settings_language(),
                            Some(text.settings_language_desc().into()),
                            language_control.into_any_element(),
                        )
                        .into_any_element(),
                        div()
                            .p_4()
                            .child(self.greeting_field(theme, window, cx))
                            .child(
                                div()
                                    .mt_1()
                                    .text_size(typography::SM)
                                    .text_color(theme.muted)
                                    .child(text.greeting_description()),
                            )
                            .into_any_element(),
                        self.settings_toggle_row(
                            "greeting-clock",
                            text.greeting_clock(),
                            Some(text.greeting_clock_desc().into()),
                            self.settings.time_of_day_greeting,
                            theme,
                            cx,
                            |this, on, cx| {
                                this.settings.time_of_day_greeting = on;
                                this.persist();
                                cx.notify();
                            },
                        )
                        .into_any_element(),
                        self.settings_toggle_row(
                            "chat-start-suggestions",
                            text.settings_chat_starters(),
                            Some(text.settings_chat_starters_desc().into()),
                            self.settings.chat_start_suggestions,
                            theme,
                            cx,
                            |this, on, cx| {
                                this.settings.chat_start_suggestions = on;
                                this.chat_start_suggestions.release();
                                this.starter_flight = None;
                                this.persist();
                                cx.notify();
                            },
                        )
                        .into_any_element(),
                        self.settings_toggle_row(
                            "personalized-starters",
                            text.settings_personalized_starters(),
                            Some(text.settings_personalized_starters_desc().into()),
                            self.settings.personalized_starters,
                            theme,
                            cx,
                            |this, on, cx| {
                                this.settings.personalized_starters = on;
                                if !on {
                                    this.settings.starter_topics.clear();
                                }
                                this.chat_start_suggestions.release();
                                this.persist();
                                cx.notify();
                            },
                        )
                        .into_any_element(),
                    ],
                ),
            ))
            .child(settings_stagger_el(
                1,
                pane_at,
                pane_dir,
                motion,
                settings_section_group(theme, text.settings_group_input(), input_rows),
            ))
            .child(settings_stagger_el(
                2,
                pane_at,
                pane_dir,
                motion,
                settings_section_group(theme, text.settings_group_desktop_tray(), desktop_rows),
            ))
            .child(settings_stagger_el(
                3,
                pane_at,
                pane_dir,
                motion,
                settings_section_group(
                    theme,
                    text.settings_group_application(),
                    self.render_settings_application_rows(theme, cx),
                ),
            ))
            .into_any_element()
    }

    fn render_settings_application_rows(
        &mut self,
        theme: UtterTheme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let text = self.settings.language;
        let motion = self.settings.motion;
        let update_state = self.update_state.clone();

        let hp_check = self.hover_p("set:update-check", HOVER_CONTROL, cx);
        let hp_cancel = self.hover_p("set:update-cancel", HOVER_CONTROL, cx);
        let hp_install = self.hover_p("set:update-install", HOVER_CONTROL, cx);
        let hp_notes = self.hover_p("set:update-notes", HOVER_CONTROL, cx);
        let hp_releases = self.hover_p("set:update-open-releases", HOVER_CONTROL, cx);

        let pulse_alpha = if motion.animated() {
            0.55 + 0.35
                * (self.decor_clock.now_s(Instant::now()) * PI * 1.4)
                    .sin()
                    .abs()
        } else {
            0.78
        };

        let (status_desc, status_is_error): (SharedString, bool) = match &update_state {
            UpdateState::Idle | UpdateState::Available { .. } => {
                (text.settings_updates_desc().into(), false)
            }
            UpdateState::Checking => (text.update_checking().into(), false),
            UpdateState::UpToDate => (text.update_up_to_date().into(), false),
            UpdateState::Downloading {
                downloaded, total, ..
            } => {
                let label = match total.filter(|&t| t > 0) {
                    Some(t) => {
                        let pct = ((*downloaded as f64 / t as f64) * 100.0).clamp(0.0, 100.0) as u8;
                        text.update_downloading_pct(pct)
                    }
                    None => {
                        let mb = format!("{:.1}", *downloaded as f64 / (1024.0 * 1024.0));
                        text.update_downloading_mb(&mb)
                    }
                };
                (label.into(), false)
            }
            UpdateState::Verifying => (text.update_verifying().into(), false),
            UpdateState::Installing => (text.update_installing().into(), false),
            UpdateState::Installed(_) => (text.update_installed().into(), false),
            UpdateState::Error { message, .. } => (message.clone().into(), true),
        };

        let right_action: AnyElement = match &update_state {
            UpdateState::Checking => div()
                .px_3()
                .py_1p5()
                .rounded(radius::MD)
                .border(px(theme.border_width()))
                .border_color(theme.hairline())
                .bg(theme.control_track_bg())
                .text_size(typography::SM)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(with_alpha(theme.muted, pulse_alpha))
                .whitespace_nowrap()
                .child(text.update_checking())
                .into_any_element(),
            UpdateState::Downloading { .. } => settings_action_btn(
                "set:update-cancel",
                text.cancel(),
                hp_cancel,
                false,
                theme,
                cx.listener(|this, hovered: &bool, _, cx| {
                    this.set_hover("set:update-cancel", *hovered, cx)
                }),
                cx.listener(|this, _, _, cx| {
                    if !this.settings_open {
                        return;
                    }
                    cx.stop_propagation();
                    this.cancel_app_update(cx);
                }),
            )
            .into_any_element(),
            UpdateState::Verifying | UpdateState::Installing => {
                let label = if matches!(update_state, UpdateState::Verifying) {
                    text.update_verifying()
                } else {
                    text.update_installing()
                };
                div()
                    .px_3()
                    .py_1p5()
                    .rounded(radius::MD)
                    .border(px(theme.border_width()))
                    .border_color(theme.hairline())
                    .bg(theme.control_track_bg())
                    .text_size(typography::SM)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(with_alpha(theme.accent_ink, pulse_alpha))
                    .whitespace_nowrap()
                    .child(label)
                    .into_any_element()
            }
            UpdateState::Idle
            | UpdateState::UpToDate
            | UpdateState::Available { .. }
            | UpdateState::Installed(_)
            | UpdateState::Error { .. } => settings_action_btn(
                "set:update-check",
                if matches!(update_state, UpdateState::Installed(_)) {
                    text.update_restart()
                } else {
                    text.update_check_btn()
                },
                hp_check,
                false,
                theme,
                cx.listener(|this, hovered: &bool, _, cx| {
                    this.set_hover("set:update-check", *hovered, cx)
                }),
                cx.listener(|this, _, _, cx| {
                    if !this.settings_open {
                        return;
                    }
                    cx.stop_propagation();
                    this.pending_settings_focus = true;
                    if matches!(this.update_state, UpdateState::Installed(_)) {
                        let _ = this
                            .tray_events_tx
                            .send(crate::tray::TrayEvent::RestartIfIdle);
                    } else {
                        this.check_for_app_updates(cx);
                    }
                }),
            )
            .into_any_element(),
        };

        let version_row = div()
            .px_4()
            .py_2p5()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(typography::MD)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg)
                                    .child(text.settings_app_version()),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(radius::XS)
                                    .border(px(theme.border_width()))
                                    .border_color(theme.hairline())
                                    .bg(theme.control_track_bg())
                                    .font_family(FONT_MONO)
                                    .text_size(typography::CAPTION)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.muted)
                                    .child(format!("v{APP_VERSION}")),
                            ),
                    )
                    .child(
                        div()
                            .text_size(typography::SM)
                            .line_height(typography::LEADING_SNUG)
                            .text_color(if status_is_error {
                                theme.danger
                            } else {
                                theme.muted
                            })
                            .child(status_desc),
                    ),
            )
            .child(div().flex_shrink_0().child(right_action))
            .into_any_element();

        let mut rows: Vec<AnyElement> = vec![
            settings_row_layout(
                theme,
                text.settings_shortcut_label(),
                Some(text.settings_shortcut_desc().into()),
                shortcut_cap(text.settings_shortcut_hint(), theme).into_any_element(),
            )
            .into_any_element(),
            version_row,
        ];

        match &update_state {
            UpdateState::Available {
                release,
                install_support,
            }
            | UpdateState::Error {
                release: Some((release, install_support)),
                ..
            } => {
                let can_auto_install = matches!(
                    install_support,
                    crate::updater::InstallSupport::Supported(_)
                ) && release.assets.is_some();

                let detail_text: SharedString = if can_auto_install {
                    if let Some(excerpt) = &release.notes_excerpt {
                        excerpt.clone().into()
                    } else if let Some(assets) = &release.assets
                        && assets.archive_size > 0
                    {
                        format!(
                            "{} · {:.1} MB",
                            release.tag_name,
                            assets.archive_size as f64 / (1024.0 * 1024.0)
                        )
                        .into()
                    } else {
                        release.tag_name.clone().into()
                    }
                } else {
                    match install_support {
                        crate::updater::InstallSupport::DevBuild => {
                            text.update_dev_build_hint().into()
                        }
                        crate::updater::InstallSupport::ReadOnly => {
                            text.update_read_only_hint().into()
                        }
                        _ => text.update_no_asset_hint().into(),
                    }
                };

                let release_url = release.html_url.clone();
                let actions = if can_auto_install {
                    let notes_url = release_url.clone();
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(settings_action_btn(
                            "set:update-notes",
                            text.update_release_notes(),
                            hp_notes,
                            false,
                            theme,
                            cx.listener(|this, hovered: &bool, _, cx| {
                                this.set_hover("set:update-notes", *hovered, cx)
                            }),
                            cx.listener(move |this, _, _, cx| {
                                if !this.settings_open {
                                    return;
                                }
                                cx.stop_propagation();
                                crate::theme::open_external_url(&notes_url, cx);
                            }),
                        ))
                        .child(settings_action_btn(
                            "set:update-install",
                            text.update_install_btn(),
                            hp_install,
                            true,
                            theme,
                            cx.listener(|this, hovered: &bool, _, cx| {
                                this.set_hover("set:update-install", *hovered, cx)
                            }),
                            cx.listener(|this, _, _, cx| {
                                if !this.settings_open {
                                    return;
                                }
                                cx.stop_propagation();
                                this.start_app_update_install(cx);
                            }),
                        ))
                        .into_any_element()
                } else {
                    settings_action_btn(
                        "set:update-install",
                        text.update_download_manually(),
                        hp_install,
                        true,
                        theme,
                        cx.listener(|this, hovered: &bool, _, cx| {
                            this.set_hover("set:update-install", *hovered, cx)
                        }),
                        cx.listener(move |this, _, _, cx| {
                            if !this.settings_open {
                                return;
                            }
                            cx.stop_propagation();
                            crate::theme::open_external_url(&release_url, cx);
                        }),
                    )
                    .into_any_element()
                };

                rows.push(
                    settings_row_layout(
                        theme,
                        text.update_available_title(&release.version),
                        Some(detail_text),
                        actions,
                    )
                    .into_any_element(),
                );
            }
            UpdateState::Downloading {
                downloaded, total, ..
            } => {
                let fraction = total
                    .filter(|&t| t > 0)
                    .map(|t| (*downloaded as f32 / t as f32).clamp(0.02, 1.0))
                    .unwrap_or(0.35);
                let readout = match total.filter(|&t| t > 0) {
                    Some(t) => format!(
                        "{:.1} MB / {:.1} MB",
                        *downloaded as f64 / (1024.0 * 1024.0),
                        t as f64 / (1024.0 * 1024.0)
                    ),
                    None => format!("{:.1} MB", *downloaded as f64 / (1024.0 * 1024.0)),
                };
                rows.push(
                    div()
                        .px_4()
                        .py_2p5()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .child(
                            div()
                                .w_full()
                                .h(px(6.0))
                                .rounded_full()
                                .border_1()
                                .border_color(theme.hairline())
                                .bg(theme.control_track_bg())
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(relative(fraction))
                                        .rounded_full()
                                        .bg(theme.accent),
                                ),
                        )
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .text_size(typography::CAPTION)
                                .text_color(theme.muted)
                                .child(readout),
                        )
                        .into_any_element(),
                );
            }
            UpdateState::Verifying | UpdateState::Installing => {
                rows.push(
                    div()
                        .px_4()
                        .py_2p5()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .child(
                            div()
                                .w_full()
                                .h(px(6.0))
                                .rounded_full()
                                .border_1()
                                .border_color(theme.hairline())
                                .bg(theme.control_track_bg())
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w_full()
                                        .rounded_full()
                                        .bg(with_alpha(theme.accent, pulse_alpha)),
                                ),
                        )
                        .into_any_element(),
                );
            }
            UpdateState::Error { release: None, .. } => {
                rows.push(
                    settings_row_layout(
                        theme,
                        text.update_open_releases(),
                        Some(crate::updater::RELEASES_PAGE_URL.into()),
                        settings_action_btn(
                            "set:update-open-releases",
                            text.update_open_releases(),
                            hp_releases,
                            false,
                            theme,
                            cx.listener(|this, hovered: &bool, _, cx| {
                                this.set_hover("set:update-open-releases", *hovered, cx)
                            }),
                            cx.listener(|this, _, _, cx| {
                                if !this.settings_open {
                                    return;
                                }
                                cx.stop_propagation();
                                crate::theme::open_external_url(
                                    crate::updater::RELEASES_PAGE_URL,
                                    cx,
                                );
                            }),
                        )
                        .into_any_element(),
                    )
                    .into_any_element(),
                );
            }
            UpdateState::Idle
            | UpdateState::Checking
            | UpdateState::UpToDate
            | UpdateState::Installed(_) => {}
        }

        rows
    }

    fn render_settings_appearance_pane(
        &mut self,
        theme: UtterTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum ThemeGroupChoice {
            Auto,
            Light,
            Dark,
        }

        let text = self.settings.language;
        let motion = self.settings.motion;
        let interactive = self.settings_open;
        let pane_at = self.settings_ui.pane_opened_at;
        let pane_dir = self.settings_ui.pane_dir;

        let active_group = match self.theme_mode {
            ThemeMode::Auto => ThemeGroupChoice::Auto,
            ThemeMode::Light | ThemeMode::Paper | ThemeMode::Stone => ThemeGroupChoice::Light,
            ThemeMode::Dark
            | ThemeMode::Midnight
            | ThemeMode::Cursor
            | ThemeMode::Graphite
            | ThemeMode::Espresso
            | ThemeMode::Pine
            | ThemeMode::Arctic
            | ThemeMode::Obsidian => ThemeGroupChoice::Dark,
        };

        let theme_group_control = self.inline_icon_selector(
            Selector::ThemeGroup,
            active_group,
            [
                (
                    ThemeGroupChoice::Auto,
                    "theme-group-auto",
                    "icons/monitor.svg",
                    text.theme_auto(),
                ),
                (
                    ThemeGroupChoice::Light,
                    "theme-group-light",
                    "icons/sun.svg",
                    text.theme_light(),
                ),
                (
                    ThemeGroupChoice::Dark,
                    "theme-group-dark",
                    "icons/moon.svg",
                    text.theme_dark(),
                ),
            ],
            |this, group, cx| {
                let target = match group {
                    ThemeGroupChoice::Auto => ThemeMode::Auto,
                    ThemeGroupChoice::Light => {
                        if this.theme_mode.is_light_preset() {
                            this.theme_mode
                        } else {
                            ThemeMode::Light
                        }
                    }
                    ThemeGroupChoice::Dark => {
                        if this.theme_mode.is_dark_preset() {
                            this.theme_mode
                        } else {
                            this.last_dark_theme
                        }
                    }
                };
                this.set_theme_mode(target, cx);
            },
            theme,
            cx,
        );

        let contrast_control = self.inline_selector(
            Selector::Contrast,
            self.settings.contrast,
            [
                Choice::new(false, "contrast-default", text.contrast_default()),
                Choice::new(true, "contrast-strong", text.contrast_strong()),
            ],
            Self::set_contrast,
            theme,
            cx,
        );

        let motion_control = self.inline_selector(
            Selector::Motion,
            self.settings.motion,
            [
                Choice::new(MotionMode::Full, "motion-full", text.motion_full()),
                Choice::new(
                    MotionMode::Balanced,
                    "motion-balanced",
                    text.motion_balanced(),
                ),
                Choice::new(MotionMode::None, "motion-none", text.motion_none()),
            ],
            Self::set_motion,
            theme,
            cx,
        );

        let active_preset_label = match self.theme_mode {
            ThemeMode::Obsidian => text.theme_obsidian(),
            ThemeMode::Cursor => text.theme_cursor(),
            ThemeMode::Dark => text.theme_dark(),
            ThemeMode::Midnight => text.theme_midnight(),
            ThemeMode::Graphite => text.theme_graphite(),
            ThemeMode::Espresso => text.theme_espresso(),
            ThemeMode::Pine => text.theme_pine(),
            ThemeMode::Arctic => text.theme_arctic(),
            ThemeMode::Light => text.theme_light(),
            ThemeMode::Paper => text.theme_paper(),
            ThemeMode::Stone => text.theme_stone(),
            ThemeMode::Auto => text.theme_auto(),
        };
        let dropdown_open = self.theme_dropdown_open;
        let menu_p = self.settings_ui.theme_menu_p;
        let menu_eased = ease_glide(menu_p);
        let hp_preset = self.hover_p("set:theme-preset", HOVER_CONTROL, cx);

        let preset_choices = [
            (
                ThemeMode::Obsidian,
                "theme-obsidian",
                "set:theme:obsidian",
                "theme:obsidian",
                text.theme_obsidian(),
                text.theme_obsidian_desc(),
            ),
            (
                ThemeMode::Cursor,
                "theme-cursor",
                "set:theme:cursor",
                "theme:cursor",
                text.theme_cursor(),
                text.theme_cursor_desc(),
            ),
            (
                ThemeMode::Dark,
                "theme-dark",
                "set:theme:dark",
                "theme:dark",
                text.theme_dark(),
                text.theme_dark_desc(),
            ),
            (
                ThemeMode::Midnight,
                "theme-midnight",
                "set:theme:midnight",
                "theme:midnight",
                text.theme_midnight(),
                text.theme_midnight_desc(),
            ),
            (
                ThemeMode::Graphite,
                "theme-graphite",
                "set:theme:graphite",
                "theme:graphite",
                text.theme_graphite(),
                text.theme_graphite_desc(),
            ),
            (
                ThemeMode::Espresso,
                "theme-espresso",
                "set:theme:espresso",
                "theme:espresso",
                text.theme_espresso(),
                text.theme_espresso_desc(),
            ),
            (
                ThemeMode::Pine,
                "theme-pine",
                "set:theme:pine",
                "theme:pine",
                text.theme_pine(),
                text.theme_pine_desc(),
            ),
            (
                ThemeMode::Arctic,
                "theme-arctic",
                "set:theme:arctic",
                "theme:arctic",
                text.theme_arctic(),
                text.theme_arctic_desc(),
            ),
            (
                ThemeMode::Light,
                "theme-light",
                "set:theme:light",
                "theme:light",
                text.theme_light(),
                text.theme_light_desc(),
            ),
            (
                ThemeMode::Paper,
                "theme-paper",
                "set:theme:paper",
                "theme:paper",
                text.theme_paper(),
                text.theme_paper_desc(),
            ),
            (
                ThemeMode::Stone,
                "theme-stone",
                "set:theme:stone",
                "theme:stone",
                text.theme_stone(),
                text.theme_stone_desc(),
            ),
            (
                ThemeMode::Auto,
                "theme-auto",
                "set:theme:auto",
                "theme:auto",
                text.theme_auto(),
                text.theme_auto_desc(),
            ),
        ];

        let preset_trigger = div()
            .id("theme-preset-trigger")
            .cursor_pointer()
            .min_w(px(138.0))
            .flex()
            .items_center()
            .justify_between()
            .gap_2p5()
            .px_4()
            .py_1p5()
            .rounded(radius::MD)
            .border(px(theme.border_width()))
            .border_color(hover_mix(
                hover_mix(theme.hairline(), theme.border_strong(), hp_preset),
                theme.accent,
                menu_p,
            ))
            .bg(hover_mix(
                theme.control_track_bg(),
                theme.control_active_bg(),
                hp_preset.max(menu_eased * 0.75),
            ))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.set_hover("set:theme-preset", *hovered, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if !this.settings_open {
                        return;
                    }
                    cx.stop_propagation();
                    this.pending_settings_focus = true;
                    this.theme_dropdown_open = !this.theme_dropdown_open;
                    this.settings_ui
                        .scroll_theme_menu_into_view
                        .set(this.theme_dropdown_open);
                    cx.notify();
                }),
            )
            .child(
                div()
                    .text_size(typography::MD)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.fg)
                    .child(active_preset_label),
            )
            .child(
                svg()
                    .path("icons/chevron-down.svg")
                    .size(px(13.0))
                    .flex_shrink_0()
                    .text_color(hover_mix(theme.muted, theme.fg, hp_preset.max(menu_p)))
                    .with_transformation(Transformation::rotate(radians(PI * menu_eased))),
            );

        let body_scroll = self.settings_ui.body_scroll.clone();
        let viewport_bottom = self.settings_ui.body_viewport_bottom.clone();
        let scroll_menu_flag = self.settings_ui.scroll_theme_menu_into_view.clone();

        let preset_row_block = div()
            .flex()
            .flex_col()
            .child(settings_row_layout(
                theme,
                text.settings_theme_preset(),
                Some(text.settings_theme_preset_desc().into()),
                preset_trigger.into_any_element(),
            ))
            .when(menu_p > 0.005, |el| {
                let menu_live = interactive && dropdown_open;
                let max_h = (360.0 * menu_eased).max(1.0);
                el.child(
                    div().px_4().pb_3().child(
                        div()
                            .id("theme-preset-menu")
                            .relative()
                            .opacity(ease_reveal(menu_p))
                            .max_h(px(max_h))
                            .overflow_y_scroll()
                            .rounded(radius::MD)
                            .border(px(theme.border_width()))
                            .border_color(theme.border_strong())
                            .bg(theme.bg)
                            .p_1p5()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .when(menu_live, |el| {
                                el.on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation()
                                })
                            })
                            .child(
                                canvas(
                                    move |bounds, window, _| {
                                        if !scroll_menu_flag.get() || !dropdown_open {
                                            return;
                                        }
                                        let vp_bottom = viewport_bottom.get();
                                        let menu_bottom: f32 = bounds.bottom().into();
                                        if vp_bottom > 1.0 && menu_bottom > vp_bottom - 8.0 {
                                            let delta = menu_bottom - (vp_bottom - 16.0);
                                            let before = body_scroll.offset();
                                            body_scroll
                                                .set_offset(point(before.x, before.y - px(delta)));
                                            let after = body_scroll.offset();
                                            if (f32::from(after.y) - f32::from(before.y)).abs()
                                                > 0.5
                                            {
                                                window.refresh();
                                            } else if menu_p >= 0.999 {
                                                scroll_menu_flag.set(false);
                                            }
                                        } else if menu_p >= 0.999 {
                                            scroll_menu_flag.set(false);
                                        }
                                    },
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .inset_0(),
                            )
                            .children(preset_choices.into_iter().map(
                                |(mode_val, id, hover_key, sel_key, title, desc)| {
                                    let selected = self.theme_mode == mode_val;
                                    let sel = self.settings_ui.card_p(sel_key, selected);
                                    let hp = self.hover_p(hover_key, HOVER_CONTROL, cx);
                                    div()
                                        .id(id)
                                        .when(menu_live, |el| el.cursor_pointer())
                                        .w_full()
                                        .px_2p5()
                                        .py_1()
                                        .rounded(radius::SM)
                                        .border(px(1.0))
                                        .border_color(hover_mix(
                                            gpui::rgba(0x00000000),
                                            theme.border_strong(),
                                            sel.max(hp * 0.45),
                                        ))
                                        .bg(hover_mix(
                                            hover_mix(
                                                gpui::rgba(0x00000000),
                                                theme.surface,
                                                hp * 0.85,
                                            ),
                                            theme.control_active_bg(),
                                            sel,
                                        ))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_3()
                                        .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                                            this.set_hover(hover_key, *h, cx);
                                        }))
                                        .when(menu_live, |el| {
                                            el.on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    if !this.settings_open {
                                                        return;
                                                    }
                                                    cx.stop_propagation();
                                                    this.pending_settings_focus = true;
                                                    this.set_theme_mode(mode_val, cx);
                                                    this.theme_dropdown_open = false;
                                                    this.settings_ui
                                                        .scroll_theme_menu_into_view
                                                        .set(false);
                                                    cx.notify();
                                                }),
                                            )
                                        })
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .flex()
                                                .items_center()
                                                .gap_2p5()
                                                .child(render_theme_preset_dots(mode_val, theme))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .flex()
                                                        .flex_col()
                                                        .gap_0p5()
                                                        .child(
                                                            div()
                                                                .text_size(typography::MD)
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_color(theme.fg)
                                                                .child(title),
                                                        )
                                                        .child(
                                                            div()
                                                                .truncate()
                                                                .text_size(typography::CAPTION)
                                                                .text_color(theme.muted)
                                                                .child(desc),
                                                        ),
                                                ),
                                        )
                                        .when(sel > 0.01, |el| {
                                            el.child(render_animated_check_badge(
                                                15.0, sel, motion, theme,
                                            ))
                                        })
                                },
                            )),
                    ),
                )
            });

        let motion_row = if text == Language::DevTerms {
            div()
                .px_4()
                .py_2p5()
                .flex()
                .flex_col()
                .gap_2()
                .child(setting_row_copy(
                    theme,
                    text.settings_motion(),
                    Some(text.motion_description(self.settings.motion).into()),
                ))
                .child(motion_control)
                .into_any_element()
        } else {
            settings_row_layout(
                theme,
                text.settings_motion(),
                Some(text.motion_description(self.settings.motion).into()),
                motion_control.into_any_element(),
            )
            .into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(settings_stagger_el(
                0,
                pane_at,
                pane_dir,
                motion,
                settings_section_group(
                    theme,
                    text.settings_group_appearance(),
                    vec![
                        settings_row_layout(
                            theme,
                            text.settings_theme(),
                            Some(text.settings_theme_desc().into()),
                            theme_group_control.into_any_element(),
                        )
                        .into_any_element(),
                        settings_row_layout(
                            theme,
                            text.settings_contrast(),
                            Some(text.settings_contrast_desc().into()),
                            contrast_control.into_any_element(),
                        )
                        .into_any_element(),
                        motion_row,
                    ],
                ),
            ))
            .child(settings_stagger_el(
                1,
                pane_at,
                pane_dir,
                motion,
                settings_section_group(
                    theme,
                    text.settings_group_palette(),
                    vec![
                        preset_row_block.into_any_element(),
                        settings_row_layout(
                            theme,
                            text.settings_theme_bg(),
                            None,
                            render_color_token(theme.bg, theme).into_any_element(),
                        )
                        .into_any_element(),
                        settings_row_layout(
                            theme,
                            text.settings_theme_fg(),
                            None,
                            render_color_token(theme.fg, theme).into_any_element(),
                        )
                        .into_any_element(),
                        settings_row_layout(
                            theme,
                            text.settings_theme_accent(),
                            None,
                            render_color_token(theme.accent, theme).into_any_element(),
                        )
                        .into_any_element(),
                    ],
                ),
            ))
            .into_any_element()
    }

    fn render_settings_shortcuts_pane(&self, theme: UtterTheme) -> AnyElement {
        let text = self.settings.language;
        let mod_key: &'static str = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl"
        };
        let cycle_keys: &[&'static str] = if cfg!(target_os = "macos") {
            &["⌘", "Shift", "["]
        } else {
            &["Ctrl", "Tab"]
        };
        let send_keys: &[&'static str] = if self.settings.send_on_enter {
            &["Enter"]
        } else {
            &[mod_key, "Enter"]
        };
        let newline_keys: &[&'static str] = if self.settings.send_on_enter {
            &["Shift", "Enter"]
        } else {
            &["Enter"]
        };

        let quick_overlay_owned = self
            .registered_quick_hotkey()
            .map(|hk| hk.display_keys())
            .unwrap_or_else(|| vec![text.shortcut_off().to_string()]);
        let quick_overlay_refs: Vec<&str> =
            quick_overlay_owned.iter().map(String::as_str).collect();

        let workspace_rows: Vec<AnyElement> = [
            (
                text.shortcut_command_palette(),
                &[mod_key, "Shift", "P"][..],
            ),
            (text.new_chat(), &[mod_key, "K"][..]),
            (text.shortcut_new_tab(), &[mod_key, "T"][..]),
            (text.shortcut_close_tab(), &[mod_key, "W"][..]),
            (text.shortcut_jump_tab(), &[mod_key, "1–9"][..]),
            (text.shortcut_cycle_tabs(), cycle_keys),
            (text.shortcut_quick_overlay(), quick_overlay_refs.as_slice()),
            (text.shortcut_open_settings(), &[mod_key, ","][..]),
            (text.shortcut_search_settings(), &[mod_key, "F"][..]),
            (text.shortcut_quit_app(), &[mod_key, "Q"][..]),
        ]
        .into_iter()
        .map(|(label, keys)| shortcut_row_layout(theme, label, keys).into_any_element())
        .collect();

        let alt_key: &'static str = if cfg!(target_os = "macos") {
            "⌥"
        } else {
            "Alt"
        };
        let composer_rows: Vec<AnyElement> = [
            (text.shortcut_send_message(), send_keys),
            (text.shortcut_new_line(), newline_keys),
            (text.shortcut_find_chat(), &[mod_key, "F"][..]),
            (text.shortcut_prev_prompt(), &[alt_key, "↑"][..]),
            (text.shortcut_next_prompt(), &[alt_key, "↓"][..]),
            (text.shortcut_slash_commands(), &["/"][..]),
            (text.shortcut_dismiss_stop(), &["Esc"][..]),
        ]
        .into_iter()
        .map(|(label, keys)| shortcut_row_layout(theme, label, keys).into_any_element())
        .collect();

        let motion = self.settings.motion;
        let pane_at = self.settings_ui.pane_opened_at;
        let pane_dir = self.settings_ui.pane_dir;

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(settings_stagger_el(
                0,
                pane_at,
                pane_dir,
                motion,
                settings_section_group(
                    theme,
                    text.settings_group_shortcuts_workspace(),
                    workspace_rows,
                ),
            ))
            .child(settings_stagger_el(
                1,
                pane_at,
                pane_dir,
                motion,
                settings_section_group(
                    theme,
                    text.settings_group_shortcuts_composer(),
                    composer_rows,
                ),
            ))
            .into_any_element()
    }

    fn prediction_timeout_row(&self, theme: UtterTheme, cx: &mut Context<Self>) -> Div {
        let text = self.settings.language;
        let timeout = self.settings.composer.prediction_timeout_ms;
        let now = Instant::now();
        let motion = self.settings.motion;
        let pulse = self
            .settings_ui
            .value_pulse_amount("gen:pred_timeout", now, motion);
        let mut button = |id: &'static str, label, delta| {
            super::harness::stepper_btn(
                theme,
                id,
                label,
                adjusted_prediction_timeout(timeout, delta) == timeout,
                self.hover_p(id, HOVER_CONTROL, cx),
                cx.listener(move |this, hovered: &bool, _, cx| {
                    this.set_hover(id, *hovered, cx);
                }),
                cx.listener(move |this, _, _, cx| {
                    if !this.settings_open {
                        return;
                    }
                    cx.stop_propagation();
                    this.pending_settings_focus = true;
                    let ms = &mut this.settings.composer.prediction_timeout_ms;
                    let next = adjusted_prediction_timeout(*ms, delta);
                    if next != *ms {
                        *ms = next;
                        this.settings_ui.trigger_value_pulse(
                            "gen:pred_timeout",
                            Instant::now(),
                            this.settings.motion,
                        );
                    }
                    this.schedule_persist();
                    cx.notify();
                }),
            )
            .into_any_element()
        };
        settings_row_layout(
            theme,
            text.settings_prediction_timeout(),
            Some(text.settings_prediction_timeout_desc().into()),
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(button("prediction-timeout-minus", "−", -1_000))
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(typography::SM)
                        .font_weight(if pulse > 0.1 {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .min_w(px(62.0))
                        .flex()
                        .justify_center()
                        .text_color(hover_mix(theme.fg, theme.accent_ink, pulse))
                        .child(format!("{timeout} ms")),
                )
                .child(button("prediction-timeout-plus", "+", 1_000))
                .into_any_element(),
        )
    }

    fn render_settings_model_pane(
        &mut self,
        theme: UtterTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = self.settings.language;
        let caret = self.caret_on();
        let interactive = self.settings_open;

        let sys_focused = interactive
            && self
                .system_prompt_input
                .read(cx)
                .focus_handle
                .is_focused(window);
        let sys_view = if interactive {
            self.system_prompt_input.update(cx, |ti, cx| {
                ti.render_styled(theme, window, cx, px(112.0), typography::MD, caret)
                    .into_any_element()
            })
        } else {
            static_input_preview(
                &self.system_prompt_input,
                px(112.0),
                typography::MD,
                theme,
                cx,
            )
        };

        let chat_scope = self.editing_chat_model;
        let pick = self.chat_pick().filter(|_| chat_scope);
        let selection = if chat_scope {
            self.model_selection()
        } else {
            self.global_selection()
        };
        let local = selection.mode == ProviderMode::Local;
        let models = self.models_for(pick);
        let default_model = if pick.is_some() {
            crate::provider::default_for(&self.env, selection.mode, selection.base_url, models)
        } else {
            self.effective_default_model()
        }
        .to_owned();
        let selected_model = pick.map_or(&self.settings.model, |p| &p.model).clone();
        let mut model_choices = if local {
            Vec::new()
        } else {
            vec![(String::new(), text.server_default(&default_model))]
        };
        for m in models {
            if local || m.id != default_model || selected_model == default_model {
                model_choices.push((m.id.clone(), m.id.clone()));
            }
        }

        let selected_label = model_choices
            .iter()
            .find(|(val, _)| *val == selected_model)
            .map(|(_, lbl)| lbl.clone())
            .unwrap_or_else(|| {
                if selection.base_url.is_empty() {
                    text.chat_provider_missing().to_owned()
                } else if !selected_model.is_empty() {
                    selected_model.clone()
                } else if local {
                    self.local_status()
                        .unwrap_or_else(|| selection.local_runtime.label())
                        .to_owned()
                } else {
                    text.server_default(&default_model)
                }
            });
        let now = Instant::now();
        let dropdown_open = self.model_dropdown_open;
        let motion = self.settings.motion;
        let pane_at = self.settings_ui.pane_opened_at;
        let pane_dir = self.settings_ui.pane_dir;
        let menu_p = self.settings_ui.model_menu_p;
        let menu_eased = ease_glide(menu_p);
        let sys_focus_p = self
            .settings_ui
            .input_focus_p("input:sys_prompt", sys_focused);
        let hp_model = self.hover_p("set:model", HOVER_CONTROL, cx);
        let hp_refresh = self.hover_p("set:model-refresh", HOVER_CONTROL, cx);
        let hp_clear_override = self.hover_p("set:clear-override", HOVER_CONTROL, cx);

        let choices = [
            Choice::new("", "reas-auto", text.reasoning_auto()),
            Choice::new("low", "reas-low", text.reasoning_low()),
            Choice::new("medium", "reas-medium", text.reasoning_med()),
            Choice::new("high", "reas-high", text.reasoning_high()),
            Choice::new("max", "reas-max", text.reasoning_max()),
        ];
        let effort = choices
            .iter()
            .find(|c| {
                c.value == pick.map_or(self.settings.reasoning_effort.as_str(), |p| &p.effort)
            })
            .map(|c| c.value);
        let reasoning_control = self.inline_selector(
            Selector::Reasoning,
            effort,
            choices,
            |this, value, cx| {
                if this.editing_chat_model {
                    this.set_chat_effort(value, cx);
                } else {
                    if this.effective_provider_mode() == ProviderMode::ChatGpt
                        && this.settings.model.is_empty()
                        && !value.is_empty()
                    {
                        this.settings.model = this.global_selection().model.to_owned();
                    }
                    value.clone_into(&mut this.settings.reasoning_effort);
                    this.persist();
                    cx.notify();
                }
            },
            theme,
            cx,
        );

        let display_temp =
            self.settings_ui
                .display_temperature(self.settings.temperature as f32, now, motion);
        let temp_pct = (display_temp / 2.0).clamp(0.0, 1.0);
        let temp_pulse = self
            .settings_ui
            .value_pulse_amount("model:temp", now, motion);
        let temp_drag_p = self.settings_ui.temp_drag_p;
        let temp_dragging = self.temp_slider_dragging;
        let temp_bounds_cell = self.temp_slider_bounds.clone();
        let hp_temp_knob = self.hover_p("set:temp-knob", HOVER_ICON, cx);
        let knob_lift = temp_drag_p.max(hp_temp_knob);
        let ov_p = self.settings_ui.override_banner_p;
        let ov_h = self.settings_ui.override_banner_h.clone();
        let ov_live = chat_scope && self.chat_pick().is_some();
        let ov_label = ov_live
            .then(|| self.effective_model().to_owned())
            .or_else(|| self.settings_ui.override_banner_label.clone());

        let mut scopes = div().flex().flex_wrap().gap_1p5();
        for (chat, label) in [
            (true, text.model_this_chat()),
            (false, text.model_new_chats()),
        ] {
            scopes = scopes.child(self.provider_button(
                format!("set:model-scope:{chat}"),
                label.into(),
                chat_scope == chat,
                theme,
                cx,
                move |this, _, cx| {
                    this.editing_chat_model = chat;
                    this.model_dropdown_open = false;
                    this.pending_settings_focus = true;
                    cx.notify();
                },
            ));
        }
        let current = if chat_scope {
            self.chat_provider()
        } else {
            self.current_provider()
        };
        let mut connections = div().flex().flex_wrap().gap_1p5();
        for (index, (connection, label)) in self.provider_choices().into_iter().enumerate() {
            let selected = connection == current;
            connections = connections.child(self.provider_button(
                format!("set:model-provider:{index}"),
                label.into(),
                selected,
                theme,
                cx,
                move |this, _, cx| {
                    if !selected {
                        if chat_scope {
                            this.choose_chat_model(connection.clone(), None, cx);
                            this.model_dropdown_open = true;
                        } else {
                            this.choose_provider(&connection, cx);
                        }
                    }
                },
            ));
        }

        let active_model = if chat_scope {
            self.effective_model()
        } else {
            self.global_selection().model
        };
        let model_picker_block = div()
            .px_4()
            .py_3()
            .flex()
            .flex_col()
            .gap_2p5()
            .child(scopes)
            .child(connections)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("model-select-trigger")
                            .cursor_pointer()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .px_3()
                            .py_2()
                            .rounded(radius::MD)
                            .border(px(theme.border_width()))
                            .border_color(hover_mix(
                                hover_mix(theme.hairline(), theme.border_strong(), hp_model),
                                theme.accent,
                                menu_p,
                            ))
                            .bg(hover_mix(
                                theme.control_track_bg(),
                                theme.control_active_bg(),
                                hp_model.max(menu_eased * 0.75),
                            ))
                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                this.set_hover("set:model", *hovered, cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    if !this.settings_open {
                                        return;
                                    }
                                    cx.stop_propagation();
                                    this.pending_settings_focus = true;
                                    this.model_dropdown_open = !this.model_dropdown_open;
                                    cx.notify();
                                }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(FONT_MONO)
                                    .text_size(typography::SM)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.fg)
                                    .child(selected_label),
                            )
                            .child(
                                svg()
                                    .path("icons/chevron-down.svg")
                                    .size(px(13.0))
                                    .flex_shrink_0()
                                    .text_color(hover_mix(theme.muted, theme.accent_ink, menu_p))
                                    .with_transformation(Transformation::rotate(radians(
                                        PI * menu_eased,
                                    ))),
                            ),
                    )
                    .child(settings_action_btn(
                        "model-refresh-btn",
                        text.refresh_models(),
                        hp_refresh,
                        false,
                        theme,
                        cx.listener(|this, h: &bool, _, cx| {
                            this.set_hover("set:model-refresh", *h, cx);
                        }),
                        cx.listener(move |this, _, _, cx| {
                            if !this.settings_open {
                                return;
                            }
                            cx.stop_propagation();
                            this.pending_settings_focus = true;
                            if chat_scope {
                                this.refresh_catalog(this.chat_provider(), cx);
                            } else {
                                this.refresh_models(cx);
                            }
                            let msg = this.settings.language.toast_refreshing_models();
                            this.show_toast(msg, None, cx);
                        }),
                    )),
            )
            .when(!local, |el| {
                el.child(
                    div()
                        .text_size(typography::CAPTION)
                        .text_color(theme.muted)
                        .child(format!(
                            "{}: {}",
                            text.model_catalog_date(),
                            crate::providers::updates::date()
                        )),
                )
            })
            .when_some(
                self.models_for(self.chat_pick().filter(|_| chat_scope))
                    .iter()
                    .find(|m| m.id == active_model),
                |el, model| {
                    let meta = &model.metadata;
                    let mut fields = Vec::new();
                    if let Some(limit) = meta.context_window {
                        fields.push(format!(
                            "{}: {}",
                            text.context_window(),
                            crate::usage::format_compact_tokens(limit)
                        ));
                    }
                    if let Some(limit) = meta.max_tokens {
                        fields.push(format!(
                            "{}: {}",
                            text.model_output_limit(),
                            crate::usage::format_compact_tokens(limit)
                        ));
                    }
                    if let Some((input, output)) = meta.pricing.and_then(|p| p.base_rates()) {
                        fields.push(format!("{}: {input} / {output}", text.model_rates()));
                    }
                    el.when(!fields.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(typography::CAPTION)
                                .text_color(theme.muted)
                                .child(fields.join("  ·  ")),
                        )
                    })
                },
            )
            .when_some(
                ov_label.and_then(|ov| {
                    let banner = div()
                        .rounded(radius::MD)
                        .bg(theme.accent_soft)
                        .px_3()
                        .py_2()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(FONT_MONO)
                                .text_size(typography::CAPTION)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.accent_ink)
                                .child(text.settings_session_override_note(&ov)),
                        )
                        .child(
                            div()
                                .id("settings-clear-session-override")
                                .flex_none()
                                .when(ov_live, |el| el.cursor_pointer())
                                .px_2()
                                .py_0p5()
                                .rounded(radius::SM)
                                .bg(hover_mix(theme.surface, theme.surface_2, hp_clear_override))
                                .text_size(typography::CAPTION)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.accent_ink)
                                .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                    this.set_hover("set:clear-override", *h, cx);
                                }))
                                .when(ov_live, |el| {
                                    el.on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            if !this.settings_open {
                                                return;
                                            }
                                            cx.stop_propagation();
                                            this.pending_settings_focus = true;
                                            this.set_chat_pick(None, cx);
                                        }),
                                    )
                                })
                                .child(text.settings_session_override_reset()),
                        )
                        .into_any_element();
                    accordion_wrap(ov_p, &ov_h, 46.0, banner)
                }),
                |el, banner| el.child(banner),
            )
            .when(menu_p > 0.005, |el| {
                let menu_live = interactive && dropdown_open;
                let max_h = (220.0 * menu_eased).max(1.0);
                el.child(
                    div()
                        .id("model-select-menu")
                        .opacity(ease_reveal(menu_p))
                        .max_h(px(max_h))
                        .overflow_y_scroll()
                        .rounded(radius::MD)
                        .border(px(theme.border_width()))
                        .border_color(theme.border_strong())
                        .bg(theme.bg)
                        .p_1p5()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .when(menu_live, |el| {
                            el.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        })
                        .when(model_choices.is_empty(), |el| {
                            el.child(
                                div()
                                    .px_2p5()
                                    .py_1p5()
                                    .text_size(typography::SM)
                                    .text_color(theme.muted)
                                    .child(
                                        self.local_status().unwrap_or_else(|| text.local_empty()),
                                    ),
                            )
                        })
                        .children(model_choices.into_iter().enumerate().map(
                            |(i, (val, label))| {
                                let selected = selected_model == val;
                                let val_clone = val.clone();
                                let key = format!(
                                    "set:model-opt:{}",
                                    if val.is_empty() { "default" } else { &val }
                                );
                                let hp = self.hover_p(&key, HOVER_CONTROL, cx);
                                div()
                                    .id(("model-opt", i))
                                    .when(menu_live, |el| el.cursor_pointer())
                                    .w_full()
                                    .px_2p5()
                                    .py_1p5()
                                    .rounded(radius::SM)
                                    .bg(if selected {
                                        theme.accent_soft
                                    } else {
                                        hover_mix(gpui::rgba(0x00000000), theme.surface_2, hp)
                                    })
                                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                        this.set_hover(&key, *hovered, cx);
                                    }))
                                    .font_family(FONT_MONO)
                                    .text_size(typography::SM)
                                    .font_weight(if selected {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(if selected { theme.accent_ink } else { theme.fg })
                                    .when(menu_live, |el| {
                                        el.on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                if !this.settings_open {
                                                    return;
                                                }
                                                cx.stop_propagation();
                                                this.pending_settings_focus = true;
                                                this.model_dropdown_open = false;
                                                if chat_scope {
                                                    this.choose_chat_model(
                                                        this.chat_provider(),
                                                        Some(val_clone.clone()),
                                                        cx,
                                                    );
                                                } else {
                                                    this.settings.model.clone_from(&val_clone);
                                                    if this.effective_provider_mode()
                                                        == ProviderMode::Local
                                                    {
                                                        this.settings
                                                            .local_model
                                                            .clone_from(&val_clone);
                                                    }
                                                    this.cancel_prediction();
                                                    this.persist();
                                                    cx.notify();
                                                }
                                            }),
                                        )
                                    })
                                    .child(div().w_full().truncate().child(label))
                            },
                        )),
                )
            });

        let temp_row = div()
            .px_4()
            .py_3()
            .flex()
            .flex_col()
            .gap_2p5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(setting_row_copy(
                        theme,
                        text.temperature(),
                        Some(text.settings_temperature_desc().into()),
                    ))
                    .child(
                        div()
                            .flex_none()
                            .px_2()
                            .py_0p5()
                            .rounded(radius::XS)
                            .border(px(theme.border_width()))
                            .border_color(hover_mix(theme.hairline(), theme.accent, temp_pulse))
                            .bg(hover_mix(
                                theme.control_track_bg(),
                                theme.accent_soft,
                                temp_pulse * 0.45,
                            ))
                            .font_family(FONT_MONO)
                            .text_size(typography::SM)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hover_mix(theme.fg, theme.accent_ink, temp_pulse))
                            .child(format!("{display_temp:.1}")),
                    ),
            )
            .child(
                div()
                    .id("temp-slider-track")
                    .cursor_pointer()
                    .relative()
                    .flex()
                    .items_center()
                    .h(px(22.0))
                    .w_full()
                    .px_2()
                    .on_hover(cx.listener(|this, h: &bool, _, cx| {
                        this.set_hover("set:temp-knob", *h, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                            if !this.settings_open {
                                return;
                            }
                            cx.stop_propagation();
                            this.pending_settings_focus = true;
                            if ev.click_count >= 2 {
                                let old_temp = this.settings.temperature as f32;
                                let now = Instant::now();
                                let mode = this.settings.motion;
                                this.settings.temperature = 0.7;
                                this.temp_slider_dragging = false;
                                this.settings_ui.start_temp_glide(old_temp, 0.7, now, mode);
                                this.settings_ui
                                    .trigger_value_pulse("model:temp", now, mode);
                                this.persist();
                                cx.notify();
                                return;
                            }
                            this.settings_ui.clear_temp_glide();
                            this.temp_slider_dragging = true;
                            this.apply_temperature_drag(ev.position.x.into());
                            cx.notify();
                        }),
                    )
                    .child({
                        let entity = cx.entity().downgrade();
                        let bounds_cell = temp_bounds_cell.clone();
                        div()
                            .relative()
                            .flex()
                            .items_center()
                            .w_full()
                            .h_full()
                            .child(
                                canvas(
                                    move |bounds, _, _| {
                                        bounds_cell.set(Some(bounds));
                                    },
                                    move |_, _, window, _| {
                                        if temp_dragging {
                                            let move_ent = entity.clone();
                                            window.on_mouse_event(
                                                move |ev: &MouseMoveEvent, phase, _, cx| {
                                                    if phase != DispatchPhase::Capture {
                                                        return;
                                                    }
                                                    let _ = move_ent.update(cx, |this, cx| {
                                                        if !this.temp_slider_dragging {
                                                            return;
                                                        }
                                                        if ev.pressed_button
                                                            != Some(MouseButton::Left)
                                                        {
                                                            this.temp_slider_dragging = false;
                                                            this.persist();
                                                            cx.notify();
                                                            return;
                                                        }
                                                        this.apply_temperature_drag(
                                                            ev.position.x.into(),
                                                        );
                                                        cx.notify();
                                                    });
                                                },
                                            );
                                            let up_ent = entity.clone();
                                            window.on_mouse_event(
                                                move |ev: &MouseUpEvent, phase, _, cx| {
                                                    if phase != DispatchPhase::Capture
                                                        || ev.button != MouseButton::Left
                                                    {
                                                        return;
                                                    }
                                                    let _ = up_ent.update(cx, |this, cx| {
                                                        if this.temp_slider_dragging {
                                                            this.temp_slider_dragging = false;
                                                            this.persist();
                                                            cx.notify();
                                                        }
                                                    });
                                                },
                                            );
                                        }
                                    },
                                )
                                .absolute()
                                .inset_0(),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(px(6.0))
                                    .rounded(radius::XS)
                                    .bg(theme.surface_2)
                                    .overflow_hidden()
                                    .child(div().h_full().w(relative(temp_pct)).bg(theme.accent)),
                            )
                            .child(
                                div()
                                    .id("temp-slider-knob")
                                    .absolute()
                                    .left(relative(temp_pct))
                                    .ml(px(-(8.0 + 1.5 * knob_lift)))
                                    .size(px(16.0 + 3.0 * knob_lift))
                                    .rounded(radius::SM + px(0.5 * knob_lift))
                                    .bg(hover_mix(theme.accent, theme.accent_hover, knob_lift))
                                    .when(theme.contrast, |el| el.border_2().border_color(theme.fg))
                                    .shadow(mix_shadows(
                                        &theme.shadow_sm(),
                                        &theme.shadow_md(),
                                        knob_lift,
                                    )),
                            )
                    }),
            );

        let sys_prompt_card = div()
            .px_4()
            .py_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .rounded(radius::MD)
                    .border(px(theme.border_width()))
                    .border_color(hover_mix(theme.hairline(), theme.accent, sys_focus_p))
                    .bg(theme.focus_fill(theme.bg, sys_focus_p))
                    .child(sys_view),
            )
            .child(
                div()
                    .text_size(typography::CAPTION)
                    .text_color(theme.muted)
                    .child(text.changes_next_message()),
            );

        let generation_rows = vec![
            div()
                .px_4()
                .py_3()
                .flex()
                .flex_col()
                .gap_2p5()
                .child(setting_row_copy(
                    theme,
                    text.reasoning_effort(),
                    Some(text.settings_reasoning_desc().into()),
                ))
                .child(reasoning_control)
                .into_any_element(),
            temp_row.into_any_element(),
        ];

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(settings_stagger_el(
                0,
                pane_at,
                pane_dir,
                motion,
                settings_section_group(
                    theme,
                    text.settings_group_default_model(),
                    vec![model_picker_block.into_any_element()],
                ),
            ))
            .child(settings_stagger_el(
                1,
                pane_at,
                pane_dir,
                motion,
                settings_section_group(theme, text.settings_group_generation(), generation_rows),
            ))
            .child(settings_stagger_el(
                2,
                pane_at,
                pane_dir,
                motion,
                settings_section_group(
                    theme,
                    text.system_prompt(),
                    vec![sys_prompt_card.into_any_element()],
                ),
            ))
            .into_any_element()
    }

    pub(super) fn local_controls(&self, cx: &mut Context<Self>) -> AnyElement {
        use crate::local::Runtime;
        let theme = self.theme();
        let text = self.settings.language;
        let runtime = self.settings.local_runtime;
        let mut row = div().flex().items_center().gap_2();
        for (id, choice) in [
            ("local-ollama", Runtime::Ollama),
            ("local-llama", Runtime::LlamaCpp),
        ] {
            row = row.child(settings_action_btn(
                id,
                choice.label(),
                self.hover_p(id, HOVER_CONTROL, cx),
                choice == runtime,
                theme,
                cx.listener(move |this, h, _, cx| this.set_hover(id, *h, cx)),
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if this.settings.local_runtime != choice {
                        this.settings.local_runtime = choice;
                        this.settings.model.clear();
                        this.settings.local_model.clear();
                        this.cancel_prediction();
                        this.persist();
                    }
                    this.refresh_models(cx);
                    cx.notify();
                }),
            ));
        }
        row = row.child(settings_action_btn(
            "local-refresh",
            text.refresh_models(),
            self.hover_p("local-refresh", HOVER_CONTROL, cx),
            false,
            theme,
            cx.listener(|this, h, _, cx| this.set_hover("local-refresh", *h, cx)),
            cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.refresh_models(cx);
                cx.notify();
            }),
        ));
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .text_size(typography::SM)
            .text_color(theme.muted)
            .p_3()
            .rounded(radius::MD)
            .bg(theme.surface)
            .child(row);
        if let Some(status) = self.local_status() {
            return panel.child(status).into_any_element();
        }
        let mut list = div()
            .id("local-model-list")
            .max_h(px(150.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        for (index, model) in self.models.iter().enumerate() {
            let selected = self.settings.model == model.id;
            let name = model.id.clone();
            let hover_key = format!("local-model:{index}");
            let hp = self.hover_p(&hover_key, HOVER_CONTROL, cx);
            let context = model
                .metadata
                .context_window
                .map(|n| text.local_context_tokens(&crate::usage::format_compact_tokens(n)))
                .unwrap_or_else(|| text.local_context_pending().to_string());
            list = list.child(
                div()
                    .id(("local-model", index))
                    .role(gpui::Role::Button)
                    .tab_index(0)
                    .flex_none()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .rounded(radius::MD)
                    .px_3()
                    .py_2()
                    .bg(if selected {
                        theme.accent_soft
                    } else {
                        hover_mix(theme.surface, theme.surface_2, hp)
                    })
                    .text_color(if selected { theme.accent_ink } else { theme.fg })
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.set_hover(&hover_key, *hovered, cx);
                    }))
                    .child(div().min_w_0().truncate().child(name.clone()))
                    .child(
                        div()
                            .flex_none()
                            .font_family(FONT_MONO)
                            .text_size(typography::CAPTION)
                            .text_color(if selected {
                                theme.accent_ink
                            } else {
                                theme.muted
                            })
                            .child(context),
                    )
                    .when(selected, |el| el.child("✓"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.settings.model = name.clone();
                        this.settings.local_model = name.clone();
                        this.cancel_prediction();
                        this.persist();
                        cx.notify();
                    })),
            );
        }
        panel = panel.child(list);
        panel.into_any_element()
    }

    fn provider_button(
        &self,
        id: String,
        label: SharedString,
        accent: bool,
        theme: UtterTheme,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let hp = self.hover_p(&id, HOVER_CONTROL, cx);
        settings_tab_target(&self.settings_ui.body_scroll)
            .id(id.clone())
            .role(Role::Button)
            .tab_index(0)
            .aria_label(label.clone())
            .cursor_pointer()
            .max_w_full()
            .px_2p5()
            .py_1p5()
            .rounded(radius::MD)
            .border(px(theme.border_width()))
            .border_color(hover_mix(theme.hairline(), theme.border_strong(), hp))
            .bg(if accent {
                hover_mix(theme.accent_soft, theme.surface_2, hp * 0.35)
            } else {
                hover_mix(theme.bg, theme.surface_2, hp)
            })
            .focus_visible(|s| s.border_color(theme.accent_ink))
            .text_size(typography::SM)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(if accent { theme.accent_ink } else { theme.fg })
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                this.set_hover(&id, *hovered, cx);
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.settings_open {
                    cx.stop_propagation();
                    action(this, window, cx);
                    cx.notify();
                }
            }))
            .child(div().truncate().child(label))
    }

    fn saved_api_profiles(
        &self,
        theme: UtterTheme,
        editor: &ScrollAnchor,
        cx: &mut Context<Self>,
    ) -> Div {
        let text = self.settings.language;
        let mut list = div()
            .flex()
            .flex_col()
            .child(field_label(theme, text.provider_saved()));
        for (index, profile) in self.settings.api_profiles.iter().enumerate() {
            let base = if profile.base_url.trim().is_empty() {
                &self.env.api_base_url
            } else {
                &profile.base_url
            };
            let summary = api_profile_summary(
                theme,
                text,
                base,
                &profile.model,
                !profile.api_key.trim().is_empty(),
                !self.env.effective_profile_key(profile).is_empty(),
            );
            let confirming = self.settings_ui.confirm_profile_removal == Some(index);
            let mut actions = div().flex().flex_wrap().gap_1p5();
            if confirming {
                actions = actions.child(self.provider_button(
                    format!("set:confirm-remove:{index}"),
                    text.settings_remove().into(),
                    true,
                    theme,
                    cx,
                    move |this, _, cx| {
                        if this.settings_ui.confirm_profile_removal.take() == Some(index) {
                            this.pending_settings_focus = true;
                            this.remove_api_profile(index, cx);
                        }
                    },
                ));
            } else {
                let editor = editor.clone();
                actions = actions.child(self.provider_button(
                    format!("set:switch:{index}"),
                    text.provider_switch().into(),
                    true,
                    theme,
                    cx,
                    move |this, window, cx| {
                        this.settings_ui.confirm_profile_removal = None;
                        this.pending_settings_focus = true;
                        this.activate_api_profile(index, cx);
                        editor.scroll_to(window, cx);
                    },
                ));
            }
            actions = actions.child(
                self.provider_button(
                    format!("set:remove:{index}"),
                    if confirming {
                        text.cancel()
                    } else {
                        text.settings_remove()
                    }
                    .into(),
                    false,
                    theme,
                    cx,
                    move |this, _, _| {
                        this.settings_ui.confirm_profile_removal = (!confirming).then_some(index);
                    },
                ),
            );
            list = list.child(
                div()
                    .py_2()
                    .when(index > 0, |el| {
                        el.border_t(px(theme.border_width()))
                            .border_color(theme.hairline())
                    })
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(summary)
                            .child(actions),
                    )
                    .when(confirming, |el| {
                        el.child(
                            div()
                                .text_size(typography::SM)
                                .text_color(theme.danger)
                                .child(text.provider_remove_prompt()),
                        )
                    }),
            );
        }
        list
    }

    fn subscription_rows(
        &self,
        indicators: &ProviderIndicators,
        theme: UtterTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let text = self.settings.language;
        let mut rows = div().flex().flex_col().gap_3();
        for &plan_id in SUBSCRIPTION_PLAN_IDS {
            let Some(provider) =
                crate::providers::registry::api_presets().find(|p| p.id == plan_id)
            else {
                continue;
            };
            let plan = indicators.plan(provider.id);
            let hint: SharedString = match provider.id {
                "github-copilot" => text.provider_copilot_hint().into(),
                "opencode-go" => text.provider_go_hint().into(),
                _ => text.provider_plan_key_hint(provider.label).into(),
            };
            let action = self.provider_button(
                format!("set:plan:{}", provider.id),
                if plan.configured {
                    text.provider_manage()
                } else {
                    text.provider_connect()
                }
                .into(),
                !plan.configured,
                theme,
                cx,
                move |this, window, cx| {
                    this.settings_ui.provider_editor = Some(ProviderMode::ApiKey);
                    this.settings_ui
                        .trigger_provider_body(Instant::now(), this.settings.motion);
                    match plan.profile {
                        Some(PlanProfile::Current) => {
                            this.set_provider_mode(ProviderMode::ApiKey, cx)
                        }
                        Some(PlanProfile::Saved(index)) => this.activate_api_profile(index, cx),
                        None => this.apply_provider_preset(provider.base_url, cx),
                    }
                    this.pending_settings_focus = false;
                    let focus = this.api_key_input.read(cx).focus_handle.clone();
                    focus.focus(window, cx);
                },
            );
            let mut plan_actions = div().flex().items_center().gap_1p5();
            if plan.configured
                && let Some(profile_ref) = plan.profile
            {
                let disconnect_conn = match profile_ref {
                    PlanProfile::Current => {
                        crate::provider::Connection::Api(self.settings.api_profile_id.clone())
                    }
                    PlanProfile::Saved(idx) => self
                        .settings
                        .api_profiles
                        .get(idx)
                        .map(|p| crate::provider::Connection::Api(p.id.clone()))
                        .unwrap_or_else(|| {
                            crate::provider::Connection::Api(self.settings.api_profile_id.clone())
                        }),
                };
                plan_actions = plan_actions.child(self.provider_button(
                    format!("set:plan-disconnect:{}", provider.id),
                    text.provider_disconnect().into(),
                    false,
                    theme,
                    cx,
                    move |this, _, cx| {
                        this.pending_settings_focus = true;
                        this.disconnect_provider(&disconnect_conn, cx);
                    },
                ));
            }
            plan_actions = plan_actions.child(action);
            rows = rows.child(
                div()
                    .border_t(px(theme.border_width()))
                    .border_color(theme.hairline())
                    .pt_3()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .text_size(typography::SM)
                            .text_color(theme.muted)
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_size(typography::MD)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.fg)
                                            .child(provider.label),
                                    )
                                    .child(if plan.configured {
                                        text.provider_key_set()
                                    } else {
                                        text.provider_not_configured()
                                    }),
                            )
                            .child(hint),
                    )
                    .child(plan_actions),
            );
        }
        rows
    }

    fn render_settings_providers_pane(
        &mut self,
        theme: UtterTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
        primary_key_reenter: bool,
    ) -> AnyElement {
        let text = self.settings.language;
        let motion = self.settings.motion;
        let pane_at = self.settings_ui.pane_opened_at;
        let pane_dir = self.settings_ui.pane_dir;
        let prov_body_at = self.settings_ui.provider_body_opened_at;
        let caret = self.caret_on();
        let interactive = self.settings_open;
        let default = self.effective_provider_mode();
        let mode = self.settings_ui.provider_editor.unwrap_or(default);
        let indicators = ProviderIndicators::new(&self.settings, &self.env);

        let mut connection_cards = div().flex().gap_3();
        for (choice, configured, id, hover_key, sel_key, icon, title, desc) in [
            (
                ProviderMode::ChatGpt,
                indicators.subscriptions(),
                "settings-provider-subscriptions",
                "set:prov:chatgpt",
                "prov:chatgpt",
                "icons/sparkles.svg",
                text.provider_subscriptions(),
                text.provider_subscriptions_desc(),
            ),
            (
                ProviderMode::Local,
                indicators.local,
                "settings-provider-local",
                "set:prov:local",
                "prov:local",
                "icons/monitor.svg",
                text.local_mode(),
                text.local_description(),
            ),
            (
                ProviderMode::ApiKey,
                indicators.api_key,
                "settings-provider-apikey",
                "set:prov:apikey",
                "prov:apikey",
                "icons/key.svg",
                text.api_key_mode(),
                text.provider_apikey_desc(),
            ),
        ] {
            let selected = mode == choice;
            let sel = self.settings_ui.card_p(sel_key, selected);
            let hp = self.hover_p(hover_key, HOVER_CARD, cx);
            connection_cards =
                connection_cards.child(
                    settings_tab_target(&self.settings_ui.body_scroll)
                        .id(id)
                        .role(Role::Button)
                        .tab_index(0)
                        .aria_label(title)
                        .focus_visible(|s| s.border_color(theme.accent_ink))
                        .cursor_pointer()
                        .flex_1()
                        .min_w_0()
                        .rounded(radius::MD)
                        .p_4()
                        .border(px(theme.border_width()))
                        .border_color(hover_mix(
                            hover_mix(theme.hairline(), theme.border_strong(), hp),
                            theme.accent,
                            sel,
                        ))
                        .bg(hover_mix(
                            hover_mix(theme.card_bg, theme.surface, hp),
                            theme.accent_soft,
                            sel,
                        ))
                        .shadow(mix_shadows(
                            &theme.shadow_sm(),
                            &theme.shadow_md(),
                            sel.max(hp * 0.55),
                        ))
                        .flex()
                        .flex_col()
                        .gap_2()
                        .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                            this.set_hover(hover_key, *h, cx);
                        }))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.settings_open {
                                cx.stop_propagation();
                                this.settings_ui.provider_editor = Some(choice);
                                this.settings_ui
                                    .trigger_provider_body(Instant::now(), this.settings.motion);
                                this.pending_settings_focus = true;
                                cx.notify();
                            }
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .size(px(28.0))
                                        .rounded(radius::SM)
                                        .bg(hover_mix(theme.bg, theme.accent, sel))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(svg().path(icon).size(px(14.5)).text_color(
                                            hover_mix(theme.accent_ink, theme.on_accent, sel),
                                        )),
                                )
                                .when(configured, |el| {
                                    el.child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(typography::CAPTION)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.accent_ink)
                                            .child(text.provider_connected()),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_size(typography::MD)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(hover_mix(theme.fg, theme.accent_ink, sel))
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .text_size(typography::SM)
                                        .line_height(typography::LEADING_SNUG)
                                        .text_color(theme.muted)
                                        .child(desc),
                                ),
                        ),
                );
        }

        let primary_body = if mode != default && mode != ProviderMode::ChatGpt {
            // These controls edit the global catalog and inputs. Browsing a card
            // must not swap the active connection or refresh another account.
            let editor = ScrollAnchor::for_handle(self.settings_ui.body_scroll.clone());
            let summary = if mode == ProviderMode::Local {
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .text_size(typography::MD)
                    .text_color(theme.fg)
                    .child(self.settings.local_runtime.label())
                    .child(
                        div()
                            .truncate()
                            .text_size(typography::SM)
                            .text_color(theme.muted)
                            .child(self.settings.local_model.clone()),
                    )
            } else {
                api_profile_summary(
                    theme,
                    text,
                    self.env.effective_api_base_url(&self.settings),
                    &self.settings.api_model,
                    !self.settings.api_key.trim().is_empty(),
                    !self.env.effective_api_key(&self.settings).is_empty(),
                )
            };
            div()
                .id("provider-preview")
                .anchor_scroll(Some(editor.clone()))
                .px_4()
                .py_3()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(summary)
                        .child(self.provider_button(
                            "set:provider-default".into(),
                            text.provider_edit_default().into(),
                            true,
                            theme,
                            cx,
                            move |this, _, cx| {
                                this.pending_settings_focus = true;
                                this.set_provider_mode(mode, cx);
                            },
                        )),
                )
                .when(
                    mode == ProviderMode::ApiKey && !self.settings.api_profiles.is_empty(),
                    |el| el.child(self.saved_api_profiles(theme, &editor, cx)),
                )
                .into_any_element()
        } else if mode == ProviderMode::Local {
            self.local_controls(cx)
        } else if mode == ProviderMode::ChatGpt {
            let signed_in = self.settings.chatgpt_auth.is_signed_in();
            let signing_in = self.chatgpt_signing_in();
            let hp_cta = self.hover_p("set:chatgpt-signin", HOVER_CONTROL, cx);
            let hp_signout = self.hover_p("set:chatgpt-signout", HOVER_CONTROL, cx);
            let hp_cancel = self.hover_p("set:chatgpt-cancel", HOVER_CONTROL, cx);
            let hp_reopen = self.hover_p("set:chatgpt-reopen", HOVER_CONTROL, cx);

            let status_row = if signed_in {
                let connected_label = self
                    .settings
                    .chatgpt_auth
                    .account_label()
                    .map(|acct| text.chatgpt_connected_as(acct))
                    .unwrap_or_else(|| text.chatgpt_connected().to_string());
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .size(px(8.0))
                                    .rounded_full()
                                    .bg(theme.accent),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(typography::MD)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg)
                                    .child(connected_label),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(settings_action_btn(
                                "set-chatgpt-refresh",
                                if default == ProviderMode::ChatGpt {
                                    text.refresh_models()
                                } else {
                                    text.provider_switch()
                                },
                                self.hover_p("set:refresh-models", HOVER_CONTROL, cx),
                                true,
                                theme,
                                cx.listener(|this, h: &bool, _, cx| {
                                    this.set_hover("set:refresh-models", *h, cx);
                                }),
                                cx.listener(|this, _, _, cx| {
                                    if !this.settings_open {
                                        return;
                                    }
                                    cx.stop_propagation();
                                    this.pending_settings_focus = true;
                                    if this.effective_provider_mode() == ProviderMode::ChatGpt {
                                        this.refresh_models(cx);
                                        let msg = this.settings.language.toast_refreshing_models();
                                        this.show_toast(msg, None, cx);
                                    } else {
                                        this.set_provider_mode(ProviderMode::ChatGpt, cx);
                                    }
                                }),
                            ))
                            .child(settings_action_btn(
                                "set-chatgpt-signout",
                                text.chatgpt_sign_out_btn(),
                                hp_signout,
                                false,
                                theme,
                                cx.listener(|this, h: &bool, _, cx| {
                                    this.set_hover("set:chatgpt-signout", *h, cx);
                                }),
                                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                                    if !this.settings_open {
                                        return;
                                    }
                                    cx.stop_propagation();
                                    this.pending_settings_focus = true;
                                    this.sign_out_chatgpt(cx);
                                }),
                            )),
                    )
                    .into_any_element()
            } else if signing_in {
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().size(px(8.0)).rounded_full().bg(theme.accent))
                            .child(
                                div()
                                    .text_size(typography::MD)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.fg)
                                    .child(text.chatgpt_signing_in()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .when(self.chatgpt_sign_in_url.is_some(), |el| {
                                el.child(settings_action_btn(
                                    "set-chatgpt-reopen",
                                    text.chatgpt_open_browser_again(),
                                    hp_reopen,
                                    true,
                                    theme,
                                    cx.listener(|this, h: &bool, _, cx| {
                                        this.set_hover("set:chatgpt-reopen", *h, cx);
                                    }),
                                    cx.listener(|this, _: &MouseDownEvent, _, cx| {
                                        if !this.settings_open {
                                            return;
                                        }
                                        cx.stop_propagation();
                                        this.pending_settings_focus = true;
                                        this.reopen_chatgpt_sign_in_browser(cx);
                                    }),
                                ))
                            })
                            .child(settings_action_btn(
                                "set-chatgpt-cancel",
                                text.cancel(),
                                hp_cancel,
                                false,
                                theme,
                                cx.listener(|this, h: &bool, _, cx| {
                                    this.set_hover("set:chatgpt-cancel", *h, cx);
                                }),
                                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                                    if !this.settings_open {
                                        return;
                                    }
                                    cx.stop_propagation();
                                    this.pending_settings_focus = true;
                                    this.cancel_chatgpt_sign_in(cx);
                                }),
                            )),
                    )
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(typography::MD)
                                    .text_color(theme.muted)
                                    .child(text.provider_not_configured()),
                            )
                            .child(
                                div()
                                    .id("set-chatgpt-signin")
                                    .flex_none()
                                    .cursor_pointer()
                                    .px_4()
                                    .py_1p5()
                                    .rounded(radius::MD)
                                    .when(theme.contrast, |el| {
                                        el.border(px(1.5)).border_color(theme.violet)
                                    })
                                    .bg(hover_mix(theme.accent, theme.accent_hover, hp_cta))
                                    .shadow(theme.shadow_cta())
                                    .text_size(typography::SM)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.on_accent)
                                    .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                        this.set_hover("set:chatgpt-signin", *h, cx);
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _: &MouseDownEvent, _, cx| {
                                            if !this.settings_open {
                                                return;
                                            }
                                            cx.stop_propagation();
                                            this.pending_settings_focus = true;
                                            this.start_chatgpt_sign_in(cx);
                                        }),
                                    )
                                    .child(text.chatgpt_sign_in_btn()),
                            ),
                    )
                    .when_some(self.chatgpt_sign_in_error.as_ref(), |el, err| {
                        el.child(
                            div()
                                .text_size(typography::SM)
                                .text_color(theme.danger)
                                .child(err.clone()),
                        )
                    })
                    .into_any_element()
            };

            div()
                .px_4()
                .py_3()
                .flex()
                .flex_col()
                .gap_2p5()
                .child(
                    div()
                        .text_size(typography::SM)
                        .text_color(theme.muted)
                        .child(text.provider_subscription_hint()),
                )
                .child(field_label(theme, text.chatgpt_mode()))
                .child(status_row)
                .child(
                    div()
                        .text_size(typography::SM)
                        .line_height(typography::LEADING_SNUG)
                        .text_color(theme.muted)
                        .child(text.chatgpt_plan_hint()),
                )
                .child(self.subscription_rows(&indicators, theme, cx))
                .into_any_element()
        } else {
            let editor = ScrollAnchor::for_handle(self.settings_ui.body_scroll.clone());
            let effective_base = self.env.effective_api_base_url(&self.settings);
            let summary = api_profile_summary(
                theme,
                text,
                effective_base,
                self.global_selection().model,
                !self.settings.api_key.trim().is_empty(),
                !self.env.effective_api_key(&self.settings).is_empty(),
            );
            let resolved_preset = crate::providers::registry::resolve(effective_base).map(|p| p.id);
            let mut preset_row = div().flex().flex_wrap().items_center().gap_1p5();
            for provider in crate::providers::registry::api_presets() {
                let hover_key = format!("set:preset:{}", provider.id);
                let label = provider.label;
                let url = provider.base_url;
                let active = resolved_preset == Some(provider.id);
                let ap = self.settings_ui.pill_p(provider.id, active);
                let hp = if active {
                    0.0
                } else {
                    self.hover_p(&hover_key, HOVER_CONTROL, cx)
                };
                let hover_id = hover_key.clone();
                let editor = editor.clone();
                preset_row = preset_row.child(
                    settings_tab_target(&self.settings_ui.body_scroll)
                        .id(hover_id)
                        .role(Role::Button)
                        .tab_index(0)
                        .aria_label(label)
                        .focus_visible(|s| s.bg(theme.accent_soft).text_color(theme.accent_ink))
                        .cursor_pointer()
                        .px_2p5()
                        .py_1()
                        .rounded(radius::MD)
                        .when(theme.contrast, |el| {
                            el.border(px(1.5)).border_color(hover_mix(
                                theme.line,
                                theme.violet,
                                ap * 0.45,
                            ))
                        })
                        .bg(hover_mix(
                            hover_mix(theme.bg, theme.surface_2, hp),
                            theme.accent_soft,
                            ap,
                        ))
                        .text_size(typography::SM)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hover_mix(
                            hover_mix(theme.muted, theme.fg, hp),
                            theme.accent_ink,
                            ap,
                        ))
                        .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                            this.set_hover(&hover_key, *h, cx);
                        }))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.settings_open {
                                cx.stop_propagation();
                                this.settings_ui.confirm_profile_removal = None;
                                this.pending_settings_focus = true;
                                this.apply_provider_preset(url, cx);
                                editor.scroll_to(window, cx);
                                cx.notify();
                            }
                        }))
                        .child(label),
                );
            }
            let f_api_url = settings_text_field(
                &self.api_base_url_input,
                &self.settings_ui,
                "input:api_url",
                text.label_api_base_url(),
                theme,
                caret,
                interactive,
                window,
                cx,
            );
            let f_api_key = settings_text_field(
                &self.api_key_input,
                &self.settings_ui,
                "input:api_key",
                text.label_api_key(),
                theme,
                caret,
                interactive,
                window,
                cx,
            );
            let active_can_disconnect = !self.settings.api_key.trim().is_empty()
                || !self.settings.api_base_url.trim().is_empty();
            let confirming_active_disconnect =
                active_can_disconnect && self.settings_ui.confirm_active_api_disconnect;
            let add_editor = editor.clone();
            div()
                .id("api-profile-editor")
                .anchor_scroll(Some(editor.clone()))
                .px_4()
                .py_3()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .px_2()
                                .py_1()
                                .rounded(radius::SM)
                                .bg(theme.accent_soft)
                                .text_color(theme.accent_ink)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(typography::CAPTION)
                                .child(text.provider_active()),
                        )
                        .child(summary)
                        .child(self.provider_button(
                            "refresh-models-btn".into(),
                            text.refresh_models().into(),
                            false,
                            theme,
                            cx,
                            |this, _, cx| {
                                this.refresh_models(cx);
                                let msg = this.settings.language.toast_refreshing_models();
                                this.show_toast(msg, None, cx);
                            },
                        ))
                        .when(confirming_active_disconnect, |el| {
                            el.child(self.provider_button(
                                "set:confirm-disconnect-active".into(),
                                text.provider_disconnect().into(),
                                true,
                                theme,
                                cx,
                                |this, _, cx| {
                                    if std::mem::take(
                                        &mut this.settings_ui.confirm_active_api_disconnect,
                                    ) {
                                        this.pending_settings_focus = true;
                                        this.disconnect_active_api_profile(cx);
                                    }
                                },
                            ))
                        })
                        .when(active_can_disconnect, |el| {
                            el.child(
                                self.provider_button(
                                    "set:disconnect-active".into(),
                                    if confirming_active_disconnect {
                                        text.cancel()
                                    } else {
                                        text.provider_disconnect()
                                    }
                                    .into(),
                                    false,
                                    theme,
                                    cx,
                                    move |this, _, _| {
                                        this.settings_ui.confirm_active_api_disconnect =
                                            !confirming_active_disconnect;
                                    },
                                ),
                            )
                        }),
                )
                .when(confirming_active_disconnect, |el| {
                    el.child(
                        div()
                            .text_size(typography::SM)
                            .text_color(theme.danger)
                            .child(text.provider_disconnect_active_prompt()),
                    )
                })
                .child(f_api_url)
                .child(f_api_key)
                .when(primary_key_reenter, |el| {
                    el.child(
                        div()
                            .text_color(theme.danger)
                            .text_size(typography::SM)
                            .child(text.reenter_key()),
                    )
                })
                .when(!self.settings.api_profiles.is_empty(), |el| {
                    el.child(self.saved_api_profiles(theme, &editor, cx))
                })
                .child(
                    div()
                        .border_t(px(theme.border_width()))
                        .border_color(theme.hairline())
                        .pt_3()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(group_heading(theme, text.provider_presets()))
                                .child(self.provider_button(
                                    "set:add-api".into(),
                                    text.provider_custom().into(),
                                    true,
                                    theme,
                                    cx,
                                    move |this, window, cx| {
                                        this.settings_ui.confirm_profile_removal = None;
                                        this.add_api_profile(cx);
                                        add_editor.scroll_to(window, cx);
                                        this.pending_settings_focus = false;
                                        let focus =
                                            this.api_base_url_input.read(cx).focus_handle.clone();
                                        focus.focus(window, cx);
                                    },
                                )),
                        )
                        .child(
                            div()
                                .text_size(typography::SM)
                                .line_height(typography::LEADING_SNUG)
                                .text_color(theme.muted)
                                .child(text.provider_preset_hint()),
                        )
                        .child(preset_row)
                        .child(
                            div()
                                .text_size(typography::CAPTION)
                                .line_height(typography::LEADING_SNUG)
                                .text_color(theme.muted)
                                .child(text.provider_api_key_note()),
                        ),
                )
                .into_any_element()
        };

        let f_searxng_url = settings_text_field(
            &self.searxng_endpoint_input,
            &self.settings_ui,
            "input:searxng",
            text.label_searxng_url(),
            theme,
            caret,
            interactive,
            window,
            cx,
        );

        let web_cfg = self.env.build_web_runtime_config(&self.settings);
        let configured_search =
            crate::harness::web::providers::configured_provider_summary(&web_cfg);
        let active_backend = self
            .settings
            .web_search_provider
            .trim()
            .to_ascii_lowercase();
        let mut backend_options: Vec<(&'static str, &'static str, &'static str)> =
            vec![("set:web:auto", "", text.web_search_auto())];
        for id in configured_search.iter().copied().chain([
            crate::harness::web::providers::SearchProviderId::DuckDuckGo,
            crate::harness::web::providers::SearchProviderId::Bing,
            crate::harness::web::providers::SearchProviderId::Wikipedia,
        ]) {
            let key: &'static str = match id {
                crate::harness::web::providers::SearchProviderId::Tavily => "set:web:tavily",
                crate::harness::web::providers::SearchProviderId::Exa => "set:web:exa",
                crate::harness::web::providers::SearchProviderId::Brave => "set:web:brave",
                crate::harness::web::providers::SearchProviderId::Perplexity => {
                    "set:web:perplexity"
                }
                crate::harness::web::providers::SearchProviderId::Kagi => "set:web:kagi",
                crate::harness::web::providers::SearchProviderId::Firecrawl => "set:web:firecrawl",
                crate::harness::web::providers::SearchProviderId::Jina => "set:web:jina",
                crate::harness::web::providers::SearchProviderId::Searxng => "set:web:searxng",
                crate::harness::web::providers::SearchProviderId::Ollama => "set:web:ollama",
                crate::harness::web::providers::SearchProviderId::OpenAi => "set:web:openai",
                crate::harness::web::providers::SearchProviderId::Anthropic => "set:web:anthropic",
                crate::harness::web::providers::SearchProviderId::Gemini => "set:web:gemini",
                crate::harness::web::providers::SearchProviderId::DuckDuckGo => "set:web:ddg",
                crate::harness::web::providers::SearchProviderId::Bing => "set:web:bing",
                crate::harness::web::providers::SearchProviderId::Wikipedia => "set:web:wiki",
            };
            backend_options.push((key, id.as_str(), id.display_name()));
        }
        let mut web_backend_row = div().flex().flex_wrap().gap_1p5();
        for (hover_key, slug, label) in backend_options {
            let selected = (slug.is_empty()
                && (active_backend.is_empty() || active_backend == "auto"))
                || (!slug.is_empty() && active_backend == slug);
            let pill_key = hover_key.strip_prefix("set:").unwrap_or(hover_key);
            let ap = self.settings_ui.pill_p(pill_key, selected);
            let hp = self.hover_p(hover_key, HOVER_CONTROL, cx);
            web_backend_row = web_backend_row.child(
                div()
                    .id(hover_key)
                    .cursor_pointer()
                    .px_2p5()
                    .py_1()
                    .rounded(radius::MD)
                    .when(theme.contrast, |el| {
                        el.border(px(1.5)).border_color(hover_mix(
                            hover_mix(theme.line, theme.accent, hp * 0.5),
                            theme.accent,
                            ap,
                        ))
                    })
                    .bg(hover_mix(
                        hover_mix(theme.bg, theme.surface_2, hp),
                        theme.accent_soft,
                        ap,
                    ))
                    .text_size(typography::CAPTION)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hover_mix(
                        hover_mix(theme.muted, theme.fg, hp),
                        theme.accent_ink,
                        ap,
                    ))
                    .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                        this.set_hover(hover_key, *h, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if !this.settings_open {
                                return;
                            }
                            cx.stop_propagation();
                            this.pending_settings_focus = true;
                            this.settings.web_search_provider = slug.to_string();
                            this.persist();
                            cx.notify();
                        }),
                    )
                    .child(label),
            );
        }
        let web_hint = if configured_search.is_empty() {
            text.web_search_keyless_hint().to_string()
        } else {
            let names: Vec<&str> = configured_search
                .iter()
                .map(|id| id.display_name())
                .collect();
            text.web_search_priority_hint(&names.join(", "))
        };

        div()
            .flex()
            .flex_col()
            .gap_4()
            .when(self.settings.secrets_unavailable, |el| {
                el.child(
                    div()
                        .rounded(radius::MD)
                        .bg(with_alpha(theme.danger, 0.12))
                        .px_4()
                        .py_2p5()
                        .text_size(typography::SM)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.danger)
                        .child(text.credentials_unavailable()),
                )
            })
            .child(settings_stagger_el(
                0,
                pane_at,
                pane_dir,
                motion,
                div()
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    .child(group_heading(theme, text.settings_group_primary_provider()))
                    .child(connection_cards)
                    .child(settings_stagger_el(
                        0,
                        prov_body_at,
                        1.0,
                        motion,
                        settings_card(theme, vec![primary_body]),
                    )),
            ))
            .child(settings_stagger_el(
                1,
                pane_at,
                pane_dir,
                motion,
                settings_section_group(
                    theme,
                    text.settings_group_web_search(),
                    vec![
                        div()
                            .px_4()
                            .py_3()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1p5()
                                    .child(field_label(theme, text.label_web_search_backend()))
                                    .child(web_backend_row)
                                    .child(
                                        div()
                                            .text_size(typography::CAPTION)
                                            .line_height(typography::LEADING_SNUG)
                                            .text_color(theme.muted)
                                            .child(web_hint),
                                    ),
                            )
                            .child(f_searxng_url)
                            .into_any_element(),
                    ],
                ),
            ))
            .into_any_element()
    }

    pub(super) fn render_usage_report(
        &self,
        theme: UtterTheme,
        bars_at: Option<Instant>,
        compact: bool,
    ) -> Div {
        let report = self.active_usage_report();
        let provider = report
            .quota
            .map(|q| q.provider_label.clone())
            .unwrap_or_else(|| self.active_provider_summary());
        self.render_provider_usage(theme, bars_at, compact, provider, &report)
    }

    fn render_provider_usage(
        &self,
        theme: UtterTheme,
        bars_at: Option<Instant>,
        compact: bool,
        provider: String,
        usage: &crate::usage::Report<'_>,
    ) -> Div {
        use crate::usage::{QuotaError, QuotaSource};

        let text = self.settings.language;
        let quota = usage.quota;
        let now = chrono::Utc::now();
        let status = usage.error.map(|error| match error {
            QuotaError::Auth if usage.chatgpt && !self.settings.chatgpt_auth.is_signed_in() => {
                text.usage_chatgpt_quota_signed_out()
            }
            QuotaError::Auth => text.usage_auth(),
            QuotaError::Forbidden => text.usage_forbidden(),
            QuotaError::Network => text.usage_network(),
            QuotaError::RateLimited => text.usage_rate_limited(),
            QuotaError::Unavailable => text.usage_quota_unavailable(),
            QuotaError::MissingKey => text.usage_missing_key(),
            QuotaError::HeadersOnly => text.usage_headers_only(),
            QuotaError::Local => text.usage_local(),
        });
        let mut report = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap_2()
            .text_size(typography::CAPTION)
            .text_color(theme.muted)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_baseline()
                    .gap_x_2()
                    .gap_y_1()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(typography::MD)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg)
                            .child(provider),
                    )
                    .when_some(quota, |el, q| {
                        let kind = match q.source {
                            QuotaSource::ResponseHeaders => text.usage_rate_limits(),
                            QuotaSource::Balance => text.usage_balance(),
                            QuotaSource::Account
                            | QuotaSource::WhamEndpoint
                            | QuotaSource::CodexHeaders => text.usage_quota(),
                        };
                        el.child(kind).when_some(q.plan_type.clone(), |el, value| {
                            el.child(
                                div()
                                    .font_family(FONT_MONO)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(typography::SM)
                                    .text_color(theme.accent_ink)
                                    .child(value),
                            )
                        })
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_2()
                    .gap_y_1()
                    .when(usage.checking, |el| {
                        let alpha = if self.settings.motion.animated() {
                            0.72 + 0.27 * (self.decor_clock.now_s(Instant::now()) * 5.2).sin()
                        } else {
                            1.0
                        };
                        el.child(
                            div()
                                .text_color(with_alpha(theme.accent_ink, alpha))
                                .child(text.usage_checking()),
                        )
                    })
                    .when_some(quota, |el, q| {
                        let elapsed = now.timestamp_millis().saturating_sub(q.checked_at_unix_ms);
                        el.when(status.is_some(), |el| {
                            el.child(div().text_color(theme.accent_ink).child(text.usage_stale()))
                        })
                        .child(text.usage_checked_ago(
                            &crate::usage::format_checked_ago(elapsed.max(0) as u64),
                        ))
                    })
                    .when_some(status, |el, message| el.child(message))
                    .when(
                        quota.is_none() && !usage.checking && status.is_none(),
                        |el| {
                            if usage.chatgpt {
                                el.child(text.usage_chatgpt_manage_hint())
                            } else {
                                el.child(text.usage_not_checked())
                            }
                        },
                    ),
            );
        let Some(q) = quota else {
            return report;
        };
        for (index, window) in q.windows.iter().enumerate() {
            // A hover hint cannot be scrolled; the dashboard shows the full list.
            if compact && index == 2 {
                return report.child(text.usage_more_windows());
            }
            let remaining = 1.0 - window.used_fraction();
            let fill = remaining * bar_fill_progress(bars_at, index, self.settings.motion);
            report = report.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_baseline()
                            .justify_between()
                            .gap_x_2()
                            .gap_y_1()
                            .child(
                                div()
                                    .text_size(typography::SM)
                                    .text_color(theme.fg)
                                    .child(window.label.clone()),
                            )
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.accent_ink)
                                    .child(text.usage_percent_left(window.remaining_percent())),
                            )
                            .when_some(window.reset_at_unix, |el, reset| {
                                if reset <= now.timestamp() {
                                    el.child(text.usage_reset_passed())
                                } else {
                                    let secs = reset.saturating_sub(now.timestamp()) as u64;
                                    el.child(text.usage_resets_in(
                                        &crate::usage::format_countdown_secs(secs),
                                    ))
                                }
                            }),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(8.0))
                            .rounded(radius::XS)
                            .bg(theme.surface_2)
                            .overflow_hidden()
                            .child(div().h_full().w(relative(fill)).bg(theme.accent)),
                    ),
            );
        }
        report
    }

    fn render_settings_usage_pane(
        &mut self,
        theme: UtterTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = self.settings.language;
        let motion = self.settings.motion;
        let pane_at = self.settings_ui.pane_opened_at;
        let pane_dir = self.settings_ui.pane_dir;
        let activity = self.activity_summary();
        let hp_heatmap = self.hover_p("set:usage:heatmap", HOVER_CONTROL, cx);
        let reports = self.settings_usage_reports();
        let mut quota_rows = Vec::with_capacity(reports.len().max(1));
        if reports.is_empty() {
            quota_rows.push(
                div()
                    .px_4()
                    .py_3()
                    .text_size(typography::SM)
                    .text_color(theme.muted)
                    .child(text.usage_no_connections())
                    .into_any_element(),
            );
        }
        for (index, (provider, usage)) in reports.into_iter().enumerate() {
            let report = self.render_provider_usage(
                theme,
                self.settings_ui.usage_bars_opened_at,
                false,
                provider,
                &usage,
            );
            let mut row = div().px_4().py_3().flex().flex_col().gap_3().child(report);
            if usage.chatgpt || usage.refresh.is_some() {
                let mut actions = div().flex().flex_wrap().items_center().gap_1p5();
                if usage.chatgpt {
                    actions = actions.child(self.provider_button(
                        "set:usage:chatgpt".into(),
                        text.usage_open_chatgpt_settings().into(),
                        false,
                        theme,
                        cx,
                        |this, _, cx| {
                            if this.settings.chatgpt_auth.is_signed_in() {
                                this.pending_settings_focus = true;
                                crate::theme::open_external_url(
                                    crate::usage::CHATGPT_SETTINGS_USAGE_URL,
                                    cx,
                                );
                            }
                        },
                    ));
                }
                if let Some(scope) = usage.refresh {
                    actions = actions.child(self.provider_button(
                        format!("set:usage:refresh:{index}"),
                        text.usage_refresh().into(),
                        true,
                        theme,
                        cx,
                        move |this, _, cx| {
                            this.pending_settings_focus = true;
                            this.refresh_settings_usage(Some(&scope), cx);
                        },
                    ));
                }
                row = row.child(actions);
            }
            quota_rows.push(row.into_any_element());
        }

        let kpi_card = |label: &'static str, value: String| {
            div()
                .flex_1()
                .min_w_0()
                .rounded(radius::LG)
                .bg(theme.card_bg)
                .shadow(scale_shadows(&theme.shadow_sm(), 0.55))
                .border(px(theme.border_width()))
                .border_color(theme.hairline())
                .px_3()
                .py_2p5()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .truncate()
                        .text_size(if text == Language::DevTerms {
                            typography::MICRO
                        } else {
                            typography::CAPTION
                        })
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted)
                        .child(label),
                )
                .child(
                    div()
                        .truncate()
                        .font_family(FONT_MONO)
                        .text_size(typography::TITLE)
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.fg)
                        .child(value),
                )
        };

        let kpis = div()
            .flex()
            .flex_col()
            .gap_2p5()
            .child(
                div()
                    .flex()
                    .gap_2p5()
                    .child(kpi_card(
                        text.settings_usage_requests(),
                        activity.total_requests.to_string(),
                    ))
                    .child(kpi_card(
                        text.settings_usage_tokens(),
                        crate::usage::format_compact_tokens(activity.total_tokens),
                    )),
            )
            .child(
                div()
                    .flex()
                    .gap_2p5()
                    .child(kpi_card(
                        text.usage_reported_spend(),
                        crate::usage::format_activity_cost(activity.costs.reported_usd),
                    ))
                    .child(kpi_card(
                        text.usage_estimated_api_cost(),
                        crate::usage::format_activity_cost(activity.costs.estimated_usd),
                    )),
            )
            .children(
                [
                    (text.usage_window_5h(), &activity.rolling_5h),
                    (text.usage_window_7d(), &activity.rolling_7d),
                ]
                .into_iter()
                .map(|(label, stats)| {
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_between()
                        .gap_2()
                        .text_size(typography::SM)
                        .text_color(theme.muted)
                        .child(label)
                        .child(format!(
                            "{} · {} {}",
                            text.usage_requests_count(stats.requests),
                            crate::usage::format_compact_tokens(stats.tokens),
                            text.tokens_unit(),
                        ))
                }),
            )
            .when(activity.costs.unpriced_requests > 0, |el| {
                el.child(
                    div()
                        .text_size(typography::CAPTION)
                        .text_color(theme.muted)
                        .child(text.usage_unpriced_requests(activity.costs.unpriced_requests)),
                )
            });

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(settings_stagger_el(
                0,
                pane_at,
                pane_dir,
                motion,
                settings_section_group(theme, text.settings_group_quota(), quota_rows),
            ))
            .child(settings_stagger_el(
                1,
                pane_at,
                pane_dir,
                motion,
                div()
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    .child(group_heading(theme, text.settings_group_activity()))
                    .child(kpis)
                    .child(settings_card(
                        theme,
                        vec![
                            settings_row_layout(
                                theme,
                                text.settings_usage_heatmap_title(),
                                Some(text.settings_usage_heatmap_desc().into()),
                                settings_action_btn(
                                    "settings-open-heatmap-btn",
                                    text.settings_usage_open_heatmap(),
                                    hp_heatmap,
                                    true,
                                    theme,
                                    cx.listener(|this, h: &bool, _, cx| {
                                        this.set_hover("set:usage:heatmap", *h, cx);
                                    }),
                                    cx.listener(|this, _, _, cx| {
                                        if !this.settings_open {
                                            return;
                                        }
                                        cx.stop_propagation();
                                        this.open_usage_modal(cx);
                                    }),
                                )
                                .into_any_element(),
                            )
                            .into_any_element(),
                        ],
                    )),
            ))
            .into_any_element()
    }

    fn render_settings_data_pane(
        &mut self,
        theme: UtterTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = self.settings.language;
        let motion = self.settings.motion;
        let pane_at = self.settings_ui.pane_opened_at;
        let pane_dir = self.settings_ui.pane_dir;
        let hp_export_all = self.hover_p("set:export-all", HOVER_CONTROL, cx);
        let hp_import = self.hover_p("set:import", HOVER_CONTROL, cx);
        let hp_reset = self.hover_p("set:reset", HOVER_CONTROL, cx);
        let hp_reset_confirm = self.hover_p("set:reset-confirm", HOVER_CONTROL, cx);
        let hp_reset_cancel = self.hover_p("set:reset-cancel", HOVER_CONTROL, cx);
        let reset_p = self.settings_ui.reset_confirm_p;
        let reset_h = self.settings_ui.reset_bar_h.clone();
        let reset_armed = self.settings_ui.confirm_reset;

        let confirm_bar = div()
            .pt_2p5()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_end()
            .gap_1p5()
            .child(
                div()
                    .id("settings-reset-confirm-btn")
                    .when(reset_armed, |el| el.cursor_pointer())
                    .px_3()
                    .py_1p5()
                    .rounded(radius::MD)
                    .when(theme.contrast, |el| {
                        el.border(px(1.5)).border_color(theme.danger)
                    })
                    .bg(hover_mix(
                        theme.accent_soft,
                        theme.surface_2,
                        hp_reset_confirm * 0.35,
                    ))
                    .shadow(mix_shadows(
                        &theme.shadow_sm(),
                        &theme.shadow_md(),
                        hp_reset_confirm * 0.45,
                    ))
                    .text_size(typography::SM)
                    .font_weight(FontWeight::SEMIBOLD)
                    .whitespace_nowrap()
                    .text_color(theme.danger)
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        this.set_hover("set:reset-confirm", *hovered, cx);
                    }))
                    .when(reset_armed, |el| {
                        el.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                if !this.settings_open {
                                    return;
                                }
                                cx.stop_propagation();
                                this.pending_settings_focus = true;
                                this.reset_settings(cx);
                            }),
                        )
                    })
                    .child(text.settings_reset_confirm()),
            )
            .child(settings_action_btn(
                "settings-reset-cancel-btn",
                text.settings_reset_cancel(),
                hp_reset_cancel,
                false,
                theme,
                cx.listener(|this, hovered: &bool, _, cx| {
                    this.set_hover("set:reset-cancel", *hovered, cx);
                }),
                cx.listener(move |this, _, _, cx| {
                    if !this.settings_open || !reset_armed {
                        return;
                    }
                    cx.stop_propagation();
                    this.pending_settings_focus = true;
                    this.settings_ui.cancel_reset();
                    cx.notify();
                }),
            ))
            .into_any_element();

        let reset_row = div()
            .px_4()
            .py_3()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(setting_row_copy(
                        theme,
                        text.reset_defaults(),
                        Some(text.settings_reset_desc().into()),
                    ))
                    .when(reset_p < 0.99, |el| {
                        let trigger_op = (1.0 - ease_reveal(reset_p)).clamp(0.0, 1.0);
                        el.child(div().flex_shrink_0().opacity(trigger_op).child(
                            settings_action_btn(
                                "settings-reset-btn",
                                text.reset_defaults(),
                                hp_reset,
                                false,
                                theme,
                                cx.listener(|this, hovered: &bool, _, cx| {
                                    this.set_hover("set:reset", *hovered, cx);
                                }),
                                cx.listener(move |this, _, _, cx| {
                                    if !this.settings_open || reset_armed {
                                        return;
                                    }
                                    cx.stop_propagation();
                                    this.pending_settings_focus = true;
                                    this.settings_ui.arm_reset();
                                    cx.notify();
                                }),
                            ),
                        ))
                    }),
            )
            .when_some(
                accordion_wrap(reset_p, &reset_h, 40.0, confirm_bar),
                |el, bar| el.child(bar),
            )
            .into_any_element();

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(settings_stagger_el(
                0,
                pane_at,
                pane_dir,
                motion,
                settings_section_group(
                    theme,
                    text.settings_group_conversations(),
                    vec![
                        settings_row_layout(
                            theme,
                            text.export_all(),
                            Some(text.settings_export_all_desc().into()),
                            settings_action_btn(
                                "export-all-btn",
                                text.export_all(),
                                hp_export_all,
                                false,
                                theme,
                                cx.listener(|this, h: &bool, _, cx| {
                                    this.set_hover("set:export-all", *h, cx);
                                }),
                                cx.listener(|this, _, _, cx| {
                                    if !this.settings_open {
                                        return;
                                    }
                                    cx.stop_propagation();
                                    this.pending_settings_focus = true;
                                    this.export_all_chats(cx);
                                }),
                            )
                            .into_any_element(),
                        )
                        .into_any_element(),
                        settings_row_layout(
                            theme,
                            text.import_btn(),
                            Some(text.settings_import_desc().into()),
                            settings_action_btn(
                                "import-btn",
                                text.import_btn(),
                                hp_import,
                                false,
                                theme,
                                cx.listener(|this, h: &bool, _, cx| {
                                    this.set_hover("set:import", *h, cx);
                                }),
                                cx.listener(|this, _, _, cx| {
                                    if !this.settings_open {
                                        return;
                                    }
                                    cx.stop_propagation();
                                    this.pending_settings_focus = true;
                                    this.import_chats(cx);
                                }),
                            )
                            .into_any_element(),
                        )
                        .into_any_element(),
                    ],
                ),
            ))
            .child(settings_stagger_el(
                1,
                pane_at,
                pane_dir,
                motion,
                settings_section_group(theme, text.settings_group_defaults(), vec![reset_row]),
            ))
            .into_any_element()
    }
}

/// Compact bordered color swatch for the Appearance palette rows.
fn render_color_token(color: Rgba, theme: UtterTheme) -> Div {
    div()
        .min_w(px(124.0))
        .px_3()
        .py_1p5()
        .rounded(radius::MD)
        .border(px(theme.border_width()))
        .border_color(theme.hairline())
        .bg(theme.control_track_bg())
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .size(px(14.0))
                .flex_shrink_0()
                .rounded(radius::XS)
                .border_1()
                .border_color(theme.border_strong())
                .bg(color),
        )
        .child(
            div()
                .font_family(FONT_MONO)
                .text_size(typography::SM)
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.fg)
                .child(UtterTheme::hex_rgb(color)),
        )
}

/// Compact 3-tone palette swatch preview shown beside each preset in the theme dropdown.
fn render_theme_preset_dots(mode: ThemeMode, host_theme: UtterTheme) -> Div {
    let inner_r = (radius::SM - px(1.0)).max(px(0.0));
    let swatch = |preview: UtterTheme| {
        div()
            .w(px(32.0))
            .h(px(22.0))
            .flex_shrink_0()
            .rounded(radius::SM)
            .overflow_hidden()
            .border_1()
            .border_color(host_theme.border_strong())
            .bg(preview.bg)
            .flex()
            .child(
                div()
                    .w(px(10.0))
                    .h_full()
                    .rounded_tl(inner_r)
                    .rounded_bl(inner_r)
                    .bg(preview.sidebar),
            )
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .rounded_tr(inner_r)
                    .rounded_br(inner_r)
                    .p_1()
                    .flex()
                    .flex_col()
                    .justify_between()
                    .child(
                        div()
                            .w(px(12.0))
                            .h(px(2.5))
                            .rounded(px(1.5))
                            .bg(with_alpha(preview.fg, 0.8)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .child(div().size(px(5.5)).rounded_full().bg(preview.accent)),
                    ),
            )
    };

    match mode {
        ThemeMode::Light => swatch(UtterTheme::for_mode(ThemeLook::Light)),
        ThemeMode::Paper => swatch(UtterTheme::for_mode(ThemeLook::Paper)),
        ThemeMode::Stone => swatch(UtterTheme::for_mode(ThemeLook::Stone)),
        ThemeMode::Dark => swatch(UtterTheme::for_mode(ThemeLook::Dark)),
        ThemeMode::Midnight => swatch(UtterTheme::for_mode(ThemeLook::Midnight)),
        ThemeMode::Cursor => swatch(UtterTheme::for_mode(ThemeLook::Cursor)),
        ThemeMode::Graphite => swatch(UtterTheme::for_mode(ThemeLook::Graphite)),
        ThemeMode::Espresso => swatch(UtterTheme::for_mode(ThemeLook::Espresso)),
        ThemeMode::Pine => swatch(UtterTheme::for_mode(ThemeLook::Pine)),
        ThemeMode::Arctic => swatch(UtterTheme::for_mode(ThemeLook::Arctic)),
        ThemeMode::Obsidian => {
            let preview = UtterTheme::for_mode(ThemeLook::Obsidian);
            div()
                .relative()
                .w(px(32.0))
                .h(px(22.0))
                .flex_shrink_0()
                .rounded(radius::SM)
                .overflow_hidden()
                .border_1()
                .border_color(host_theme.border_strong())
                .bg(preview.grad_stops[4])
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(inner_r)
                        .overflow_hidden()
                        .child(crate::ui::animations::render_vertical_gradient(
                            preview.grad_stops,
                            1.0,
                        )),
                )
                .child(
                    div()
                        .relative()
                        .size_full()
                        .p_1()
                        .flex()
                        .flex_col()
                        .justify_between()
                        .child(
                            div()
                                .w(px(14.0))
                                .h(px(2.5))
                                .rounded(px(1.5))
                                .bg(preview.grad_stops[4]),
                        )
                        .child(
                            div().flex().items_center().justify_end().child(
                                div().size(px(5.5)).rounded_full().bg(preview.grad_stops[0]),
                            ),
                        ),
                )
        }
        ThemeMode::Auto => div()
            .w(px(32.0))
            .h(px(22.0))
            .flex_shrink_0()
            .rounded(radius::SM)
            .overflow_hidden()
            .border_1()
            .border_color(host_theme.border_strong())
            .flex()
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .rounded_tl(inner_r)
                    .rounded_bl(inner_r)
                    .bg(UtterTheme::light().bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .size(px(5.0))
                            .rounded_full()
                            .bg(UtterTheme::light().accent),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .rounded_tr(inner_r)
                    .rounded_br(inner_r)
                    .bg(UtterTheme::dark().bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .size(px(5.0))
                            .rounded_full()
                            .bg(UtterTheme::dark().accent),
                    ),
            ),
    }
}

pub(super) fn group_heading(theme: UtterTheme, text: &str) -> Div {
    div()
        .text_size(typography::MD)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.fg)
        .child(text.to_string())
}

pub(super) fn settings_card(theme: UtterTheme, rows: Vec<AnyElement>) -> Div {
    let mut card = div()
        .rounded(radius::LG)
        .border(px(theme.border_width()))
        .border_color(theme.hairline())
        .bg(theme.card_bg)
        .shadow(theme.settings_card_shadow())
        .flex()
        .flex_col()
        .overflow_hidden();

    for (idx, row) in rows.into_iter().enumerate() {
        if idx > 0 {
            card = card.child(
                div()
                    .border_t(px(theme.border_width()))
                    .border_color(theme.hairline())
                    .child(row),
            );
        } else {
            card = card.child(row);
        }
    }
    card
}

pub(super) fn settings_section_group(
    theme: UtterTheme,
    heading: &str,
    rows: Vec<AnyElement>,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(group_heading(theme, heading))
        .child(settings_card(theme, rows))
}

pub(super) fn setting_row_copy(
    theme: UtterTheme,
    title: impl Into<SharedString>,
    description: Option<SharedString>,
) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(
            div()
                .text_size(typography::MD)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg)
                .child(title.into()),
        )
        .when_some(description, |el, desc| {
            el.child(
                div()
                    .text_size(typography::SM)
                    .line_height(typography::LEADING_SNUG)
                    .text_color(theme.muted)
                    .child(desc),
            )
        })
}

pub(super) fn settings_row_layout(
    theme: UtterTheme,
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    right: AnyElement,
) -> Div {
    div()
        .px_4()
        .py_2p5()
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .child(setting_row_copy(theme, title, description))
        .child(div().flex_shrink_0().child(right))
}

/// Secondary button styled for headers sitting directly on `theme.bg` outside cards.
#[allow(clippy::too_many_arguments)]
pub(super) fn settings_surface_btn(
    id: impl Into<ElementId>,
    label: &str,
    hp: f32,
    theme: UtterTheme,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .cursor_pointer()
        .px_3()
        .py_1p5()
        .rounded(radius::MD)
        .border(px(theme.border_width()))
        .border_color(hover_mix(theme.hairline(), theme.border_strong(), hp))
        .bg(hover_mix(theme.surface, theme.surface_2, hp))
        .shadow(mix_shadows(
            &theme.shadow_sm(),
            &theme.shadow_md(),
            hp * 0.4,
        ))
        .active(|s| s.shadow(theme.shadow_cta_active()))
        .text_size(typography::SM)
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .text_color(theme.fg)
        .on_hover(on_hover)
        .on_mouse_down(MouseButton::Left, on_click)
        .child(label.to_string())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn settings_action_btn(
    id: impl Into<ElementId>,
    label: &str,
    hp: f32,
    accent: bool,
    theme: UtterTheme,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .cursor_pointer()
        .px_3()
        .py_1p5()
        .rounded(radius::MD)
        .border(px(theme.border_width()))
        .border_color(if accent {
            hover_mix(theme.accent_soft_border().into(), theme.accent, hp)
        } else {
            hover_mix(theme.hairline(), theme.border_strong(), hp)
        })
        .bg(if accent {
            hover_mix(theme.accent_soft, theme.surface_2, hp * 0.35)
        } else {
            hover_mix(theme.bg, theme.surface_2, hp)
        })
        .shadow(scale_shadows(&theme.shadow_sm(), hp * 0.65))
        .active(|s| s.shadow(theme.shadow_cta_active()))
        .text_size(typography::SM)
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .text_color(if accent {
            theme.accent_ink
        } else {
            hover_mix(theme.fg, theme.fg, hp)
        })
        .on_hover(on_hover)
        .on_mouse_down(MouseButton::Left, on_click)
        .child(label.to_string())
}

fn shortcut_row_layout(theme: UtterTheme, label: &str, keys: &[&str]) -> Div {
    div()
        .px_4()
        .py_2()
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(typography::MD)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg)
                .child(label.to_string()),
        )
        .child(div().flex_shrink_0().child(shortcut_chord(keys, theme)))
}

fn shortcut_cap(label: &str, theme: UtterTheme) -> Div {
    div()
        .px_2()
        .py_0p5()
        .rounded(radius::XS)
        .border_1()
        .border_color(theme.hairline())
        .bg(theme.control_track_bg())
        .shadow(scale_shadows(&theme.shadow_sm(), 0.5))
        .font_family(FONT_MONO)
        .text_size(typography::CAPTION)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.fg)
        .child(label.to_string())
}

fn shortcut_chord(keys: &[&str], theme: UtterTheme) -> Div {
    let mut row = div().flex().items_center().gap_1();
    for (idx, key) in keys.iter().enumerate() {
        if idx > 0 {
            row = row.child(
                div()
                    .font_family(FONT_MONO)
                    .text_size(typography::MICRO)
                    .text_color(theme.muted)
                    .child("+"),
            );
        }
        row = row.child(shortcut_cap(key, theme));
    }
    row
}

fn adjusted_prediction_timeout(ms: u64, delta: i64) -> u64 {
    ms.saturating_add_signed(delta)
        .max(MIN_PREDICTION_TIMEOUT_MS)
}

// A plain GPUI scroll container doesn't reveal tab stops. Use the newly focused
// control's bounds on Tab release, leaving subsequent manual scrolling alone.
fn settings_tab_target(scroll: &ScrollHandle) -> Div {
    let bounds = Rc::new(Cell::new(Bounds::default()));
    let measured = bounds.clone();
    let scroll = scroll.clone();
    div()
        .relative()
        .child(
            canvas(move |rect, _, _| measured.set(rect), |_, _, _, _| {})
                .absolute()
                .inset_0(),
        )
        .on_key_up(move |event: &KeyUpEvent, window, _| {
            if event.keystroke.key != "tab" {
                return;
            }
            let viewport = scroll.bounds();
            let rect = bounds.get();
            let above = viewport.top() + spacing::MD - rect.top();
            let below = rect.bottom() + spacing::MD - viewport.bottom();
            if above > px(0.0) || below > px(0.0) {
                let offset = scroll.offset();
                let delta = if above > px(0.0) { above } else { -below };
                scroll.set_offset(point(offset.x, offset.y + delta));
                window.refresh();
            }
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlanProfile {
    Current,
    Saved(usize),
}

#[derive(Default, Clone, Copy)]
struct TokenPlan {
    configured: bool,
    profile: Option<PlanProfile>,
}

const SUBSCRIPTION_PLAN_IDS: &[&str] = &[
    "github-copilot",
    "opencode-go",
    "opencode-zen",
    "zai-coding-plan",
    "minimax-coding-plan",
    "kimi-code",
    "alibaba-coding-plan",
    "volcengine-coding-plan",
    "stepfun-step-plan",
    "tencent-token-plan",
    "xiaomi-token-plan",
    "synthetic",
    "ollama-cloud",
    "poe",
    "chutes",
];

#[derive(Default)]
struct ProviderIndicators {
    chatgpt: bool,
    plans: std::collections::BTreeMap<&'static str, TokenPlan>,
    local: bool,
    api_key: bool,
}

impl ProviderIndicators {
    fn new(settings: &crate::models::Settings, env: &crate::models::EnvConfig) -> Self {
        let mut indicators = Self {
            chatgpt: settings.chatgpt_auth.is_signed_in(),
            local: settings.local_enabled || !settings.local_model.trim().is_empty(),
            api_key: env.subq_enabled(),
            ..Self::default()
        };
        indicators.record(
            env.effective_api_base_url(settings),
            !env.effective_api_key(settings).is_empty(),
            PlanProfile::Current,
        );
        for (index, profile) in settings.api_profiles.iter().enumerate() {
            let base = if profile.base_url.trim().is_empty() {
                &env.api_base_url
            } else {
                &profile.base_url
            };
            indicators.record(
                base,
                !env.effective_profile_key(profile).is_empty(),
                PlanProfile::Saved(index),
            );
        }
        indicators
    }

    fn subscriptions(&self) -> bool {
        self.chatgpt || self.plans.values().any(|plan| plan.configured)
    }

    fn plan(&self, id: &str) -> TokenPlan {
        self.plans.get(id).copied().unwrap_or_default()
    }

    fn record(&mut self, base: &str, authorized: bool, profile: PlanProfile) {
        let Some(provider_id) = crate::providers::registry::resolve(base)
            .map(|p| p.id)
            .filter(|id| SUBSCRIPTION_PLAN_IDS.contains(id))
        else {
            self.api_key |= authorized || crate::models::is_loopback_provider(base);
            return;
        };
        let plan = self.plans.entry(provider_id).or_default();
        // Prefer the active connection, but never let a blank duplicate hide
        // an authorized account at the same endpoint.
        if plan.profile.is_none() || (authorized && !plan.configured) {
            plan.configured = authorized;
            plan.profile = Some(profile);
        }
    }
}

fn api_profile_summary(
    theme: UtterTheme,
    text: Language,
    base: &str,
    model: &str,
    configured: bool,
    authorized: bool,
) -> Div {
    // Never echo arbitrary URL paths, credentials or query parameters in summaries.
    let endpoint = crate::models::provider_origin(base)
        .map(SharedString::from)
        .unwrap_or_else(|| text.provider_invalid_url().into());
    let status = match (configured, authorized) {
        (true, true) => text.provider_key_set(),
        (true, false) => text.provider_key_unbound(),
        (false, true) => text.provider_key_env(),
        (false, false) => text.provider_key_needed(),
    };
    let model = if model.is_empty() {
        text.provider_auto_model()
    } else {
        model
    };
    div()
        .flex_grow(1.0)
        .flex_basis(px(184.0))
        .min_w_0()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(
            div()
                .truncate()
                .text_size(typography::MD)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg)
                .child(endpoint),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_1p5()
                .text_size(typography::CAPTION)
                .text_color(theme.muted)
                .child(div().font_weight(FontWeight::MEDIUM).child(status))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family(FONT_MONO)
                        .child(model.to_owned()),
                ),
        )
}

fn field_label(theme: UtterTheme, text: &str) -> Div {
    div()
        .text_size(typography::CAPTION)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.muted)
        .child(text.to_string())
}

#[allow(clippy::too_many_arguments)]
fn settings_text_field(
    input: &Entity<TextInput>,
    settings_ui: &SettingsUiState,
    focus_key: &'static str,
    label: &str,
    theme: UtterTheme,
    caret: bool,
    interactive: bool,
    window: &mut Window,
    cx: &mut Context<UtterApp>,
) -> Div {
    let focused = interactive && input.read(cx).focus_handle.is_focused(window);
    let fp = settings_ui.input_focus_p(focus_key, focused);
    let view = if interactive {
        input.update(cx, |ti, cx| {
            ti.render_styled(theme, window, cx, px(30.0), typography::SM, caret)
                .into_any_element()
        })
    } else {
        static_input_preview(input, px(30.0), typography::SM, theme, cx)
    };
    settings_tab_target(&settings_ui.body_scroll)
        .flex()
        .flex_col()
        .gap_1()
        .child(field_label(theme, label))
        .child(
            div()
                .rounded(radius::MD)
                .border(px(theme.border_width()))
                .border_color(hover_mix(theme.hairline(), theme.accent, fp))
                .bg(theme.focus_fill(theme.bg, fp))
                .child(view),
        )
}

#[cfg(test)]
mod settings_ui {
    // Explicit imports: `gpui::*` exports a `test` macro that would shadow `#[test]`.
    use super::{
        NavDotKind, NavTabIndicator, SettingsDismissStep, SettingsTab, SettingsUiState,
        dismiss_step, dismiss_step_with_search, folder_display_name, nav_tab_indicator,
        search_settings, settings_sidebar_width, should_dim_trusted_folders, toggle_knob_geometry,
    };
    use crate::app_text::Language;
    use crate::models::MotionMode;
    use std::time::{Duration, Instant};

    #[test]
    fn prediction_timeout_stepper_preserves_custom_values_and_never_wraps() {
        assert_eq!(super::adjusted_prediction_timeout(1_250, -1_000), 1_000);
        assert_eq!(super::adjusted_prediction_timeout(1_250, 1_000), 2_250);
        assert_eq!(
            super::adjusted_prediction_timeout(u64::MAX - 1, 1_000),
            u64::MAX
        );
    }

    #[test]
    fn default_state_starts_on_general_without_confirm() {
        let state = SettingsUiState::default();
        assert_eq!(state.active_tab, SettingsTab::General);
        assert!(!state.confirm_reset);
        assert_eq!(
            SettingsTab::ALL,
            [
                SettingsTab::General,
                SettingsTab::Appearance,
                SettingsTab::Shortcuts,
                SettingsTab::Model,
                SettingsTab::Providers,
                SettingsTab::Harness,
                SettingsTab::Usage,
                SettingsTab::Performance,
                SettingsTab::Data,
            ]
        );
    }

    #[test]
    fn arm_reset_and_cancel_reset_double_cancel() {
        let mut state = SettingsUiState::default();
        assert!(!state.cancel_reset());

        state.arm_reset();
        assert!(state.confirm_reset);

        assert!(state.cancel_reset());
        assert!(!state.confirm_reset);
        assert!(!state.cancel_reset());
    }

    #[test]
    fn select_tab_cancels_armed_reset() {
        let mut state = SettingsUiState::default();
        state.arm_reset();
        assert!(state.confirm_reset);

        state.select_tab(SettingsTab::Harness);
        assert_eq!(state.active_tab, SettingsTab::Harness);
        assert!(!state.confirm_reset);

        state.arm_reset();
        state.select_tab(SettingsTab::Harness);
        assert_eq!(state.active_tab, SettingsTab::Harness);
        assert!(!state.confirm_reset);
    }

    #[test]
    fn provider_indicators_track_credentials_independently_of_default() {
        use super::{PlanProfile, ProviderIndicators};
        use crate::models::{ApiProfile, EnvConfig, ProviderMode, Settings, provider_origin};

        let mut env = EnvConfig::load();
        env.api_key.clear();
        env.subq_api_key.clear();
        env.api_base_url = "https://env.example/v1".into();
        let mut settings = Settings {
            provider_mode: Some(ProviderMode::ChatGpt),
            ..Default::default()
        };
        let empty = ProviderIndicators::new(&settings, &env);
        assert!(!empty.subscriptions() && !empty.api_key && !empty.local);

        settings.local_model = "saved-local".into();
        settings.chatgpt_auth.refresh_token = "test-refresh".into();
        env.api_key = "test-env".into();
        let all = ProviderIndicators::new(&settings, &env);
        assert!(all.subscriptions() && all.local && all.api_key);

        settings.chatgpt_auth.clear();
        settings.local_model.clear();
        settings.local_enabled = true;
        settings.provider_mode = Some(ProviderMode::ApiKey);
        settings.api_base_url = "https://api.githubcopilot.com".into();
        settings.api_key = "unbound".into();
        settings.api_origin = provider_origin(&env.api_base_url);
        let unbound = ProviderIndicators::new(&settings, &env);
        assert!(!unbound.subscriptions() && !unbound.api_key && unbound.local);

        let account = |base: &str| ApiProfile {
            base_url: base.into(),
            api_key: "test-token".into(),
            api_origin: provider_origin(base),
            ..Default::default()
        };
        settings.api_profiles = vec![
            account("https://api.githubcopilot.com/"),
            account("https://opencode.ai/inference/go/v1"),
            account("https://api.z.ai/api/coding/paas/v4"),
        ];
        let plans = ProviderIndicators::new(&settings, &env);
        assert!(plans.subscriptions() && !plans.api_key);
        let copilot = plans.plan("github-copilot");
        let go = plans.plan("opencode-go");
        let zai_plan = plans.plan("zai-coding-plan");
        assert!(copilot.configured && go.configured && zai_plan.configured);
        assert_eq!(copilot.profile, Some(PlanProfile::Saved(0)));
        assert_eq!(go.profile, Some(PlanProfile::Saved(1)));
        assert_eq!(zai_plan.profile, Some(PlanProfile::Saved(2)));

        settings.api_profiles.push(account("https://other.example"));
        let mixed = ProviderIndicators::new(&settings, &env);
        assert!(mixed.api_key && mixed.subscriptions() && mixed.local);
    }

    #[test]
    fn leaving_profile_management_disarms_removal() {
        let mut state = SettingsUiState::default();
        state.select_tab(SettingsTab::Providers);
        state.confirm_profile_removal = Some(0);
        assert!(state.cancel_reset());
        assert_eq!(state.confirm_profile_removal, None);
        state.confirm_profile_removal = Some(1);
        state.select_tab(SettingsTab::Model);
        assert_eq!(state.confirm_profile_removal, None);
        state.select_tab(SettingsTab::Providers);
        state.confirm_profile_removal = Some(2);
        state.on_close();
        assert_eq!(state.confirm_profile_removal, None);
    }

    #[test]
    fn on_close_cancels_reset_while_preserving_active_tab() {
        let mut state = SettingsUiState::default();
        state.select_tab(SettingsTab::Providers);
        state.arm_reset();

        state.on_close();
        assert_eq!(state.active_tab, SettingsTab::Providers);
        assert!(!state.confirm_reset);
    }

    #[test]
    fn dismiss_step_follows_escape_precedence() {
        assert_eq!(
            dismiss_step(true, true, true),
            SettingsDismissStep::CloseModelDropdown
        );
        assert_eq!(
            dismiss_step(true, false, false),
            SettingsDismissStep::CloseModelDropdown
        );
        assert_eq!(
            dismiss_step(true, false, true),
            SettingsDismissStep::CloseModelDropdown
        );
        assert_eq!(
            dismiss_step(false, true, true),
            SettingsDismissStep::CancelResetConfirm
        );
        assert_eq!(
            dismiss_step(false, false, true),
            SettingsDismissStep::CloseSettings
        );
        assert_eq!(dismiss_step(false, true, false), SettingsDismissStep::None);
        assert_eq!(dismiss_step(false, false, false), SettingsDismissStep::None);
    }

    #[test]
    fn dismiss_step_with_search_clears_search_before_hidden_pane_controls_and_modal() {
        // Active search replaces the tab pane, so Escape must clear search first
        // even if a model dropdown or reset confirmation was previously armed.
        assert_eq!(
            dismiss_step_with_search(true, true, true, true),
            SettingsDismissStep::ClearSearch
        );
        assert_eq!(
            dismiss_step_with_search(false, true, true, true),
            SettingsDismissStep::ClearSearch
        );
        assert_eq!(
            dismiss_step_with_search(false, false, true, true),
            SettingsDismissStep::ClearSearch
        );
        // Without an active search, pane controls still take precedence over closing Settings.
        assert_eq!(
            dismiss_step_with_search(true, true, false, true),
            SettingsDismissStep::CloseModelDropdown
        );
        assert_eq!(
            dismiss_step_with_search(false, true, false, true),
            SettingsDismissStep::CancelResetConfirm
        );
        assert_eq!(
            dismiss_step_with_search(false, false, false, true),
            SettingsDismissStep::CloseSettings
        );
        assert_eq!(
            dismiss_step_with_search(false, false, true, false),
            SettingsDismissStep::None
        );
    }

    #[test]
    fn tab_parsing_and_stepping_cover_all_sections() {
        assert_eq!(SettingsTab::from_arg("general"), Some(SettingsTab::General));
        assert_eq!(
            SettingsTab::from_arg("APPEARANCE"),
            Some(SettingsTab::Appearance)
        );
        assert_eq!(SettingsTab::from_arg("keys"), Some(SettingsTab::Shortcuts));
        assert_eq!(SettingsTab::from_arg("models"), Some(SettingsTab::Model));
        assert_eq!(
            SettingsTab::from_arg("providers"),
            Some(SettingsTab::Providers)
        );
        assert_eq!(SettingsTab::from_arg("tools"), Some(SettingsTab::Harness));
        assert_eq!(SettingsTab::from_arg("usage"), Some(SettingsTab::Usage));
        assert_eq!(
            SettingsTab::from_arg("metrics"),
            Some(SettingsTab::Performance)
        );
        assert_eq!(SettingsTab::from_arg("reset"), Some(SettingsTab::Data));
        assert_eq!(SettingsTab::from_arg("unknown"), None);

        assert_eq!(SettingsTab::General.step(-1), SettingsTab::Data);
        assert_eq!(SettingsTab::Data.step(1), SettingsTab::General);
        assert_eq!(SettingsTab::General.step(1), SettingsTab::Appearance);
        assert_eq!(SettingsTab::Usage.step(1), SettingsTab::Performance);
        assert_eq!(SettingsTab::Performance.step(1), SettingsTab::Data);
    }

    #[test]
    fn search_settings_matches_keywords_multi_token_and_devterms() {
        assert!(search_settings(Language::English, "   ").is_empty());

        let theme_hits = search_settings(Language::English, "midnight");
        assert!(theme_hits.iter().any(|e| e.tab == SettingsTab::Appearance));

        let cursor_hits = search_settings(Language::English, "cursor");
        assert!(cursor_hits.iter().any(|e| e.id == "theme"));

        let strong_hits = search_settings(Language::English, "strong");
        assert!(strong_hits.iter().any(|e| e.id == "contrast"));

        let multi = search_settings(Language::English, "api key");
        assert!(multi.iter().any(|e| e.tab == SettingsTab::Providers));

        let mcp = search_settings(Language::English, "MCP");
        assert!(mcp.iter().any(|e| e.tab == SettingsTab::Harness));

        let gpu = search_settings(Language::English, "gpu memory");
        assert_eq!(gpu.first().map(|e| e.tab), Some(SettingsTab::Performance));

        let none = search_settings(Language::English, "nonexistent-xyz-setting");
        assert!(none.is_empty());

        let dev_hits = search_settings(Language::DevTerms, "settings.contrast");
        assert!(dev_hits.iter().any(|e| e.id == "contrast"));
    }

    #[test]
    fn modal_animation_retargets_and_settles_instantly_in_none_mode() {
        let mut state = SettingsUiState::default();
        let t0 = Instant::now();

        state.begin_open(t0, MotionMode::None);
        assert!(!state.is_modal_animating(t0, MotionMode::None));
        assert_eq!(state.modal_progress(true, t0, MotionMode::None), 1.0);
        state.begin_close(t0, MotionMode::None);
        assert!(!state.is_visible(false, t0, MotionMode::None));

        state.begin_open(t0, MotionMode::Full);
        assert!(state.is_modal_animating(t0, MotionMode::Full));
        let mid = t0 + Duration::from_millis(120);
        let p_mid = state.modal_progress(true, mid, MotionMode::Full);
        assert!(p_mid > 0.0 && p_mid < 1.0);

        // Closing mid-open starts from the painted mid-progress rather than snapping to 1.0.
        state.begin_close(mid, MotionMode::Full);
        assert!(state.is_visible(false, mid, MotionMode::Full));
        let p_close_start = state.modal_progress(false, mid, MotionMode::Full);
        assert!((p_close_start - p_mid).abs() < 0.01);

        let settled = mid + Duration::from_secs(2);
        state.prune_settled(settled, MotionMode::Full);
        assert!(!state.is_modal_animating(settled, MotionMode::Full));
        assert!(!state.is_visible(false, settled, MotionMode::Full));
    }

    #[test]
    fn folder_display_name_extracts_leaf_across_separators() {
        assert_eq!(
            folder_display_name("C:\\Users\\filip\\utter-harness\\"),
            "utter-harness"
        );
        assert_eq!(folder_display_name("/home/dev/project/"), "project");
        assert_eq!(folder_display_name("workspace"), "workspace");
        assert_eq!(folder_display_name("/"), "/");
        assert_eq!(folder_display_name("C:\\"), "C:\\");
    }

    #[test]
    fn toggle_knob_stays_centered_with_and_without_contrast_border() {
        // Outer pill is 38×21 with 16×16 knob; contrast adds a 1 px border-box stroke
        // (inner box shrinks from 38×21 to 36×19).
        for (contrast, inner_w, inner_h) in [(false, 38.0_f32, 21.0_f32), (true, 36.0, 19.0)] {
            for expressive in [false, true] {
                let (top_off, left_off, w_off) = toggle_knob_geometry(contrast, 0.0, expressive);
                let (top_on, left_on, w_on) = toggle_knob_geometry(contrast, 1.0, expressive);
                assert_eq!(top_off, top_on);
                assert!((w_off - 16.0).abs() < 1e-4);
                assert!((w_on - 16.0).abs() < 1e-4);
                assert!(((inner_h - 16.0) / 2.0 - top_off).abs() < 1e-4);
                let right_gap_on = inner_w - (left_on + w_on);
                assert!((left_off - right_gap_on).abs() < 1e-4);

                // Mid-travel knob stays strictly within the inner pill bounds even with squish.
                for step in 0..=10 {
                    let t = step as f32 / 10.0;
                    let (_top, left, w) = toggle_knob_geometry(contrast, t, expressive);
                    assert!(left >= top_off - 1e-4, "left clipped at t={t}");
                    assert!(
                        left + w <= inner_w - top_off + 1e-4,
                        "right clipped at t={t}"
                    );
                    if !expressive {
                        assert!((w - 16.0).abs() < 1e-4);
                    }
                }
            }
            // Expressive mode squishes wider mid-flight.
            let (_, _, mid_w) = toggle_knob_geometry(contrast, 0.5, true);
            assert!(mid_w > 19.0);
        }
    }

    #[test]
    fn checkmark_stroke_progress_bounds_and_none_mode() {
        assert_eq!(super::checkmark_stroke_progress(0.0, MotionMode::Full), 0.0);
        assert_eq!(super::checkmark_stroke_progress(0.2, MotionMode::Full), 0.0);
        let mid = super::checkmark_stroke_progress(0.61, MotionMode::Full);
        assert!(mid > 0.45 && mid < 0.55);
        assert_eq!(super::checkmark_stroke_progress(1.0, MotionMode::Full), 1.0);
        assert_eq!(
            super::checkmark_stroke_progress(0.49, MotionMode::None),
            0.0
        );
        assert_eq!(super::checkmark_stroke_progress(0.5, MotionMode::None), 1.0);
    }

    #[test]
    fn nav_pill_retargets_and_settles_with_zero_idle_tracks() {
        let mut state = SettingsUiState::default();
        let t0 = Instant::now();
        state.nav_rects[SettingsTab::General as usize].set(Some((10.0, 28.0)));
        state.nav_rects[SettingsTab::Model as usize].set(Some((110.0, 28.0)));
        state.nav_rects[SettingsTab::Performance as usize].set(Some((250.0, 28.0)));

        // None mode stays completely instant with no tracks started.
        state.select_tab_animated(SettingsTab::Model, t0, MotionMode::None);
        assert_eq!(state.active_tab, SettingsTab::Model);
        assert!(state.nav_pill_y.is_none());
        assert!(state.pane_opened_at.is_none());

        // Full mode starts sliding nav pill and retargets cleanly mid-flight.
        state.select_tab_animated(SettingsTab::General, t0, MotionMode::Full);
        assert!(state.nav_pill_y.is_some());
        assert_eq!(state.pane_dir, -1.0);
        let mid = t0 + Duration::from_millis(80);
        let y_mid = state.nav_pill_y.unwrap().sample(
            mid,
            MotionMode::Full,
            crate::ui::animations::MotionCue::SettingsNav,
        );
        assert!(y_mid > 10.0 && y_mid < 110.0);

        state.select_tab_animated(SettingsTab::Performance, mid, MotionMode::Full);
        assert_eq!(state.pane_dir, 1.0);
        let y_retarget = state.nav_pill_y.unwrap().sample(
            mid,
            MotionMode::Full,
            crate::ui::animations::MotionCue::SettingsNav,
        );
        assert!((y_retarget - y_mid).abs() < 1e-3);

        // Staggered pane horizon stays alive past single-element duration, then prunes cleanly.
        let past_single = mid + Duration::from_millis(280);
        state.prune_settled(past_single, MotionMode::Full);
        assert!(state.pane_opened_at.is_some());

        let settled = mid + Duration::from_secs(2);
        state.prune_settled(settled, MotionMode::Full);
        assert!(state.nav_pill_y.is_none());
        assert!(state.nav_pill_h.is_none());
        assert!(state.pane_opened_at.is_none());
        assert!(state.value_pulses.is_empty());
    }

    #[test]
    fn sidebar_width_tightens_for_narrow_minimum_window() {
        let eng_narrow = settings_sidebar_width(Language::English, 772.0);
        let eng_wide = settings_sidebar_width(Language::English, 880.0);
        let dev_narrow = settings_sidebar_width(Language::DevTerms, 772.0);
        let dev_wide = settings_sidebar_width(Language::DevTerms, 960.0);
        assert!(eng_narrow < eng_wide);
        assert!(dev_narrow < dev_wide);
        assert!(772.0 - dev_narrow >= 550.0);
    }

    #[test]
    fn nav_tab_indicator_hides_status_dots_while_searching() {
        // Not searching: status dots appear on active Harness and Providers needing attention.
        assert_eq!(
            nav_tab_indicator(SettingsTab::Harness, false, 0, true, true),
            NavTabIndicator::StatusDot(NavDotKind::Active)
        );
        assert_eq!(
            nav_tab_indicator(SettingsTab::Providers, false, 0, true, true),
            NavTabIndicator::StatusDot(NavDotKind::Attention)
        );
        assert_eq!(
            nav_tab_indicator(SettingsTab::General, false, 0, true, true),
            NavTabIndicator::None
        );

        // Searching: dimmed non-matching tabs suppress status dots; matching tabs show count badges.
        assert_eq!(
            nav_tab_indicator(SettingsTab::Harness, true, 0, true, true),
            NavTabIndicator::None
        );
        assert_eq!(
            nav_tab_indicator(SettingsTab::Providers, true, 0, true, true),
            NavTabIndicator::None
        );
        assert_eq!(
            nav_tab_indicator(SettingsTab::Harness, true, 3, true, true),
            NavTabIndicator::MatchBadge(3)
        );
        assert_eq!(
            nav_tab_indicator(SettingsTab::Providers, true, 1, false, true),
            NavTabIndicator::MatchBadge(1)
        );
    }

    #[test]
    fn trusted_folders_dim_during_search_unless_harness_matches() {
        let unrelated = search_settings(Language::English, "contrast");
        let folder_hits = search_settings(Language::English, "trusted");
        assert!(!should_dim_trusted_folders(false, &[]));
        assert!(should_dim_trusted_folders(true, &[]));
        assert!(should_dim_trusted_folders(true, &unrelated));
        assert!(!should_dim_trusted_folders(true, &folder_hits));
    }
}
