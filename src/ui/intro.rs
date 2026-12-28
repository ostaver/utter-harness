//! First-launch intro: OSTAVER black-hole splash that collapses into the Utter emblem,
//! then a five-step onboarding card (welcome, chat, tools, provider, shortcuts).

use crate::app_text::Language;
use crate::assets::FONT_MONO;
use crate::models::{AgentPhase, MotionMode, ProviderMode};
use crate::theme::{
    ThemeLook, ThemeMode, UtterTheme, ease_crossfade, ease_reveal, ease_spring, hover_mix,
    mix_shadows, radius, reveal, spacing, typography, with_alpha,
};
use crate::ui::animations::{
    HOVER_CONTROL, render_accretion, render_intro_glow, render_matrix_pill, render_signal_line,
    render_slant_bar,
};
use crate::ui::app::UtterApp;
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::f32::consts::PI;
use std::time::Instant;

pub const INTRO_STEPS: usize = 5;
const CHAT_WRITE_AT: f32 = 1.15;
const CHAT_WRITE_DURATION: f32 = 2.45;
/// Each Full illustration plays once, then holds its final frame in place.
const FULL_VISUAL: [f32; INTRO_STEPS] = [1.4, CHAT_WRITE_AT + CHAT_WRITE_DURATION, 3.0, 2.4, 1.1];
/// Fixed splash stage; canvases position against it.
const STAGE_W: f32 = 560.0;
const STAGE_H: f32 = 420.0;
const STAGE_CY: f32 = 165.0;
/// Fixed visual box inside the card's left pane.
const VIS_W: f32 = 340.0;
const VIS_H: f32 = 320.0;

#[derive(Clone, Copy)]
struct IntroTiming {
    mode: MotionMode,
    splash: f32,
    splash_out: f32,
    card_in: f32,
    step_in: f32,
    close: f32,
}

impl IntroTiming {
    fn new(mode: MotionMode) -> Self {
        let (splash, splash_out, card_in, step_in, close) = match mode {
            MotionMode::Full => (4.6, 0.44, 0.62, 0.5, 0.46),
            MotionMode::Balanced => (0.64, 0.18, 0.21, 0.18, 0.18),
            MotionMode::None => (0.0, 0.0, 0.0, 0.0, 0.0),
        };
        Self {
            mode,
            splash,
            splash_out,
            card_in,
            step_in,
            close,
        }
    }

    fn step_duration(self, step: usize) -> f32 {
        if self.mode.expressive() {
            FULL_VISUAL[step]
        } else {
            self.step_in
        }
    }
}

pub struct IntroState {
    launch_at: Option<Instant>,
    step: usize,
    prev_step: usize,
    step_at: Option<Instant>,
    closing_at: Option<Instant>,
}

impl IntroState {
    pub fn new(now: Instant, mode: MotionMode) -> Self {
        Self {
            launch_at: mode.animated().then_some(now),
            step: 0,
            prev_step: 0,
            step_at: None,
            closing_at: None,
        }
    }

    pub fn is_opaque(&self) -> bool {
        self.closing_at.is_none()
    }

    fn launch_age(&self, now: Instant) -> Option<f32> {
        self.launch_at.map(|at| age(now, at))
    }

    fn in_splash(&self, now: Instant, timing: IntroTiming) -> bool {
        self.launch_age(now).is_some_and(|s| s < timing.splash)
    }

    fn step_age(&self, now: Instant, timing: IntroTiming) -> f32 {
        let duration = timing.step_duration(self.step);
        let elapsed = if let Some(at) = self.step_at {
            age(now, at)
        } else if let Some(s) = self.launch_age(now) {
            // The first step starts at handoff, without storing a future Instant.
            (s - timing.splash).max(0.0)
        } else {
            duration
        };
        elapsed.min(duration)
    }

    fn go_to(&mut self, step: usize, now: Instant, mode: MotionMode) -> bool {
        if step == self.step || step >= INTRO_STEPS {
            return false;
        }
        self.prev_step = self.step;
        self.step = step;
        self.step_at = mode.animated().then_some(now);
        true
    }

    fn snap(&mut self) {
        self.launch_at = None;
        self.prev_step = self.step;
        self.step_at = None;
    }

    fn begin_close(&mut self, now: Instant) -> bool {
        if self.closing_at.is_some() {
            return false;
        }
        self.closing_at = Some(now);
        true
    }

    fn exit_complete(&self, now: Instant, timing: IntroTiming) -> bool {
        self.closing_at
            .is_some_and(|at| age(now, at) >= timing.close)
    }

    fn animating(&self, now: Instant, timing: IntroTiming) -> bool {
        if !timing.mode.animated() {
            return false;
        }
        if self.closing_at.is_some() {
            // Request the teardown frame until settle_intro has actually removed the overlay.
            return true;
        }
        self.launch_age(now)
            .is_some_and(|s| s < timing.splash + timing.splash_out.max(timing.card_in))
            || self.step_age(now, timing) < timing.step_duration(self.step)
    }
}

fn age(now: Instant, start: Instant) -> f32 {
    now.saturating_duration_since(start).as_secs_f32()
}

fn ramp(t: f32, start: f32, dur: f32) -> f32 {
    if dur == 0.0 {
        1.0
    } else {
        ((t - start) / dur).clamp(0.0, 1.0)
    }
}

fn ease(t: f32, start: f32, dur: f32) -> f32 {
    ease_reveal(ramp(t, start, dur))
}

/// `(opacity, remaining travel)` of a slide-and-fade entrance starting at `start`.
fn slide(t: f32, start: f32, dur: f32) -> (f32, f32) {
    reveal(ramp(t, start, dur))
}

fn ease_in(x: f32) -> f32 {
    x * x * x
}

/// Utter emblem tile: Blurple square with the Cloud swirl, optionally rotated/scaled via GPU transform.
fn emblem_scaled(theme: UtterTheme, base_size: f32, swirl_rot: f32, scale: f32) -> Div {
    let visual = base_size * scale;
    div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(visual.max(1.0)))
        .rounded((radius::MD * scale).min(px(visual * 0.5)))
        .when(theme.contrast, |el| {
            el.border(px(1.5)).border_color(theme.violet)
        })
        .bg(theme.accent)
        .shadow(theme.shadow_cta())
        .overflow_hidden()
        .child(
            svg()
                .path("utter-swirl.svg")
                .size(px(base_size))
                .flex_shrink_0()
                .text_color(theme.on_accent)
                .with_transformation(
                    Transformation::rotate(radians(swirl_rot)).with_scaling(size(scale, scale)),
                ),
        )
}

fn emblem(theme: UtterTheme, size: f32, swirl_rot: f32) -> Div {
    emblem_scaled(theme, size, swirl_rot, 1.0)
}

fn keycap(theme: UtterTheme, label: &str) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .min_w(px(26.0))
        .h(px(26.0))
        .px_2()
        .rounded(radius::XS)
        .when(theme.contrast, |el| {
            el.border(px(1.5)).border_color(theme.line_strong)
        })
        .bg(theme.surface)
        .shadow(theme.shadow_kbd_key())
        .font_family(FONT_MONO)
        .text_size(typography::CAPTION)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.fg)
        .child(label.to_string())
}

fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split('/').next().unwrap_or(rest)
}

fn chars_prefix(s: &str, n: usize) -> &str {
    s.char_indices().nth(n).map_or(s, |(i, _)| &s[..i])
}

