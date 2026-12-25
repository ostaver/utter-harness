use crate::models::{Conversation, MotionMode};
use crate::theme::radius;
use crate::theme::{hover_mix, with_alpha};
use crate::ui::animations::{HOVER_CONTROL, MotionCue, MotionTrack};
use crate::ui::app::UtterApp;
use crate::ui::tooltip::ControlHint;
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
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
const TAB_ESTIMATE_WIDTH: f32 = 132.0;
const BEZIER_CIRCLE_K: f32 = 0.552_284_8;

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
    /// Cached title so closing ghosts retain their label after removal.
    title: String,
    presence: Option<(MotionTrack, MotionCue)>,
    presence_val: f32,
    active: Option<(MotionTrack, MotionCue)>,
    active_val: f32,
    width: Rc<Cell<f32>>,
}

impl TabAnim {
    fn settled(key: TabKey, active: bool) -> Self {
        Self {
            key,
            closing: false,
            title: String::new(),
            presence: None,
            presence_val: 1.0,
            active: None,
            active_val: if active { 1.0 } else { 0.0 },
            width: Rc::new(Cell::new(0.0)),
        }
    }

    fn measured_width(&self) -> f32 {
        let w = self.width.get();
        if w > 1.0 { w } else { TAB_ESTIMATE_WIDTH }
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
    pub(super) pending: bool,
    pub(super) active_id: Option<&'a str>,
    pub(super) titles: &'a HashMap<String, String>,
    pub(super) pending_title: &'a str,
}

impl TabMotion {
    /// Initializes already-persisted tabs at rest so startup does not replay an entrance.
    pub(super) fn new(open_tabs: &[String], pending: bool, active_id: Option<&str>) -> Self {
        let mut motion = Self::default();
        motion.settle(open_tabs, pending, active_id);
        motion
    }

    pub(super) fn settle(&mut self, open_tabs: &[String], pending: bool, active_id: Option<&str>) {
        self.entries.clear();
        for id in open_tabs {
            let is_active = !pending && active_id == Some(id.as_str());
            self.entries
                .push(TabAnim::settled(TabKey::Chat(id.clone()), is_active));
        }
        if pending {
            self.entries.push(TabAnim::settled(TabKey::Pending, true));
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
            pending,
            active_id,
            titles,
            pending_title,
        } = *snap;
        if !mode.animated() {
            self.settle(open_tabs, pending, active_id);
            return false;
        }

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

        // Insert newly opened live tabs in their logical position while keeping
        // any closing ghosts between the same neighbors.
        let mut live_pos = 0usize;
        for key in &live_keys {
            if let Some(existing_idx) = self.entries.iter().position(|e| &e.key == key) {
                live_pos = existing_idx + 1;
                continue;
            }
            let is_active = match key {
                TabKey::Chat(id) => !pending && active_id == Some(id.as_str()),
                TabKey::Pending => pending,
            };
            let title = match key {
                TabKey::Chat(id) => titles
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| pending_title.to_owned()),
                TabKey::Pending => pending_title.to_owned(),
            };
            let cue = MotionCue::TabEnter;
            let entry = TabAnim {
                key: key.clone(),
                closing: false,
                title,
                presence: Some((MotionTrack::retarget(None, 0.0, 1.0, now, mode, cue), cue)),
                presence_val: 0.0,
                active: None,
                active_val: if is_active { 1.0 } else { 0.0 },
                width: Rc::new(Cell::new(0.0)),
            };
            let insert_at = live_pos.min(self.entries.len());
            self.entries.insert(insert_at, entry);
            live_pos = insert_at + 1;
        }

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

