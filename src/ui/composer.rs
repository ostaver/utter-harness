use crate::app_text::Language;
use crate::assets::FONT_MONO;
use crate::commands::{
    SLASH_COMMANDS, SlashCommandDef, SlashCommandId, SlashCommandKind, match_slash_menu,
};
use crate::goal::Status as GoalStatus;
use crate::models::MotionMode;
use crate::theme::radius;
use crate::theme::{
    ease_crossfade, ease_glide, ease_spring, hover_mix, mix_shadows, reveal, with_alpha,
};
use crate::ui::animations::{
    HOVER_CONTROL, HOVER_ICON, MotionCue, MotionTrack, render_ostaver_wordmark, render_star_border,
    render_star_border_pulse,
};
use crate::ui::app::UtterApp;
use crate::ui::icons::Icon;
use crate::ui::tooltip::ControlHint;
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::{cell::Cell, rc::Rc, time::Instant};

mod prediction;
pub(super) use prediction::PredictionUi;
mod stagger;

#[derive(Clone, Copy)]
enum ToolbarPill {
    Attach,
    Slash,
}

#[derive(Default)]
struct PillTrack {
    selection: f32,
    pressed_at: Option<Instant>,
}

#[derive(Default)]
pub(super) struct ComposerMotion {
    pills: [PillTrack; 2],
}

const SLASH_COUNT: usize = SLASH_COMMANDS.len();
const ALL_SLASH_ROWS: u64 = (1 << SLASH_COUNT) - 1;
const DEFAULT_SLASH_ROW_HEIGHT: Pixels = px(58.0);
const _: () = assert!(SLASH_COUNT > 0 && SLASH_COUNT < 64);

/// `matches` alone owns interaction. Closing and filtered-out rows only paint.
#[derive(Default)]
pub(super) struct SlashPalette {
    matches: u64,
    closing: u64,
    selected: usize,
    panel: Option<(MotionTrack, MotionCue)>,
    cascade: Option<(Instant, u64)>,
    rows: [Option<MotionTrack>; SLASH_COUNT],
    scroll: ScrollHandle,
    heights: Rc<Cell<[Pixels; SLASH_COUNT]>>,
    reveal_selection: bool,
}

fn slash_match_mask(query: &str) -> u64 {
    match_slash_menu(query).map_or(0, |(_, found)| {
        SLASH_COMMANDS.iter().enumerate().fold(0, |mask, (i, cmd)| {
            if found.iter().any(|candidate| candidate.id == cmd.id) {
                mask | (1 << i)
            } else {
                mask
            }
        })
    })
}

impl SlashPalette {
    pub(super) fn is_open(&self) -> bool {
        self.matches != 0
    }

    fn is_visible(&self) -> bool {
        self.is_open() || self.closing != 0
    }

    pub(super) fn selected(&self) -> Option<SlashCommandDef> {
        self.is_open().then(|| SLASH_COMMANDS[self.selected])
    }

    pub(super) fn update_query(&mut self, value: &str, mode: MotionMode) {
        self.set_matches(slash_match_mask(value), mode, Instant::now());
    }

    fn toggle(&mut self, value: &str, mode: MotionMode) -> bool {
        let next = if self.is_open() {
            0
        } else {
            match slash_match_mask(value) {
                0 => ALL_SLASH_ROWS,
                found => found,
            }
        };
        self.set_matches(next, mode, Instant::now());
        self.is_open()
    }

    pub(super) fn close(&mut self, mode: MotionMode) {
        self.set_matches(0, mode, Instant::now());
    }

    fn set_matches(&mut self, next: u64, mode: MotionMode, now: Instant) {
        let previous = self.matches;
        if next == previous {
            return;
        }
        let old_alpha = self.panel_alpha(now, mode);
        if next == 0 {
            self.matches = 0;
            if mode.animated() && old_alpha > 0.0 {
                self.closing = previous;
                let cue = MotionCue::SlashExit;
                self.panel = Some((
                    MotionTrack::retarget(None, old_alpha, 0.0, now, mode, cue),
                    cue,
                ));
            } else {
                self.settle();
            }
            return;
        }

        if previous == 0 {
            let reopening = self.closing != 0 && old_alpha > 0.0;
            if mode.animated() {
                let cue = MotionCue::SlashPanel;
                let from = if reopening { old_alpha } else { 0.0 };
                self.panel = Some((MotionTrack::retarget(None, from, 1.0, now, mode, cue), cue));
            }
            if reopening {
                self.filter_rows(self.closing, next, mode, now);
            } else {
                self.rows.fill(None);
                self.cascade = mode.expressive().then_some((now, next));
                self.scroll.set_offset(point(px(0.0), px(0.0)));
            }
        } else {
            let mut effective_previous = previous;
            if let Some((cascade_at, cascade_mask)) = self.cascade.take()
                && mode.animated()
            {
                let age = now.saturating_duration_since(cascade_at).as_secs_f32();
                let count = cascade_mask.count_ones() as usize;
                let mut rank_idx = 0usize;
                for (i, track) in self.rows.iter_mut().enumerate() {
                    let bit = 1 << i;
                    if cascade_mask & bit != 0 {
                        let (alpha, _) = slash_row_reveal(mode, age, rank_idx, count);
                        rank_idx += 1;
                        if alpha <= 0.0 {
                            effective_previous &= !bit;
                        } else if alpha < 1.0 {
                            let target = if next & bit != 0 { 1.0 } else { 0.0 };
                            *track = Some(MotionTrack::retarget(
                                None,
                                alpha,
                                target,
                                now,
                                mode,
                                MotionCue::SlashFilter,
                            ));
                        }
                    }
                }
            }
            self.filter_rows(effective_previous, next, mode, now);
        }
        self.closing = 0;
        self.matches = next;
        if previous == 0 || next & (1 << self.selected) == 0 {
            self.selected = next.trailing_zeros() as usize;
        }
        self.reveal_selection = true;
    }

    fn filter_rows(&mut self, previous: u64, next: u64, mode: MotionMode, now: Instant) {
        if !mode.animated() {
            return;
        }
        for (i, track) in self.rows.iter_mut().enumerate() {
            let bit = 1 << i;
            if (previous ^ next) & bit != 0 {
                *track = Some(MotionTrack::retarget(
                    *track,
                    if previous & bit != 0 { 1.0 } else { 0.0 },
                    if next & bit != 0 { 1.0 } else { 0.0 },
                    now,
                    mode,
                    MotionCue::SlashFilter,
                ));
            }
        }
    }

    pub(super) fn move_selection(&mut self, backwards: bool) {
        let next = if backwards {
            (0..self.selected)
                .rev()
                .find(|i| self.matches & (1 << i) != 0)
                .or_else(|| {
                    (self.selected + 1..SLASH_COUNT)
                        .rev()
                        .find(|i| self.matches & (1 << i) != 0)
                })
        } else {
            (self.selected + 1..SLASH_COUNT)
                .find(|i| self.matches & (1 << i) != 0)
                .or_else(|| (0..self.selected).find(|i| self.matches & (1 << i) != 0))
        };
        if let Some(i) = next {
            self.selected = i;
            self.reveal_selection = true;
        }
    }

    fn select_row(&mut self, i: usize) -> bool {
        if self.matches & (1 << i) == 0 {
            return false;
        }
        self.selected = i;
        true
    }

    fn mask(&self) -> u64 {
        self.rows
            .iter()
            .enumerate()
            .fold(self.matches | self.closing, |mask, (i, track)| {
                mask | (u64::from(track.is_some()) << i)
            })
    }

    fn panel_alpha(&self, now: Instant, mode: MotionMode) -> f32 {
        self.panel
            .map_or(if self.is_open() { 1.0 } else { 0.0 }, |(track, cue)| {
                track.sample(now, mode, cue)
            })
    }

    fn row_presence(&self, i: usize, now: Instant, mode: MotionMode) -> Option<f32> {
        self.rows[i].map(|track| track.sample(now, mode, MotionCue::SlashFilter))
    }

    pub(super) fn settle(&mut self) {
        self.closing = 0;
        self.panel = None;
        self.cascade = None;
        self.rows.fill(None);
    }

    pub(super) fn advance(&mut self, now: Instant, mode: MotionMode) -> bool {
        if self
            .panel
            .is_some_and(|(track, cue)| !track.running(now, mode, cue))
        {
            self.panel = None;
            self.closing = 0;
        }
        if !self.is_open() && self.closing == 0 {
            self.settle();
            return false;
        }
        if self.cascade.is_some_and(|(at, mask)| {
            let age = now.saturating_duration_since(at);
            !mode.expressive()
                || (age.as_secs_f32() >= slash_duration(mode)
                    && (mask != ALL_SLASH_ROWS || age >= *stagger::DURATION))
        }) {
            self.cascade = None;
        }
        self.rows.iter_mut().for_each(|track| {
            if track.is_some_and(|t| !t.running(now, mode, MotionCue::SlashFilter)) {
                *track = None;
            }
        });
        if self.is_open() && std::mem::take(&mut self.reveal_selection) {
            let before_selected = (1 << self.selected) - 1;
            let index = (self.mask() & before_selected).count_ones() as usize;
            self.scroll.scroll_to_item(index);
        }
        self.panel.is_some() || self.cascade.is_some() || self.rows.iter().any(Option::is_some)
    }
}

const SLASH_ROW_LEAD: f32 = 0.045;
const SLASH_STAGGER_STEPS: usize = 5;
const PILL_HOVER_IN: f32 = 0.36;