impl UtterApp {
    pub fn intro_next(&mut self, cx: &mut Context<Self>) {
        let Some(intro) = self.intro.as_ref() else {
            return;
        };
        if intro.closing_at.is_some() {
            return;
        }
        if intro.in_splash(Instant::now(), IntroTiming::new(self.settings.motion)) {
            self.intro_skip_splash(cx);
        } else if intro.step + 1 < INTRO_STEPS {
            self.intro_go_to(intro.step + 1, cx);
        } else {
            self.finish_intro();
            cx.notify();
        }
    }

    pub fn intro_back(&mut self, cx: &mut Context<Self>) {
        if let Some(step) = self.intro.as_ref().and_then(|i| i.step.checked_sub(1)) {
            self.intro_go_to(step, cx);
        }
    }

    fn intro_skip_splash(&mut self, cx: &mut Context<Self>) {
        if let Some(intro) = self.intro.as_mut()
            && intro.closing_at.is_none()
            && intro.launch_at.is_some()
            && intro.step_at.is_none()
        {
            // Continue means step one even if the click lands just as the splash ends.
            intro.snap();
            cx.notify();
        }
    }

    fn intro_go_to(&mut self, step: usize, cx: &mut Context<Self>) {
        if let Some(intro) = self.intro.as_mut()
            && intro.closing_at.is_none()
        {
            let leaving_provider = intro.step == 3;
            if intro.go_to(step, Instant::now(), self.settings.motion) {
                if leaving_provider {
                    // Pick up a key typed on the provider step.
                    self.refresh_models(cx);
                }
                cx.notify();
            }
        }
    }

    fn dismiss_intro(&mut self, cx: &mut Context<Self>) {
        if self.intro.as_ref().is_some_and(|i| i.step == 3) {
            self.refresh_models(cx);
        }
        self.finish_intro();
        cx.notify();
    }

    /// Records onboarding as seen and removes or fades the overlay.
    pub fn finish_intro(&mut self) {
        let Some(intro) = self.intro.as_mut() else {
            return;
        };
        let now = Instant::now();
        if !intro.begin_close(now) {
            return;
        }
        if intro.exit_complete(now, IntroTiming::new(self.settings.motion)) {
            self.intro = None;
        }
        // The hero can enter underneath the fade; None reveals the workspace immediately.
        self.empty_opened_at = now;
        self.intro_seen = true;
        self.pending_composer_focus = true;
        self.persist();
    }

    /// Drops the overlay once its exit fade has finished.
    pub fn settle_intro(&mut self) {
        let timing = IntroTiming::new(self.settings.motion);
        if self
            .intro
            .as_ref()
            .is_some_and(|intro| intro.exit_complete(Instant::now(), timing))
        {
            self.intro = None;
        }
    }

    pub(super) fn intro_animating(&self) -> bool {
        self.intro.as_ref().is_some_and(|intro| {
            intro.animating(Instant::now(), IntroTiming::new(self.settings.motion))
        })
    }

    pub(super) fn snap_intro_motion(&mut self) {
        if let Some(intro) = self.intro.as_mut() {
            if intro.closing_at.is_some() {
                self.intro = None;
            } else {
                intro.snap();
            }
        }
    }

