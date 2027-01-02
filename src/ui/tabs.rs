use crate::assets::FONT_MONO;
use crate::models::{Conversation, MotionMode};
use crate::theme::{UtterTheme, hover_mix, radius, scale_shadows, spacing, typography, with_alpha};
use crate::ui::animations::{HOVER_CONTROL, MotionCue, MotionTrack};
use crate::ui::app::UtterApp;
use crate::ui::tooltip::ControlHint;
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

/// Height reserved above the main stage when tabs sit inside the titlebar (0).
pub(super) const TAB_STRIP_HEIGHT: f32 = crate::ui::titlebar::TITLEBAR_HEIGHT;
/// Outer corner radius of the main stage (flattened at top-left for tab 0).
pub(super) const STAGE_RADIUS: f32 = 18.0;

/// Index of the flush-left folder tab aligned with the main stage's left edge.
pub(super) const LEFTMOST_TAB: usize = 0;

/// Outer border thickness shared by the main stage and active folder tab in Strong contrast.
pub(super) const STAGE_BORDER: f32 = 1.5;

/// Stage / active folder tab border width: `1.0` subtle hairline in Default, `1.5` in Strong,
/// interpolated smoothly across contrast transitions.
pub(super) fn stage_border(contrast_factor: f32) -> f32 {
    1.0 + (STAGE_BORDER - 1.0) * contrast_factor.clamp(0.0, 1.0)
}

/// Shared border color for the main stage and active folder tab: `hairline()` in
/// Default contrast, stepping up to `border_strong()` when Strong contrast is enabled.
pub(super) fn stage_stroke(theme: UtterTheme) -> Rgba {
    hover_mix(
        theme.hairline(),
        theme.border_strong(),
        theme.contrast_factor.clamp(0.0, 1.0),
    )
}

/// Extra fill/overlap below the stage's top edge to cover inset sheen across DPI scales.
pub(super) const STAGE_SEAM_OVERLAP: f32 = 1.5;

const TAB_TOP_OFFSET: f32 = 5.0;
const TAB_TOP_RADIUS: f32 = 10.0;
const TAB_FILLET_RADIUS: f32 = 9.0;
const TAB_INACTIVE_HEIGHT: f32 = 26.0;
const TAB_INACTIVE_MB: f32 = 5.0;
const TAB_GAP: f32 = 4.0;
const TAB_PAD_LEFT: f32 = 12.0;
const TAB_PAD_RIGHT: f32 = 8.0;
const BEZIER_CIRCLE_K: f32 = 0.552_284_8;

const NORMAL_TAB_MAX_W: f32 = 176.0;
const NORMAL_TAB_MIN_W: f32 = 48.0;
const ACTIVE_TAB_MIN_W: f32 = 88.0;
const PINNED_TAB_MAX_W: f32 = 96.0;
const PINNED_TAB_MIN_W: f32 = 44.0;
const TAB_CLOSE_HIDE_THRESHOLD: f32 = 82.0;
const PINNED_ICON_ONLY_THRESHOLD: f32 = 58.0;

const MENU_W: f32 = 224.0;
const MENU_EST_H: f32 = 344.0;
const MENU_MARGIN: f32 = 8.0;

/// Target of a tab right-click context menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabTarget {
    Chat(String),
    Pending,
}

/// State for an open right-click tab context menu.
#[derive(Debug, Clone)]
pub struct TabContextMenu {
    pub target: TabTarget,
    pub anchor: Point<Pixels>,
    pub opened_at: Instant,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct TabSizeSpec {
    pub(super) pinned: bool,
    pub(super) active: bool,
    pub(super) presence: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct TabLayout {
    pub(super) widths: Vec<f32>,
    pub(super) slot_widths: Vec<f32>,
    pub(super) overflowing: bool,
    pub(super) strip_max_w: f32,
}

/// Chrome-style dynamic tab width solver:
/// - Keeps tabs at max widths while they fit.
/// - Smoothly shrinks unpinned tabs down to `NORMAL_TAB_MIN_W` (preserving up to
///   `ACTIVE_TAB_MIN_W` for the active unpinned tab when space permits).
/// - Compresses pinned tabs only under heavy crowding.
/// - Falls back to horizontal scrolling only once even minimum widths exceed the budget.
pub(super) fn compute_tab_widths(
    available_w: f32,
    specs: &[TabSizeSpec],
    fillet_pad: f32,
) -> TabLayout {
    let strip_max_w = (available_w - TAB_INACTIVE_HEIGHT - TAB_GAP + fillet_pad).max(0.0);
    if specs.is_empty() {
        return TabLayout {
            widths: Vec::new(),
            slot_widths: Vec::new(),
            overflowing: false,
            strip_max_w,
        };
    }

    let presence_sum: f32 = specs.iter().map(|s| s.presence.clamp(0.0, 1.0)).sum();
    let gaps = (presence_sum * TAB_GAP).max(0.0);
    let items_budget = (available_w - TAB_INACTIVE_HEIGHT - gaps).max(0.0);

    let max_total: f32 = specs
        .iter()
        .map(|s| {
            let max_w = if s.pinned {
                PINNED_TAB_MAX_W
            } else {
                NORMAL_TAB_MAX_W
            };
            max_w * s.presence.clamp(0.0, 1.0)
        })
        .sum();
    let min_total: f32 = specs
        .iter()
        .map(|s| {
            let min_w = if s.pinned {
                PINNED_TAB_MIN_W
            } else {
                NORMAL_TAB_MIN_W
            };
            min_w * s.presence.clamp(0.0, 1.0)
        })
        .sum();

    let mut widths = Vec::with_capacity(specs.len());
    let overflowing = min_total > items_budget + 0.5;

    if max_total <= items_budget || max_total <= 0.0 {
        for s in specs {
            widths.push(if s.pinned {
                PINNED_TAB_MAX_W
            } else {
                NORMAL_TAB_MAX_W
            });
        }
    } else if overflowing {
        for s in specs {
            widths.push(if s.pinned {
                PINNED_TAB_MIN_W
            } else {
                NORMAL_TAB_MIN_W
            });
        }
    } else {
        // Need to shed `deficit` across flexible room.
        let mut deficit = max_total - items_budget;
        let mut base: Vec<f32> = specs
            .iter()
            .map(|s| {
                if s.pinned {
                    PINNED_TAB_MAX_W
                } else {
                    NORMAL_TAB_MAX_W
                }
            })
            .collect();

        // Phase 1: shrink normal tabs toward ACTIVE_TAB_MIN_W (active) / NORMAL_TAB_MIN_W (inactive).
        let phase1_cap: f32 = specs
            .iter()
            .map(|s| {
                if s.pinned {
                    0.0
                } else {
                    let floor = if s.active {
                        ACTIVE_TAB_MIN_W
                    } else {
                        NORMAL_TAB_MIN_W
                    };
                    (NORMAL_TAB_MAX_W - floor) * s.presence.clamp(0.0, 1.0)
                }
            })
            .sum();
        if deficit > 0.0 && phase1_cap > 0.0 {
            let frac = (deficit / phase1_cap).clamp(0.0, 1.0);
            for (i, s) in specs.iter().enumerate() {
                if !s.pinned {
                    let floor = if s.active {
                        ACTIVE_TAB_MIN_W
                    } else {
                        NORMAL_TAB_MIN_W
                    };
                    let cut = (base[i] - floor) * frac;
                    base[i] -= cut;
                    deficit -= cut * s.presence.clamp(0.0, 1.0);
                }
            }
        }

        // Phase 2: shrink active unpinned tab down to NORMAL_TAB_MIN_W if still tight.
        let phase2_cap: f32 = specs
            .iter()
            .enumerate()
            .map(|(i, s)| {
                if !s.pinned && s.active {
                    (base[i] - NORMAL_TAB_MIN_W).max(0.0) * s.presence.clamp(0.0, 1.0)
                } else {
                    0.0
                }
            })
            .sum();
        if deficit > 0.01 && phase2_cap > 0.0 {
            let frac = (deficit / phase2_cap).clamp(0.0, 1.0);
            for (i, s) in specs.iter().enumerate() {
                if !s.pinned && s.active {
                    let cut = (base[i] - NORMAL_TAB_MIN_W).max(0.0) * frac;
                    base[i] -= cut;
                    deficit -= cut * s.presence.clamp(0.0, 1.0);
                }
            }
        }

        // Phase 3: shrink pinned tabs down to PINNED_TAB_MIN_W under heavy crowding.
        let phase3_cap: f32 = specs
            .iter()
            .enumerate()
            .map(|(i, s)| {
                if s.pinned {
                    (base[i] - PINNED_TAB_MIN_W).max(0.0) * s.presence.clamp(0.0, 1.0)
                } else {
                    0.0
                }
            })
            .sum();
        if deficit > 0.01 && phase3_cap > 0.0 {
            let frac = (deficit / phase3_cap).clamp(0.0, 1.0);
            for (i, s) in specs.iter().enumerate() {
                if s.pinned {
                    let cut = (base[i] - PINNED_TAB_MIN_W).max(0.0) * frac;
                    base[i] -= cut;
                }
            }
        }

        widths = base;
    }

    let slot_widths: Vec<f32> = widths
        .iter()
        .zip(specs.iter())
        .map(|(w, s)| w * s.presence.clamp(0.0, 1.0))
        .collect();

    TabLayout {
        widths,
        slot_widths,
        overflowing,
        strip_max_w,
    }
}

/// Horizontal room either side of a tab for its outer fillets plus the stage border.
fn tab_fillet_pad(border: f32) -> f32 {
    TAB_FILLET_RADIUS + border
}

fn tab_titles(chats: &[Arc<Conversation>], open_tabs: &[String]) -> HashMap<String, String> {
    let open: HashSet<&str> = open_tabs.iter().map(String::as_str).collect();
    let mut titles = HashMap::new();
    for chat in chats {
        if open.contains(chat.id.as_str()) {
            // Match the old iterator's first-match behavior even for malformed
            // duplicate IDs instead of silently letting the last one win.
            titles
                .entry(chat.id.clone())
                .or_insert_with(|| chat.title.clone());
        }
    }
    titles
}

/// The transient tab has no id and sits after all saved tabs. Selecting
/// a saved chat dismisses it, so it can only be the starting point.
pub(super) fn cycle_target<'a>(
    tabs: &'a [String],
    active: Option<&str>,
    backward: bool,
) -> Option<&'a str> {
    let Some(index) = active.and_then(|id| tabs.iter().position(|tab| tab == id)) else {
        return if backward { tabs.last() } else { tabs.first() }.map(String::as_str);
    };
    if tabs.len() == 1 {
        return None;
    }
    let next = if backward {
        index.checked_sub(1).unwrap_or(tabs.len() - 1)
    } else {
        (index + 1) % tabs.len()
    };
    Some(&tabs[next])
}