fn slash_duration(mode: MotionMode) -> f32 {
    mode.duration(MotionCue::SlashPanel).max(
        mode.travel(SLASH_ROW_LEAD, 0.0)
            + mode.stagger(SLASH_COMMANDS.len().saturating_sub(1), SLASH_STAGGER_STEPS)
            + mode.duration(MotionCue::SlashRow),
    )
}

fn slash_row_reveal(mode: MotionMode, age: f32, index: usize, count: usize) -> (f32, f32) {
    // Launch the row nearest the composer first, then carry the motion upward.
    let rank = count.saturating_sub(index + 1);
    mode.reveal(
        MotionCue::SlashRow,
        age - SLASH_ROW_LEAD - mode.stagger(rank, SLASH_STAGGER_STEPS),
    )
}

// Share the row clock. Hover can take over midway without restarting the gesture.
fn slash_icon_progress(
    mode: MotionMode,
    age: Option<std::time::Duration>,
    rank: usize,
    hover: f32,
) -> f32 {
    if !mode.expressive() {
        return hover;
    }
    let Some(age) = age else { return hover };
    let t = age.as_secs_f32() - SLASH_ROW_LEAD - mode.stagger(rank, SLASH_STAGGER_STEPS);
    let pulse = match t {
        ..=0.0 => 0.0,
        ..0.32 => ease_spring(t / 0.32),
        ..0.52 => 1.0,
        ..0.88 => 1.0 - ease_crossfade((t - 0.52) / 0.36),
        _ => 0.0,
    };
    hover.max(pulse)
}

fn pill_press(mode: MotionMode, age: f32) -> f32 {
    let p = mode.progress(MotionCue::ComposerPress, age);
    let down = 0.22;
    if p < down {
        ease_glide(p / down)
    } else {
        let release = (p - down) / (1.0 - down);
        1.0 - if mode.expressive() {
            ease_spring(release)
        } else {
            ease_glide(release)
        }
    }
}

impl ComposerMotion {
    pub(super) fn settle(&mut self, slash: bool) {
        for (track, target) in self.pills.iter_mut().zip([false, slash]) {
            track.selection = if target { 1.0 } else { 0.0 };
            track.pressed_at = None;
        }
    }

    pub(super) fn advance(&mut self, mode: MotionMode, now: Instant, dt: f32, slash: bool) -> bool {
        let mut animating = false;
        for (track, target) in self.pills.iter_mut().zip([false, slash]) {
            animating |= mode.approach(MotionCue::ComposerPill, &mut track.selection, target, dt);
            if let Some(at) = track.pressed_at {
                if now.saturating_duration_since(at).as_secs_f32()
                    < mode.duration(MotionCue::ComposerPress)
                {
                    animating = true;
                } else {
                    track.pressed_at = None;
                }
            }
        }
        animating
    }
}

struct PillPaint {
    mode: MotionMode,
    hover: f32,
    selection: f32,
    press: f32,
}

impl ToolbarPill {
    fn hover_key(self) -> &'static str {
        match self {
            Self::Attach => "cmp:pill:attach",
            Self::Slash => "cmp:pill:slash",
        }
    }

    fn tooltip_key(self) -> &'static str {
        match self {
            Self::Attach => "attach",
            Self::Slash => "slash",
        }
    }
}

struct PillTooltip {
    text: &'static str,
    presentation: Option<(f32, Pixels)>,
    align_right: bool,
}

// Pointer activation in the toolbar leaves the draft and IME focus alone.
fn keep_composer_focus(_: &MouseDownEvent, window: &mut Window, _: &mut App) {
    window.prevent_default();
}

impl UtterApp {
    pub(super) fn close_slash_palette(&mut self) {
        self.slash_palette.close(self.settings.motion);
    }

    fn toolbar_pill_hover(&mut self, pill: ToolbarPill, hovered: bool, cx: &mut Context<Self>) {
        let key = pill.tooltip_key();
        if hovered {
            self.hovered_pill = Some(key);
            self.last_hovered_pill = Some(key);
        } else if self.hovered_pill == Some(key) {
            self.hovered_pill = None;
        }
        self.set_hover(pill.hover_key(), hovered, cx);
    }

    fn toolbar_pill_press(&mut self, pill: ToolbarPill, cx: &mut Context<Self>) {
        if self.settings.motion.animated() {
            self.composer_motion.pills[pill as usize].pressed_at = Some(Instant::now());
            cx.notify();
        }
    }

    fn toolbar_pill_paint(
        &self,
        pill: ToolbarPill,
        now: Instant,
        cx: &mut Context<Self>,
    ) -> PillPaint {
        let mode = self.settings.motion;
        let track = &self.composer_motion.pills[pill as usize];
        PillPaint {
            mode,
            hover: self.hover_p(pill.hover_key(), PILL_HOVER_IN, cx),
            selection: ease_crossfade(track.selection),
            press: track.pressed_at.map_or(0.0, |at| {
                pill_press(mode, now.saturating_duration_since(at).as_secs_f32())
            }),
        }
    }

    fn restore_composer_focus_on_key_click(
        &self,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(event, ClickEvent::Keyboard(_)) {
            let focus = self.composer_input.read(cx).focus_handle.clone();
            focus.focus(window, cx);
        }
    }