    /// Keyboard navigation while the intro is open. Returns `true` when the key was consumed.
    pub fn handle_intro_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(intro) = self.intro.as_ref() else {
            return false;
        };
        if intro.closing_at.is_some() {
            return true;
        }
        match key {
            "enter" | "right" | "space" => self.intro_next(cx),
            "left" => self.intro_back(cx),
            "escape" => self.dismiss_intro(cx),
            _ => {}
        }
        true
    }

    pub fn render_intro(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(intro) = self.intro.as_ref() else {
            return div().into_any_element();
        };
        let theme = self.theme();
        let timing = IntroTiming::new(self.settings.motion);
        let now = Instant::now();
        let closing = intro.closing_at.is_some();
        // Close fades the frame on which it was triggered, including from the splash.
        let playhead = intro.closing_at.unwrap_or(now);
        let close = intro.closing_at.map_or(0.0, |at| {
            ease_crossfade(ramp(age(now, at), 0.0, timing.close))
        });
        let step = intro.step;
        let step_t = intro.step_age(playhead, timing);
        if (closing || step != 0) && self.greeting_input.read(cx).focus_handle.is_focused(window)
            || (closing || step != 3)
                && (self.api_key_input.read(cx).focus_handle.is_focused(window)
                    || self
                        .api_base_url_input
                        .read(cx)
                        .focus_handle
                        .is_focused(window))
        {
            window.focus(&self.root_focus, cx);
        }

        let s = intro.launch_age(playhead);
        let in_splash = intro.in_splash(playhead, timing);
        let splash = s.and_then(|s| {
            let out = ramp(s, timing.splash, timing.splash_out);
            (out < 1.0).then(|| self.render_intro_splash(theme, timing.mode, s, out, in_splash, cx))
        });
        let card = (!in_splash).then(|| {
            let (card_in, card_rest) =
                s.map_or((1.0, 0.0), |s| slide(s, timing.splash, timing.card_in));
            self.render_intro_card(
                theme,
                step,
                intro.prev_step,
                step_t,
                card_in,
                card_rest,
                close,
                timing,
                window,
                cx,
            )
        });

        div()
            .id("intro-overlay")
            .absolute()
            .top(px(crate::ui::titlebar::TITLEBAR_HEIGHT))
            .left_0()
            .right_0()
            .bottom_0()
            .occlude()
            .bg(theme.sidebar)
            .opacity(1.0 - close)
            .child(crate::ui::animations::render_slant_backdrop_inset(
                theme, 0.0,
            ))
            .when_some(splash, |el, splash| el.child(splash))
            .when_some(card, |el, card| el.child(card))
            .when(closing, |el| el.child(div().absolute().inset_0().occlude()))
            .into_any_element()
    }

    fn render_intro_splash(
        &self,
        theme: UtterTheme,
        mode: MotionMode,
        s: f32,
        out: f32,
        in_splash: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = self.settings.language;
        let brand = if mode.expressive() {
            self.render_intro_full_splash(theme, s)
        } else {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_3()
                .opacity(ease(s, 0.0, 0.16))
                .child(emblem(theme, 72.0, 0.0))
                .child(
                    div()
                        .text_size(typography::HERO)
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.fg)
                        .child("Utter"),
                )
                .child(
                    div()
                        .text_size(typography::BODY)
                        .text_color(theme.muted)
                        .child(text.empty_subtitle()),
                )
                .into_any_element()
        };
        div()
            .id("intro-splash-wrap")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .opacity(1.0 - ease_crossfade(out))
                    .mt(px(-mode.travel(10.0, 0.0) * (1.0 - (1.0 - out).powi(2))))
                    .child(brand),
            )
            .when(in_splash, |el| {
                el.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom(px(28.0))
                        .flex()
                        .justify_center()
                        .child(self.intro_continue_button(
                            theme,
                            "intro:splash-continue",
                            text.intro_continue(),
                            Self::intro_skip_splash,
                            cx,
                        )),
                )
            })
            .into_any_element()
    }

    fn render_intro_full_splash(&self, theme: UtterTheme, s: f32) -> AnyElement {
        let text = self.settings.language;
        let cx0 = STAGE_W * 0.5;
        let cy0 = STAGE_CY;

        // Act 1: the OSTAVER black hole forms, its accretion disk opens
        let appear = ease(s, 0.15, 1.1);
        let collapse = ease_in(ramp(s, 2.65, 0.55));
        let hole_scale = (0.78 + 0.22 * appear) * (1.0 - collapse);
        let hole_rot = -0.2 * s - 2.8 * collapse;
        let hole_alpha = appear * (1.0 - collapse);
        let mark_fade = 1.0 - ease(s, 2.3, 0.4);

        // Act 2: it swallows itself and the Utter emblem springs out of the singularity
        let emblem_t = ramp(s, 2.95, 0.8);
        let emblem_scale = ease_spring(emblem_t);
        let emblem_alpha = ease(s, 2.95, 0.3);
        let emblem_size = 92.0 * emblem_scale;
        let unwind = (1.0 - ease(s, 2.95, 1.1)) * -2.4;
        let (title_p, title_rest) = slide(s, 3.35, 0.6);
        let (tag_p, tag_rest) = slide(s, 3.55, 0.6);

        let ring_open = ease(s, 0.55, 1.3) * (1.0 - collapse) + ease(s, 3.2, 1.1) * 0.62;
        let ring_r = 62.0 - 10.0 * collapse.max(ease(s, 3.0, 0.5));
        let ring_spin = 0.85 * s + 5.0 * collapse;
        let glow = ease(s, 0.0, 1.4) * (1.0 - 0.4 * collapse) + 0.35 * emblem_alpha;

        let mut stage = div()
            .relative()
            .w(px(STAGE_W))
            .h(px(STAGE_H))
            .flex_shrink_0()
            .child(render_intro_glow(theme, cx0, cy0, 230.0, glow.min(1.2)));

        if hole_alpha > 0.01 {
            stage = stage.child(
                svg()
                    .path("ostaver-black-hole.svg")
                    .absolute()
                    .left(px(cx0 - 72.0))
                    .top(px(cy0 - 72.0))
                    .size(px(144.0))
                    .text_color(theme.fg)
                    .with_transformation(
                        Transformation::rotate(radians(hole_rot))
                            .with_scaling(size(hole_scale, hole_scale))
                            .with_alpha(hole_alpha),
                    ),
            );
        }

        stage = stage.child(render_accretion(
            theme,
            cx0,
            cy0,
            ring_r,
            ring_open.min(1.0),
            ring_spin,
            (appear * (1.0 - collapse)).max(emblem_alpha * 0.8),
        ));

        // OSTAVER wordmark, letters rising in a stagger
        if mark_fade > 0.01 {
            for i in 0..7usize {
                let (p, rest) = slide(s, 1.05 + i as f32 * 0.07, 0.6);
                if p <= 0.0 {
                    continue;
                }
                stage = stage.child(
                    svg()
                        .path(format!("ostaver-letter-{i}.svg"))
                        .absolute()
                        .left(px(cx0 - 78.0))
                        .top(px(cy0 + 104.0))
                        .w(px(156.0))
                        .h(px(52.0))
                        .text_color(with_alpha(theme.fg, p * mark_fade))
                        // Sprite transforms are not pixel-snapped, so the letters glide
                        .with_transformation(Transformation::translate(point(
                            px(0.0),
                            px(rest * 12.0),
                        ))),
                );
            }
            let (presents_in, presents_rest) = slide(s, 1.7, 0.55);
            let presents_p = presents_in * mark_fade;
            stage = stage.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(cy0 + 170.0 + presents_rest * 6.0))
                    .flex()
                    .justify_center()
                    .opacity(presents_p)
                    .font_family(FONT_MONO)
                    .text_size(typography::MICRO)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted)
                    .child(text.intro_presents()),
            );
            // Only the visible wordmark is a link.
            if ease(s, 1.05, 0.6) * mark_fade > 0.35 {
                stage = stage.child(
                    div()
                        .id("intro-ostaver-mark")
                        .absolute()
                        .left(px(cx0 - 78.0))
                        .top(px(cy0 + 104.0))
                        .w(px(156.0))
                        .h(px(52.0))
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                            crate::theme::open_external_url("https://ostaver.com", cx);
                        }),
                );
            }
        }

        if emblem_alpha > 0.01 {
            stage = stage
                .child(
                    div()
                        .absolute()
                        .left(px(cx0 - emblem_size * 0.5))
                        .top(px(cy0 - emblem_size * 0.5))
                        .opacity(emblem_alpha)
                        .child(emblem_scaled(theme, 92.0, unwind, emblem_scale.max(0.02))),
                )
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(cy0 + 84.0 + title_rest * 10.0))
                        .flex()
                        .justify_center()
                        .items_baseline()
                        .opacity(title_p)
                        .text_size(typography::SPLASH)
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.fg)
                        .child("Utter")
                        .child(div().text_color(theme.accent).child(".")),
                )
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(cy0 + 144.0 + tag_rest * 8.0))
                        .flex()
                        .justify_center()
                        .items_center()
                        .gap_2()
                        .opacity(tag_p)
                        .child(render_slant_bar(theme.accent, 22.0))
                        .child(
                            div()
                                .text_size(typography::BODY)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.muted)
                                .child(text.empty_subtitle()),
                        )
                        .child(render_slant_bar(theme.accent, 22.0)),
                );
        }

        stage.into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_intro_card(
        &self,
        theme: UtterTheme,
        step: usize,
        prev: usize,
        step_t: f32,
        card_in: f32,
        card_rest: f32,
        close: f32,
        timing: IntroTiming,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = self.settings.language;
        let (chip, title, body) = text.intro_step(step);
        let chip: SharedString = if text == Language::English {
            chip.to_uppercase().into()
        } else {
            chip.into()
        };
        let last = step + 1 == INTRO_STEPS;
        let mode = timing.mode;
        let dir = if step >= prev { 1.0 } else { -1.0 };
        // Balanced fades the whole step together; only Full staggers and travels by line.
        let item = |k: usize| -> (f32, f32) {
            let (p, rest) = slide(step_t, mode.stagger(k, 3), timing.step_in);
            (p, dir * rest * mode.travel(14.0, 0.0))
        };
        let (vis_p, vis_rest) = slide(step_t, 0.0, timing.step_in);
        let visual_t = if mode.expressive() {
            step_t
        } else {
            FULL_VISUAL[step]
        };

        let visual = match step {
            0 => self.intro_visual_welcome(theme, mode, visual_t),
            1 => self.intro_visual_chat(theme, visual_t),
            2 => self.intro_visual_tools(theme, visual_t),
            3 => self.intro_visual_provider(theme, mode, visual_t),
            _ => self.intro_visual_done(theme, mode, visual_t),
        };
        let control = match step {
            0 => Some(self.intro_control_welcome(theme, window, cx)),
            3 => Some(self.intro_control_provider(theme, window, cx)),
            4 => Some(self.intro_control_shortcuts(theme, mode, visual_t)),
            _ => None,
        };
        let hp_back = if step > 0 {
            self.hover_p("intro:back", HOVER_CONTROL, cx)
        } else {
            0.0
        };
        let hp_skip = if last {
            0.0
        } else {
            self.hover_p("intro:skip", HOVER_CONTROL, cx)
        };

        let left = div()
            .relative()
            .w(relative(0.44))
            .min_w(px(280.0))
            .h_full()
            .flex_shrink(1.0)
            .bg(theme.sidebar)
            .when(theme.contrast, |el| {
                el.border_r(px(1.5)).border_color(theme.line)
            })
            .overflow_hidden()
            .child(crate::ui::animations::render_slant_backdrop_inset(
                theme, 0.0,
            ))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .relative()
                            .w(px(VIS_W))
                            .h(px(VIS_H))
                            .flex_shrink_0()
                            .opacity(vis_p)
                            .mt(px(vis_rest * mode.travel(10.0, 0.0)))
                            .child(visual),
                    ),
            );

        let (p0, x0) = item(0);
        let (p1, x1) = item(1);
        let (p2, x2) = item(2);
        let (p3, x3) = item(3);

        let top_row = div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .opacity(p0)
                    .ml(px(x0))
                    .child(render_slant_bar(theme.accent, 16.0))
                    .child(
                        div()
                            .px_2()
                            .py_0p5()
                            .rounded(radius::XS)
                            .when(theme.contrast, |el| {
                                el.border(px(1.5)).border_color(theme.accent_soft_border())
                            })
                            .bg(theme.accent_soft)
                            .font_family(FONT_MONO)
                            .text_size(typography::CAPTION)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.accent_ink)
                            .child(chip),
                    )
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(typography::CAPTION)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted)
                            .child(format!("{:02} / {:02}", step + 1, INTRO_STEPS)),
                    ),
            )
            .when(!last, |el| {
                el.child(
                    div()
                        .id("intro-skip")
                        .cursor_pointer()
                        .px_2p5()
                        .py_1()
                        .rounded(radius::SM)
                        .text_size(typography::SM)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hover_mix(theme.muted, theme.fg, hp_skip))
                        .bg(hover_mix(gpui::rgba(0x00000000), theme.surface_2, hp_skip))
                        .on_hover(cx.listener(|this, h: &bool, _, cx| {
                            this.set_hover("intro:skip", *h, cx);
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _: &MouseDownEvent, _, cx| this.dismiss_intro(cx)),
                        )
                        .child(text.intro_skip()),
                )
            });

        let content = div()
            .flex_1()
            .flex()
            .flex_col()
            .justify_center()
            .gap_4()
            .child(
                div()
                    .opacity(p1)
                    .ml(px(x1))
                    .text_size(typography::HERO)
                    .line_height(typography::LEADING_TIGHT)
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.fg)
                    .child(if text == Language::English {
                        let dot_pos = title.len();
                        StyledText::new(format!("{title}.")).with_highlights(vec![(
                            dot_pos..dot_pos + 1,
                            HighlightStyle {
                                color: Some(theme.accent.into()),
                                ..Default::default()
                            },
                        )])
                    } else {
                        StyledText::new(title)
                    }),
            )
            .child(
                div()
                    .opacity(p2)
                    .ml(px(x2))
                    .max_w(px(400.0))
                    .text_size(typography::BODY)
                    .line_height(typography::LEADING_RELAXED)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted)
                    .child(body),
            )
            .when_some(control, |el, control| {
                el.child(div().mt_2().opacity(p3).ml(px(x3)).child(control))
            });

        // Progress: active segment stretches into a bar, completed ones stay Blurple
        let seg_e = ease(step_t, 0.0, mode.travel(0.45, 0.0));
        let mut dots = div().flex().items_center().gap_0p5();
        for i in 0..INTRO_STEPS {
            let dot_key = format!("intro:dot:{i}");
            let hp_dot = self.hover_p(&dot_key, HOVER_CONTROL, cx);
            let act = if i == step {
                seg_e
            } else if i == prev && prev != step {
                1.0 - seg_e
            } else {
                0.0
            };
            let color: Hsla = if i < step {
                with_alpha(theme.accent, 0.5 + 0.35 * hp_dot)
            } else if i == step {
                theme.accent.into()
            } else {
                hover_mix(theme.line_strong, theme.accent_ink, hp_dot).into()
            };
            dots = dots.child(
                div()
                    .id(("intro-dot", i))
                    .cursor_pointer()
                    .py_1p5()
                    .px_1()
                    .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                        this.set_hover(&dot_key, *h, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            window.focus(&this.root_focus, cx);
                            this.intro_go_to(i, cx);
                        }),
                    )
                    .child(
                        div()
                            .h(px(6.0))
                            .w(px(6.0 + 20.0 * act))
                            .rounded(px(3.0))
                            .bg(color),
                    ),
            );
        }

        let footer = div()
            .flex()
            .items_center()
            .justify_between()
            .pt_5()
            .when(theme.contrast, |el| {
                el.border_t(px(1.5)).border_color(theme.line)
            })
            .child(dots)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(step > 0, |el| {
                        el.child(
                            div()
                                .id("intro-back")
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(36.0))
                                .rounded(radius::SM)
                                .when(theme.contrast, |el| {
                                    el.border(px(1.5)).border_color(hover_mix(
                                        theme.line,
                                        theme.line_strong,
                                        hp_back,
                                    ))
                                })
                                .bg(hover_mix(theme.bg, theme.surface_2, hp_back))
                                .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                    this.set_hover("intro:back", *h, cx);
                                }))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        window.focus(&this.root_focus, cx);
                                        this.intro_back(cx);
                                    }),
                                )
                                .child(
                                    svg()
                                        .path("icons/chevron-left.svg")
                                        .size(px(15.0))
                                        .text_color(hover_mix(theme.muted, theme.fg, hp_back)),
                                ),
                        )
                    })
                    .child(self.intro_continue_button(
                        theme,
                        "intro:continue",
                        if last {
                            text.intro_start()
                        } else {
                            text.intro_continue()
                        },
                        Self::intro_next,
                        cx,
                    )),
            );

        let right = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .px(spacing::LOOSE)
            .pt_8()
            .pb_6()
            .child(top_row)
            .child(content)
            .child(footer);

        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p_6()
            .child(
                div()
                    .id("intro-card")
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            window.focus(&this.root_focus, cx);
                        }),
                    )
                    .relative()
                    .flex()
                    .w(px(920.0))
                    .max_w(relative(0.96))
                    .h(px(560.0))
                    .max_h(relative(0.94))
                    .rounded(radius::XL)
                    .when(theme.contrast, |el| {
                        el.border(px(1.5)).border_color(theme.line)
                    })
                    .bg(theme.bg)
                    .shadow(theme.shadow_lg())
                    .overflow_hidden()
                    .opacity(card_in)
                    .mt(px(
                        card_rest * mode.travel(16.0, 3.0) - close * mode.travel(10.0, 0.0)
                    ))
                    .child(left)
                    .child(right),
            )
            .into_any_element()
    }

    fn intro_continue_button(
        &self,
        theme: UtterTheme,
        id: &'static str,
        label: &'static str,
        on_press: fn(&mut Self, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let hp = self.hover_p(id, HOVER_CONTROL, cx);
        div()
            .id(id)
            .cursor_pointer()
            .flex()
            .items_center()
            .gap_2p5()
            .pl_4()
            .pr_1p5()
            .h(px(36.0))
            .rounded(radius::MD)
            .when(theme.contrast, |el| {
                el.border(px(1.5)).border_color(theme.violet)
            })
            .bg(hover_mix(theme.accent, theme.accent_hover, hp))
            .shadow(mix_shadows(
                &theme.shadow_cta(),
                &theme.shadow_cta_hover(),
                hp,
            ))
            .active(|s| s.shadow(theme.shadow_cta_active()))
            .on_hover(cx.listener(move |this, h: &bool, _, cx| this.set_hover(id, *h, cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.root_focus, cx);
                    on_press(this, cx);
                }),
            )
            .child(
                div()
                    .text_size(typography::MD)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.on_accent)
                    .child(label),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(px(22.0))
                    .px_1p5()
                    .rounded(radius::XS)
                    .when(theme.contrast, |el| {
                        el.border_1()
                            .border_color(with_alpha(theme.on_accent, 0.34))
                    })
                    .bg(with_alpha(theme.on_accent, 0.14))
                    .shadow(theme.shadow_kbd_key())
                    .font_family(FONT_MONO)
                    .text_size(typography::MICRO)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.on_accent)
                    .child("\u{21B5}"),
            )
    }

    fn intro_visual_welcome(&self, theme: UtterTheme, mode: MotionMode, t: f32) -> AnyElement {
        let cx0 = VIS_W * 0.5;
        let cy0 = 128.0;
        let label_p = ease(t, 0.25, 0.5);
        div()
            .absolute()
            .inset_0()
            .when(mode.expressive(), |el| {
                el.child(render_intro_glow(theme, cx0, cy0, 170.0, 1.0))
                    .child(render_accretion(
                        theme,
                        cx0,
                        cy0,
                        58.0,
                        0.35 + 0.65 * ease(t, 0.1, 1.3),
                        0.7 * t + 0.8,
                        1.0,
                    ))
            })
            .child(
                div()
                    .absolute()
                    .left(px(cx0 - 48.0))
                    .top(px(cy0 - 48.0))
                    .child(emblem(theme, 96.0, 0.0)),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(cy0 + 92.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .opacity(label_p)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(render_slant_bar(theme.accent, 28.0))
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(typography::MICRO)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.muted)
                                    .child("U\u{2009}T\u{2009}T\u{2009}E\u{2009}R"),
                            )
                            .child(render_slant_bar(theme.accent, 28.0)),
                    )
                    .when(label_p > 0.35, |el| {
                        el.child(
                            div()
                                .id("intro-ostaver-hole")
                                .cursor_pointer()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                    crate::theme::open_external_url("https://ostaver.com", cx);
                                })
                                .child(
                                    svg()
                                        .path("ostaver-black-hole.svg")
                                        .size(px(22.0))
                                        .text_color(theme.muted)
                                        .with_transformation(Transformation::rotate(radians(
                                            mode.travel(-0.25 * t, 0.0),
                                        ))),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }

    fn intro_visual_chat(&self, theme: UtterTheme, t: f32) -> AnyElement {
        let text = self.settings.language;
        const STATUS_AT: f32 = 0.55;
        let prompt = Language::English.intro_demo_prompt();
        let answer = Language::English.intro_demo_answer();
        let (phase, phase_t, response) = if t >= FULL_VISUAL[1] {
            (AgentPhase::Done, 1.0, Some(answer))
        } else if t >= CHAT_WRITE_AT {
            let written = ramp(t, CHAT_WRITE_AT, CHAT_WRITE_DURATION);
            let typed = (written * answer.chars().count() as f32) as usize;
            (
                AgentPhase::Writing,
                t - CHAT_WRITE_AT,
                (typed > 0).then(|| chars_prefix(answer, typed)),
            )
        } else {
            (AgentPhase::Thinking, (t - STATUS_AT).max(0.0), None)
        };

        let (bubble_p, bubble_rest) = slide(t, 0.15, 0.4);
        let pill_alpha = ease(t, STATUS_AT, 0.28);

        let mut panel = div()
            .absolute()
            .left(px(10.0))
            .right(px(10.0))
            .top(px(26.0))
            .h(px(268.0))
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .rounded(radius::LG)
            .when(theme.contrast, |el| {
                el.border(px(1.5)).border_color(theme.line)
            })
            .bg(theme.bg)
            .shadow(theme.shadow_md())
            .child(
                div()
                    .flex()
                    .justify_end()
                    .opacity(bubble_p)
                    .mt(px(bubble_rest * 8.0))
                    .child(
                        div()
                            .max_w(px(240.0))
                            .px_3()
                            .py_2()
                            .rounded(radius::MD)
                            .when(theme.contrast, |el| {
                                el.border(px(1.5)).border_color(theme.line_strong)
                            })
                            .bg(theme.surface_2)
                            .text_size(typography::SM)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.fg)
                            .child(prompt),
                    ),
            );

        if pill_alpha > 0.01 {
            panel = panel.child(render_matrix_pill(
                theme,
                phase,
                text.phase(phase),
                phase_t,
                (t - STATUS_AT).max(0.0),
                pill_alpha,
                self.decor_live,
            ));
        }

        if let Some(text) = response {
            panel = panel.child(
                div()
                    .flex()
                    .items_start()
                    .gap_2p5()
                    .child(
                        div()
                            .flex_shrink_0()
                            .mt_0p5()
                            .child(emblem(theme, 22.0, 0.0)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(typography::MD)
                            .line_height(typography::LEADING_RELAXED)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.fg)
                            .child({
                                if phase == AgentPhase::Writing {
                                    // Keep the caret laid out while blinking so text never reflows.
                                    let caret_c: Hsla =
                                        if ((phase_t / 0.45) as u64).is_multiple_of(2) {
                                            theme.accent.into()
                                        } else {
                                            gpui::transparent_black()
                                        };
                                    let start = text.len();
                                    StyledText::new(format!("{text}\u{258F}")).with_highlights(
                                        vec![(
                                            start..start + '\u{258F}'.len_utf8(),
                                            HighlightStyle {
                                                color: Some(caret_c),
                                                ..Default::default()
                                            },
                                        )],
                                    )
                                } else {
                                    StyledText::new(text)
                                }
                            }),
                    ),
            );
        }

        div().absolute().inset_0().child(panel).into_any_element()
    }

    fn intro_visual_tools(&self, theme: UtterTheme, t: f32) -> AnyElement {
        let text = self.settings.language;
        let tools = text.intro_tools();
        let sweep = (t - 0.78) / 0.36;

        let mut grid = div()
            .absolute()
            .left(px(6.0))
            .right(px(6.0))
            .top(px(36.0))
            .flex()
            .flex_col()
            .gap_2p5();
        for (row_idx, pair) in tools.chunks(2).enumerate() {
            let mut row = div().flex().gap_2p5();
            for (col_idx, (icon, name, detail)) in pair.iter().enumerate() {
                let i = row_idx * 2 + col_idx;
                let (p, rest) = slide(t, MotionMode::Full.stagger(i, 5), 0.46);
                let d = sweep - i as f32;
                let h = if (0.0..1.0).contains(&d) {
                    (PI * d).sin()
                } else {
                    0.0
                };
                row = row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .mt(px(rest * 10.0))
                        .opacity(p)
                        .flex()
                        .items_center()
                        .gap_2p5()
                        .px_3()
                        .py_3()
                        .rounded(radius::MD)
                        .when(theme.contrast, |el| {
                            el.border(px(1.5))
                                .border_color(hover_mix(theme.line, theme.accent, h))
                        })
                        .bg(theme.surface)
                        .shadow(mix_shadows(&theme.shadow_sm(), &theme.shadow_md(), h))
                        .child(
                            div()
                                .flex()
                                .flex_shrink_0()
                                .items_center()
                                .justify_center()
                                .size(px(32.0))
                                .rounded(radius::MD)
                                .when(theme.contrast, |el| {
                                    el.border(px(1.5)).border_color(hover_mix(
                                        theme.line,
                                        theme.violet,
                                        h,
                                    ))
                                })
                                .bg(hover_mix(theme.bg, theme.accent, h))
                                .child(svg().path(*icon).size(px(15.0)).text_color(hover_mix(
                                    theme.fg,
                                    theme.on_accent,
                                    h,
                                ))),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(typography::MD)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.fg)
                                        .child(*name),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .font_family(FONT_MONO)
                                        .text_size(typography::MICRO)
                                        .text_color(theme.muted)
                                        .child(*detail),
                                ),
                        ),
                );
            }
            grid = grid.child(row);
        }
        div().absolute().inset_0().child(grid).into_any_element()
    }

    fn intro_visual_provider(&self, theme: UtterTheme, mode: MotionMode, t: f32) -> AnyElement {
        let host = match self.effective_provider_mode() {
            ProviderMode::Local => self.settings.local_runtime.label().to_string(),
            ProviderMode::ChatGpt => "chatgpt.com".to_string(),
            ProviderMode::ApiKey => {
                host_of(self.env.effective_api_base_url(&self.settings)).to_string()
            }
        };
        let (a, a_rest) = slide(t, 0.05, 0.5);
        let (b, b_rest) = slide(t, 0.25, 0.5);
        let line_p = ease(t, 0.4, 0.5);
        let caption = |text: String| {
            div()
                .max_w(px(110.0))
                .truncate()
                .font_family(FONT_MONO)
                .text_size(typography::MICRO)
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.muted)
                .child(text)
        };

        div()
            .absolute()
            .inset_0()
            .when(mode.expressive(), |el| {
                el.child(render_intro_glow(theme, VIS_W * 0.5, 140.0, 150.0, 0.7))
            })
            .child(
                div()
                    .absolute()
                    .left(px(14.0))
                    .right(px(14.0))
                    .top(px(104.0))
                    .flex()
                    .items_start()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_2()
                            .opacity(a)
                            .mt(px(a_rest * 10.0))
                            .child(emblem(theme, 60.0, 0.0))
                            .child(caption("Utter".into())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .h(px(60.0))
                            .items_center()
                            .px_2()
                            .opacity(line_p)
                            .child(render_signal_line(theme, mode.travel(t, 0.0))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_2()
                            .opacity(b)
                            .mt(px(b_rest * 10.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(60.0))
                                    .rounded(radius::MD)
                                    .when(theme.contrast, |el| {
                                        el.border(px(1.5)).border_color(theme.line_strong)
                                    })
                                    .bg(theme.surface)
                                    .shadow(theme.shadow_md())
                                    .child(
                                        svg()
                                            .path("icons/globe.svg")
                                            .size(px(24.0))
                                            .text_color(theme.fg),
                                    ),
                            )
                            .child(caption(host)),
                    ),
            )
            .into_any_element()
    }

    fn intro_visual_done(&self, theme: UtterTheme, mode: MotionMode, t: f32) -> AnyElement {
        let cx0 = VIS_W * 0.5;
        let cy0 = 150.0;
        let badge = ease_spring(ramp(t, 0.35, 0.6));
        let badge_size = 30.0 * badge;
        div()
            .absolute()
            .inset_0()
            .when(mode.expressive(), |el| {
                el.child(render_intro_glow(theme, cx0, cy0, 180.0, 1.1))
                    .child(render_accretion(
                        theme,
                        cx0,
                        cy0,
                        60.0,
                        ease(t, 0.0, 0.9),
                        1.1 * t + 2.0,
                        1.0,
                    ))
            })
            .child(
                div()
                    .absolute()
                    .left(px(cx0 - 52.0))
                    .top(px(cy0 - 52.0))
                    .child(emblem(theme, 104.0, 0.0)),
            )
            .when(badge > 0.01, |el| {
                el.child(
                    div()
                        .absolute()
                        .left(px(cx0 + 38.0 - badge_size * 0.5))
                        .top(px(cy0 + 38.0 - badge_size * 0.5))
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(badge_size.max(1.0)))
                        .rounded_full()
                        .when(theme.contrast, |el| {
                            el.border(px(2.5)).border_color(theme.sidebar)
                        })
                        .bg(theme.fg)
                        .child(
                            svg()
                                .path("icons/check.svg")
                                .size(px(15.0))
                                .text_color(theme.bg)
                                .with_transformation(Transformation::scale(size(badge, badge))),
                        ),
                )
            })
            .into_any_element()
    }

    fn intro_seg(
        &self,
        id: &'static str,
        label: &'static str,
        selected: bool,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme();
        let hp = if selected {
            0.0
        } else {
            self.hover_p(id, HOVER_CONTROL, cx)
        };
        div()
            .id(id)
            .cursor_pointer()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .py_1p5()
            .px_3()
            .rounded(radius::SM)
            .when(selected, |el| {
                el.border_1().border_color(hover_mix(
                    theme.border_strong(),
                    theme.fg,
                    0.14 * theme.contrast_factor.clamp(0.0, 1.0),
                ))
            })
            .bg(if selected {
                theme.control_active_bg()
            } else {
                hover_mix(gpui::rgba(0x00000000), theme.surface_2, hp * 0.7)
            })
            .when(selected, |el| el.shadow(theme.shadow_sm()))
            .text_size(typography::SM)
            .font_weight(FontWeight::SEMIBOLD)
            .whitespace_nowrap()
            .text_color(if selected {
                theme.fg
            } else {
                hover_mix(theme.muted, theme.fg, hp)
            })
            .on_hover(cx.listener(move |this, h: &bool, _, cx| this.set_hover(id, *h, cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, _, cx| on_click(this, cx)),
            )
            .child(label)
            .into_any_element()
    }

    fn intro_control_welcome(
        &self,
        theme: UtterTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = self.settings.language;
        let look = self.theme_look();
        let set_theme = |mode: ThemeMode| {
            move |this: &mut Self, cx: &mut Context<Self>| {
                this.set_theme_mode(mode, cx);
            }
        };

        let light = self.intro_seg(
            "intro:theme-light",
            text.intro_light(),
            !look.is_dark(),
            set_theme(ThemeMode::Light),
            cx,
        );
        let dark = self.intro_seg(
            "intro:theme-dark",
            text.intro_dark(),
            look.is_dark() && look != ThemeLook::Cursor,
            set_theme(ThemeMode::Dark),
            cx,
        );
        let cursor = self.intro_seg(
            "intro:theme-cursor",
            text.intro_cursor(),
            look == ThemeLook::Cursor,
            set_theme(ThemeMode::Cursor),
            cx,
        );

        let max_w = match text {
            Language::English => 276.0,
            Language::DevTerms => 372.0,
        };

        div()
            .w_full()
            .max_w(px(max_w))
            .flex()
            .flex_col()
            .gap_1p5()
            .child(
                div()
                    .text_size(typography::SM)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted)
                    .child(text.intro_appearance()),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .p_1()
                    .rounded(radius::MD)
                    .border(px(theme.border_width()))
                    .border_color(theme.hairline())
                    .bg(theme.control_track_bg())
                    .child(light)
                    .child(dark)
                    .child(cursor),
            )
            .child(self.greeting_field(theme, window, cx).mt_2())
            .into_any_element()
    }

    fn intro_control_provider(
        &self,
        theme: UtterTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = self.settings.language;
        let mode = self.effective_provider_mode();
        let chatgpt_seg = self.intro_seg(
            "intro:provider-chatgpt",
            text.chatgpt_mode(),
            mode == ProviderMode::ChatGpt,
            |this, cx| this.set_provider_mode(ProviderMode::ChatGpt, cx),
            cx,
        );
        let apikey_seg = self.intro_seg(
            "intro:provider-apikey",
            text.api_key_mode(),
            mode == ProviderMode::ApiKey,
            |this, cx| this.set_provider_mode(ProviderMode::ApiKey, cx),
            cx,
        );

        let local_seg = self.intro_seg(
            "intro:provider-local",
            text.local_mode(),
            mode == ProviderMode::Local,
            |this, cx| this.set_provider_mode(ProviderMode::Local, cx),
            cx,
        );
        let switcher = div()
            .w_full()
            .max_w(px(360.0))
            .flex()
            .gap_1()
            .p_1()
            .rounded(radius::MD)
            .when(theme.contrast, |el| {
                el.border(px(1.5)).border_color(theme.line)
            })
            .bg(theme.surface)
            .child(chatgpt_seg)
            .child(local_seg)
            .child(apikey_seg);

        let body = if mode == ProviderMode::Local {
            self.local_controls(cx)
        } else if mode == ProviderMode::ChatGpt {
            let signed_in = self.settings.chatgpt_auth.is_signed_in();
            let signing_in = self.chatgpt_signing_in();
            let hp_cta = self.hover_p("intro:chatgpt-signin", HOVER_CONTROL, cx);
            let hp_signout = self.hover_p("intro:chatgpt-signout", HOVER_CONTROL, cx);
            let hp_cancel = self.hover_p("intro:chatgpt-cancel", HOVER_CONTROL, cx);
            let hp_reopen = self.hover_p("intro:chatgpt-reopen", HOVER_CONTROL, cx);

            let action_area = if signed_in {
                let connected_label = self
                    .settings
                    .chatgpt_auth
                    .account_label()
                    .map(|acct| text.chatgpt_connected_as(acct))
                    .unwrap_or_else(|| text.chatgpt_connected().to_string());
                let connected_status = if !self.models.is_empty() {
                    format!(
                        "{connected_label} \u{00B7} {}",
                        text.intro_models_available(self.models.len())
                    )
                } else {
                    connected_label
                };
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .py_2p5()
                    .rounded(radius::MD)
                    .when(theme.contrast, |el| {
                        el.border(px(1.5)).border_color(theme.accent_soft_border())
                    })
                    .bg(theme.surface)
                    .shadow(theme.shadow_sm())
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
                                    .child(connected_status),
                            ),
                    )
                    .child(
                        div()
                            .id("intro-chatgpt-signout")
                            .flex_shrink_0()
                            .cursor_pointer()
                            .px_2p5()
                            .py_1()
                            .rounded(radius::SM)
                            .text_size(typography::SM)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hover_mix(theme.muted, theme.fg, hp_signout))
                            .bg(hover_mix(
                                gpui::rgba(0x00000000),
                                theme.surface_2,
                                hp_signout,
                            ))
                            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                this.set_hover("intro:chatgpt-signout", *h, cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.sign_out_chatgpt(cx);
                                }),
                            )
                            .child(text.chatgpt_sign_out_btn()),
                    )
                    .into_any_element()
            } else if signing_in {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .px_3()
                    .py_2p5()
                    .rounded(radius::MD)
                    .when(theme.contrast, |el| {
                        el.border(px(1.5)).border_color(theme.line)
                    })
                    .bg(theme.surface)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().size(px(7.0)).rounded_full().bg(theme.accent))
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
                            .gap_2()
                            .when(self.chatgpt_sign_in_url.is_some(), |el| {
                                el.child(
                                    div()
                                        .id("intro-chatgpt-reopen")
                                        .cursor_pointer()
                                        .px_2p5()
                                        .py_1()
                                        .rounded(radius::SM)
                                        .bg(hover_mix(
                                            theme.accent_soft,
                                            theme.surface_2,
                                            hp_reopen * 0.4,
                                        ))
                                        .text_size(typography::SM)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.accent_ink)
                                        .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                            this.set_hover("intro:chatgpt-reopen", *h, cx);
                                        }))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _: &MouseDownEvent, _, cx| {
                                                cx.stop_propagation();
                                                this.reopen_chatgpt_sign_in_browser(cx);
                                            }),
                                        )
                                        .child(text.chatgpt_open_browser_again()),
                                )
                            })
                            .child(
                                div()
                                    .id("intro-chatgpt-cancel")
                                    .cursor_pointer()
                                    .px_2p5()
                                    .py_1()
                                    .rounded(radius::SM)
                                    .bg(hover_mix(
                                        gpui::rgba(0x00000000),
                                        theme.surface_2,
                                        hp_cancel,
                                    ))
                                    .text_size(typography::SM)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hover_mix(theme.muted, theme.fg, hp_cancel))
                                    .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                        this.set_hover("intro:chatgpt-cancel", *h, cx);
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _: &MouseDownEvent, _, cx| {
                                            cx.stop_propagation();
                                            this.cancel_chatgpt_sign_in(cx);
                                        }),
                                    )
                                    .child(text.cancel()),
                            ),
                    )
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .id("intro-chatgpt-signin")
                            .cursor_pointer()
                            .self_start()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_4()
                            .py_2()
                            .rounded(radius::MD)
                            .when(theme.contrast, |el| {
                                el.border(px(1.5)).border_color(theme.violet)
                            })
                            .bg(hover_mix(theme.accent, theme.accent_hover, hp_cta))
                            .shadow(theme.shadow_cta())
                            .text_size(typography::MD)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.on_accent)
                            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                this.set_hover("intro:chatgpt-signin", *h, cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.start_chatgpt_sign_in(cx);
                                }),
                            )
                            .child(text.chatgpt_sign_in_btn()),
                    )
                    .child(if self.settings.secrets_unavailable {
                        div()
                            .text_size(typography::SM)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.danger)
                            .child(text.credentials_unavailable())
                            .into_any_element()
                    } else if let Some(err) = self.chatgpt_sign_in_error.as_ref() {
                        div()
                            .text_size(typography::SM)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.danger)
                            .child(err.clone())
                            .into_any_element()
                    } else {
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().size(px(7.0)).rounded_full().bg(theme.line_strong))
                            .child(
                                div()
                                    .text_size(typography::SM)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.muted)
                                    .child(text.chatgpt_not_signed_in()),
                            )
                            .into_any_element()
                    })
                    .into_any_element()
            };

            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(action_area)
                .child(
                    div()
                        .text_size(typography::CAPTION)
                        .line_height(typography::LEADING_NORMAL)
                        .text_color(theme.muted)
                        .child(text.chatgpt_plan_hint()),
                )
                .into_any_element()
        } else {
            let caret = self.caret_on();
            let url_focused = self
                .api_base_url_input
                .read(cx)
                .focus_handle
                .is_focused(window);
            let key_focused = self.api_key_input.read(cx).focus_handle.is_focused(window);
            let url_input = self.api_base_url_input.update(cx, |ti, cx| {
                ti.render_styled(theme, window, cx, px(30.0), typography::SM, caret)
                    .into_any_element()
            });
            let key_input = self.api_key_input.update(cx, |ti, cx| {
                ti.render_styled(theme, window, cx, px(30.0), typography::SM, caret)
                    .into_any_element()
            });
            let effective_base = self.env.effective_api_base_url(&self.settings);
            let presets = [
                ("intro:preset:openai", "OpenAI", "https://api.openai.com/v1"),
                (
                    "intro:preset:mistral",
                    "Mistral",
                    "https://api.mistral.ai/v1",
                ),
                (
                    "intro:preset:openrouter",
                    "OpenRouter",
                    "https://openrouter.ai/api/v1",
                ),
                ("intro:preset:ollama", "Ollama", "http://localhost:11434/v1"),
            ];
            let mut preset_row = div().flex().flex_wrap().items_center().gap_1p5();
            for (hover_key, label, url) in presets {
                let active = effective_base.trim_end_matches('/') == url;
                let hp = if active {
                    0.0
                } else {
                    self.hover_p(hover_key, HOVER_CONTROL, cx)
                };
                preset_row = preset_row.child(
                    div()
                        .id(hover_key)
                        .cursor_pointer()
                        .px_2()
                        .py_0p5()
                        .rounded(radius::SM)
                        .when(theme.contrast, |el| {
                            el.border(px(1.5)).border_color(if active {
                                theme.accent_soft_border()
                            } else {
                                theme.line.into()
                            })
                        })
                        .bg(if active {
                            theme.accent_soft
                        } else {
                            hover_mix(theme.surface, theme.surface_2, hp)
                        })
                        .text_size(typography::CAPTION)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if active {
                            theme.accent_ink
                        } else {
                            hover_mix(theme.muted, theme.fg, hp)
                        })
                        .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                            this.set_hover(hover_key, *h, cx);
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.apply_provider_preset(url, cx);
                            }),
                        )
                        .child(label),
                );
            }

            let (ok, status) = if self.settings.secrets_unavailable {
                (false, text.credentials_unavailable().to_string())
            } else if self.env.effective_api_key(&self.settings).is_empty()
                && (!self.settings.api_key.trim().is_empty() || !self.env.api_key.trim().is_empty())
            {
                (false, text.reenter_key().to_string())
            } else if !self.settings.api_key.trim().is_empty() {
                (true, text.intro_key_saved().to_string())
            } else if !self.env.api_key.trim().is_empty() {
                (true, text.intro_key_env().to_string())
            } else {
                (false, text.intro_key_missing().to_string())
            };
            let status = if ok && !self.models.is_empty() {
                format!(
                    "{status} \u{00B7} {}",
                    text.intro_models_available(self.models.len())
                )
            } else {
                status
            };

            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(preset_row)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(typography::CAPTION)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.muted)
                                .child(text.label_api_base_url()),
                        )
                        .child(
                            div()
                                .rounded(radius::MD)
                                .when(theme.contrast, |el| {
                                    el.border(px(1.5)).border_color(if url_focused {
                                        theme.accent
                                    } else {
                                        theme.line
                                    })
                                })
                                .bg(theme
                                    .focus_fill(theme.surface, if url_focused { 1.0 } else { 0.0 }))
                                .when(theme.contrast && url_focused, |el| {
                                    el.shadow(theme.shadow_composer_focus())
                                })
                                .child(url_input),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(typography::CAPTION)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.muted)
                                .child(text.intro_api_key()),
                        )
                        .child(
                            div()
                                .rounded(radius::MD)
                                .when(theme.contrast, |el| {
                                    el.border(px(1.5)).border_color(if key_focused {
                                        theme.accent
                                    } else {
                                        theme.line
                                    })
                                })
                                .bg(theme
                                    .focus_fill(theme.surface, if key_focused { 1.0 } else { 0.0 }))
                                .when(theme.contrast && key_focused, |el| {
                                    el.shadow(theme.shadow_composer_focus())
                                })
                                .child(key_input),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().size(px(7.0)).rounded_full().bg(if ok {
                            theme.accent
                        } else {
                            theme.line_strong
                        }))
                        .child(
                            div()
                                .text_size(typography::SM)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.muted)
                                .child(status),
                        ),
                )
                .into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .gap_3()
            .max_w(px(400.0))
            .child(switcher)
            .child(body)
            .into_any_element()
    }

    fn intro_control_shortcuts(&self, theme: UtterTheme, mode: MotionMode, t: f32) -> AnyElement {
        let text = self.settings.language;
        let mut list = div().flex().flex_col().gap_2().max_w(px(360.0));
        for (i, (keys, action)) in text.intro_shortcuts().into_iter().enumerate() {
            let (p, rest) = slide(t, 0.25 + mode.stagger(i, 4), 0.45);
            let mut caps = div().flex().items_center().gap_1();
            for (k, key) in keys.iter().enumerate() {
                if k > 0 {
                    caps = caps.child(
                        div()
                            .text_size(typography::CAPTION)
                            .text_color(theme.muted)
                            .child("+"),
                    );
                }
                caps = caps.child(keycap(theme, key));
            }
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .opacity(p)
                    .ml(px(rest * mode.travel(12.0, 0.0)))
                    .child(
                        div()
                            .text_size(typography::MD)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.fg)
                            .child(action),
                    )
                    .child(caps),
            );
        }
        list.into_any_element()
    }
}