/// A selection change is shared by the tab, sidebar row and titlebar glyph.
#[derive(Default)]
pub(super) struct ChromeSelection {
    id: Option<String>,
    pending: bool,
    mode: Option<MotionMode>,
    started_at: Option<Instant>,
    reveal: Option<(f32, f32)>,
}

impl ChromeSelection {
    fn advance(
        &mut self,
        id: Option<&str>,
        pending: bool,
        motion: MotionMode,
        now: Instant,
    ) -> bool {
        let same_mode = self.mode == Some(motion);
        if !same_mode {
            self.mode = Some(motion);
            self.started_at = None;
        }
        let id_changed = self.id.as_deref() != id;
        if id_changed || self.pending != pending {
            if id_changed {
                self.id = id.map(str::to_owned);
            }
            self.pending = pending;
            self.started_at =
                (same_mode && motion.animated() && (id.is_some() || pending)).then_some(now);
        }

        self.reveal = self.started_at.and_then(|started_at| {
            let age = now.saturating_duration_since(started_at).as_secs_f32();
            (age < motion.duration(MotionCue::ChromeSelection))
                .then(|| motion.reveal(MotionCue::ChromeSelection, age))
        });
        if self.reveal.is_none() {
            self.started_at = None;
        }
        self.reveal.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum TabKey {
    Chat(String),
    Pending,
}

#[derive(Debug, Clone)]
struct TabAnim {
    key: TabKey,
    closing: bool,
    pinned: bool,
    /// Cached title so closing ghosts retain their label after removal.
    title: String,
    presence: Option<(MotionTrack, MotionCue)>,
    presence_val: f32,
    active: Option<(MotionTrack, MotionCue)>,
    active_val: f32,
}

impl TabAnim {
    fn settled(key: TabKey, active: bool, pinned: bool) -> Self {
        Self {
            key,
            closing: false,
            pinned,
            title: String::new(),
            presence: None,
            presence_val: 1.0,
            active: None,
            active_val: if active { 1.0 } else { 0.0 },
        }
    }

    fn sample_presence(&mut self, now: Instant, mode: MotionMode) -> bool {
        let Some((track, cue)) = self.presence else {
            return false;
        };
        let v = track.sample(now, mode, cue).clamp(0.0, 1.0);
        let running = track.running(now, mode, cue);
        self.presence_val = v;
        if !running {
            self.presence = None;
        }
        running
    }

    fn sample_active(&mut self, now: Instant, mode: MotionMode) -> bool {
        let Some((track, cue)) = self.active else {
            return false;
        };
        let v = track.sample(now, mode, cue).clamp(0.0, 1.0);
        let running = track.running(now, mode, cue);
        self.active_val = v;
        if !running {
            self.active = None;
        }
        running
    }
}

/// Retargetable tab strip and per-tab lifecycle motion.
/// Live `open_tabs` + `new_tab_pending` own interaction; closing ghosts only paint.
#[derive(Default)]
pub(super) struct TabMotion {
    entries: Vec<TabAnim>,
    strip: Option<(MotionTrack, MotionCue)>,
    strip_val: f32,
    stage_tl_flatten: Option<(MotionTrack, MotionCue)>,
    stage_tl_flatten_val: f32,
}

pub(super) struct TabSnapshot<'a> {
    pub(super) open_tabs: &'a [String],
    pub(super) pinned_tabs: &'a [String],
    pub(super) pending: bool,
    pub(super) active_id: Option<&'a str>,
    pub(super) titles: &'a HashMap<String, String>,
    pub(super) pending_title: &'a str,
}

impl TabMotion {
    /// Initializes already-persisted tabs at rest so startup does not replay an entrance.
    pub(super) fn new(
        open_tabs: &[String],
        pinned_tabs: &[String],
        pending: bool,
        active_id: Option<&str>,
    ) -> Self {
        let mut motion = Self::default();
        motion.settle(open_tabs, pinned_tabs, pending, active_id);
        motion
    }

    pub(super) fn settle(
        &mut self,
        open_tabs: &[String],
        pinned_tabs: &[String],
        pending: bool,
        active_id: Option<&str>,
    ) {
        let pinned_set: HashSet<&str> = pinned_tabs.iter().map(String::as_str).collect();
        self.entries.clear();
        for id in open_tabs {
            let is_active = !pending && active_id == Some(id.as_str());
            let is_pinned = pinned_set.contains(id.as_str());
            self.entries.push(TabAnim::settled(
                TabKey::Chat(id.clone()),
                is_active,
                is_pinned,
            ));
        }
        if pending {
            self.entries
                .push(TabAnim::settled(TabKey::Pending, true, false));
        }
        let has_tabs = !self.entries.is_empty();
        self.strip = None;
        self.strip_val = if has_tabs { 1.0 } else { 0.0 };
        let first_active = self.entries.first().is_some_and(|e| e.active_val > 0.5);
        self.stage_tl_flatten = None;
        self.stage_tl_flatten_val = if first_active { 1.0 } else { 0.0 };
    }

    pub(super) fn is_visible(&self) -> bool {
        self.strip_val > 0.005 || !self.entries.is_empty()
    }

    pub(super) fn strip_visibility(&self) -> f32 {
        self.strip_val.clamp(0.0, 1.0)
    }

    /// Top-left corner radius of the main stage: `0` when the first tab is active
    /// and flush with the stage's left edge (`sidebar_eased = 1.0`), `STAGE_RADIUS` otherwise.
    pub(super) fn stage_tl_radius_with_sidebar(&self, sidebar_eased: f32) -> f32 {
        let flush = self.stage_tl_flatten_val.clamp(0.0, 1.0) * sidebar_eased.clamp(0.0, 1.0);
        STAGE_RADIUS * (1.0 - flush)
    }

    #[cfg(test)]
    pub(super) fn stage_tl_radius(&self) -> f32 {
        self.stage_tl_radius_with_sidebar(1.0)
    }