    pub(super) fn render_attachment_progress(
        &mut self,
        cancel_id: &'static str,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let text = self.settings.language;
        let progress = self.attachment_progress()?;
        let theme = self.theme();
        let hp = self.hover_p(cancel_id, HOVER_CONTROL, cx);
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(11.5))
                .text_color(theme.muted)
                .child(progress)
                .child(
                    div()
                        .id(cancel_id)
                        .flex_none()
                        .cursor_pointer()
                        .px_2()
                        .py_1()
                        .rounded(radius::SM)
                        .bg(hover_mix(gpui::rgba(0x00000000), theme.surface_2, hp))
                        .text_color(theme.accent_ink)
                        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                            this.set_hover(cancel_id, *hovered, cx);
                        }))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_attachment_batch(cx);
                        }))
                        .child(if self.has_attachment_escape() {
                            format!("{} · Esc", text.cancel())
                        } else {
                            text.cancel().to_string()
                        }),
                ),
        )
    }

    fn goal_action(
        &self,
        id: &'static str,
        label: &'static str,
        command: &'static str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = self.theme();
        let hover = self.hover_p(id, HOVER_CONTROL, cx);
        div()
            .id(id)
            .role(Role::Button)
            .hint(label, cx)
            .flex_none()
            .px_2()
            .py_1()
            .rounded(radius::MD)
            .border(px(theme.border_width()))
            .border_color(hover_mix(theme.hairline(), theme.accent, hover))
            .bg(hover_mix(theme.surface, theme.surface_2, hover))
            .text_color(if command == "off" {
                theme.danger
            } else {
                theme.fg
            })
            .font_weight(FontWeight::SEMIBOLD)
            .when(!self.has_blocking_modal(), |el| {
                el.tab_index(0)
                    .cursor_pointer()
                    .focus_visible(|s| s.border_color(theme.accent_ink))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.set_hover(id, *hovered, cx);
                    }))
                    .on_mouse_down(MouseButton::Left, keep_composer_focus)
                    .on_click(cx.listener(move |this, ev, window, cx| {
                        if !this.has_blocking_modal() {
                            this.goal_command(command, cx);
                            this.restore_composer_focus_on_key_click(ev, window, cx);
                        }
                    }))
            })
            .child(label)
    }

    fn render_goal_dashboard(&self, cx: &mut Context<Self>) -> Option<Div> {
        let chat = self.active_chat()?;
        let goal = chat.goal.as_ref()?;
        let theme = self.theme();
        let text = self.settings.language;
        let status = match goal.status {
            GoalStatus::Running => text.goal_running(),
            GoalStatus::Verifying => text.goal_verifying(),
            GoalStatus::Paused => text.goal_status_paused(),
            GoalStatus::Complete => text.goal_complete(),
        };
        let total = goal.criteria.len();
        let done = goal
            .criteria
            .iter()
            .filter(|c| c.evidence.is_some())
            .count();
        let header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_grow(1.0)
                    .gap_1p5()
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.accent_ink)
                    .child(Icon::Bolt.render(px(14.0), theme.accent_ink, 0.0))
                    .child(status)
                    .when(total > 0, |el| {
                        el.child(render_progress_ring(
                            14.0,
                            2.0,
                            done as f32 / total as f32,
                            with_alpha(theme.muted, 0.3),
                            theme.accent.into(),
                        ))
                        .child(format!("{done}/{total}"))
                    }),
            )
            .when(goal.active(), |el| {
                el.child(self.goal_action("goal-pause", text.goal_pause(), "pause", cx))
            })
            .when(!goal.active(), |el| {
                el.child(self.goal_action("goal-edit", text.edit(), "edit", cx))
                    .when(goal.status == GoalStatus::Paused, |el| {
                        el.child(self.goal_action("goal-resume", text.goal_resume(), "resume", cx))
                    })
                    .child(self.goal_action("goal-verify", text.goal_verify(), "verify", cx))
            })
            .child(self.goal_action("goal-off", text.goal_stop(), "off", cx));

        let metric = |label: &'static str, value: String, limit: Option<String>| {
            div().flex().items_center().gap_1().child(label).child(
                div()
                    .font_family(FONT_MONO)
                    .text_color(theme.fg)
                    .child(match limit {
                        Some(limit) => format!("{value}/{limit}"),
                        None => value,
                    }),
            )
        };
        let metrics = div()
            .flex()
            .flex_wrap()
            .gap_x_3()
            .text_color(theme.muted)
            .child(metric(
                text.goal_elapsed(),
                goal_time(goal.elapsed_ms()),
                goal.time_limit_ms.map(goal_time),
            ))
            .child(metric(
                text.settings_usage_tokens(),
                goal.tokens.to_string(),
                goal.token_limit.map(|limit| limit.to_string()),
            ))
            .child(metric(
                text.settings_usage_est_cost(),
                goal_cost(goal.cost_usd),
                goal.cost_limit.map(goal_cost),
            ))
            .child(metric(text.goal_rounds(), goal.rounds.to_string(), None));

        // Keep the controls reachable even for long objectives and verifier reports.
        let details = div()
            .id(SharedString::from(format!(
                "goal-details:{}:{}",
                chat.id, goal.start_index
            )))
            .max_h(px(96.0))
            .overflow_y_scroll()
            .text_size(px(12.0))
            .text_color(theme.fg)
            .when_some(goal.reason.as_deref(), |el, reason| {
                el.child(
                    div()
                        .text_color(theme.accent_ink)
                        .child(SharedString::from(text.goal_reason(reason))),
                )
            })
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(SharedString::from(goal.objective.as_str())),
            )
            .when_some(goal.verifier.as_deref(), |el, model| {
                el.child(
                    div()
                        .text_color(theme.muted)
                        .child(text.goal_verifier(model)),
                )
            })
            .children(goal.criteria.iter().map(|criterion| {
                let checked = criterion.evidence.is_some();
                div()
                    .flex()
                    .gap_1p5()
                    .pt_1()
                    .child(
                        div()
                            .flex_none()
                            .text_color(if checked {
                                theme.accent_ink
                            } else {
                                theme.muted
                            })
                            .child(if checked { "✓" } else { "○" }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().child(SharedString::from(criterion.text.as_str())))
                            .when_some(criterion.evidence.as_deref(), |el, evidence| {
                                el.child(
                                    div()
                                        .text_color(theme.muted)
                                        .child(text.goal_evidence(evidence)),
                                )
                            }),
                    )
            }));
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .min_w_0()
                .rounded(radius::MD)
                .border(px(theme.border_width()))
                .border_color(theme.hairline())
                .bg(theme.skill_banner_bg())
                .px_2p5()
                .py_1p5()
                .text_size(px(11.0))
                .child(header)
                .child(details)
                .child(metrics),
        )
    }

    /// The enabled Send button and its orbit must share the same frame demand.
    pub(super) fn send_enabled(&self, cx: &App) -> bool {
        (self.can_submit() || self.can_submit_goal_control(cx))
            && (!self.composer_input.read(cx).value.trim().is_empty()
                || !self.pending_attachments.is_empty()
                || self.editing_message_id.as_deref().is_some_and(|eid| {
                    self.active_chat().is_some_and(|chat| {
                        chat.messages
                            .iter()
                            .find(|m| m.id == eid)
                            .is_some_and(|m| !m.attachments.is_empty())
                    })
                }))
    }

    pub fn render_composer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        can_send: bool,
    ) -> impl IntoElement {
        let text = self.settings.language;
        let theme = self.theme();
        let elapsed = self.wordmark_clock();
        let mode = self.settings.motion;
        let now = Instant::now();
        let keyboard_enabled = !self.has_blocking_modal();
        let scrolled_up = self.is_scrolled_up();
        let caret = self.caret_on();
        let (scroll_btn_alpha, scroll_btn_rest) = if mode.animated() {
            reveal(self.scroll_btn_anim)
        } else {
            (if scrolled_up { 1.0 } else { 0.0 }, 0.0)
        };
        let (tip_alpha, tip_rest) = if mode.animated() {
            reveal(self.pill_tooltip_anim)
        } else {
            (
                if self.hovered_pill.is_some() {
                    1.0
                } else {
                    0.0
                },
                0.0,
            )
        };
        let uppercase = |label: &'static str| -> SharedString {
            if text == Language::English {
                label.to_uppercase().into()
            } else {
                label.into()
            }
        };
        let active_tip_pill = self.hovered_pill.or(self.last_hovered_pill);
        let pill_tooltip = |pill: ToolbarPill, text, align_right| PillTooltip {
            text,
            presentation: (active_tip_pill == Some(pill.tooltip_key()) && tip_alpha > 0.01)
                .then(|| (tip_alpha, px(52.0 - tip_rest * mode.travel(4.0, 2.0)))),
            align_right,
        };
        let ost_hover_p = if mode.expressive() {
            ease_spring(self.ostaver_hover_anim)
        } else if mode.animated() {
            ease_glide(self.ostaver_hover_anim)
        } else if self.ostaver_hovered {
            1.0
        } else {
            0.0
        };
        let book_mode = self.is_book_mode();
        let book_readiness = self.book_readiness(cx);
        let books = book_readiness.books();

        let focus_p = if mode.animated() {
            ease_in_out(self.composer_focus_anim)
        } else if self.composer_input.read(cx).focus_handle.is_focused(window) {
            1.0
        } else {
            0.0
        };
        let ring_strength = theme.contrast_factor.clamp(0.0, 1.0) * focus_p;
        let composer_shadow = if ring_strength > 0.005 {
            let mut shadows = theme.shadow_composer_focus();
            // Scale the focus ring smoothly across contrast and focus transitions.
            shadows[1].color.a *= ring_strength * 0.48;
            shadows
        } else {
            theme.shadow_md()
        };
        let slash_visible = self.slash_palette.is_visible();

        let used = self.estimate_chat_tokens();
        let limit = self.effective_context_window();
        self.sync_prediction_popup(window, cx);
        let hint = self.composer_hint(cx);
        let flight = self.starter_flight.map_or(1.0, |(_, start)| {
            mode.progress(MotionCue::StarterFlight, self.motion_age(start))
        });
        let arrival = ease_glide(((flight - 0.18) / 0.82).clamp(0.0, 1.0));
        let composer_view = self.composer_input.update(cx, |ti, cx| {
            ti.render_input(theme, window, cx, (px(36.0), px(15.0)), caret, hint)
                .into_any_element()
        });

        div()
            .relative()
            .flex_shrink_0()
            .w_full()
            .px_6()
            .pt_2()
            // Reserve bottom clearance so the composer never overlaps footer controls on narrow widths.
            .pb(px(40.0))
            .rounded_b(px(16.5))
            .bg(theme.bg)
            // Soft `.composer-fade` top gradient dissolving messages into the composer
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(-28.0))
                    .h(px(28.0))
                    .bg(linear_gradient(
                        0.0,
                        linear_color_stop(theme.bg, 0.0),
                        linear_color_stop(with_alpha(theme.bg, 0.0), 1.0),
                    )),
            )
            .child(
                div()
                    .relative()
                    .mx_auto()
                    .w_full()
                    .max_w(px(768.0))
                    .flex()
                    .flex_col()
                    .gap_2()
                    // Scroll-to-bottom button smoothly appearing ONLY when scrolled away from bottom
                    .when(scroll_btn_alpha > 0.01, |el| {
                        let hp = self.hover_p("cmp:scroll-bottom", HOVER_CONTROL, cx);
                        el.child(
                            div()
                                .id("scroll-bottom-btn")
                                .occlude()
                                .hint(text.scroll_to_bottom(), cx)
                                .when(keyboard_enabled && scrolled_up, |el| el.tab_index(0))
                                .role(Role::Button)
                                .cursor_pointer()
                                .absolute()
                                .top(px(-46.0 + scroll_btn_rest * mode.travel(6.0, 2.0)))
                                .right_0()
                                .opacity(scroll_btn_alpha)
                                .flex()
                                .size(px(36.0))
                                .items_center()
                                .justify_center()
                                .rounded(radius::SM)
                                .border(px(theme.border_width()))
                                .border_color(hover_mix(theme.border_strong(), theme.accent, hp))
                                .bg(hover_mix(theme.surface, theme.surface_2, hp))
                                .shadow(theme.shadow_md())
                                .active(|s| s.shadow(theme.shadow_sm()))
                                .focus_visible(|s| {
                                    if theme.contrast {
                                        s.border_color(theme.accent)
                                    } else {
                                        s.bg(theme.accent_soft)
                                    }
                                })
                                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                    this.set_hover("cmp:scroll-bottom", *hovered, cx);
                                }))
                                .on_mouse_down(MouseButton::Left, keep_composer_focus)
                                .on_click(cx.listener(|this, ev, window, cx| {
                                    this.jump_to_tail(cx);
                                    this.restore_composer_focus_on_key_click(ev, window, cx);
                                }))
                                .child(Icon::ScrollDown.render(px(16.0), theme.fg, hp)),
                        )
                    })
                    // Edit banner
                    .when(self.editing_message_id.is_some(), |el| {
                        el.child(
                            div()
                                .rounded(radius::MD)
                                .when(theme.contrast, |el| el.border(px(1.5)).border_color(theme.accent))
                                .bg(theme.accent_soft)
                                .px_3p5()
                                .py_2()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.fg)
                                        .child(text.editing_banner()),
                                )
                                .child(
                                    div()
                                        .id("edit-cancel-btn")
                                        .cursor_pointer()
                                        .px_2()
                                        .py(px(2.0))
                                        .rounded(radius::SM)
                                        .when(theme.contrast, |el| {
                                            el.border(px(1.5)).border_color(hover_mix(
                                                theme.line,
                                                theme.accent,
                                                self.hover_p("cmp:cancel-edit", HOVER_CONTROL, cx),
                                            ))
                                        })
                                        .bg(theme.surface)
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.fg)
                                        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                            this.set_hover("cmp:cancel-edit", *hovered, cx);
                                        }))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| this.cancel_edit(cx)),
                                        )
                                        .child(text.cancel()),
                                ),
                        )
                    })
                    .children(self.prediction_popup(window, cx))
                    // Float above the composer rather than pushing the input off-screen.
                    .when(slash_visible, |el| {
                        let palette = &self.slash_palette;
                        let is_open = palette.is_open();
                        let panel_p = palette.panel_alpha(now, mode);
                        let rest = 1.0 - panel_p;
                        let mask = palette.mask();
                        let border = if is_open {
                            hover_mix(theme.border_strong(), theme.accent, rest * 0.45)
                        } else {
                            theme.border_strong()
                        };
                        let stagger = palette.cascade.and_then(|(at, rows)| {
                            (mode.expressive() && rows == ALL_SLASH_ROWS)
                                .then(|| now.saturating_duration_since(at))
                        });
                        let cascade = palette.cascade.map(|(at, cmask)| {
                            (
                                now.saturating_duration_since(at).as_secs_f32(),
                                cmask,
                                cmask.count_ones() as usize,
                            )
                        });
                        let visible_rows: Vec<(usize, Option<(usize, usize)>)> = {
                            let mut out = Vec::new();
                            let mut cascade_rank = 0usize;
                            for i in 0..SLASH_COUNT {
                                let bit = 1 << i;
                                let in_cascade = cascade.and_then(|(_, cmask, count)| {
                                    (cmask & bit != 0).then(|| {
                                        let r = cascade_rank;
                                        cascade_rank += 1;
                                        (r, count)
                                    })
                                });
                                if mask & bit != 0 {
                                    out.push((i, in_cascade));
                                }
                            }
                            out
                        };
                        let heights = palette.heights.clone();
                        el.child(
                            div()
                                .id("slash-menu")
                                .when(is_open, |el| el.occlude())
                                .absolute()
                                .bottom(relative(1.0))
                                .mb(px(8.0 - rest * mode.travel(8.0, 3.0)))
                                .left_0()
                                .right_0()
                                .max_h((window.viewport_size().height - px(268.0)).min(px(448.0)))
                                .when(is_open, |el| {
                                    el.on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                })
                                .opacity(panel_p)
                                .rounded(radius::MD)
                                .border(px(theme.border_width()))
                                .border_color(border)
                                .bg(theme.surface)
                                .shadow(theme.shadow_lg())
                                .overflow_hidden()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .justify_between()
                                        .px_3()
                                        .py_2()
                                        .rounded_t(radius::MD)
                                        .border_b(px(theme.border_width()))
                                        .border_color(theme.hairline())
                                        .bg(theme.slash_head_bg())
                                        .font_family(FONT_MONO)
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(theme.muted)
                                        .child(
                                            div()
                                                .relative()
                                                .left(px(if is_open {
                                                    -rest * mode.travel(8.0, 0.0)
                                                } else {
                                                    0.0
                                                }))
                                                .child(uppercase(text.slash_menu_title())),
                                        )
                                        .child("↑↓ · ↵ · ESC"),
                                )
                                .child(
                                    div()
                                        .id("slash-command-scroll")
                                        .flex()
                                        .flex_col()
                                        .min_h_0()
                                        .overflow_y_scroll()
                                        .track_scroll(&palette.scroll)
                                        .px_1p5()
                                        .pt_1p5()
                                        .pb_0p5()
                                        .children(visible_rows.into_iter().map(
                                            |(i, in_cascade)| {
                                                let cmd = SLASH_COMMANDS[i];
                                                let interactive =
                                                    self.slash_palette.matches & (1 << i) != 0;
                                                let selected = i == self.slash_palette.selected;
                                                let cmd_id = cmd.id;
                                                let hover_key =
                                                    format!("cmp:slash:{}", cmd.trigger);
                                                let hp = self.hover_p(&hover_key, HOVER_ICON, cx);
                                                let morph = slash_icon_progress(
                                                    mode, stagger, SLASH_COMMANDS.len() - 1 - i, hp,
                                                );
                                                let (icon, desc) = match cmd.id {
                                                    SlashCommandId::Book => (Icon::Book, text.command_book_desc()),
                                                    SlashCommandId::Goal => (Icon::Bolt, text.command_goal_desc()),
                                                    SlashCommandId::Switch => (Icon::Settings, text.command_switch_desc()),
                                                    SlashCommandId::Effort => (Icon::Atom, text.command_effort_desc()),
                                                    SlashCommandId::Usage => (Icon::Chat, text.command_usage_desc()),
                                                    SlashCommandId::Compact => (Icon::Compact, text.command_compact_desc()),
                                                    SlashCommandId::New => (Icon::New, text.command_new_desc()),
                                                    SlashCommandId::Export => (Icon::Export, text.command_export_desc()),
                                                    SlashCommandId::Theme => (Icon::Theme, text.command_theme_desc()),
                                                    SlashCommandId::Rename => (Icon::Rename, text.command_rename_desc()),
                                                    SlashCommandId::Stats => (Icon::Chat, text.command_stats_desc()),
                                                    SlashCommandId::Settings => (Icon::Settings, text.command_settings_desc()),
                                                };
                                                let (kind_lbl, is_skill) = match cmd.kind {
                                                    SlashCommandKind::Skill => {
                                                        (text.slash_kind_skill(), true)
                                                    }
                                                    SlashCommandKind::Action => {
                                                        (text.slash_kind_action(), false)
                                                    }
                                                };
                                                let presence =
                                                    self.slash_palette.row_presence(i, now, mode);
                                                let (cascade_alpha, cascade_rest) = match (
                                                    presence,
                                                    cascade,
                                                    in_cascade,
                                                ) {
                                                    (None, Some((age, _, _)), Some((rank, count))) => {
                                                        slash_row_reveal(mode, age, rank, count)
                                                    }
                                                    _ => (1.0, 0.0),
                                                };
                                                let measured_h = {
                                                    let h = heights.get()[i];
                                                    if h > px(0.0) {
                                                        h
                                                    } else {
                                                        DEFAULT_SLASH_ROW_HEIGHT
                                                    }
                                                };
                                                let heights_for_row = heights.clone();
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .flex_shrink_0()
                                                    .overflow_hidden()
                                                    .when_some(presence, |el, p| {
                                                        el.h(px(f32::from(measured_h) * p))
                                                            .opacity(p)
                                                    })
                                                    .on_children_prepainted(move |bounds, _, _| {
                                                        if let Some(first) = bounds.first()
                                                            && first.size.height > px(0.0)
                                                        {
                                                            let mut arr = heights_for_row.get();
                                                            arr[i] = first.size.height;
                                                            heights_for_row.set(arr);
                                                        }
                                                    })
                                                    .child(
                                                        div()
                                                            .id(("slash-item", cmd_id as usize))
                                                            .flex_shrink_0()
                                                            .pb_1()
                                                            .when(interactive, |el| {
                                                                el.cursor_pointer()
                                                                    .on_hover({
                                                                        let key = hover_key.clone();
                                                                        cx.listener(
                                                                            move |this,
                                                                                  hovered: &bool,
                                                                                  _,
                                                                                  cx| {
                                                                                if *hovered {
                                                                                    this.slash_palette
                                                                                        .select_row(i);
                                                                                }
                                                                                this.set_hover(
                                                                                    &key, *hovered,
                                                                                    cx,
                                                                                );
                                                                            },
                                                                        )
                                                                    })
                                                                    .on_mouse_down(
                                                                        MouseButton::Left,
                                                                        cx.listener(
                                                                            move |this, _, _, cx| {
                                                                                cx.stop_propagation();
                                                                                this.submit_slash_command(
                                                                                    cmd_id, "", cx,
                                                                                );
                                                                            },
                                                                        ),
                                                                    )
                                                            })
                                                            .child(
                                                            div()
                                                                .relative()
                                                                .when(
                                                                    mode.expressive()
                                                                        && presence.is_none(),
                                                                    |row| {
                                                                        row.top(px(
                                                                            cascade_rest * 9.0,
                                                                        ))
                                                                        .left(px(
                                                                            cascade_rest * 8.0,
                                                                        ))
                                                                        .opacity(if selected {
                                                                            0.66 + 0.34
                                                                                * cascade_alpha
                                                                        } else {
                                                                            0.12 + 0.88
                                                                                * cascade_alpha
                                                                        })
                                                                    },
                                                                )
                                                                .flex()
                                                                .items_center()
                                                                .gap_3()
                                                                .px_2p5()
                                                                .py_2()
                                                                .rounded(radius::SM)
                                                                .when(theme.contrast, |el| {
                                                                    el.border(px(1.5)).border_color(hover_mix(
                                                                        if selected {
                                                                            theme.accent
                                                                        } else {
                                                                            gpui::rgba(0x00000000)
                                                                        },
                                                                        theme.accent,
                                                                        hp,
                                                                    ))
                                                                })
                                                                .bg(hover_mix(
                                                                    if selected {
                                                                        theme.accent_soft
                                                                    } else {
                                                                        gpui::rgba(0x00000000)
                                                                    },
                                                                    theme.accent_soft,
                                                                    hp,
                                                                ))
                                                                .when(selected, |el| {
                                                                    el.child(
                                                                        div()
                                                                            .absolute()
                                                                            .left(px(4.0))
                                                                            .top(px(6.0))
                                                                            .bottom(px(6.0))
                                                                            .w(px(3.0))
                                                                            .rounded_full()
                                                                            .bg(theme.accent),
                                                                    )
                                                                })
                                                                .child(
                                                                    div()
                                                                        .flex()
                                                                        .size(px(32.0))
                                                                        .flex_shrink_0()
                                                                        .items_center()
                                                                        .justify_center()
                                                                        .rounded(radius::SM)
                                                                        .when(theme.contrast, |el| {
                                                                            el.border(px(1.5)).border_color(if selected {
                                                                                theme.violet
                                                                            } else {
                                                                                theme.line
                                                                            })
                                                                        })
                                                                        .bg(if selected {
                                                                            theme.accent
                                                                        } else {
                                                                            theme.bg
                                                                        })
                                                                        .child(icon.render(
                                                                            px(15.0),
                                                                            if selected {
                                                                                theme.on_accent
                                                                            } else {
                                                                                theme.fg
                                                                            },
                                                                            morph,
                                                                        )),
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
                                                                                .font_family(
                                                                                    FONT_MONO,
                                                                                )
                                                                                .text_size(px(12.5))
                                                                                .font_weight(
                                                                                    FontWeight::BOLD,
                                                                                )
                                                                                .text_color(theme.fg)
                                                                                .child(stagger::label(
                                                                                    cmd.trigger,
                                                                                    theme.fg,
                                                                                    stagger,
                                                                                )),
                                                                        )
                                                                        .child(
                                                                            div()
                                                                                .text_size(px(11.5))
                                                                                .font_weight(
                                                                                    FontWeight::MEDIUM,
                                                                                )
                                                                                .text_color(
                                                                                    theme.muted,
                                                                                )
                                                                                .child(desc),
                                                                        ),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .flex_shrink_0()
                                                                        .px_1p5()
                                                                        .py(px(2.0))
                                                                        .rounded(radius::XS)
                                                                        .when(theme.contrast, |el| {
                                                                            el.border_1().border_color(if is_skill {
                                                                                theme.accent_soft_border()
                                                                            } else {
                                                                                theme.line.into()
                                                                            })
                                                                        })
                                                                        .bg(theme.surface)
                                                                        .font_family(FONT_MONO)
                                                                        .text_size(px(9.6))
                                                                        .font_weight(
                                                                            FontWeight::BOLD,
                                                                        )
                                                                        .text_color(if is_skill {
                                                                            theme.accent_ink
                                                                        } else {
                                                                            theme.muted
                                                                        })
                                                                        .child(
                                                                            uppercase(kind_lbl),
                                                                        ),
                                                                ),
                                                        ),
                                                    )
                                            },
                                        )),
                                ),
                        )
                    })
                    // Main `.composer-card`: subtle hairline in Default, crisp 1.5px stroke and focus ring in Strong.
                    .child(
                        div()
                            .rounded(radius::XL)
                            .border(px(theme.border_width()))
                            .border_color(hover_mix(
                                theme.hairline(),
                                hover_mix(
                                    theme.border_strong(),
                                    theme.accent,
                                    0.42 + 0.58 * theme.contrast_factor.clamp(0.0, 1.0),
                                ),
                                focus_p,
                            ))
                            .bg(theme.focus_fill(theme.surface, focus_p))
                            .shadow(composer_shadow)
                            .when(flight < 1.0, |el| {
                                let pulse = (std::f32::consts::PI * flight).sin();
                                el.relative()
                                    .bg(hover_mix(theme.focus_fill(theme.surface, focus_p), theme.accent_soft, pulse * 0.4))
                                    .when(mode.expressive(), |el| {
                                        // A short accent stroke catches the arriving row, then tapers away.
                                        let width = 0.24 * pulse;
                                        el.child(div().absolute().top(px(-1.0)).left(relative(0.03 + (0.94 - width) * arrival))
                                            .w(relative(width)).h(px(2.0)).rounded_full().bg(theme.accent_ink).opacity(pulse))
                                    })
                            })
                            .p_2()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            // Active Skill Banner (`/book`)
                            .when(book_mode, |el| {
                                let total_book_pages: usize =
                                    books.iter().map(|b| b.total_pages).sum();
                                let total_book_chars: usize =
                                    books.iter().map(|b| b.total_chars).sum();
                                let subtitle = if let Some(first) = books.first() {
                                    let label = if books.len() > 1 {
                                        text.book_more_count(&first.title, books.len() - 1)
                                    } else {
                                        first.title.clone()
                                    };
                                    text.book_banner_status(
                                        &label,
                                        total_book_pages,
                                        total_book_chars <= 720_000,
                                    )
                                } else {
                                    book_readiness.status(text).unwrap_or_default().to_string()
                                };
                                let total_chapters: usize =
                                    books.iter().map(|b| b.chapters.len()).sum();
                                let hp_bi = self.hover_p("cmp:book-index", HOVER_CONTROL, cx);

                                el.child(
                                    div()
                                        .relative()
                                        .overflow_hidden()
                                        .rounded(radius::SM)
                                        .when(theme.contrast, |el| {
                                            el.border(px(1.5)).border_color(theme.accent_soft_border())
                                        })
                                        .bg(theme.skill_banner_bg())
                                        .px_2p5()
                                        .py_2()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        // Inset rounded Blurple accent pill (never bleeds past rounded corners)
                                        .child(
                                            div()
                                                .absolute()
                                                .left(px(4.5))
                                                .top(px(6.0))
                                                .bottom(px(6.0))
                                                .w(px(3.0))
                                                .rounded_full()
                                                .bg(theme.accent),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .pl_1()
                                                .flex()
                                                .items_center()
                                                .gap_2p5()
                                                .child(
                                                    div()
                                                        .flex()
                                                        .size(px(28.0))
                                                        .flex_shrink_0()
                                                        .items_center()
                                                        .justify_center()
                                                        .rounded(radius::SM)
                                                        .when(theme.contrast, |el| el.border(px(1.5)).border_color(theme.violet))
                                                        .bg(theme.accent)
                                                        .child(Icon::Book.render(px(14.0), theme.on_accent, hp_bi)),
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
                                                                .items_center()
                                                                .gap_1p5()
                                                                .child(
                                                                    div()
                                                                        .text_size(px(12.0))
                                                                        .font_weight(FontWeight::BOLD)
                                                                        .text_color(theme.fg)
                                                                        .child(
                                                                            text.book_skill_label(),
                                                                        ),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .px_1p5()
                                                                        .py(px(1.0))
                                                                        .rounded(radius::XS)
                                                                        .when(theme.contrast, |el| {
                                                                            el.border_1().border_color(theme.accent_soft_border())
                                                                        })
                                                                        .bg(theme.surface)
                                                                        .font_family(FONT_MONO)
                                                                        .text_size(px(9.5))
                                                                        .font_weight(FontWeight::BOLD)
                                                                        .text_color(
                                                                            theme.accent_ink,
                                                                        )
                                                                        .child("/BOOK"),
                                                                ),
                                                        )
                                                        .child(
                                                            div()
                                                                .min_w_0()
                                                                .truncate()
                                                                .text_size(px(11.0))
                                                                .font_weight(FontWeight::MEDIUM)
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
                                                .child(
                                                        div()
                                                            .id("open-book-index")
                                                            .cursor_pointer()
                                                            .flex()
                                                            .items_center()
                                                            .gap_1p5()
                                                            .px_2p5()
                                                            .py_1()
                                                            .rounded(radius::SM)
                                                            .when(theme.contrast, |el| {
                                                                el.border(px(1.5)).border_color(hover_mix(
                                                                    theme.accent_soft_border().into(),
                                                                    theme.accent,
                                                                    hp_bi,
                                                                ))
                                                            })
                                                            .bg(hover_mix(theme.surface, theme.accent_soft, hp_bi))
                                                            .text_size(px(11.0))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(theme.accent_ink)
                                                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                                                this.set_hover("cmp:book-index", *hovered, cx);
                                                            }))
                                                            .on_mouse_down(
                                                                MouseButton::Left,
                                                                cx.listener(|this, _, window, cx| {
                                                                    this.book_index_open = true;
                                                                    this.popover_opened_at =
                                                                        Instant::now();
                                                                    this.begin_modal_open(
                                                                        super::app::ModalKind::BookIndex,
                                                                    );
                                                                    let fh = this
                                                                        .book_search_input
                                                                        .read(cx)
                                                                        .focus_handle
                                                                        .clone();
                                                                    if matches!(this.book_readiness(cx), super::book_cache::BookReadiness::Ready(_)) {
                                                                        fh.focus(window, cx);
                                                                    }
                                                                    cx.notify();
                                                                }),
                                                            )
                                                            .child(Icon::Book.render(px(12.0), theme.accent_ink, hp_bi))
                                                            .child(text.book_index_btn())
                                                            .when(total_chapters > 0, |el| el.child(
                                                                div()
                                                                    .px_1()
                                                                    .rounded(radius::XS)
                                                                    .bg(theme.accent_soft)
                                                                    .font_family(FONT_MONO)
                                                                    .text_size(px(10.0))
                                                                    .font_weight(FontWeight::BOLD)
                                                                    .child(total_chapters.to_string())
                                                            ))
                                                )
                                                .child({
                                                    let hp_ba = self.hover_p("cmp:book-attach", HOVER_CONTROL, cx);
                                                    div()
                                                        .id("book-attach-btn")
                                                        .cursor_pointer()
                                                        .flex()
                                                        .items_center()
                                                        .gap_1p5()
                                                        .px_2p5()
                                                        .py_1()
                                                        .rounded(radius::SM)
                                                        .when(theme.contrast, |el| {
                                                            el.border(px(1.5))
                                                                .border_color(hover_mix(theme.line_strong, theme.accent, hp_ba))
                                                        })
                                                        .bg(hover_mix(theme.surface, theme.surface_2, hp_ba))
                                                        .text_size(px(11.0))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(theme.fg)
                                                        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                                            this.set_hover("cmp:book-attach", *hovered, cx);
                                                        }))
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            cx.listener(|this, _, _, cx| {
                                                                this.pick_attachments(cx);
                                                            }),
                                                        )
                                                        .child(Icon::Attach.render(px(12.0), theme.fg, hp_ba))
                                                        .child(text.book_skill_attach())
                                                })
                                                .child({
                                                    let hp_bx = self.hover_p("cmp:book-exit", HOVER_ICON, cx);
                                                    div()
                                                        .id("book-exit-btn")
                                                        .cursor_pointer()
                                                        .flex()
                                                        .size(px(24.0))
                                                        .items_center()
                                                        .justify_center()
                                                        .rounded(radius::SM)
                                                        .bg(hover_mix(gpui::rgba(0x00000000), theme.surface_2, hp_bx))
                                                        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                                            this.set_hover("cmp:book-exit", *hovered, cx);
                                                        }))
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            cx.listener(|this, _, _, cx| {
                                                                this.exit_book_mode(cx);
                                                            }),
                                                        )
                                                        .child(Icon::Close.render(px(13.0), hover_mix(theme.muted, theme.fg, hp_bx), hp_bx))
                                                }),
                                        ),
                                )
                            })
                            .children(self.render_goal_dashboard(cx))
                            .children(
                                self.render_attachment_progress("cmp:attachment-cancel", cx)
                                    .map(|progress| div().px_1p5().pt_1().child(progress)),
                            )
                            // Pending attachments chips (`.attachment-chip`)
                            .when(!self.pending_attachments.is_empty(), |el| {
                                el.child(
                                    div().flex().flex_wrap().gap_1p5().px_1p5().pt_1().children(
                                        self.pending_attachments.iter().map(|attachment| {
                                            let id = SharedString::from(attachment.id.as_str());
                                            let hover_key = format!("cmp:rm-att:{id}");
                                            let hp = self.hover_p(&hover_key, HOVER_ICON, cx);
                                            let is_trunc = attachment.truncated.unwrap_or(false);
                                            let chars = attachment.chars;
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_1p5()
                                                .max_w(px(260.0))
                                                .pl_2()
                                                .pr_1p5()
                                                .py_1()
                                                .rounded(radius::MD)
                                                .when(theme.contrast, |el| {
                                                    el.border(px(1.5)).border_color(hover_mix(
                                                        if is_trunc { theme.accent_soft_border().into() } else { theme.line },
                                                        theme.line_strong,
                                                        hp,
                                                    ))
                                                })
                                                .bg(theme.bg)
                                                .child(
                                                    div()
                                                        .flex_none()
                                                        .px_1()
                                                        .py(px(1.5))
                                                        .rounded(radius::XS)
                                                        .bg(theme.accent_soft)
                                                        .font_family(FONT_MONO)
                                                        .text_size(px(9.5))
                                                        .font_weight(FontWeight::BOLD)
                                                        .text_color(theme.accent_ink)
                                                        .child(attachment.kind.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_size(px(11.5))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(theme.fg)
                                                        .child(attachment.name.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .flex_none()
                                                        .text_size(px(10.5))
                                                        .text_color(if is_trunc {
                                                            theme.accent_ink
                                                        } else {
                                                            theme.muted
                                                        })
                                                        .child(if is_trunc {
                                                            format!("{} · {}", text.chars_short(chars), text.attachment_shortened())
                                                        } else {
                                                            text.chars_short(chars)
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .id(id.clone())
                                                        .when(keyboard_enabled, |el| el.tab_index(0))
                                                        .role(Role::Button)
                                                        .aria_label(format!("{} {}", text.settings_remove(), attachment.name))
                                                        .flex_none()
                                                        .cursor_pointer()
                                                        .flex()
                                                        .size(px(24.0))
                                                        .items_center()
                                                        .justify_center()
                                                        .rounded(radius::MD)
                                                        .bg(hover_mix(gpui::rgba(0x00000000), theme.surface_2, hp))
                                                        .active(|s| s.bg(theme.accent_soft))
                                                        .focus_visible(|s| s.bg(theme.accent_soft))
                                                        .on_hover({
                                                            let key = hover_key.clone();
                                                            cx.listener(move |this, hovered: &bool, _, cx| {
                                                                this.set_hover(&key, *hovered, cx);
                                                            })
                                                        })
                                                        .on_mouse_down(MouseButton::Left, keep_composer_focus)
                                                        .on_click(cx.listener(move |this, ev, window, cx| {
                                                            if let Some(index) = this.pending_attachments.iter().position(|a| a.id.as_str() == &*id) {
                                                                this.remove_pending_attachment(index, cx);
                                                            }
                                                            this.restore_composer_focus_on_key_click(ev, window, cx);
                                                        }))
                                                        .child(Icon::Close.render(px(11.0), hover_mix(theme.muted, theme.fg, hp), hp)),
                                                )
                                        }),
                                    ),
                                )
                            })
                            .when_some(self.attachment_capacity(book_mode), |el, status| {
                                el.child(div().px_1p5().pt_1().text_size(px(11.5)).text_color(theme.muted).child(status))
                            })
                            // Composer textarea (exact 12px horizontal inset matching `index.astro` `px-3`)
                            .child(
                                div()
                                    .px(px(2.0))
                                    .pt_0p5()
                                    .when(flight < 1.0, |el| {
                                        el.relative().top(px(-mode.travel(8.0, 2.0) * (1.0 - arrival)))
                                            .opacity(0.28 + 0.72 * arrival)
                                    })
                                    .capture_key_down(cx.listener(Self::prediction_key_down))
                                    .child(composer_view),
                            )
                            // Bottom toolbar pills + Send (with 60fps StarBorder!) / Stop
                            .child(
                                div()
                                    .mt_1()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .px_1p5()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .items_center()
                                            .gap_1()
                                            // Attach icon button (no resting background, hover reveal)
                                            .child(self.render_toolbar_pill(
                                                ToolbarPill::Attach,
                                                "attach-pill",
                                                Icon::Attach,
                                                None,
                                                None,
                                                pill_tooltip(ToolbarPill::Attach, text.attach_tooltip(), false),
                                                keyboard_enabled,
                                                theme,
                                                now,
                                                |this, _, _, cx| this.pick_attachments(cx),
                                                cx,
                                            ))
                                            // Slash icon button (no resting background, accent when open)
                                            .child(self.render_toolbar_pill(
                                                ToolbarPill::Slash,
                                                "slash-pill",
                                                Icon::Slash,
                                                None,
                                                Some(self.slash_palette.is_open()),
                                                pill_tooltip(ToolbarPill::Slash, text.commands_tooltip(), false),
                                                keyboard_enabled,
                                                theme,
                                                now,
                                                |this, _, window, cx| {
                                                    let val = this
                                                        .composer_input
                                                        .read(cx)
                                                        .value
                                                        .clone();
                                                    if this
                                                        .slash_palette
                                                        .toggle(&val, this.settings.motion)
                                                    {
                                                        let fh = this
                                                            .composer_input
                                                            .read(cx)
                                                            .focus_handle
                                                            .clone();
                                                        fh.focus(window, cx);
                                                    }
                                                    cx.notify();
                                                },
                                                cx,
                                            )),
                                    )
                                    // Right controls: inline Context Window ring + Send / Stop squircle
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .when(used > 0 || limit.is_some(), |el| {
                                                let hp_ctx = self.hover_p("cmp:context", HOVER_ICON, cx);
                                                let ratio = limit.map(|max| used as f32 / max as f32);
                                                let ring_frac = match ratio {
                                                    Some(r) => r.clamp(if used > 0 { 0.04 } else { 0.0 }, 1.0),
                                                    None => if used > 0 { 0.25 } else { 0.0 },
                                                };
                                                let track_color = with_alpha(theme.muted, 0.30);
                                                let fill_color: Hsla = match ratio {
                                                    Some(r) if r >= 0.90 => theme.danger.into(),
                                                    Some(r) if r >= 0.75 => theme.accent.into(),
                                                    _ => hover_mix(theme.muted, theme.fg, 0.72 + 0.28 * hp_ctx).into(),
                                                };
                                                let border_alpha = 0.55 + 0.45 * theme.contrast_factor.clamp(0.0, 1.0);
                                                el.child(
                                                    div()
                                                        .id("context-usage")
                                                        .context_hint(text.context_window(), cx)
                                                        .cursor_pointer()
                                                        .flex()
                                                        .size(px(32.0))
                                                        .items_center()
                                                        .justify_center()
                                                        .rounded(radius::SM)
                                                        .border(px(theme.border_width()))
                                                        .border_color(hover_mix(
                                                            gpui::rgba(0x00000000),
                                                            theme.border_strong(),
                                                            hp_ctx * border_alpha,
                                                        ))
                                                        .bg(hover_mix(
                                                            gpui::rgba(0x00000000),
                                                            theme.surface_2,
                                                            hp_ctx,
                                                        ))
                                                        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                                            this.set_hover("cmp:context", *hovered, cx);
                                                        }))
                                                        .child(render_progress_ring(
                                                            16.0,
                                                            2.0,
                                                            ring_frac,
                                                            track_color,
                                                            fill_color,
                                                        )),
                                                )
                                            })
                                            .child(if self.streaming() && !can_send {
                                                let stop_hp = self.hover_p("cmp:stop", HOVER_CONTROL, cx);
                                                div()
                                                    .id("stop-btn")
                                                    .hint(text.stop(), cx)
                                                    .when(keyboard_enabled, |el| el.tab_index(0))
                                                    .role(Role::Button)
                                                    .cursor_pointer()
                                                    .relative()
                                                    .flex()
                                                    .size(px(36.0))
                                                    .items_center()
                                                    .justify_center()
                                                    .rounded(radius::MD)
                                                    .border(px(theme.border_width()))
                                                    .border_color(hover_mix(theme.border_strong(), theme.accent, stop_hp))
                                                    .active(|s| s.border_color(theme.accent_ink))
                                                    .bg(hover_mix(theme.surface_2, theme.fg, stop_hp))
                                                    .focus_visible(|s| {
                                                        if theme.contrast {
                                                            s.shadow(theme.shadow_composer_focus())
                                                        } else {
                                                            s.bg(theme.accent_soft)
                                                        }
                                                    })
                                                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                                        this.set_hover("cmp:stop", *hovered, cx);
                                                    }))
                                                    .on_mouse_down(MouseButton::Left, keep_composer_focus)
                                                    .on_click(cx.listener(|this, ev, window, cx| {
                                                        this.stop_generation(cx);
                                                        this.restore_composer_focus_on_key_click(ev, window, cx);
                                                    }))
                                                    .when(
                                                        mode.expressive()
                                                            && (self.star_border.flash > 0.01
                                                                || !self.star_border.pulses.is_empty()),
                                                        |el| el.child(render_star_border_pulse(theme, &self.star_border)),
                                                    )
                                                    .child(Icon::Stop.render(px(15.0), hover_mix(theme.fg, theme.bg, stop_hp), stop_hp))
                                            } else {
                                                let send_hover_p = self.hover_p("cmp:send", HOVER_CONTROL, cx);
                                                // `:hover:not(:disabled)` — no crossfade while disabled
                                                let send_hp = if can_send { send_hover_p } else { 0.0 };
                                                div()
                                                    .id("send-btn")
                                                    .hint(text.send(), cx)
                                                    .role(Role::Button)
                                                    .relative()
                                                    .flex()
                                                    .size(px(36.0))
                                                    .items_center()
                                                    .justify_center()
                                                    .rounded(radius::MD)
                                                    .when(theme.contrast, |el| {
                                                        el.border(px(1.5))
                                                            .border_color(hover_mix(theme.violet, theme.accent, send_hp))
                                                    })
                                                    .bg(hover_mix(theme.accent, theme.accent_hover, send_hp))
                                                    .when(can_send, |el| {
                                                        el.when(keyboard_enabled, |el| el.tab_index(0))
                                                            .cursor_pointer()
                                                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                                                this.set_hover("cmp:send", *hovered, cx);
                                                                this.star_border.set_hovered(*hovered && this.settings.motion.expressive());
                                                            }))
                                                            .shadow(mix_shadows(
                                                                &theme.shadow_cta(),
                                                                &theme.shadow_cta_hover(),
                                                                send_hp,
                                                            ))
                                                            .active(|s| s.shadow(theme.shadow_cta_active()))
                                                            .focus_visible(|s| {
                                                                if theme.contrast {
                                                                    s.shadow(theme.shadow_composer_focus())
                                                                } else {
                                                                    s.bg(theme.accent_hover).shadow(theme.shadow_cta_hover())
                                                                }
                                                            })
                                                            .on_mouse_down(MouseButton::Left, keep_composer_focus)
                                                            .on_click(cx.listener(|this, ev, window, cx| {
                                                                this.send_current_input(cx);
                                                                this.restore_composer_focus_on_key_click(ev, window, cx);
                                                            }))
                                                            .when(mode.expressive(), |el| {
                                                                el.child(render_star_border(theme, &self.star_border))
                                                            })
                                                    })
                                                    .when(!can_send, |el| el.opacity(0.38))
                                                    .child(Icon::Send.render(px(16.0), theme.on_accent, send_hp))
                                            }),
                                    ),
                            ),
                    ),
            )
            // Bottom-right Powered by OSTAVER animated 7-letter vector wordmark (`md:absolute md:right-4 md:bottom-3`)
            .child(
                div()
                    .id("ostaver-footer-row")
                    .absolute()
                    .right_4()
                    .bottom_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted)
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        // The wordmark itself handles its own clicks first
                        // (painted later = dispatched first, and stops
                        // propagation), so this row handler only fires
                        // for the label + gap area around it.
                        cx.stop_propagation();
                        crate::theme::open_external_url("https://ostaver.com", cx);
                    })
                    .child(text.powered_by())
                    .child(render_ostaver_wordmark(
                        "ostaver-footer",
                        theme,
                        false,
                        elapsed,
                        ost_hover_p,
                        Some(Box::new(cx.listener(|this, hovered: &bool, _, cx| {
                            this.ostaver_hovered = *hovered;
                            cx.notify();
                        }))),
                    )),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_toolbar_pill(
        &self,
        pill: ToolbarPill,
        id: &'static str,
        icon: Icon,
        label: Option<&'static str>,
        active: Option<bool>,
        tooltip: PillTooltip,
        keyboard_enabled: bool,
        theme: crate::theme::UtterTheme,
        now: Instant,
        on_click: impl Fn(&mut Self, &ClickEvent, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let PillPaint {
            mode,
            hover,
            selection,
            press,
        } = self.toolbar_pill_paint(pill, now, cx);
        let clear = gpui::rgba(0x00000000);
        let on_bg = hover_mix(theme.accent, theme.accent_hover, hover);
        let on_fg = theme.on_accent;
        let pressure = press.max(0.0);
        let cf = theme.contrast_factor.clamp(0.0, 1.0);
        let bg = hover_mix(hover_mix(clear, theme.surface_2, hover), on_bg, selection);
        let idle_border = hover_mix(clear, theme.border_strong(), hover * (0.55 + 0.45 * cf));
        let on_border = hover_mix(theme.violet, theme.accent, hover);
        let border = hover_mix(
            hover_mix(idle_border, on_border, selection),
            theme.accent_ink,
            pressure * 0.34,
        );
        let fg = hover_mix(hover_mix(theme.muted, theme.fg, hover), on_fg, selection);
        let glyph_scale = 1.0 + hover * mode.travel(0.05, 0.0) - press * mode.travel(0.10, 0.05);
        let tuck = pressure * mode.travel(1.2, 0.6);
        let elevation = selection * (1.0 - pressure * 0.75);
        let shadow = (elevation > 0.01).then(|| {
            let mut stack = theme.shadow_pill_active();
            for layer in &mut stack {
                layer.color.a *= elevation;
                if !layer.inset {
                    layer.offset.y += px(-tuck);
                }
            }
            stack
        });

        let is_icon_only = label.is_none();

        div()
            .relative()
            .flex()
            .child(
                div()
                    .id(id)
                    .when(keyboard_enabled, |el| el.tab_index(0))
                    .role(Role::Button)
                    .aria_label(label.unwrap_or(tooltip.text))
                    .when_some(active, |el, active| {
                        el.aria_toggled(if active {
                            Toggled::True
                        } else {
                            Toggled::False
                        })
                    })
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .min_w(px(32.0))
                    .min_h(px(32.0))
                    .gap(px(6.5))
                    .rounded(radius::MD)
                    .border(px(theme.border_width()))
                    .border_color(border)
                    .bg(bg)
                    .px(if is_icon_only { px(7.0) } else { px(11.5) })
                    .py(px(6.0))
                    .when_some(shadow, |el, s| el.shadow(s))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(fg)
                    .when(!mode.animated(), |el| {
                        el.active(|s| {
                            if theme.contrast {
                                s.border_color(theme.accent_ink)
                                    .shadow(theme.shadow_cta_active())
                            } else {
                                s.shadow(theme.shadow_cta_active())
                            }
                        })
                    })
                    .focus_visible(|s| {
                        s.shadow(if theme.contrast {
                            theme.shadow_composer_focus()
                        } else {
                            theme.shadow_md()
                        })
                    })
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.toolbar_pill_hover(pill, *hovered, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event, window, cx| {
                            keep_composer_focus(event, window, cx);
                            this.toolbar_pill_press(pill, cx);
                        }),
                    )
                    .on_click(cx.listener(move |this, event, window, cx| {
                        if matches!(event, ClickEvent::Keyboard(_)) {
                            this.toolbar_pill_press(pill, cx);
                        }
                        on_click(this, event, window, cx);
                    }))
                    .child(
                        div()
                            .relative()
                            .top(px(tuck))
                            .size(px(15.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon.render(px(15.0 * glyph_scale), fg, hover.max(selection))),
                    )
                    .when_some(label, |el, text| {
                        el.child(div().relative().top(px(tuck)).child(text))
                    }),
            )
            // Floating tooltip positioned cleanly in the footer strip below the composer
            // so it never obscures typed draft text, at priority 1 (below modals/popovers).
            .when_some(tooltip.presentation, |el, (alpha, top_offset)| {
                el.child(
                    deferred(
                        div()
                            .absolute()
                            .when(tooltip.align_right, |d| d.right_0())
                            .when(!tooltip.align_right, |d| d.left_0())
                            .top(top_offset)
                            .opacity(alpha)
                            .whitespace_nowrap()
                            .px_2p5()
                            .py_1()
                            .rounded(radius::SM)
                            .border(px(theme.border_width()))
                            .border_color(theme.border_strong())
                            .bg(theme.surface)
                            .shadow(theme.shadow_md())
                            .text_size(px(11.2))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg)
                            .child(tooltip.text),
                    )
                    .with_priority(1),
                )
            })
            .into_any_element()
    }
}