    /// Horizontal folder-tab strip embedded in the titlebar row above the main
    /// stage. Hidden while no tabs are open (and no exit animation is running).
    /// Closing tabs render as paint-only ghosts while their width collapses smoothly.
    pub fn render_tab_strip(
        &mut self,
        stage_left_gap: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !self.tab_motion.is_visible() {
            return div().into_any_element();
        }

        let text = self.settings.language;
        let theme = self.theme();
        let motion = self.settings.motion;
        let strip_p = self.tab_motion.strip_visibility();
        let border = stage_border(theme.contrast_factor);
        let fillet_pad = tab_fillet_pad(border);
        let tab_mb = TAB_INACTIVE_MB + border + STAGE_SEAM_OVERLAP;
        let stroke = theme.hairline();
        let full_overlay_h = TAB_STRIP_HEIGHT + border + STAGE_SEAM_OVERLAP;

        let scroll = window.use_state(cx, |_, _| TabScroll::default());
        let mut strip = div()
            .relative()
            .flex()
            .min_w_0()
            .items_end()
            .gap(px(TAB_GAP))
            .pr(px(fillet_pad))
            .h(px(full_overlay_h));

        let titles = tab_titles(&self.chats, &self.open_tabs);
        let mut active_visual_index = None;

        // Track cumulative width of closing ghosts before `LEFTMOST_TAB` (plus
        // any gap from the stage's left edge when the sidebar is collapsed) so
        // `LEFTMOST_TAB` straightens its left fillet only when flush with the stage.
        let mut seen_live = false;
        let mut width_before_leftmost_tab = 0.0_f32;
        let entries: Vec<TabAnim> = self.tab_motion.entries.clone();

        for (visual_idx, entry) in entries.iter().enumerate() {
            let p = entry.presence_val.clamp(0.0, 1.0);
            let active_p = entry.active_val.clamp(0.0, 1.0);
            let is_animating_width = entry.presence.is_some() && p < 0.999;
            let width_cell = entry.width.clone();
            let measured_w = entry.measured_width();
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
                    width_before_leftmost_tab += measured_w * p;
                }
                let ghost_inner = div()
                    .relative()
                    .flex()
                    .items_end()
                    .h(px(full_overlay_h))
                    .flex_shrink_0()
                    .when(active_p > 0.01, |el| {
                        el.child(render_folder_tab_silhouette(
                            with_alpha(theme.bg, active_p),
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
                            .gap(px(6.0))
                            .h(px(TAB_INACTIVE_HEIGHT))
                            .mb(px(tab_mb))
                            .pl(px(TAB_PAD_LEFT))
                            .pr(px(TAB_PAD_RIGHT))
                            .rounded(radius::MD)
                            .bg(with_alpha(theme.sidebar, 1.0 - active_p))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(if active_p > 0.5 {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(hover_mix(theme.muted, theme.fg, active_p))
                                    .max_w(px(150.0))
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
                                            .path("icons/close.svg")
                                            .size(px(9.5))
                                            .text_color(theme.muted),
                                    ),
                            ),
                    );
                strip = strip.child(
                    div()
                        .flex_shrink_0()
                        .overflow_hidden()
                        .w(px(measured_w * p))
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
            let is_generating = chat_id_opt
                .as_deref()
                .is_some_and(|id| self.is_generating(id));
            let inactive_bg = hover_mix(theme.sidebar, theme.surface_2, hp_tab * 0.7);
            let tab_text_color =
                hover_mix(hover_mix(theme.muted, theme.fg, hp_tab), theme.fg, active_p);
            let body_key_hover = body_key.clone();
            let body_key_close = body_key.clone();
            let close_key_hover = close_key.clone();
            let chat_id_select = chat_id_opt.clone();
            let chat_id_mid = chat_id_opt.clone();
            let chat_id_close = chat_id_opt.clone();

            let inner = div()
                .id(ElementId::Name(elem_id.into()))
                .relative()
                .flex()
                .items_end()
                .h(px(full_overlay_h))
                .flex_shrink_0()
                .cursor_pointer()
                .when(active_p > 0.01, |el| {
                    el.child(render_folder_tab_silhouette(
                        with_alpha(theme.bg, active_p),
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
                        match &chat_id_select {
                            Some(id) => this.select_chat(id.clone(), cx),
                            None => {
                                this.pending_composer_focus = true;
                                cx.notify();
                            }
                        }
                    }),
                )
                // Middle-click closes the tab (browser parity).
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        match &chat_id_mid {
                            Some(id) => this.close_tab(id, cx),
                            None => this.close_active_tab(cx),
                        }
                    }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .h(px(TAB_INACTIVE_HEIGHT))
                        .mb(px(tab_mb))
                        .pl(px(TAB_PAD_LEFT))
                        .pr(px(TAB_PAD_RIGHT))
                        .rounded(radius::MD)
                        .when(active_p < 0.99, |el| {
                            el.bg(with_alpha(inactive_bg, 1.0 - active_p))
                        })
                        .when(is_generating, |el| {
                            el.child(
                                div()
                                    .size(px(6.0))
                                    .flex_shrink_0()
                                    .rounded_full()
                                    .bg(theme.accent),
                            )
                        })
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(if is_active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(tab_text_color)
                                .max_w(px(150.0))
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(title),
                        )
                        .child(
                            div()
                                .id(ElementId::Name(close_elem_id.into()))
                                .hint(text.close_tab(), cx)
                                .flex()
                                .size(px(17.0))
                                .items_center()
                                .justify_center()
                                .rounded(radius::SM)
                                .flex_shrink_0()
                                .cursor_pointer()
                                .when(hp_close > 0.01 || active_p > 0.5, |el| {
                                    el.bg(with_alpha(
                                        hover_mix(theme.surface, theme.line, hp_close * 0.8),
                                        active_p.max(hp_close).clamp(0.0, 1.0),
                                    ))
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
                                            Some(id) => this.close_tab(id, cx),
                                            None => this.close_active_tab(cx),
                                        }
                                    }),
                                )
                                .child(
                                    svg()
                                        .path("icons/close.svg")
                                        .size(px(9.5))
                                        .text_color(hover_mix(theme.muted, theme.fg, hp_close)),
                                ),
                        ),
                );

            let wrapped = div()
                .flex_shrink_0()
                .when(is_animating_width, |el| {
                    el.overflow_hidden().w(px(measured_w * p)).opacity(p)
                })
                .mt(px(slide_y))
                .on_children_prepainted(move |bounds, _, _| {
                    if let Some(child_bounds) = bounds.first() {
                        let w: f32 = child_bounds.size.width.into();
                        if w > 1.0 {
                            width_cell.set(w);
                        }
                    }
                })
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
        let accent = with_alpha(theme.accent, 0.85);
        let strip = strip
            .id("tab-strip")
            .overflow_x_scroll()
            .track_scroll(&handle)
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        if let Some((left, width)) = selection_span(&entries, &handle) {
                            let mark = Bounds::new(point(left, bounds.top()), size(width, px(2.0)));
                            window.paint_quad(fill(mark, accent).corner_radii(px(1.0)));
                        }
                    },
                )
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(STAGE_SEAM_OVERLAP + border + 1.5))
                .h(px(2.0)),
            );

        // Keep "+" outside the scroll viewport so it is always reachable.
        let hp_plus = self.hover_p("tab:plus", HOVER_CONTROL, cx);
        div()
            .flex()
            .flex_initial()
            .min_w_0()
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
                    .bg(hover_mix(theme.sidebar, theme.surface_2, hp_plus * 0.7))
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
                            .text_color(hover_mix(theme.muted, theme.accent, hp_plus)),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ChromeSelection, STAGE_BORDER, STAGE_RADIUS, TabMotion, TabSnapshot, cycle_target,
        snap_stroke_px, tab_titles,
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

        let mut m = TabMotion::new(&[], false, None);
        assert_eq!(m.strip_visibility(), 0.0);
        assert_eq!(m.stage_tl_radius(), STAGE_RADIUS);

        // Open first tab: strip expands and top-left corner flattens toward 0.
        let snap_a = TabSnapshot {
            open_tabs: &["a".into()],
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

        let mut m = TabMotion::new(&[], true, None);
        assert_eq!(m.entries.len(), 1);
        assert!(!m.advance(
            &TabSnapshot {
                open_tabs: &["saved".into()],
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