#[cfg(test)]
mod motion_tests {
    use super::{IntroState, IntroTiming};
    use crate::models::MotionMode;
    use std::time::{Duration, Instant};

    #[test]
    fn none_opens_the_welcome_card_and_closes_without_a_frame() {
        let now = Instant::now();
        let mode = MotionMode::None;
        let timing = IntroTiming::new(mode);
        let mut intro = IntroState::new(now, mode);

        assert!(!intro.in_splash(now, timing));
        assert!(!intro.animating(now, timing));
        assert!(intro.go_to(3, now, mode));
        assert!(!intro.animating(now, timing));
        assert!(intro.begin_close(now));
        assert!(intro.exit_complete(now, timing));
    }

    #[test]
    fn launch_handoff_and_first_step_are_bounded() {
        let start = Instant::now();
        let full = IntroTiming::new(MotionMode::Full);
        let balanced = IntroTiming::new(MotionMode::Balanced);
        let full_intro = IntroState::new(start, full.mode);
        let balanced_intro = IntroState::new(start, balanced.mode);

        let after_one_second = start + Duration::from_secs(1);
        assert!(full_intro.in_splash(after_one_second, full));
        assert!(!balanced_intro.in_splash(after_one_second, balanced));
        assert!(!balanced_intro.animating(after_one_second, balanced));

        let during_handoff = start + Duration::from_millis(4700);
        assert!(!full_intro.in_splash(during_handoff, full));
        assert!(full_intro.animating(during_handoff, full));
        assert!(full_intro.step_age(during_handoff, full) < 0.2);
        assert!(!full_intro.animating(start + Duration::from_secs(7), full));
    }

    #[test]
    fn skipping_and_mode_reversal_do_not_replay_a_settled_intro() {
        let now = Instant::now();
        let full = IntroTiming::new(MotionMode::Full);
        let balanced = IntroTiming::new(MotionMode::Balanced);
        let mut intro = IntroState::new(now, full.mode);

        // Skip the splash or snap on a mode change; both settle the current card.
        intro.snap();
        assert!(!intro.in_splash(now, balanced));
        assert!(!intro.animating(now, full));

        assert!(intro.go_to(1, now, balanced.mode));
        assert!(intro.animating(now, balanced));
        intro.snap();
        assert!(!intro.animating(now, full));

        assert!(intro.go_to(3, now, full.mode));
        assert!(intro.animating(now, full));
        assert!(intro.begin_close(now));
        assert!(!intro.exit_complete(now, full));
        let after_exit = now + Duration::from_secs(1);
        assert!(intro.exit_complete(after_exit, full));
        // If the exit crosses its deadline during a render, the mounted overlay
        // still requires a final frame to release occlusion and transfer focus.
        assert!(intro.animating(after_exit, full));
    }
}