fn goal_time(ms: u64) -> String {
    let seconds = ms / 1000;
    let minutes = seconds / 60;
    if minutes < 60 {
        format!("{minutes:02}:{:02}", seconds % 60)
    } else {
        format!("{}:{:02}:{:02}", minutes / 60, minutes % 60, seconds % 60)
    }
}

fn goal_cost(usd: f64) -> String {
    if usd > 0.0 && usd < 0.01 {
        crate::usage::format_cost_compact(usd)
    } else {
        format!("${usd:.2}")
    }
}

/// Crisp anti-aliased circular progress ring drawn clockwise from 12 o'clock.
pub(super) fn render_progress_ring(
    diameter: f32,
    stroke: f32,
    frac: f32,
    track: Hsla,
    fill: Hsla,
) -> impl IntoElement {
    let clamped = frac.clamp(0.0, 1.0);
    div().size(px(diameter)).flex_shrink_0().child(
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                use std::f32::consts::{FRAC_PI_2, TAU};
                let cx = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                let cy = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
                let r = ((f32::from(bounds.size.width).min(f32::from(bounds.size.height))
                    - stroke)
                    * 0.5)
                    .max(1.0);

                let steps = 40usize;
                let mut track_pb = PathBuilder::stroke(px(stroke));
                for i in 0..=steps {
                    let a = -FRAC_PI_2 + TAU * (i as f32 / steps as f32);
                    let p = point(px(cx + r * a.cos()), px(cy + r * a.sin()));
                    if i == 0 {
                        track_pb.move_to(p);
                    } else {
                        track_pb.line_to(p);
                    }
                }
                if let Ok(path) = track_pb.build() {
                    window.paint_path(path, track);
                }

                if clamped > 0.001 {
                    let arc_steps = ((steps as f32 * clamped).ceil() as usize).max(2);
                    let mut arc_pb = PathBuilder::stroke(px(stroke));
                    for i in 0..=arc_steps {
                        let t = (i as f32 / arc_steps as f32) * clamped;
                        let a = -FRAC_PI_2 + TAU * t;
                        let p = point(px(cx + r * a.cos()), px(cy + r * a.sin()));
                        if i == 0 {
                            arc_pb.move_to(p);
                        } else {
                            arc_pb.line_to(p);
                        }
                    }
                    if let Ok(path) = arc_pb.build() {
                        window.paint_path(path, fill);
                    }
                }
            },
        )
        .size_full(),
    )
}