    pub(super) fn advance(
        &mut self,
        snap: &TabSnapshot<'_>,
        mode: MotionMode,
        now: Instant,
    ) -> bool {
        let TabSnapshot {
            open_tabs,
            pinned_tabs,
            pending,
            active_id,
            titles,
            pending_title,
        } = *snap;
        if !mode.animated() {
            self.settle(open_tabs, pinned_tabs, pending, active_id);
            return false;
        }
        let pinned_set: HashSet<&str> = pinned_tabs.iter().map(String::as_str).collect();

        let live_keys: Vec<TabKey> = open_tabs
            .iter()
            .cloned()
            .map(TabKey::Chat)
            .chain(pending.then_some(TabKey::Pending))
            .collect();
        let live_set: HashSet<&TabKey> = live_keys.iter().collect();

        // When the transient "New chat" tab materializes into a saved chat on
        // first send, promote its entry in place so it does not close and reopen.
        let prev_had_pending = self
            .entries
            .iter()
            .any(|e| !e.closing && e.key == TabKey::Pending);
        if prev_had_pending
            && !pending
            && let Some(new_id) = active_id
            && open_tabs.last().is_some_and(|last| last == new_id)
            && !self
                .entries
                .iter()
                .any(|e| matches!(&e.key, TabKey::Chat(id) if id == new_id))
            && let Some(entry) = self
                .entries
                .iter_mut()
                .find(|e| !e.closing && e.key == TabKey::Pending)
        {
            entry.key = TabKey::Chat(new_id.to_owned());
        }

        // Sample current values before retargeting so interrupted transitions
        // continue from their painted pose.
        let mut animating = false;
        for entry in &mut self.entries {
            animating |= entry.sample_presence(now, mode);
            animating |= entry.sample_active(now, mode);
        }

        // Transition removed tabs into closing ghosts (or drop if already invisible).
        for entry in &mut self.entries {
            if live_set.contains(&entry.key) {
                let is_active = match &entry.key {
                    TabKey::Chat(id) => !pending && active_id == Some(id.as_str()),
                    TabKey::Pending => pending,
                };
                entry.pinned = match &entry.key {
                    TabKey::Chat(id) => pinned_set.contains(id.as_str()),
                    TabKey::Pending => false,
                };
                if entry.closing {
                    entry.closing = false;
                    let cue = MotionCue::TabEnter;
                    entry.presence = Some((
                        MotionTrack::retarget(None, entry.presence_val, 1.0, now, mode, cue),
                        cue,
                    ));
                }
                entry.title = match &entry.key {
                    TabKey::Chat(id) => titles
                        .get(id)
                        .cloned()
                        .unwrap_or_else(|| pending_title.to_owned()),
                    TabKey::Pending => pending_title.to_owned(),
                };
                let target_active = if is_active { 1.0 } else { 0.0 };
                let needs_retarget = match entry.active {
                    None => (entry.active_val - target_active).abs() > 0.001,
                    Some((track, _)) => (track.to_value() - target_active).abs() > 0.001,
                };
                if needs_retarget {
                    let cue = MotionCue::TabActive;
                    entry.active = Some((
                        MotionTrack::retarget(
                            None,
                            entry.active_val,
                            target_active,
                            now,
                            mode,
                            cue,
                        ),
                        cue,
                    ));
                }
            } else if !entry.closing {
                entry.closing = true;
                if entry.presence_val > 0.01 {
                    let cue = MotionCue::TabExit;
                    entry.presence = Some((
                        MotionTrack::retarget(None, entry.presence_val, 0.0, now, mode, cue),
                        cue,
                    ));
                    // Only collapse the active look as the closing tab leaves.
                    if entry.active_val > 0.01 {
                        let acue = MotionCue::TabExit;
                        entry.active = Some((
                            MotionTrack::retarget(None, entry.active_val, 0.0, now, mode, acue),
                            acue,
                        ));
                    }
                } else {
                    entry.presence = None;
                    entry.presence_val = 0.0;
                }
            }
        }

        // Insert newly opened live tabs in their logical position and reorder
        // existing live entries (e.g. after pinning/unpinning) while keeping
        // any closing ghosts in place.
        let mut live_by_key: HashMap<TabKey, TabAnim> = HashMap::new();
        let mut ghosts: Vec<(usize, TabAnim)> = Vec::new();
        for (idx, entry) in self.entries.drain(..).enumerate() {
            if entry.closing {
                ghosts.push((idx, entry));
            } else {
                live_by_key.insert(entry.key.clone(), entry);
            }
        }
        let mut ordered: Vec<TabAnim> = Vec::with_capacity(live_keys.len() + ghosts.len());
        for key in &live_keys {
            if let Some(existing) = live_by_key.remove(key) {
                ordered.push(existing);
                continue;
            }
            let is_active = match key {
                TabKey::Chat(id) => !pending && active_id == Some(id.as_str()),
                TabKey::Pending => pending,
            };
            let is_pinned = match key {
                TabKey::Chat(id) => pinned_set.contains(id.as_str()),
                TabKey::Pending => false,
            };
            let title = match key {
                TabKey::Chat(id) => titles
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| pending_title.to_owned()),
                TabKey::Pending => pending_title.to_owned(),
            };
            let cue = MotionCue::TabEnter;
            ordered.push(TabAnim {
                key: key.clone(),
                closing: false,
                pinned: is_pinned,
                title,
                presence: Some((MotionTrack::retarget(None, 0.0, 1.0, now, mode, cue), cue)),
                presence_val: 0.0,
                active: None,
                active_val: if is_active { 1.0 } else { 0.0 },
            });
        }
        for (orig_idx, ghost) in ghosts {
            let insert_at = orig_idx.min(ordered.len());
            ordered.insert(insert_at, ghost);
        }
        self.entries = ordered;

        // Remove fully collapsed ghosts.
        self.entries.retain(|e| !e.closing || e.presence.is_some());

        // Retarget overall strip height (0 <-> TAB_STRIP_HEIGHT).
        if let Some((track, cue)) = self.strip {
            self.strip_val = track.sample(now, mode, cue).clamp(0.0, 1.0);
            if !track.running(now, mode, cue) {
                self.strip = None;
            }
        }
        let strip_target = if !live_keys.is_empty() { 1.0 } else { 0.0 };
        let strip_needs = match self.strip {
            None => (self.strip_val - strip_target).abs() > 0.001,
            Some((track, _)) => (track.to_value() - strip_target).abs() > 0.001,
        };
        if strip_needs {
            let cue = MotionCue::TabStrip;
            self.strip = Some((
                MotionTrack::retarget(None, self.strip_val, strip_target, now, mode, cue),
                cue,
            ));
        }

        // Retarget main stage top-left flattening (0px when first live tab is active).
        if let Some((track, cue)) = self.stage_tl_flatten {
            self.stage_tl_flatten_val = track.sample(now, mode, cue).clamp(0.0, 1.0);
            if !track.running(now, mode, cue) {
                self.stage_tl_flatten = None;
            }
        }
        let leftmost_live_is_active = live_keys.get(LEFTMOST_TAB).is_some_and(|key| match key {
            TabKey::Chat(id) => !pending && active_id == Some(id.as_str()),
            TabKey::Pending => pending,
        });
        let tl_target = if leftmost_live_is_active { 1.0 } else { 0.0 };
        let tl_needs = match self.stage_tl_flatten {
            None => (self.stage_tl_flatten_val - tl_target).abs() > 0.001,
            Some((track, _)) => (track.to_value() - tl_target).abs() > 0.001,
        };
        if tl_needs {
            let cue = MotionCue::TabActive;
            self.stage_tl_flatten = Some((
                MotionTrack::retarget(None, self.stage_tl_flatten_val, tl_target, now, mode, cue),
                cue,
            ));
        }

        // Re-check any live tracks for frame demand.
        for entry in &self.entries {
            if let Some((track, cue)) = entry.presence {
                animating |= track.running(now, mode, cue);
            }
            if let Some((track, cue)) = entry.active {
                animating |= track.running(now, mode, cue);
            }
        }
        if let Some((track, cue)) = self.strip {
            animating |= track.running(now, mode, cue);
        }
        if let Some((track, cue)) = self.stage_tl_flatten {
            animating |= track.running(now, mode, cue);
        }
        animating
    }
}

/// Matches GPUI's `round_half_toward_zero` used by `Window::snap_bounds`/`snap_stroke`.
#[inline]
fn round_half_toward_zero(value: f32) -> f32 {
    let frac = value.fract().abs();
    if frac == 0.5 {
        value.trunc()
    } else {
        value.round()
    }
}

#[inline]
fn snap_px(logical: f32, scale: f32) -> f32 {
    round_half_toward_zero(logical * scale) / scale
}

#[inline]
fn snap_stroke_px(logical: f32, scale: f32) -> f32 {
    if logical == 0.0 {
        0.0
    } else {
        round_half_toward_zero(logical.max(0.0) * scale).max(1.0) / scale
    }
}