#[cfg(test)]
mod motion_tests {
    use super::{
        ComposerMotion, MotionCue, MotionMode, SlashPalette, ToolbarPill, pill_press,
        slash_duration, slash_row_reveal,
    };
    use crate::commands::SLASH_COMMANDS;
    use std::time::{Duration, Instant};

    #[test]
    fn slash_cascade_starts_near_composer_and_none_has_no_stagger() {
        let full = MotionMode::Full;
        assert!(slash_row_reveal(full, 0.16, 5, 6).0 > 0.0);
        assert_eq!(slash_row_reveal(full, 0.16, 0, 6), (0.0, 1.0));
        assert_eq!(
            slash_row_reveal(full, slash_duration(full) + 0.001, 0, 6),
            (1.0, 0.0)
        );
        assert_eq!(
            slash_row_reveal(MotionMode::Balanced, 0.0, 0, 6),
            (1.0, 0.0)
        );
        assert_eq!(slash_row_reveal(MotionMode::None, 0.0, 0, 6), (1.0, 0.0));
    }

    #[test]
    fn slash_exit_and_reopen_retarget_smoothly_and_none_unmounts() {
        let now = Instant::now();
        let full = MotionMode::Full;
        let mut palette = SlashPalette::default();
        palette.set_matches(0b111111, full, now);
        assert!(palette.is_open());
        assert_eq!(palette.panel_alpha(now, full), 0.0);

        let mid_open = now + Duration::from_millis(120);
        let open_alpha = palette.panel_alpha(mid_open, full);
        assert!(open_alpha > 0.0 && open_alpha < 1.0);

        // Close mid-open: immediately non-interactive, visibly exiting from painted alpha.
        palette.set_matches(0, full, mid_open);
        assert!(!palette.is_open());
        assert!(palette.is_visible());
        assert!((palette.panel_alpha(mid_open, full) - open_alpha).abs() < 1e-4);

        let mid_close = mid_open + Duration::from_millis(90);
        let close_alpha = palette.panel_alpha(mid_close, full);
        assert!(close_alpha > 0.0 && close_alpha < open_alpha);
        assert!(palette.advance(mid_close, full));

        // Reopen mid-close: continues from current close alpha with no snap.
        palette.set_matches(0b000010, full, mid_close);
        assert!(palette.is_open());
        assert!((palette.panel_alpha(mid_close, full) - close_alpha).abs() < 1e-4);

        // Close completely after exit duration.
        palette.set_matches(0, full, mid_close);
        let after_exit = mid_close + Duration::from_secs_f32(full.duration(MotionCue::SlashExit));
        assert!(!palette.advance(after_exit, full));
        assert!(!palette.is_visible());

        // MotionMode::None unmounts immediately.
        palette.set_matches(0b111111, MotionMode::None, now);
        assert!(palette.is_open());
        palette.set_matches(0, MotionMode::None, now);
        assert!(!palette.is_visible());
    }

    #[test]
    fn slash_search_filters_instantly_and_animates_leaving_rows() {
        let now = Instant::now();
        let full = MotionMode::Full;
        let mut palette = SlashPalette::default();
        palette.set_matches(super::ALL_SLASH_ROWS, full, now);
        // Settle the opening cascade so steady rows are at 1.0.
        let settled = now + *super::stagger::DURATION;
        assert!(!palette.advance(settled, full));

        // Search "/c" -> only Compact matches immediately.
        let compact_idx = SLASH_COMMANDS
            .iter()
            .position(|c| c.slug == "compact")
            .unwrap();
        palette.set_matches(1 << compact_idx, full, settled);
        assert_eq!(palette.selected().unwrap().slug, "compact");
        assert!(palette.is_open());
        // Filtered-out rows stay in mask while animating out, but cannot be selected.
        assert!(!palette.select_row((compact_idx + 1) % SLASH_COMMANDS.len()));
        assert_eq!(palette.mask(), super::ALL_SLASH_ROWS);

        let mid_filter = settled + Duration::from_millis(80);
        let other = (compact_idx + 1) % SLASH_COMMANDS.len();
        let p = palette.row_presence(other, mid_filter, full).unwrap();
        assert!(p > 0.0 && p < 1.0);
        assert!(
            palette
                .row_presence(compact_idx, mid_filter, full)
                .is_none()
        );

        // After SlashFilter duration, leaving rows unmount cleanly.
        let done = settled + Duration::from_secs_f32(full.duration(MotionCue::SlashFilter));
        assert!(!palette.advance(done, full));
        assert_eq!(palette.mask(), 1 << compact_idx);

        // MotionMode::Full while cascade is still running: typing cancels cascade so match is instant.
        let mut early = SlashPalette::default();
        early.set_matches(super::ALL_SLASH_ROWS, full, now);
        let quick = now + Duration::from_millis(40);
        early.set_matches(1 << compact_idx, full, quick);
        assert!(early.cascade.is_none());
        assert_eq!(early.selected().unwrap().slug, "compact");
        // Book (rank 0, top row) had not revealed yet (alpha == 0), so it does not pop in to leave.
        assert_eq!(early.rows[0].is_some(), compact_idx == 0);
    }

    #[test]
    fn pill_retarget_and_mode_settlement_do_not_replay() {
        let now = Instant::now();
        let full = MotionMode::Full;
        let mut motion = ComposerMotion::default();
        let slash = ToolbarPill::Slash as usize;
        motion.pills[slash].pressed_at = Some(now);
        assert!(motion.advance(full, now + Duration::from_millis(70), 0.07, true));
        let selected = motion.pills[slash].selection;
        assert!(selected > 0.0 && selected < 1.0);
        assert!(pill_press(full, 0.07) > 0.9);
        assert!(motion.advance(full, now + Duration::from_millis(90), 0.02, false));
        assert!(
            motion.pills[slash].selection < selected,
            "reverse from the current paint"
        );
        motion.settle(true);
        assert!(!motion.advance(MotionMode::None, now, 0.0, true));
        assert_eq!(motion.pills[slash].selection, 1.0);
        assert!(!motion.advance(full, now, 0.0, true));
        assert_eq!(pill_press(MotionMode::None, 0.07), 0.0);
    }
}