/// Vector silhouette of the active folder tab with smooth concave outer bottom fillets
/// (`::before` / `::after` inverted border-radius cutouts), edges snapped to device
/// pixels so the tab and the main stage share the same pixels at every DPI scale. With a
/// nonzero `border` (contrast mode) the outline is stroked to match the stage's
/// `paint_quad` border; with `border == 0.0` only the fill is painted.
fn render_folder_tab_silhouette(
    fill_color: Hsla,
    stroke: Hsla,
    border: f32,
    active_p: f32,
    left_fillet_r: f32,
    right_fillet_r: f32,
) -> impl IntoElement {
    let pad = tab_fillet_pad(border);
    let base_from_bottom = border + STAGE_SEAM_OVERLAP;
    canvas(
        move |_bounds, _window, _cx| {},
        move |bounds, _, window, _cx| {
            let w: f32 = bounds.size.width.into();
            let h_total: f32 = bounds.size.height.into();
            if w <= pad * 2.0 + 4.0 || h_total <= base_from_bottom + 4.0 {
                return;
            }
            let scale = window.scale_factor().max(0.5);
            // Snap outer edges and border width identically to GPUI's `paint_quad`
            // so `LEFTMOST_TAB` and the main stage share the exact same device pixels.
            let b = snap_stroke_px(border, scale);
            let half = b * 0.5;
            let raw_x0 = f32::from(bounds.origin.x) + pad;
            let raw_x1 = raw_x0 + (w - pad * 2.0);
            let x0 = snap_px(raw_x0, scale);
            let x1 = snap_px(raw_x1, scale);
            let y_base = snap_px(
                f32::from(bounds.origin.y) + h_total - base_from_bottom,
                scale,
            );
            // Subtle vertical settle as the tab lifts into / tucks out of the stage edge.
            let y_top = snap_px(
                f32::from(bounds.origin.y) + TAB_TOP_OFFSET + (1.0 - active_p) * 2.5,
                scale,
            );
            let y_fill_bottom = y_base + b + snap_px(STAGE_SEAM_OVERLAP, scale);

            let lx = x0 + half;
            let rx = x1 - half;
            let ty = y_top + half;
            let by = y_base + half;

            let max_r_y = (by - ty - 2.0).max(0.0);
            let r_l = left_fillet_r.max(0.0).min(max_r_y * 0.5);
            let r_r = right_fillet_r.max(0.0).min(max_r_y * 0.5);
            let has_l = r_l > 0.25;
            let has_r = r_r > 0.25;
            let rc_l = if has_l { r_l + half } else { 0.0 };
            let rc_r = if has_r { r_r + half } else { 0.0 };

            let max_top_y = (by - ty - rc_l.max(rc_r)).max(0.0);
            let rt = TAB_TOP_RADIUS.min((rx - lx) * 0.5).min(max_top_y);
            let kt = rt * BEZIER_CIRCLE_K;
            let left_arc_y = snap_px(ty + rt, scale);
            let left_rt = (left_arc_y - ty).max(0.0);
            let left_kt = left_rt * BEZIER_CIRCLE_K;

            let trace_silhouette = |pb: &mut PathBuilder, is_fill: bool| {
                if has_l {
                    let k = rc_l * BEZIER_CIRCLE_K;
                    if is_fill {
                        pb.move_to(point(px(lx - rc_l), px(y_fill_bottom)));
                        pb.line_to(point(px(lx - rc_l), px(by)));
                    } else {
                        pb.move_to(point(px(lx - rc_l), px(by)));
                    }
                    pb.cubic_bezier_to(
                        point(px(lx), px(by - rc_l)),
                        point(px(lx - rc_l + k), px(by)),
                        point(px(lx), px(by - rc_l + k)),
                    );
                    pb.line_to(point(px(lx), px(left_arc_y)));
                } else if is_fill {
                    // Flush with the stage's left edge below `y_base`, staying strictly
                    // inside its left border when one is drawn.
                    pb.move_to(point(px(x0 + b), px(y_fill_bottom)));
                    if b > 0.0 {
                        pb.line_to(point(px(x0 + b), px(y_base)));
                        pb.line_to(point(px(lx), px(y_base)));
                    }
                    pb.line_to(point(px(lx), px(left_arc_y)));
                } else {
                    // Straight left wall of `LEFTMOST_TAB` is drawn with `paint_quad`
                    // below so it matches the main stage's border pixel-for-pixel.
                    pb.move_to(point(px(lx), px(left_arc_y)));
                }

                if left_rt > 0.1 {
                    pb.cubic_bezier_to(
                        point(px(lx + left_rt), px(ty)),
                        point(px(lx), px(left_arc_y - left_kt)),
                        point(px(lx + left_rt - left_kt), px(ty)),
                    );
                }
                pb.line_to(point(px(rx - rt), px(ty)));
                if rt > 0.1 {
                    pb.cubic_bezier_to(
                        point(px(rx), px(ty + rt)),
                        point(px(rx - rt + kt), px(ty)),
                        point(px(rx), px(ty + rt - kt)),
                    );
                }

                if has_r {
                    let k = rc_r * BEZIER_CIRCLE_K;
                    pb.line_to(point(px(rx), px(by - rc_r)));
                    pb.cubic_bezier_to(
                        point(px(rx + rc_r), px(by)),
                        point(px(rx), px(by - rc_r + k)),
                        point(px(rx + rc_r - k), px(by)),
                    );
                    if is_fill {
                        pb.line_to(point(px(rx + rc_r), px(y_fill_bottom)));
                    }
                } else {
                    pb.line_to(point(px(rx), px(y_fill_bottom)));
                }
            };

            if fill_color.a > 0.005 {
                let mut pb = PathBuilder::fill();
                trace_silhouette(&mut pb, true);
                pb.close();
                if let Ok(path) = pb.build() {
                    window.paint_path(path, fill_color);
                }
            }
            if b > 0.0 && stroke.a > 0.005 {
                let mut pb = PathBuilder::stroke(px(b));
                trace_silhouette(&mut pb, false);
                if let Ok(path) = pb.build() {
                    window.paint_path(path, stroke);
                }
                if !has_l && y_base > left_arc_y {
                    // Extend flush to `y_base` using `paint_quad` (same primitive as the stage).
                    window.paint_quad(fill(
                        Bounds::from_corners(
                            point(px(x0), px(left_arc_y)),
                            point(px(x0 + b), px(y_base)),
                        ),
                        stroke,
                    ));
                }
            }
        },
    )
    .absolute()
    .top_0()
    .bottom_0()
    .left(px(-pad))
    .right(px(-pad))
}

/// Blend actual layout bounds so the same underline follows unequal widths,
/// scrolling, interrupted switches, and neighbors expanding or collapsing.
fn selection_span(entries: &[TabAnim], scroll: &ScrollHandle) -> Option<(Pixels, Pixels)> {
    let mut weight = 0.0;
    let mut left = px(0.0);
    let mut width = px(0.0);
    for (index, entry) in entries.iter().enumerate() {
        let w = entry.active_val * entry.presence_val;
        if w <= 0.0 {
            continue;
        }
        let bounds = scroll.bounds_for_item(index)?;
        left += bounds.left() * w;
        width += bounds.size.width * w;
        weight += w;
    }
    (weight > 0.0).then(|| {
        (
            (left + width * 0.25) / weight + scroll.offset().x,
            width * 0.5 / weight,
        )
    })
}

#[derive(Default)]
struct TabScroll {
    handle: ScrollHandle,
    index: Option<usize>,
    id: Option<String>,
    width: Pixels,
    sidebar: f32,
}

impl TabScroll {
    // Repeatedly revealing on redraw would undo manual scrolling, especially
    // when a background stream is continuously updating the window.
    fn reveal(&mut self, index: usize, id: Option<&str>, width: Pixels, sidebar: f32) {
        if self.index != Some(index)
            || self.id.as_deref() != id
            || self.width != width
            || self.sidebar != sidebar
        {
            self.index = Some(index);
            if self.id.as_deref() != id {
                self.id = id.map(str::to_owned);
            }
            self.width = width;
            self.sidebar = sidebar;
            self.handle.scroll_to_item(index);
        }
    }
}

struct TabMenuItem {
    id: &'static str,
    icon: &'static str,
    label: &'static str,
    shortcut: Option<&'static str>,
    enabled: bool,
    danger: bool,
}

impl UtterApp {
    pub(super) fn advance_chrome_selection(&mut self, now: Instant) -> bool {
        self.chrome_selection.advance(
            self.active_id.as_deref(),
            self.new_tab_pending,
            self.settings.motion,
            now,
        )
    }

    pub(super) fn advance_tab_motion(&mut self, now: Instant) -> bool {
        let titles = tab_titles(&self.chats, &self.open_tabs);
        let text = self.settings.language;
        self.tab_motion.advance(
            &TabSnapshot {
                open_tabs: &self.open_tabs,
                pinned_tabs: &self.pinned_tabs,
                pending: self.new_tab_pending,
                active_id: self.active_id.as_deref(),
                titles: &titles,
                pending_title: text.tab_new_chat(),
            },
            self.settings.motion,
            now,
        )
    }

    pub(super) fn chrome_selection_reveal(&self) -> (f32, f32) {
        self.chrome_selection.reveal.unwrap_or((1.0, 0.0))
    }

    fn tab_menu_row(
        &self,
        item: TabMenuItem,
        on_select: impl Fn(&mut UtterApp, &mut Window, &mut Context<UtterApp>) + 'static,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let TabMenuItem {
            id,
            icon,
            label,
            shortcut,
            enabled,
            danger,
        } = item;
        let theme = self.theme();
        let cf = theme.contrast_factor.clamp(0.0, 1.0);
        let hover_key = format!("tabmenu:{id}");
        let hp = if enabled {
            self.hover_p(&hover_key, HOVER_CONTROL, cx)
        } else {
            0.0
        };
        let hover_key_ev = hover_key.clone();
        let clear = rgba(0x00000000);
        let text_color: Hsla = if !enabled {
            with_alpha(theme.muted, 0.45)
        } else if danger {
            hover_mix(theme.fg, theme.danger, hp).into()
        } else {
            theme.fg.into()
        };
        let icon_color: Hsla = if !enabled {
            with_alpha(theme.muted, 0.4)
        } else if danger {
            hover_mix(theme.muted, theme.danger, hp).into()
        } else {
            hover_mix(theme.muted, theme.fg, hp).into()
        };
        let row_bg = if danger {
            hover_mix(clear, theme.accent_soft, hp * 0.9)
        } else {
            hover_mix(clear, theme.surface_2, hp)
        };

        div()
            .id(id)
            .flex()
            .items_center()
            .gap_2()
            .w_full()
            .h(px(30.0))
            .px_2()
            .rounded(radius::SM)
            .bg(row_bg)
            .when(cf > 0.01 && enabled && hp > 0.01, |el| {
                el.border(px(1.0))
                    .border_color(with_alpha(theme.border_strong(), cf * hp))
            })
            .when(enabled, |el| {
                el.cursor_pointer()
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.set_hover(&hover_key_ev, *hovered, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            on_select(this, window, cx);
                        }),
                    )
            })
            .child(
                svg()
                    .path(icon)
                    .size(px(13.5))
                    .flex_shrink_0()
                    .text_color(icon_color),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_size(typography::SM)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(text_color)
                    .child(label),
            )
            .when_some(shortcut, |el, sc| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .font_family(FONT_MONO)
                        .text_size(typography::CAPTION)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(with_alpha(theme.muted, if enabled { 0.9 } else { 0.4 }))
                        .child(sc),
                )
            })
    }

    pub fn render_tab_context_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(menu) = self.tab_context_menu.clone() else {
            return div().into_any_element();
        };
        let text = self.settings.language;
        let theme = self.theme();
        let motion = self.settings.motion;
        let (p, rise) = if motion.animated() {
            let age = self.motion_age(menu.opened_at);
            motion.reveal(MotionCue::PopoverIn, age)
        } else {
            (1.0, 0.0)
        };
        let travel = motion.travel(6.0, 2.0);
        let vp = window.viewport_size();
        let vp_w: f32 = vp.width.into();
        let vp_h: f32 = vp.height.into();
        let anchor_x: f32 = menu.anchor.x.into();
        let anchor_y: f32 = menu.anchor.y.into();
        let left = anchor_x
            .min((vp_w - MENU_W - MENU_MARGIN).max(MENU_MARGIN))
            .max(MENU_MARGIN);
        let top = anchor_y
            .min((vp_h - MENU_EST_H - MENU_MARGIN).max(MENU_MARGIN))
            .max(MENU_MARGIN);

        let target = menu.target;
        let (is_chat, is_pinned, is_active, can_preview) = match &target {
            TabTarget::Chat(id) => {
                let pinned = self.is_tab_pinned(id);
                let active = !self.new_tab_pending && self.active_id.as_deref() == Some(id);
                let preview = self
                    .chats
                    .iter()
                    .find(|c| &c.id == id)
                    .is_some_and(|c| c.is_unloaded() || !c.messages.is_empty());
                (true, pinned, active, preview)
            }
            TabTarget::Pending => (false, false, self.new_tab_pending, false),
        };

        let pin_set: HashSet<&str> = self.pinned_tabs.iter().map(String::as_str).collect();
        let can_close_others = match &target {
            TabTarget::Chat(id) => {
                self.new_tab_pending
                    || self
                        .open_tabs
                        .iter()
                        .any(|t| t != id && !pin_set.contains(t.as_str()))
            }
            TabTarget::Pending => self.open_tabs.iter().any(|t| !pin_set.contains(t.as_str())),
        };
        let can_close_right = match &target {
            TabTarget::Chat(id) => self
                .open_tabs
                .iter()
                .position(|t| t == id)
                .is_some_and(|pos| {
                    self.new_tab_pending
                        || self.open_tabs[pos + 1..]
                            .iter()
                            .any(|t| !pin_set.contains(t.as_str()))
                }),
            TabTarget::Pending => false,
        };
        let can_close_left = match &target {
            TabTarget::Chat(id) => self
                .open_tabs
                .iter()
                .position(|t| t == id)
                .is_some_and(|pos| {
                    self.open_tabs[..pos]
                        .iter()
                        .any(|t| !pin_set.contains(t.as_str()))
                }),
            TabTarget::Pending => self.open_tabs.iter().any(|t| !pin_set.contains(t.as_str())),
        };
        let can_close_all = !self.open_tabs.is_empty() || self.new_tab_pending;

        let divider = || div().w_full().h(px(1.0)).my_1().bg(theme.hairline());

        let t_pin = target.clone();
        let t_close = target.clone();
        let t_others = target.clone();
        let t_right = target.clone();
        let t_left = target.clone();
        let t_preview = target.clone();
        let t_reveal = target.clone();

        div()
            .id("tab-context-menu-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.tab_context_menu = None;
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    this.tab_context_menu = None;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("tab-context-menu-card")
                    .occlude()
                    .absolute()
                    .left(px(left))
                    .top(px(top - rise * travel))
                    .opacity(p)
                    .w(px(MENU_W))
                    .p_1p5()
                    .rounded(radius::MD)
                    .border(px(theme.border_width()))
                    .border_color(theme.border_strong())
                    .bg(theme.surface)
                    .shadow(scale_shadows(&theme.shadow_lg(), p))
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .child(self.tab_menu_row(
                        TabMenuItem {
                            id: "tm-pin",
                            icon: if is_pinned {
                                "icons/pin-off.svg"
                            } else {
                                "icons/pin.svg"
                            },
                            label: if is_pinned {
                                text.tab_menu_unpin()
                            } else {
                                text.tab_menu_pin()
                            },
                            shortcut: None,
                            enabled: is_chat,
                            danger: false,
                        },
                        move |this, _, cx| {
                            if let TabTarget::Chat(id) = &t_pin {
                                this.toggle_pin_tab(id, cx);
                            }
                        },
                        cx,
                    ))
                    .child(divider())
                    .child(self.tab_menu_row(
                        TabMenuItem {
                            id: "tm-close",
                            icon: "icons/close.svg",
                            label: text.tab_menu_close(),
                            shortcut: is_active.then(|| text.tab_close_shortcut_hint()),
                            enabled: true,
                            danger: false,
                        },
                        move |this, _, cx| match &t_close {
                            TabTarget::Chat(id) => this.close_tab(id, cx),
                            TabTarget::Pending => this.close_active_tab(cx),
                        },
                        cx,
                    ))
                    .child(self.tab_menu_row(
                        TabMenuItem {
                            id: "tm-close-others",
                            icon: "icons/close.svg",
                            label: text.tab_menu_close_others(),
                            shortcut: None,
                            enabled: can_close_others,
                            danger: false,
                        },
                        move |this, _, cx| this.close_other_tabs(&t_others, cx),
                        cx,
                    ))
                    .child(self.tab_menu_row(
                        TabMenuItem {
                            id: "tm-close-right",
                            icon: "icons/arrow-right.svg",
                            label: text.tab_menu_close_right(),
                            shortcut: None,
                            enabled: can_close_right,
                            danger: false,
                        },
                        move |this, _, cx| this.close_tabs_to_right(&t_right, cx),
                        cx,
                    ))
                    .child(self.tab_menu_row(
                        TabMenuItem {
                            id: "tm-close-left",
                            icon: "icons/chevron-left.svg",
                            label: text.tab_menu_close_left(),
                            shortcut: None,
                            enabled: can_close_left,
                            danger: false,
                        },
                        move |this, _, cx| this.close_tabs_to_left(&t_left, cx),
                        cx,
                    ))
                    .child(self.tab_menu_row(
                        TabMenuItem {
                            id: "tm-close-all",
                            icon: "icons/trash.svg",
                            label: text.tab_menu_close_all(),
                            shortcut: None,
                            enabled: can_close_all,
                            danger: can_close_all,
                        },
                        move |this, _, cx| this.close_all_tabs(cx),
                        cx,
                    ))
                    .child(divider())
                    .child(self.tab_menu_row(
                        TabMenuItem {
                            id: "tm-preview",
                            icon: "icons/eye.svg",
                            label: text.tab_menu_markdown_preview(),
                            shortcut: None,
                            enabled: can_preview,
                            danger: false,
                        },
                        move |this, _, cx| {
                            if let TabTarget::Chat(id) = &t_preview {
                                this.open_tab_markdown_preview(id, cx);
                            }
                        },
                        cx,
                    ))
                    .child(self.tab_menu_row(
                        TabMenuItem {
                            id: "tm-reveal",
                            icon: "icons/folder.svg",
                            label: text.tab_menu_reveal_explorer(),
                            shortcut: None,
                            enabled: true,
                            danger: false,
                        },
                        move |this, _, cx| this.reveal_tab_in_file_explorer(&t_reveal, cx),
                        cx,
                    ))
                    .child(self.tab_menu_row(
                        TabMenuItem {
                            id: "tm-terminal",
                            icon: "icons/terminal.svg",
                            label: text.tab_menu_open_terminal(),
                            shortcut: None,
                            enabled: true,
                            danger: false,
                        },
                        move |this, _, cx| this.open_tab_in_terminal(cx),
                        cx,
                    )),
            )
            .into_any_element()
    }

    /// Horizontal folder-tab strip embedded in the titlebar row above the main
    /// stage. Hidden while no tabs are open (and no exit animation is running).
    /// Closing tabs render as paint-only ghosts while their width collapses smoothly.
    pub fn render_tab_strip(
        &mut self,
        stage_left_gap: f32,
        available_strip_w: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !self.tab_motion.is_visible() {
            return div().into_any_element();
        }

        let text = self.settings.language;
        let theme = self.theme();
        let cf = theme.contrast_factor.clamp(0.0, 1.0);
        let motion = self.settings.motion;
        let strip_p = self.tab_motion.strip_visibility();
        let border = stage_border(cf);
        let fillet_pad = tab_fillet_pad(border);
        let tab_mb = TAB_INACTIVE_MB + border + STAGE_SEAM_OVERLAP;
        let stroke = stage_stroke(theme);
        let full_overlay_h = TAB_STRIP_HEIGHT + border + STAGE_SEAM_OVERLAP;

        let scroll = window.use_state(cx, |_, _| TabScroll::default());
        let titles = tab_titles(&self.chats, &self.open_tabs);
        let entries: Vec<TabAnim> = self.tab_motion.entries.clone();
        let size_specs: Vec<TabSizeSpec> = entries
            .iter()
            .map(|entry| {
                let is_active = match &entry.key {
                    TabKey::Chat(id) => {
                        !self.new_tab_pending && self.active_id.as_ref() == Some(id)
                    }
                    TabKey::Pending => self.new_tab_pending,
                };
                TabSizeSpec {
                    pinned: entry.pinned,
                    active: is_active,
                    presence: entry.presence_val.clamp(0.0, 1.0),
                }
            })
            .collect();
        let layout = compute_tab_widths(available_strip_w, &size_specs, fillet_pad);
        if !layout.overflowing {
            scroll.update(cx, |state, _| {
                if state.handle.offset().x != px(0.0) {
                    state.handle.set_offset(point(px(0.0), px(0.0)));
                }
            });
        }

        let mut strip = div()
            .relative()
            .flex()
            .min_w_0()
            .max_w(px(layout.strip_max_w))
            .items_end()
            .gap(px(TAB_GAP))
            .pr(px(fillet_pad))
            .h(px(full_overlay_h));

        let mut active_visual_index = None;

        // Track cumulative width of closing ghosts before `LEFTMOST_TAB` (plus
        // any gap from the stage's left edge when the sidebar is collapsed) so
        // `LEFTMOST_TAB` straightens its left fillet only when flush with the stage.
        let mut seen_live = false;
        let mut width_before_leftmost_tab = 0.0_f32;

        for (visual_idx, entry) in entries.iter().enumerate() {
            let p = entry.presence_val.clamp(0.0, 1.0);
            let active_p = entry.active_val.clamp(0.0, 1.0);
            let tab_w = layout.widths[visual_idx];
            let slot_w = layout.slot_widths[visual_idx];
            let is_animating_width = entry.presence.is_some() && p < 0.999;
            let fillet_scale = if is_animating_width {
                ((p - 0.3) / 0.7).clamp(0.0, 1.0)
            } else {
                1.0
            };

            let is_leftmost_tab = !entry.closing && !seen_live && visual_idx == LEFTMOST_TAB;
            let left_clearance = if is_leftmost_tab {
                stage_left_gap.max(0.0)
            } else if !seen_live {
                width_before_leftmost_tab + stage_left_gap.max(0.0)
            } else {
                TAB_FILLET_RADIUS
            };
            let left_fillet_r = TAB_FILLET_RADIUS
                * active_p
                * fillet_scale
                * (left_clearance / TAB_FILLET_RADIUS).clamp(0.0, 1.0);
            let right_fillet_r = TAB_FILLET_RADIUS * active_p * fillet_scale;

            let title = match &entry.key {
                TabKey::Pending => text.tab_new_chat().to_owned(),
                TabKey::Chat(_) if entry.closing => entry.title.clone(),
                TabKey::Chat(id) => titles
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| text.tab_new_chat().to_owned()),
            };
            let slide_y = (1.0 - p) * motion.travel(8.0, 3.0);

            if entry.closing {
                if !seen_live {
                    width_before_leftmost_tab += slot_w;
                }
                let ghost_bg = hover_mix(theme.sidebar, theme.surface_2, 0.48 * cf);
                let ghost_text = hover_mix(
                    hover_mix(theme.muted, theme.fg, 0.25 * cf),
                    theme.fg,
                    active_p,
                );
                let ghost_inner = div()
                    .relative()
                    .flex()
                    .items_end()
                    .w(px(tab_w))
                    .h(px(full_overlay_h))
                    .flex_shrink_0()
                    .when(active_p > 0.01, |el| {
                        el.child(render_folder_tab_silhouette(
                            with_alpha(theme.stage_top_bg(), active_p),
                            with_alpha(stroke, active_p),
                            border,
                            active_p,
                            left_fillet_r,
                            right_fillet_r,
                        ))
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .w_full()
                            .h(px(TAB_INACTIVE_HEIGHT))
                            .mb(px(tab_mb))
                            .pl(px(TAB_PAD_LEFT))
                            .pr(px(TAB_PAD_RIGHT))
                            .rounded(radius::MD)
                            .when(cf > 0.01 && active_p < 0.99, |el| {
                                el.border(px(STAGE_BORDER))
                                    .border_color(with_alpha(theme.line, cf * (1.0 - active_p)))
                            })
                            .bg(with_alpha(ghost_bg, 1.0 - active_p))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(typography::SM)
                                    .font_weight(if active_p > 0.5 {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(ghost_text)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .flex()
                                    .size(px(17.0))
                                    .items_center()
                                    .justify_center()
                                    .rounded(radius::SM)
                                    .flex_shrink_0()
                                    .child(
                                        svg()
                                            .path(if entry.pinned {
                                                "icons/pin.svg"
                                            } else {
                                                "icons/close.svg"
                                            })
                                            .size(px(9.5))
                                            .text_color(theme.muted),
                                    ),
                            ),
                    );
                strip = strip.child(
                    div()
                        .flex_shrink_0()
                        .overflow_hidden()
                        .w(px(slot_w))
                        .opacity(p)
                        .mt(px(slide_y))
                        .child(ghost_inner),
                );
                continue;
            }

            seen_live = true;
            let (is_active, chat_id_opt) = match &entry.key {
                TabKey::Chat(id) => (
                    !self.new_tab_pending && self.active_id.as_ref() == Some(id),
                    Some(id.clone()),
                ),
                TabKey::Pending => (self.new_tab_pending, None),
            };
            if is_active {
                active_visual_index = Some(visual_idx);
            }
            let is_pinned = entry.pinned && chat_id_opt.is_some();

            // Hover keys and element ids are id-based (not positional) so closing
            // a tab never transfers hover state to the neighbor that slides in.
            let (body_key, close_key, elem_id, close_elem_id) = match &chat_id_opt {
                Some(id) => (
                    format!("tab:body:{id}"),
                    format!("tab:close:{id}"),
                    format!("chat-tab-{id}"),
                    format!("chat-tab-close-{id}"),
                ),
                None => (
                    "tab:body:__pending".to_owned(),
                    "tab:close:__pending".to_owned(),
                    "chat-tab-new".to_owned(),
                    "chat-tab-new-close".to_owned(),
                ),
            };
            let hp_tab = self.hover_p(&body_key, HOVER_CONTROL, cx);
            let hp_close = self.hover_p(&close_key, HOVER_CONTROL, cx);
            let run = chat_id_opt
                .as_deref()
                .and_then(|id| self.generations.get(id));
            let has_draft = !is_active
                && chat_id_opt
                    .as_deref()
                    .is_some_and(|id| self.has_saved_tab_draft(Some(id)));
            let tab_tooltip = if let Some(run) = run {
                format!("{title} · {}", run.status.label(text))
            } else if has_draft {
                format!("{title} · {}", text.tab_has_draft())
            } else {
                title.clone()
            };
            let base_inactive_bg = hover_mix(theme.sidebar, theme.surface_2, 0.48 * cf);
            let inactive_bg =
                hover_mix(base_inactive_bg, theme.surface_2, hp_tab * (0.7 + 0.3 * cf));
            let base_muted = hover_mix(theme.muted, theme.fg, 0.25 * cf);
            let tab_text_color =
                hover_mix(hover_mix(base_muted, theme.fg, hp_tab), theme.fg, active_p);
            let body_key_hover = body_key.clone();
            let body_key_close = body_key.clone();
            let close_key_hover = close_key.clone();
            let chat_id_select = chat_id_opt.clone();
            let chat_id_mid = chat_id_opt.clone();
            let chat_id_right = chat_id_opt.clone();
            let chat_id_close = chat_id_opt.clone();

            let icon_only_pinned = is_pinned && tab_w < PINNED_ICON_ONLY_THRESHOLD;
            let hide_close_idle = !is_pinned && !is_active && tab_w < TAB_CLOSE_HIDE_THRESHOLD;
            let hovered = hp_tab > 0.05 || hp_close > 0.05;
            let show_close_overlay = hide_close_idle && hovered && run.is_none();
            let show_close_inline = !is_pinned && (!hide_close_idle || (hovered && run.is_some()));
            let compact_run = run.is_some() && tab_w < TAB_CLOSE_HIDE_THRESHOLD;
            let pad_left = if icon_only_pinned {
                6.0
            } else if tab_w < TAB_CLOSE_HIDE_THRESHOLD {
                8.0
            } else {
                TAB_PAD_LEFT
            };
            let pad_right = if icon_only_pinned || hide_close_idle {
                6.0
            } else {
                TAB_PAD_RIGHT
            };

            let action_btn = div()
                .id(ElementId::Name(close_elem_id.into()))
                .hint(
                    if is_pinned {
                        text.tab_menu_unpin()
                    } else {
                        text.close_tab()
                    },
                    cx,
                )
                .flex()
                .size(px(17.0))
                .items_center()
                .justify_center()
                .rounded(radius::SM)
                .flex_shrink_0()
                .cursor_pointer()
                .when(
                    hp_close > 0.01 || active_p > 0.5 || show_close_overlay,
                    |el| {
                        el.bg(with_alpha(
                            hover_mix(theme.surface, theme.line, hp_close * 0.8),
                            active_p
                                .max(hp_close)
                                .max(if show_close_overlay { 0.9 } else { 0.0 })
                                .clamp(0.0, 1.0),
                        ))
                    },
                )
                .when(cf > 0.01 && hp_close > 0.01, |el| {
                    el.border(px(1.0))
                        .border_color(with_alpha(theme.border_strong(), cf * hp_close))
                })
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    this.set_hover(&close_key_hover, *hovered, cx);
                    // Keep parent tab hover alive on entry only so leaving
                    // the close button doesn't dim the tab underneath.
                    if *hovered {
                        this.set_hover(&body_key_close, true, cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        match &chat_id_close {
                            Some(id) if is_pinned => this.toggle_pin_tab(id, cx),
                            Some(id) => this.close_tab(id, cx),
                            None => this.close_active_tab(cx),
                        }
                    }),
                )
                .child(
                    svg()
                        .path(if is_pinned {
                            "icons/pin.svg"
                        } else {
                            "icons/close.svg"
                        })
                        .size(px(if is_pinned { 10.5 } else { 9.5 }))
                        .text_color(if is_pinned {
                            hover_mix(theme.accent_ink, theme.fg, hp_close)
                        } else {
                            hover_mix(theme.muted, theme.fg, hp_close)
                        }),
                );

            let inner = div()
                .id(ElementId::Name(elem_id.into()))
                .hint_text(tab_tooltip, cx)
                .relative()
                .flex()
                .items_end()
                .w(px(tab_w))
                .h(px(full_overlay_h))
                .flex_shrink_0()
                .cursor_pointer()
                .when(active_p > 0.01, |el| {
                    el.child(render_folder_tab_silhouette(
                        with_alpha(theme.stage_top_bg(), active_p),
                        with_alpha(stroke, active_p),
                        border,
                        active_p,
                        left_fillet_r,
                        right_fillet_r,
                    ))
                })
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    this.set_hover(&body_key_hover, *hovered, cx);
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.tab_context_menu = None;
                        match &chat_id_select {
                            Some(id) => this.select_chat(id.clone(), cx),
                            None => {
                                this.pending_composer_focus = true;
                                cx.notify();
                            }
                        }
                    }),
                )
                // Middle-click closes unpinned tabs (browser parity).
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.tab_context_menu = None;
                        if is_pinned {
                            return;
                        }
                        match &chat_id_mid {
                            Some(id) => this.close_tab(id, cx),
                            None => this.close_active_tab(cx),
                        }
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        if this.has_blocking_modal() {
                            return;
                        }
                        this.details_open = false;
                        this.close_slash_palette();
                        this.prediction_ui.close();
                        let target = match &chat_id_right {
                            Some(id) => TabTarget::Chat(id.clone()),
                            None => TabTarget::Pending,
                        };
                        this.tab_context_menu = Some(TabContextMenu {
                            target,
                            anchor: ev.position,
                            opened_at: Instant::now(),
                        });
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .relative()
                        .flex()
                        .items_center()
                        .when(icon_only_pinned, |el| el.justify_center())
                        .gap(if compact_run {
                            spacing::XXS
                        } else if icon_only_pinned {
                            spacing::XS
                        } else {
                            spacing::SM
                        })
                        .w_full()
                        .h(px(TAB_INACTIVE_HEIGHT))
                        .mb(px(tab_mb))
                        .pl(if compact_run {
                            spacing::XS
                        } else {
                            px(pad_left)
                        })
                        .pr(if compact_run {
                            spacing::XS
                        } else {
                            px(pad_right)
                        })
                        .rounded(radius::MD)
                        .when(cf > 0.01 && active_p < 0.99, |el| {
                            el.border(px(STAGE_BORDER)).border_color(with_alpha(
                                hover_mix(theme.line, theme.border_strong(), hp_tab),
                                cf * (1.0 - active_p),
                            ))
                        })
                        .when(active_p < 0.99, |el| {
                            el.bg(with_alpha(inactive_bg, 1.0 - active_p))
                        })
                        .when(run.is_none() && has_draft, |el| {
                            el.child(
                                div()
                                    .size(px(5.0))
                                    .flex_shrink_0()
                                    .rounded(px(1.5))
                                    .bg(with_alpha(theme.accent, 0.72)),
                            )
                        })
                        .when(!icon_only_pinned, |el| {
                            el.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(typography::SM)
                                    .font_weight(if is_active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(tab_text_color)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(title),
                            )
                        })
                        .when_some(run, |el, run| {
                            el.child(run.tab_marker.element(self, theme.fg, cx))
                        })
                        .when(is_pinned || show_close_inline || show_close_overlay, |el| {
                            if show_close_overlay {
                                el.child(
                                    div()
                                        .absolute()
                                        .right(px(4.0))
                                        .top(px(4.5))
                                        .child(action_btn),
                                )
                            } else {
                                el.child(action_btn)
                            }
                        }),
                );

            let wrapped = div()
                .flex_shrink_0()
                .w(px(slot_w))
                .when(is_animating_width, |el| el.overflow_hidden().opacity(p))
                .mt(px(slide_y))
                .child(inner);
            strip = strip.child(wrapped);
        }

        if let Some(index) = active_visual_index {
            scroll.update(cx, |state, _| {
                state.reveal(
                    index,
                    self.active_id.as_deref(),
                    window.viewport_size().width,
                    self.sidebar_anim,
                );
            });
        }

        let handle = scroll.read(cx).handle.clone();
        let accent = with_alpha(theme.accent, 0.85 + 0.15 * cf);
        let underline_h = 2.0 + 0.5 * cf;
        let strip = strip
            .id("tab-strip")
            .when(layout.overflowing, |el| el.overflow_x_scroll())
            .track_scroll(&handle)
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        if let Some((left, width)) = selection_span(&entries, &handle) {
                            let mark = Bounds::new(
                                point(left, bounds.top()),
                                size(width, px(underline_h)),
                            );
                            window.paint_quad(fill(mark, accent).corner_radii(px(1.0)));
                        }
                    },
                )
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(STAGE_SEAM_OVERLAP + border + 1.5))
                .h(px(underline_h)),
            );

        // Keep "+" outside the scroll viewport so it is always reachable.
        let hp_plus = self.hover_p("tab:plus", HOVER_CONTROL, cx);
        let plus_base_bg = hover_mix(theme.sidebar, theme.surface_2, 0.48 * cf);
        div()
            .flex()
            .flex_initial()
            .min_w_0()
            .max_w(px(available_strip_w.max(0.0)))
            .items_end()
            .h(px(full_overlay_h))
            .opacity(strip_p)
            .child(strip)
            .child(
                div()
                    .id("tab-strip-plus")
                    .hint(text.new_chat_hint(), cx)
                    .flex()
                    .flex_shrink_0()
                    .size(px(TAB_INACTIVE_HEIGHT))
                    .ml(px(-fillet_pad + TAB_GAP))
                    .mb(px(tab_mb))
                    .items_center()
                    .justify_center()
                    .rounded(radius::MD)
                    .cursor_pointer()
                    .when(cf > 0.01, |el| {
                        el.border(px(STAGE_BORDER)).border_color(with_alpha(
                            hover_mix(theme.line, theme.border_strong(), hp_plus),
                            cf,
                        ))
                    })
                    .bg(hover_mix(
                        plus_base_bg,
                        theme.surface_2,
                        hp_plus * (0.7 + 0.3 * cf),
                    ))
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        this.set_hover("tab:plus", *hovered, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.new_chat(cx);
                        }),
                    )
                    .child(
                        svg()
                            .path("icons/plus.svg")
                            .size(px(12.0))
                            .text_color(hover_mix(
                                hover_mix(theme.muted, theme.fg, 0.2 * cf),
                                theme.accent,
                                hp_plus,
                            )),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ChromeSelection, NORMAL_TAB_MAX_W, NORMAL_TAB_MIN_W, PINNED_TAB_MAX_W, PINNED_TAB_MIN_W,
        STAGE_BORDER, STAGE_RADIUS, TabKey, TabMotion, TabSizeSpec, TabSnapshot,
        compute_tab_widths, cycle_target, snap_stroke_px, tab_titles,
    };
    use crate::models::{Conversation, MotionMode};
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    fn chat(id: &str, title: &str) -> Arc<Conversation> {
        Arc::new(Conversation {
            id: id.into(),
            title: title.into(),
            messages: Vec::new(),
            created_at: 0,
            updated_at: 0,
            skill: None,
            compaction: None,
            goal: None,
            prediction_usage: Vec::new(),
            pinned: false,
            folder: None,
            tags: Vec::new(),
            forked_from: None,
            model_pick: None,
            auto_approve: None,
            unloaded_meta: None,
        })
    }

    #[test]
    fn chrome_selection_retargets_quick_switches_without_replaying_on_mode_changes() {
        let mut selection = ChromeSelection::default();
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        assert!(!selection.advance(Some("first"), false, MotionMode::Full, start));
        assert!(selection.advance(Some("second"), false, MotionMode::Full, at(1)));
        assert!(selection.advance(Some("first"), false, MotionMode::Full, at(200)));
        assert!(selection.advance(Some("first"), false, MotionMode::Full, at(390)));
        assert!(!selection.advance(Some("first"), false, MotionMode::None, at(400)));
        assert!(!selection.advance(Some("second"), false, MotionMode::None, at(401)));
        assert!(!selection.advance(Some("second"), false, MotionMode::Full, at(410)));
        assert!(selection.advance(None, true, MotionMode::Full, at(411)));
        assert!(!selection.advance(None, false, MotionMode::Full, at(420)));
    }

    #[test]
    fn pending_tab_wraps_forward_and_closes_or_cycles_back_to_its_neighbor() {
        let tabs = ["first".to_owned(), "last".to_owned()];
        assert_eq!(cycle_target(&tabs, None, false), Some("first"));
        assert_eq!(cycle_target(&tabs, None, true), Some("last"));
        for backward in [false, true] {
            assert_eq!(cycle_target(&tabs[..1], None, backward), Some("first"));
            assert_eq!(cycle_target(&[], None, backward), None);
        }
    }

    #[test]
    fn saved_tab_cycle_wraps_without_creating_a_pending_tab() {
        let tabs = ["first".to_owned(), "middle".to_owned(), "last".to_owned()];
        assert_eq!(cycle_target(&tabs, Some("first"), true), Some("last"));
        assert_eq!(cycle_target(&tabs, Some("last"), false), Some("first"));
        assert_eq!(cycle_target(&tabs, Some("middle"), true), Some("first"));
        assert_eq!(cycle_target(&tabs[..1], Some("first"), false), None);
    }

    #[test]
    fn title_index_preserves_first_duplicate_and_ignores_missing_tabs() {
        let chats = vec![
            chat("duplicate", "first"),
            chat("duplicate", "second"),
            chat("other", "Other"),
        ];
        let tabs = vec!["duplicate".into(), "other".into(), "missing".into()];
        let titles = tab_titles(&chats, &tabs);
        assert_eq!(titles.len(), 2);
        assert_eq!(titles.get("duplicate").map(String::as_str), Some("first"));
        assert_eq!(titles.get("other").map(String::as_str), Some("Other"));
        assert!(!titles.contains_key("missing"));
    }

    #[test]
    fn tab_motion_animates_open_close_and_flattens_stage_corner_for_first_tab() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut titles = HashMap::new();
        titles.insert("a".to_owned(), "Alpha".to_owned());
        titles.insert("b".to_owned(), "Beta".to_owned());

        let mut m = TabMotion::new(&[], &[], false, None);
        assert_eq!(m.strip_visibility(), 0.0);
        assert_eq!(m.stage_tl_radius(), STAGE_RADIUS);

        // Open first tab: strip expands and top-left corner flattens toward 0.
        let snap_a = TabSnapshot {
            open_tabs: &["a".into()],
            pinned_tabs: &[],
            pending: false,
            active_id: Some("a"),
            titles: &titles,
            pending_title: "New",
        };
        assert!(m.advance(&snap_a, MotionMode::Full, start));
        assert!(m.advance(&snap_a, MotionMode::Full, at(100)));
        assert!(m.strip_visibility() > 0.0 && m.strip_visibility() < 1.0);
        assert!(m.stage_tl_radius() > 0.0 && m.stage_tl_radius() < STAGE_RADIUS);

        assert!(!m.advance(&snap_a, MotionMode::Full, at(500)));
        assert!((m.strip_visibility() - 1.0).abs() < 0.01);
        assert!(m.stage_tl_radius() < 0.01);
        assert!((m.stage_tl_radius_with_sidebar(0.0) - STAGE_RADIUS).abs() < 0.01);

        // Open second tab and activate it: stage top-left rounds back toward STAGE_RADIUS.
        let snap_ab = TabSnapshot {
            open_tabs: &["a".into(), "b".into()],
            pinned_tabs: &[],
            pending: false,
            active_id: Some("b"),
            titles: &titles,
            pending_title: "New",
        };
        assert!(m.advance(&snap_ab, MotionMode::Full, at(520)));
        assert!(!m.advance(&snap_ab, MotionMode::Full, at(900)));
        assert!((m.stage_tl_radius() - STAGE_RADIUS).abs() < 0.01);

        // Close first tab: becomes a closing ghost while remaining in place briefly.
        let snap_b = TabSnapshot {
            open_tabs: &["b".into()],
            pinned_tabs: &[],
            pending: false,
            active_id: Some("b"),
            titles: &titles,
            pending_title: "New",
        };
        assert!(m.advance(&snap_b, MotionMode::Full, at(920)));
        assert_eq!(m.entries.len(), 2);
        assert!(m.entries[0].closing);
        assert_eq!(m.entries[0].title, "Alpha");
        assert!(!m.advance(&snap_b, MotionMode::Full, at(1400)));
        assert_eq!(m.entries.len(), 1);
        assert!(m.stage_tl_radius() < 0.01);

        // MotionMode::None snaps immediately with no ghosts.
        let snap_empty = TabSnapshot {
            open_tabs: &[],
            pinned_tabs: &[],
            pending: false,
            active_id: None,
            titles: &titles,
            pending_title: "New",
        };
        assert!(!m.advance(&snap_empty, MotionMode::None, at(1410)));
        assert!(!m.is_visible());
        assert_eq!(m.strip_visibility(), 0.0);
        assert!((m.stage_tl_radius() - STAGE_RADIUS).abs() < 0.01);
    }

    #[test]
    fn tab_motion_promotes_pending_tab_into_saved_chat_without_ghost() {
        let start = Instant::now();
        let mut titles = HashMap::new();
        titles.insert("saved".to_owned(), "Hello".to_owned());

        let mut m = TabMotion::new(&[], &[], true, None);
        assert_eq!(m.entries.len(), 1);
        assert!(!m.advance(
            &TabSnapshot {
                open_tabs: &["saved".into()],
                pinned_tabs: &[],
                pending: false,
                active_id: Some("saved"),
                titles: &titles,
                pending_title: "New",
            },
            MotionMode::Full,
            start,
        ));
        assert_eq!(m.entries.len(), 1);
        assert!(!m.entries[0].closing);
        assert!((m.strip_visibility() - 1.0).abs() < 0.01);
    }

    #[test]
    fn tab_motion_reorders_live_entries_on_pin_toggle() {
        let start = Instant::now();
        let mut titles = HashMap::new();
        titles.insert("a".to_owned(), "Alpha".to_owned());
        titles.insert("b".to_owned(), "Beta".to_owned());

        let mut m = TabMotion::new(&["a".into(), "b".into()], &[], false, Some("a"));
        m.advance(
            &TabSnapshot {
                open_tabs: &["b".into(), "a".into()],
                pinned_tabs: &["b".into()],
                pending: false,
                active_id: Some("a"),
                titles: &titles,
                pending_title: "New",
            },
            MotionMode::Full,
            start,
        );
        assert_eq!(m.entries.len(), 2);
        assert_eq!(m.entries[0].key, TabKey::Chat("b".into()));
        assert!(m.entries[0].pinned);
        assert_eq!(m.entries[1].key, TabKey::Chat("a".into()));
        assert!(!m.entries[1].pinned);
    }

    #[test]
    fn compute_tab_widths_shrinks_like_chrome_before_overflowing() {
        let spec = |pinned, active| TabSizeSpec {
            pinned,
            active,
            presence: 1.0,
        };
        // Plenty of room: full max widths, no overflow.
        let roomy = compute_tab_widths(
            800.0,
            &[spec(true, false), spec(false, true), spec(false, false)],
            10.0,
        );
        assert!(!roomy.overflowing);
        assert_eq!(roomy.widths[0], PINNED_TAB_MAX_W);
        assert_eq!(roomy.widths[1], NORMAL_TAB_MAX_W);
        assert_eq!(roomy.widths[2], NORMAL_TAB_MAX_W);

        // Tight room: unpinned tabs shrink, active stays wider than inactive, pinned stays max.
        let tight = compute_tab_widths(
            420.0,
            &[
                spec(true, false),
                spec(false, true),
                spec(false, false),
                spec(false, false),
                spec(false, false),
            ],
            10.0,
        );
        assert!(!tight.overflowing);
        assert_eq!(tight.widths[0], PINNED_TAB_MAX_W);
        assert!(tight.widths[1] >= tight.widths[2]);
        assert!(tight.widths[2] >= NORMAL_TAB_MIN_W);

        // Extreme crowding: hits min widths and enables overflow scrolling.
        let crowded = compute_tab_widths(
            200.0,
            &[
                spec(true, false),
                spec(false, false),
                spec(false, false),
                spec(false, true),
                spec(false, false),
            ],
            10.0,
        );
        assert!(crowded.overflowing);
        assert_eq!(crowded.widths[0], PINNED_TAB_MIN_W);
        assert_eq!(crowded.widths[1], NORMAL_TAB_MIN_W);
    }

    #[test]
    fn folder_tab_stroke_matches_gpui_device_pixel_snapping() {
        for (scale, expected_dp) in [(1.0, 1.0), (1.25, 2.0), (1.5, 2.0), (1.75, 3.0), (2.0, 3.0)] {
            let dp = snap_stroke_px(STAGE_BORDER, scale) * scale;
            assert!(
                (dp - expected_dp).abs() < 0.001,
                "scale {scale}: expected {expected_dp}dp, got {dp}dp"
            );
        }
    }
}
