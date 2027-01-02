use crate::assets::FONT_MONO;
use crate::models::{AgentPhase, MotionMode};
use crate::theme::{
    UtterTheme, color_mix, ease_glide, ease_hover, hover_mix, radius, reveal, typography,
    with_alpha,
};
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::cell::Cell;
use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Named tracks share policy; view code supplies state and target geometry.
#[derive(Debug, Clone, Copy)]
pub(super) enum MotionCue {
    Sidebar,
    Search,
    ScrollButton,
    TailGlide,
    Tooltip,
    ComposerFocus,
    ComposerPill,
    ComposerPress,
    SlashPanel,
    SlashExit,
    SlashFilter,
    SlashRow,
    Theme,
    PopoverIn,
    PopoverOut,
    ToastIn,
    ToastOut,
    EmptyHero,
    StarterRow,
    StarterFlight,
    Message,
    Paragraph,
    ChromeSelection,
    TabStrip,
    TabEnter,
    TabExit,
    TabActive,
    SettingsSelection,
    SettingsPane,
    SettingsNav,
    SettingsAccordion,
    SettingsDropdown,
    SettingsBar,
    ValuePulse,
    StickyPrompt,
    TimelineCard,
    TimelineGlide,
    TimelineActive,
    TimelineRipple,
    TimelineContent,
    PromptGlide,
    RegenFade,
    RegenSettle,
    PromptJumpPulse,
    ActivityAccordion,
    ActivityRow,
    PlanCard,
}

impl MotionMode {
    pub(super) fn animated(self) -> bool {
        self != Self::None
    }

    pub(super) fn expressive(self) -> bool {
        self == Self::Full
    }

    pub(super) fn duration(self, cue: MotionCue) -> f32 {
        use MotionCue::*;
        let (full, balanced) = match cue {
            Sidebar => (0.42, 0.22),
            Search => (0.34, 0.17),
            ScrollButton => (0.30, 0.15),
            TailGlide => (0.40, 0.20),
            Tooltip => (0.24, 0.12),
            ComposerFocus => (0.28, 0.14),
            ComposerPill => (0.36, 0.16),
            ComposerPress => (0.32, 0.14),
            SlashPanel => (0.39, 0.17),
            SlashExit => (0.29, 0.14),
            SlashFilter => (0.25, 0.12),
            SlashRow => (0.32, 0.0),
            Theme => (0.38, 0.18),
            PopoverIn => (0.38, 0.19),
            PopoverOut => (0.26, 0.13),
            ToastIn => (0.34, 0.16),
            ToastOut => (0.25, 0.12),
            EmptyHero => (0.48, 0.22),
            StarterRow => (0.46, 0.22),
            StarterFlight => (0.62, 0.26),
            Message => (0.32, 0.15),
            Paragraph => (0.52, 0.28),
            ChromeSelection => (0.30, 0.14),
            TabStrip => (0.28, 0.14),
            TabEnter => (0.26, 0.13),
            TabExit => (0.22, 0.11),
            TabActive => (0.24, 0.12),
            SettingsSelection => (0.32, 0.15),
            SettingsPane => (0.26, 0.14),
            SettingsNav => (0.30, 0.15),
            SettingsAccordion => (0.28, 0.14),
            SettingsDropdown => (0.24, 0.12),
            SettingsBar => (0.42, 0.20),
            ValuePulse => (0.28, 0.14),
            StickyPrompt => (0.26, 0.13),
            TimelineCard => (0.28, 0.14),
            TimelineGlide => (0.26, 0.13),
            TimelineActive => (0.36, 0.18),
            TimelineRipple => (0.44, 0.22),
            TimelineContent => (0.20, 0.10),
            PromptGlide => (0.42, 0.20),
            RegenFade => (0.28, 0.14),
            RegenSettle => (0.34, 0.16),
            PromptJumpPulse => (0.65, 0.30),
            ActivityAccordion => (0.26, 0.14),
            ActivityRow => (0.22, 0.11),
            PlanCard => (0.30, 0.15),
        };
        self.travel(full, balanced)
    }

    pub(super) fn travel(self, full: f32, balanced: f32) -> f32 {
        match self {
            Self::Full => full,
            Self::Balanced => balanced,
            Self::None => 0.0,
        }
    }

    pub(super) fn progress(self, cue: MotionCue, age_s: f32) -> f32 {
        let duration = self.duration(cue);
        if duration == 0.0 {
            1.0
        } else {
            (age_s / duration).clamp(0.0, 1.0)
        }
    }

    pub(super) fn reveal(self, cue: MotionCue, age_s: f32) -> (f32, f32) {
        reveal(self.progress(cue, age_s))
    }

    pub(super) fn stagger(self, index: usize, max_steps: usize) -> f32 {
        self.travel(0.055, 0.0) * index.min(max_steps) as f32
    }

    /// Steps a reversible, normalized state track. Zero duration resolves to the
    /// real target, not necessarily to 1 (for example, closing a drawer).
    pub(super) fn approach(self, cue: MotionCue, value: &mut f32, target: bool, dt: f32) -> bool {
        let target = if target { 1.0 } else { 0.0 };
        let step = self.progress(cue, dt);
        let delta = target - *value;
        *value = if delta.abs() <= step {
            target
        } else {
            *value + delta.signum() * step
        };
        *value != target
    }
}

/// A retargetable position track. A new destination samples the currently painted
/// value instead of restarting at the previous destination.
#[derive(Debug, Clone, Copy)]
pub(super) struct MotionTrack {
    from: f32,
    to: f32,
    at: Instant,
}

impl MotionTrack {
    pub(super) fn retarget(
        current: Option<Self>,
        from: f32,
        to: f32,
        now: Instant,
        mode: MotionMode,
        cue: MotionCue,
    ) -> Self {
        Self {
            from: current.map_or(from, |track| track.sample(now, mode, cue)),
            to,
            at: now,
        }
    }

    pub(super) fn sample(self, now: Instant, mode: MotionMode, cue: MotionCue) -> f32 {
        let p = mode.progress(cue, now.saturating_duration_since(self.at).as_secs_f32());
        lerp(self.from, self.to, ease_glide(p))
    }

    pub(super) fn to_value(self) -> f32 {
        self.to
    }

    pub(super) fn running(self, now: Instant, mode: MotionMode, cue: MotionCue) -> bool {
        self.from != self.to
            && mode.progress(cue, now.saturating_duration_since(self.at).as_secs_f32()) < 1.0
    }
}

/// Clock for decorative loops. It advances only while decoration is live, so pausing
/// (hidden or minimized window) and resuming continue from the same frame.
#[derive(Debug, Clone, Copy)]
pub struct DecorClock {
    base_s: f32,
    resumed_at: Option<Instant>,
}

impl DecorClock {
    pub fn new(now: Instant) -> Self {
        Self {
            base_s: 0.0,
            resumed_at: Some(now),
        }
    }

    pub fn now_s(&self, now: Instant) -> f32 {
        self.base_s
            + self
                .resumed_at
                .map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f32())
    }

    pub fn set_running(&mut self, running: bool, now: Instant) {
        match (running, self.resumed_at) {
            (true, None) => self.resumed_at = Some(now),
            (false, Some(_)) => {
                self.base_s = self.now_s(now);
                self.resumed_at = None;
            }
            _ => {}
        }
    }
}

/// Full follows the display. Balanced limits autonomous decoration to about 30 Hz.
pub(super) const BALANCED_DECOR_INTERVAL: Duration = Duration::from_micros(33_333);

/// Paces decoration-only frames on the display's frame ticks. Ticks before the due time
/// run a frame callback that neither invalidates nor draws, so the window repaints at the
/// motion mode's rate instead of the monitor's refresh rate.
#[derive(Debug, Default)]
pub struct DecorPacer {
    /// `(due, early)`: the next decor repaint and how early a tick may take it.
    due: Cell<Option<(Instant, Duration)>>,
    armed: Cell<bool>,
}

impl DecorPacer {
    /// Round the repaint to a display tick without drifting the logical cadence.
    /// An unrelated render before the deadline must not move the pending wakeup.
    pub fn schedule(
        self: &Rc<Self>,
        window: &Window,
        view: EntityId,
        now: Instant,
        interval: Duration,
    ) {
        if !self.armed.get() || self.due.get().is_none() {
            let last_due = self.due.get().map(|(due, _)| due);
            self.due.set(Some((
                next_decor_due(last_due, now, interval),
                interval / 4,
            )));
        }
        if !self.armed.replace(true) {
            Self::arm(self.clone(), window, view);
        }
    }

    pub fn cancel(&self) {
        self.due.set(None);
    }

    fn arm(pacer: Rc<Self>, window: &Window, view: EntityId) {
        window.on_next_frame(move |window, cx| match pacer.due.get() {
            Some((due, early)) if Instant::now() + early < due => Self::arm(pacer, window, view),
            due => {
                pacer.armed.set(false);
                if due.is_some() {
                    cx.notify(view);
                }
            }
        });
    }
}

fn next_decor_due(previous_due: Option<Instant>, now: Instant, interval: Duration) -> Instant {
    previous_due
        .map(|due| due + interval)
        .filter(|next| *next > now)
        .unwrap_or(now + interval)
}

fn hsla_from_rgb(r: f32, g: f32, b: f32, a: f32) -> Hsla {
    let mut c: Hsla = Rgba {
        r: (r / 255.0).clamp(0.0, 1.0),
        g: (g / 255.0).clamp(0.0, 1.0),
        b: (b / 255.0).clamp(0.0, 1.0),
        a: a.clamp(0.0, 1.0),
    }
    .into();
    c.a = a.clamp(0.0, 1.0);
    c
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn smoothstep(x: f32) -> f32 {
    let v = x.clamp(0.0, 1.0);
    v * v * (3.0 - 2.0 * v)
}

fn mix_rgb(c0: [f32; 3], c1: [f32; 3], t: f32) -> [f32; 3] {
    [
        lerp(c0[0], c1[0], t),
        lerp(c0[1], c1[1], t),
        lerp(c0[2], c1[2], t),
    ]
}

fn scale_rgb(c: [f32; 3], k: f32) -> [f32; 3] {
    [c[0] * k, c[1] * k, c[2] * k]
}

fn wrap_delta(position: f32, head: f32, period: f32) -> f32 {
    let half = period * 0.5;
    ((((position - head + half) % period) + period) % period) - half
}

fn loop_fade(head: f32, period: f32, margin: f32) -> f32 {
    smoothstep(head / margin) * smoothstep((period - head) / margin)
}

/// Hover-in duration for small ghost icon buttons.
pub const HOVER_ICON: f32 = 0.22;

/// Hover-in duration for bordered controls, CTA buttons and pills.
pub const HOVER_CONTROL: f32 = 0.26;

/// Hover-in duration for larger surfaces: cards, rows, tabs.
pub const HOVER_CARD: f32 = 0.32;

/// Hover-out runs this much longer than hover-in, so states settle back gently
/// instead of snapping off when the pointer leaves.
const HOVER_OUT_STRETCH: f32 = 1.6;

/// Stateful per-element hover transition, replacing GPUI's instant `.hover()` style flips
/// with eased `ease_hover` crossfades.
#[derive(Debug, Clone, Copy)]
pub struct HoverAnim {
    pub target: bool,
    /// Raw linear progress; apply `ease_hover` when reading.
    pub raw: f32,
    pub dur: f32,
    /// Frame stamp of the last render that touched this key.
    pub seen_frame: u32,
    /// Consecutive ticks without a render touch; releases hover on unmounted elements.
    pub stale: u32,
}

/// Registry of per-element hover transitions, ticked once per rendered frame.
#[derive(Debug, Default)]
pub struct HoverSet {
    frame: u32,
    mode: MotionMode,
    anims: std::collections::HashMap<String, HoverAnim>,
}

impl HoverSet {
    /// Advances every active hover transition. Call once per animation frame.
    /// Idle elements are not stored in `self.anims`, keeping per-frame work O(active hovers).
    pub(crate) fn tick(&mut self, dt: f32, mode: MotionMode) {
        self.mode = mode;
        self.frame = self.frame.wrapping_add(1);
        let prev_frame = self.frame.wrapping_sub(1);
        self.anims.retain(|_, a| {
            // Release hover if the element stopped being rendered (closed popover,
            // scrolled-away row, deleted chat).
            if a.seen_frame != prev_frame && a.seen_frame != self.frame {
                a.stale = a.stale.saturating_add(1);
                if a.stale > 3 && a.target {
                    a.target = false;
                }
            }
            let target = if a.target { 1.0 } else { 0.0 };
            if !mode.animated() {
                a.raw = target;
            } else {
                let in_step = dt / mode.travel(a.dur, a.dur * 0.57).max(0.01);
                if a.raw < target {
                    a.raw = (a.raw + in_step).min(target);
                } else if a.raw > target {
                    let stretch = mode.travel(HOVER_OUT_STRETCH, 1.2);
                    a.raw = (a.raw - in_step / stretch).max(target);
                }
            }
            a.raw > 0.0 || a.target
        });
    }

    /// True while the pointer is currently over the element tracked by `key`
    /// (the live hover target, not the animated value). The dismiss catcher
    /// uses this to leave a toggle button's own popover for the button's
    /// handler: the catcher is dispatched first (last-painted first), so
    /// pre-closing a popover whose toggle was clicked would be immediately
    /// un-done by the button's own flip.
    pub fn is_hovered(&self, key: &str) -> bool {
        self.anims.get(key).is_some_and(|a| a.target)
    }

    /// True while any tracked hover element is mid-transition.
    pub fn is_animating(&self) -> bool {
        self.anims.values().any(|a| {
            let target = if a.target { 1.0 } else { 0.0 };
            a.raw != target
        })
    }

    /// Eased hover progress `0..=1` for `key`. Read-only on cache miss (never
    /// allocates or inserts idle UI widgets into the HashMap).
    pub fn progress(&mut self, key: &str, dur: f32) -> f32 {
        let Some(a) = self.anims.get_mut(key) else {
            return 0.0;
        };
        a.dur = dur;
        a.seen_frame = self.frame;
        a.stale = 0;
        if self.mode.animated() {
            ease_hover(a.raw)
        } else if a.target {
            1.0
        } else {
            0.0
        }
    }

    /// Sets the hover target from a pointer event. Only inserts into `anims`
    /// when `hovered == true`, so idle widgets consume zero HashMap entries.
    pub fn set(&mut self, key: &str, hovered: bool) {
        if let Some(a) = self.anims.get_mut(key) {
            a.target = hovered;
            a.seen_frame = self.frame;
            a.stale = 0;
        } else if hovered {
            self.anims.insert(
                key.to_string(),
                HoverAnim {
                    target: true,
                    raw: 0.0,
                    dur: HOVER_CONTROL,
                    seen_frame: self.frame,
                    stale: 0,
                },
            );
        }
    }
}

fn traveling_pulse(
    position: f32,
    u: f32,
    span: f32,
    margin: f32,
    count: usize,
    sharpness: f32,
) -> f32 {
    let period = span + 2.0 * margin;
    let wave = u * period;
    let mut intensity = 0.0_f32;
    for i in 0..count {
        let head = (wave + (i as f32 * period) / count as f32) % period;
        let delta = wrap_delta(position + margin, head, period);
        let pulse = (-delta * delta * sharpness).exp() * loop_fade(head, period, margin);
        if pulse > intensity {
            intensity = pulse;
        }
    }
    intensity
}

/// Continuous stateful 3D DNA Double-Helix animation driver (`src/lib/dna-loader.ts`).
#[derive(Debug, Clone)]
pub struct DnaState {
    pub spin: f32,
    pub elapsed: f32,
    pub flash_at: f32,
    pub active: bool,
    pub heat: f32,
    rng_state: u32,
}

impl Default for DnaState {
    fn default() -> Self {
        Self::new()
    }
}

impl DnaState {
    const IDLE_PERIOD: f32 = 2.6;
    const ACTIVE_PERIOD: f32 = 1.35;
    const RISE: f32 = 0.13;
    const FADE: f32 = 0.45;

    pub fn new() -> Self {
        Self {
            spin: 0.0,
            elapsed: 0.0,
            flash_at: 0.7,
            active: false,
            heat: 0.0,
            rng_state: 0x5EED_CAFE,
        }
    }

    fn next_unit(&mut self) -> f32 {
        // Lightweight deterministic xorshift32 for organic flash spacing
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng_state = x;
        (x & 0x00FF_FFFF) as f32 / 16_777_216.0
    }

    fn next_gap(&mut self) -> f32 {
        let r = self.next_unit();
        if self.active {
            0.55 + r * 0.45
        } else {
            1.6 + r * 1.1
        }
    }

    pub fn set_active(&mut self, active: bool) {
        if active && !self.active {
            self.flash_at = self.elapsed;
        }
        self.active = active;
    }

    pub fn pulse(&mut self) {
        self.flash_at = self.elapsed;
    }

    /// Drops an in-flight flash without jumping the current rotation.
    pub(super) fn settle_flash(&mut self) {
        self.heat = 0.0;
        self.flash_at = self.elapsed + 0.7;
    }

    pub(super) fn rest(&mut self) {
        self.spin = 0.0;
        self.settle_flash();
    }

    pub(crate) fn tick(&mut self, dt: f32, mode: MotionMode) {
        if !mode.animated() {
            return;
        }
        let dt = dt.clamp(0.0, 0.05);
        self.elapsed += dt;
        let period = if self.active {
            mode.travel(Self::ACTIVE_PERIOD, 2.5)
        } else {
            mode.travel(Self::IDLE_PERIOD, 3.8)
        };
        self.spin = (self.spin + (TAU * dt) / period) % TAU;

        if !mode.expressive() {
            self.heat = 0.0;
            return;
        }

        if self.elapsed - self.flash_at > Self::RISE + Self::FADE * 3.0 {
            let gap = self.next_gap();
            self.flash_at = self.elapsed + gap;
        }
        let d = self.elapsed - self.flash_at;
        self.heat = if d < 0.0 {
            0.0
        } else if d < Self::RISE {
            smoothstep(d / Self::RISE)
        } else {
            (-(d - Self::RISE) / Self::FADE).exp()
        };
    }
}

/// Stateful StarBorder orbital & click-pulse physics (`src/lib/star-border.ts`).
#[derive(Debug, Clone, Copy)]
pub struct StarBorderPulse {
    pub origin_norm: f32,
    pub age: f32,
}

#[derive(Debug, Clone)]
pub struct StarBorderState {
    pub phase_norm: f32, // 0..1 around perimeter
    pub velocity_norm: f32,
    pub motion_norm: f32,
    pub lap: f32, // < 0 inactive, 0..LAP active hover lap
    pub flash: f32,
    pub boost: f32,
    pub hovered: bool,
    pub time: f32,
    pub pulses: Vec<StarBorderPulse>,
}

impl Default for StarBorderState {
    fn default() -> Self {
        Self::new()
    }
}

impl StarBorderState {
    const DURATION: f32 = 4.0;
    const LAP: f32 = 0.9;
    const MAX_PULSES: usize = 4;

    pub fn new() -> Self {
        Self {
            phase_norm: 0.0,
            velocity_norm: 1.0 / Self::DURATION,
            motion_norm: 1.0 / Self::DURATION,
            lap: -1.0,
            flash: 0.0,
            boost: 0.0,
            hovered: false,
            time: 0.0,
            pulses: Vec::new(),
        }
    }

    fn lap_ease(t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        if t < 0.5 {
            4.0 * t * t * t
        } else {
            1.0 - (2.0 - 2.0 * t).powi(3) * 0.5
        }
    }

    pub fn set_hovered(&mut self, hovered: bool) {
        if hovered && !self.hovered && self.lap < 0.0 {
            self.lap = 0.0;
        }
        self.hovered = hovered;
    }

    pub fn trigger_pulse(&mut self) {
        self.pulses.push(StarBorderPulse {
            origin_norm: self.phase_norm,
            age: 0.0,
        });
        if self.pulses.len() > Self::MAX_PULSES {
            self.pulses.remove(0);
        }
        self.flash = 1.0;
    }

    /// Ends hover laps, flashes and click pulses at once, keeping the cruise phase and
    /// the hover highlight.
    pub fn settle(&mut self) {
        let cruise = 1.0 / Self::DURATION;
        self.velocity_norm = cruise;
        self.motion_norm = cruise;
        self.lap = -1.0;
        self.flash = 0.0;
        self.boost = if self.hovered { 0.45 } else { 0.0 };
        self.pulses.clear();
    }

    pub fn tick(&mut self, dt: f32) {
        let dt = dt.clamp(0.001, 0.05);
        self.time += dt;

        let cruise = 1.0 / Self::DURATION;
        self.velocity_norm += (cruise - self.velocity_norm) * (1.0 - (-dt / 0.45).exp());
        self.flash *= (-dt / 0.22).exp();
        let boost_target = if self.hovered { 0.45 } else { 0.0 };
        self.boost += (boost_target - self.boost)
            * (1.0 - (-dt / if self.hovered { 0.18 } else { 0.45 }).exp());

        let mut extra = 0.0_f32;
        if self.lap >= 0.0 {
            let before = Self::lap_ease(self.lap / Self::LAP);
            self.lap += dt;
            let after = Self::lap_ease(self.lap / Self::LAP);
            extra = after - before;
            if self.lap >= Self::LAP {
                self.lap = -1.0;
            }
        }
        self.motion_norm = self.velocity_norm + extra / dt;
        self.phase_norm = (self.phase_norm + self.velocity_norm * dt + extra).rem_euclid(1.0);

        for p in &mut self.pulses {
            p.age += dt;
        }
        self.pulses.retain(|p| p.age < 0.65);
    }
}

/// Multi-stop 180° vertical linear gradient (`0%`, `25%`, `50%`, `75%`, `100%`)
/// rendered with four overlapping bands so scaled displays never show hairline seams.
pub fn render_vertical_gradient(stops: [Rgba; 5], alpha: f32) -> impl IntoElement {
    let a = alpha.clamp(0.0, 1.0);
    let stop = |i: usize| with_alpha(stops[i], stops[i].a * a);
    div()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(relative(0.0))
                .h(relative(0.26))
                .bg(linear_gradient(
                    180.0,
                    linear_color_stop(stop(0), 0.0),
                    linear_color_stop(stop(1), 0.96),
                )),
        )
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(relative(0.25))
                .h(relative(0.26))
                .bg(linear_gradient(
                    180.0,
                    linear_color_stop(stop(1), 0.0),
                    linear_color_stop(stop(2), 0.96),
                )),
        )
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(relative(0.50))
                .h(relative(0.26))
                .bg(linear_gradient(
                    180.0,
                    linear_color_stop(stop(2), 0.0),
                    linear_color_stop(stop(3), 0.96),
                )),
        )
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(relative(0.75))
                .bottom_0()
                .bg(linear_gradient(
                    180.0,
                    linear_color_stop(stop(3), 0.0),
                    linear_color_stop(stop(4), 1.0),
                )),
        )
}

/// Atmospheric stage gradient overlay plus a subtle specular silver top rim for gradient themes.
pub fn render_stage_gradient(theme: UtterTheme) -> impl IntoElement {
    let gs = theme.gradient_strength.clamp(0.0, 1.0);
    div()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .child(render_vertical_gradient(theme.grad_stage, gs))
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top_0()
                .h(px(1.0))
                .bg(with_alpha(theme.grad_stops[0], 0.24 * gs)),
        )
}

/// Quiet vertical gradient backdrop for outer chrome and the expanded sidebar in gradient themes.
pub fn render_chrome_gradient(theme: UtterTheme) -> impl IntoElement {
    let gs = theme.gradient_strength.clamp(0.0, 1.0);
    let top = theme.chrome_top_bg();
    let bot = theme.chrome_bottom_bg();
    let stops = [
        top,
        hover_mix(top, bot, 0.25),
        hover_mix(top, bot, 0.50),
        hover_mix(top, bot, 0.78),
        bot,
    ];
    render_vertical_gradient(stops, gs)
}

/// Crisp `-9deg` architectural slant lines backdrop (`.slant-backdrop` in `global.css`),
/// fading smoothly from 85% opacity at top to 42% at 34% height and 0% at 68% height.
pub fn render_slant_backdrop(theme: UtterTheme) -> impl IntoElement {
    let col_a = theme.slant_line_a;
    let col_b = theme.slant_line_b;
    canvas(
        move |_bounds, _window, _cx| {},
        move |bounds, _, window, _cx| {
            let w: f32 = bounds.size.width.into();
            let h: f32 = bounds.size.height.into();
            if w <= 2.0 || h <= 2.0 {
                return;
            }
            let ox: f32 = bounds.origin.x.into();
            let oy: f32 = bounds.origin.y.into();

            // -9 degrees slope: tan(-9 deg) ~= -0.158384
            let slope: f32 = (-9.0_f32).to_radians().tan();
            let max_y = h * 0.68;
            let pitch = 55.5_f32;

            let start_y = -pitch;
            let end_y = max_y + w * slope.abs() + pitch;
            let mut base_y = start_y;
            while base_y < end_y {
                for &(offset, thickness, col) in
                    &[(26.0_f32, 2.0_f32, col_a), (54.0_f32, 1.5_f32, col_b)]
                {
                    let y0 = base_y + offset;
                    let y1 = y0 + w * slope;
                    // Keep lines visible in the top-left corner too (avoid missing triangle).
                    if y0.max(y1) < -4.0 || y0.min(y1) > max_y {
                        continue;
                    }
                    let mid_y = ((y0 + y1) * 0.5).max(0.0);
                    let frac = (mid_y / h).clamp(0.0, 1.0);
                    let mask = if frac <= 0.34 {
                        lerp(0.85, 0.42, frac / 0.34)
                    } else if frac <= 0.68 {
                        lerp(0.42, 0.0, (frac - 0.34) / 0.34)
                    } else {
                        0.0
                    };
                    if mask <= 0.01 {
                        continue;
                    }
                    let mut pb = PathBuilder::stroke(px(thickness));
                    pb.move_to(point(px(ox), px(oy + y0)));
                    pb.line_to(point(px(ox + w), px(oy + y1)));
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, with_alpha(col, col.a * mask));
                    }
                }
                base_y += pitch;
            }
        },
    )
    .absolute()
    .top_0()
    .left(px(1.5))
    .right(px(1.5))
    .bottom(px(18.0))
}

/// Skewed `-18deg` parallelogram slant bar (`.slant-bar` in `global.css`).
pub fn render_slant_bar(color: Rgba, width: f32) -> impl IntoElement {
    canvas(
        move |_bounds, _window, _cx| {},
        move |bounds, _, window, _cx| {
            let ox: f32 = bounds.origin.x.into();
            let oy: f32 = bounds.origin.y.into();
            let w: f32 = bounds.size.width.into();
            let h: f32 = bounds.size.height.into();
            let skew = h * (18.0_f32).to_radians().tan();
            let mut pb = PathBuilder::fill();
            pb.move_to(point(px(ox + skew), px(oy)));
            pb.line_to(point(px(ox + w), px(oy)));
            pb.line_to(point(px(ox + w - skew), px(oy + h)));
            pb.line_to(point(px(ox), px(oy + h)));
            pb.close();
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
        },
    )
    .w(px(width))
    .h(px(3.0))
}

/// Crisp dashed horizontal divider rule (`.compaction-divider::before`: 6px dash, 5px gap).
pub fn render_dashed_rule(color: Rgba) -> impl IntoElement {
    canvas(
        move |_bounds, _window, _cx| {},
        move |bounds, _, window, _cx| {
            let ox: f32 = bounds.origin.x.into();
            let oy: f32 = bounds.origin.y.into();
            let w: f32 = bounds.size.width.into();
            let h: f32 = bounds.size.height.into();
            if w < 2.0 {
                return;
            }
            let mut x = 0.0_f32;
            while x < w {
                let dash = 6.0_f32.min(w - x);
                window.paint_quad(fill(
                    Bounds::new(point(px(ox + x), px(oy)), size(px(dash), px(h))),
                    color,
                ));
                x += 11.0;
            }
        },
    )
    .w_full()
    .h(px(1.5))
}

/// Precision ruled-lines vertical scrollbar overlay matching `global.css`'s custom scrollbar.
pub fn render_ruled_scrollbar(
    theme: UtterTheme,
    scroll_offset_y: f32,
    max_scroll_y: f32,
    hover_p: f32,
    active: bool,
) -> impl IntoElement {
    let line_color = with_alpha(theme.line, 0.58);
    let thumb_color: Hsla = if active {
        theme.violet.into()
    } else {
        hover_mix(theme.line_strong, theme.accent, hover_p).into()
    };

    canvas(
        move |_bounds, _window, _cx| {},
        move |bounds, _, window, _cx| {
            let h: f32 = bounds.size.height.into();
            let w: f32 = bounds.size.width.into();
            let ox: f32 = bounds.origin.x.into();
            let oy: f32 = bounds.origin.y.into();
            let max_y = max_scroll_y.abs();
            if max_y <= 4.0 || h < 48.0 {
                return;
            }

            let track_top = oy + 8.0;
            let track_h = (h - 16.0).max(16.0);
            let tick_x = ox + (w - 4.0) * 0.5;

            // Track ticks: 1.5px bar every 10.5px
            let mut ty = 9.0_f32;
            while ty < track_h {
                window.paint_quad(fill(
                    Bounds::new(
                        point(px(tick_x), px(track_top + ty)),
                        size(px(4.0), px(1.5)),
                    ),
                    line_color,
                ));
                ty += 10.5;
            }

            // Thumb geometry
            let viewport_ratio = (h / (h + max_y)).clamp(0.08, 0.85);
            let thumb_h = (track_h * viewport_ratio).max(28.0);
            let scroll_frac = (scroll_offset_y.abs() / max_y).clamp(0.0, 1.0);
            let thumb_y = track_top + scroll_frac * (track_h - thumb_h);

            // Ruled thumb: 2px bars with 3px gaps (5px pitch)
            let thumb_x = ox + 2.0;
            let thumb_w = (w - 4.0).max(4.0);
            let mut by = 0.0_f32;
            while by + 2.0 <= thumb_h {
                window.paint_quad(
                    fill(
                        Bounds::new(
                            point(px(thumb_x), px(thumb_y + by)),
                            size(px(thumb_w), px(2.0)),
                        ),
                        thumb_color,
                    )
                    .corner_radii(px(1.0)),
                );
                by += 5.0;
            }
        },
    )
    .size_full()
}

const ROUNDED_RECT_K: f32 = 0.552_284_8;

/// Traces a subpixel-centered rounded square into `pb` for analytically antialiased vector fills/strokes.
fn trace_rounded_square(pb: &mut PathBuilder, cx: f32, cy: f32, half: f32, radius: f32) {
    let r = radius.clamp(0.0, half);
    let k = r * ROUNDED_RECT_K;
    let l = cx - half;
    let t = cy - half;
    let ri = cx + half;
    let b = cy + half;

    pb.move_to(point(px(l + r), px(t)));
    pb.line_to(point(px(ri - r), px(t)));
    if r > 0.05 {
        pb.cubic_bezier_to(
            point(px(ri), px(t + r)),
            point(px(ri - r + k), px(t)),
            point(px(ri), px(t + r - k)),
        );
    }
    pb.line_to(point(px(ri), px(b - r)));
    if r > 0.05 {
        pb.cubic_bezier_to(
            point(px(ri - r), px(b)),
            point(px(ri), px(b - r + k)),
            point(px(ri - r + k), px(b)),
        );
    }
    pb.line_to(point(px(l + r), px(b)));
    if r > 0.05 {
        pb.cubic_bezier_to(
            point(px(l), px(b - r)),
            point(px(l + r - k), px(b)),
            point(px(l), px(b - r + k)),
        );
    }
    pb.line_to(point(px(l), px(t + r)));
    if r > 0.05 {
        pb.cubic_bezier_to(
            point(px(l + r), px(t)),
            point(px(l), px(t + r - k)),
            point(px(l + r - k), px(t)),
        );
    }
    pb.close();
}

/// Per-marker visual state passed into the antialiased timeline rail canvas.
#[derive(Clone, Copy)]
pub struct TimelineCubeVisual {
    pub hover_p: f32,
    pub active_w: f32,
    pub prox_w: f32,
    pub press_w: f32,
}

/// Antialiased vector canvas for the left-side conversation timeline rail.
/// Draws subpixel-centered rounded cubes with analytically antialiased Bezier corners,
/// gentle active/hover halos, and an expanding accent click ripple.
pub fn render_timeline_rail_canvas(
    theme: UtterTheme,
    cubes: Vec<TimelineCubeVisual>,
    step_px: f32,
    cube_base: f32,
    ripple: Option<(usize, f32)>,
) -> impl IntoElement {
    let rest_color = hover_mix(
        theme.bg,
        theme.muted,
        if theme.contrast { 0.68 } else { 0.48 },
    );

    canvas(
        move |_bounds, _window, _cx| {},
        move |bounds, _, window, _cx| {
            let count = cubes.len();
            if count == 0 {
                return;
            }
            let ox: f32 = bounds.origin.x.into();
            let oy: f32 = bounds.origin.y.into();
            let w: f32 = bounds.size.width.into();
            let h: f32 = bounds.size.height.into();
            let total_h = step_px * count as f32;
            let rail_top = oy + (h - total_h) * 0.5;
            // Align all cubes to the exact same physical-pixel centerline across 1x/1.5x/2x DPI
            // so scaling never wobbles horizontally on Windows, macOS Retina, or Linux Wayland.
            let scale = window.scale_factor().max(1.0);
            let cx = ((ox + w * 0.5) * scale).round() / scale;

            for (i, cube) in cubes.iter().enumerate() {
                let cy = rail_top + (i as f32 + 0.5) * step_px;
                let hp = cube.hover_p.clamp(0.0, 1.0);
                let aw = cube.active_w.clamp(0.0, 1.0);
                let pw = cube.prox_w.clamp(0.0, 1.0);
                let press = cube.press_w.clamp(0.0, 1.0);

                let size_px = (cube_base + 1.45 * aw + 1.95 * hp + 0.65 * pw - 0.9 * press)
                    .clamp(4.2, step_px - 1.5);
                let half = size_px * 0.5;
                let corner_r = (size_px * 0.32).clamp(1.6, 3.2);

                let neighbor_c = hover_mix(rest_color, theme.muted, pw * 0.65);
                let active_c = hover_mix(neighbor_c, theme.fg, aw);
                let hovered_c = hover_mix(active_c, theme.accent, hp);
                let fill_c = hover_mix(hovered_c, theme.accent_hover, press * 0.45);

                // Subtle soft halo behind hovered or active cube for smooth optical separation.
                let halo_strength = hp.max(aw * 0.45);
                if halo_strength > 0.02 {
                    let halo_rgb = hover_mix(theme.fg, theme.accent, hp);
                    let halo_half = half + 1.45 * halo_strength;
                    let halo_r = (corner_r + 0.95 * halo_strength).min(halo_half);
                    let mut halo_pb = PathBuilder::fill();
                    trace_rounded_square(&mut halo_pb, cx, cy, halo_half, halo_r);
                    if let Ok(path) = halo_pb.build() {
                        window.paint_path(path, with_alpha(halo_rgb, 0.14 * halo_strength));
                    }
                }

                // Expanding rounded-square click ripple ring.
                if let Some((ridx, p)) = ripple
                    && ridx == i
                    && (0.0..1.0).contains(&p)
                {
                    let eased = ease_glide(p);
                    let alpha = (1.0 - eased) * 0.58;
                    if alpha > 0.01 {
                        let ring_half = half + 0.9 + 5.6 * eased;
                        let ring_r = (corner_r + 1.8 * eased).min(ring_half);
                        let stroke_w = lerp(1.35, 0.7, eased);
                        let mut ring_pb = PathBuilder::stroke(px(stroke_w));
                        trace_rounded_square(&mut ring_pb, cx, cy, ring_half, ring_r);
                        if let Ok(path) = ring_pb.build() {
                            window.paint_path(path, with_alpha(theme.accent, alpha));
                        }
                    }
                }

                // Main analytically antialiased rounded cube.
                let mut pb = PathBuilder::fill();
                trace_rounded_square(&mut pb, cx, cy, half, corner_r);
                if let Ok(path) = pb.build() {
                    window.paint_path(path, fill_c);
                }

                // Strong-contrast crisp outer edge on active or hovered cubes.
                if theme.contrast && (aw > 0.05 || hp > 0.05) {
                    let rim_alpha = (0.35 * aw + 0.45 * hp).clamp(0.0, 0.8);
                    let mut rim_pb = PathBuilder::stroke(px(1.0));
                    trace_rounded_square(&mut rim_pb, cx, cy, half, corner_r);
                    if let Ok(path) = rim_pb.build() {
                        window.paint_path(path, with_alpha(theme.accent, rim_alpha));
                    }
                }
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

/// Exact 60fps 3D DNA Double-Helix status loader (`src/lib/dna-loader.ts`).
pub fn render_dna_helix(theme: UtterTheme, dna: &DnaState) -> impl IntoElement {
    let df = theme.dark_factor.clamp(0.0, 1.0);
    let spin = dna.spin;
    let heat = dna.heat;

    canvas(
        move |_bounds, _window, _cx| {},
        move |bounds, _, window, _cx| {
            let width: f32 = bounds.size.width.into();
            let height: f32 = bounds.size.height.into();
            let ox: f32 = bounds.origin.x.into();
            let oy: f32 = bounds.origin.y.into();
            if width < 2.0 || height < 2.0 {
                return;
            }

            const COLS: usize = 9;
            const SPACING: f32 = 7.0;
            const AMP: f32 = 16.0;
            const PHASE_STEP: f32 = -0.61;

            let to_rgb = |c: Rgba| [c.r * 255.0, c.g * 255.0, c.b * 255.0];
            let strand_a = to_rgb(theme.fg);
            let strand_b = to_rgb(hover_mix(theme.accent, theme.accent_ink, df));
            let mid = to_rgb(hover_mix(theme.accent, theme.accent_ink, df * 0.55));
            let hot = to_rgb(hover_mix(theme.violet, theme.accent, df));
            let rung = to_rgb(hover_mix(theme.line_strong, theme.line, df));
            let rung_hot = hot;

            let u = (width / 74.0).min(height / 48.0);
            let cx = ox + width * 0.5;
            let cy = oy + height * 0.5;
            let x0 = cx - ((COLS - 1) as f32 * SPACING * u) * 0.5;

            #[derive(Clone, Copy)]
            struct Ball {
                x: f32,
                y: f32,
                z: f32,
                s: usize,
            }

            let mut balls = [Ball {
                x: 0.0,
                y: 0.0,
                z: 0.0,
                s: 0,
            }; COLS * 2];

            for i in 0..COLS {
                let th = spin + PHASE_STEP * (i as f32);
                for s in 0..2 {
                    let a = th + (s as f32) * PI;
                    balls[i * 2 + s] = Ball {
                        x: x0 + (i as f32) * SPACING * u,
                        y: cy + a.sin() * AMP * u,
                        z: a.cos(),
                        s,
                    };
                }
            }

            // Subtle ambient radial wash during flash (`dna-loader.ts` lines 171-178)
            if heat > 0.02 {
                let base_alpha = lerp(0.14, 0.22, df) * heat;
                for &(radius_scale, alpha_scale) in
                    &[(1.0_f32, 0.22_f32), (0.62, 0.36), (0.34, 0.48)]
                {
                    let wr = 18.0 * u * radius_scale;
                    window.paint_quad(
                        fill(
                            Bounds::new(
                                point(px(cx - wr), px(cy - wr * 0.65)),
                                size(px(wr * 2.0), px(wr * 1.3)),
                            ),
                            hsla_from_rgb(hot[0], hot[1], hot[2], base_alpha * alpha_scale),
                        )
                        .corner_radii(px(wr)),
                    );
                }
            }

            // Rungs connecting the two strands (with soft halo when heated)
            let rung_color = mix_rgb(rung, rung_hot, heat);
            let rung_alpha = lerp(lerp(0.7, 0.95, heat), lerp(0.85, 1.0, heat), df);
            let rung_w = (0.65 * u).max(0.85);
            for i in 0..COLS {
                let p = balls[i * 2];
                let q = balls[i * 2 + 1];
                if heat > 0.05 {
                    let mut halo_pb = PathBuilder::stroke(px(rung_w + 2.2 * u * heat));
                    halo_pb.move_to(point(px(p.x), px(p.y)));
                    halo_pb.line_to(point(px(q.x), px(q.y)));
                    if let Ok(path) = halo_pb.build() {
                        window.paint_path(
                            path,
                            hsla_from_rgb(hot[0], hot[1], hot[2], lerp(0.16, 0.28, df) * heat),
                        );
                    }
                }
                let mut pb = PathBuilder::stroke(px(rung_w));
                pb.move_to(point(px(p.x), px(p.y)));
                pb.line_to(point(px(q.x), px(q.y)));
                if let Ok(path) = pb.build() {
                    window.paint_path(
                        path,
                        hsla_from_rgb(rung_color[0], rung_color[1], rung_color[2], rung_alpha),
                    );
                }
            }

            // Sort balls back-to-front by z
            let mut order = balls;
            order.sort_by(|a, b| a.z.partial_cmp(&b.z).unwrap_or(std::cmp::Ordering::Equal));

            for b in order {
                let d = (b.z + 1.0) * 0.5;
                let r = (((5.0 + 3.3 * b.z) * 0.5) * u).max(0.75);
                let base = if b.s == 0 { strand_a } else { strand_b };
                let heated = if heat <= 0.001 {
                    base
                } else if heat < 0.4 {
                    mix_rgb(base, mid, heat / 0.4)
                } else {
                    mix_rgb(mid, hot, (heat - 0.4) / 0.6)
                };
                let dark_shade = scale_rgb(heated, lerp(0.5, 1.0, d));
                let color = mix_rgb(heated, dark_shade, df);
                let alpha = lerp(lerp(0.36, 1.0, d), 1.0, df);

                // Outer glow halo when heated
                if heat > 0.04 {
                    let hr = r + 1.8 * u * heat;
                    let halo_a = lerp(0.22, 0.34, df) * heat * lerp(0.4, 1.0, d);
                    window.paint_quad(
                        fill(
                            Bounds::new(
                                point(px(b.x - hr), px(b.y - hr)),
                                size(px(hr * 2.0), px(hr * 2.0)),
                            ),
                            hsla_from_rgb(hot[0], hot[1], hot[2], halo_a),
                        )
                        .corner_radii(px(hr)),
                    );
                }

                // Core sphere
                window.paint_quad(
                    fill(
                        Bounds::new(
                            point(px(b.x - r), px(b.y - r)),
                            size(px(r * 2.0), px(r * 2.0)),
                        ),
                        hsla_from_rgb(color[0], color[1], color[2], alpha),
                    )
                    .corner_radii(px(r)),
                );

                // Inner specular core on heated foreground balls (`dna-loader.ts` lines 219-227)
                if heat > 0.06 && r > 1.1 {
                    let core_r = r * 0.52;
                    let core = mix_rgb(
                        color,
                        [246.0, 249.0, 252.0],
                        lerp(0.34 * heat, 0.22 * heat * d, df),
                    );
                    window.paint_quad(
                        fill(
                            Bounds::new(
                                point(px(b.x - core_r), px(b.y - core_r)),
                                size(px(core_r * 2.0), px(core_r * 2.0)),
                            ),
                            hsla_from_rgb(core[0], core[1], core[2], alpha * 0.9),
                        )
                        .corner_radii(px(core_r)),
                    );
                }
            }
        },
    )
    .w(px(40.0))
    .h(px(22.0))
    .flex_shrink_0()
}

/// One tiny view per visible placement. Background turns need not animate the
/// selected conversation or keep the entire sidebar and tab strip rendering.
#[derive(Default)]
pub(super) struct RunMarker(std::cell::OnceCell<Entity<RunTiles>>);

struct RunTiles {
    clock: DecorClock,
    motion: MotionMode,
    ink: Rgba,
    pacer: Rc<DecorPacer>,
}

impl RunMarker {
    pub(super) fn element(
        &self,
        app: &super::app::UtterApp,
        ink: Rgba,
        cx: &mut Context<super::app::UtterApp>,
    ) -> AnyElement {
        let clock = app.decor_clock;
        let motion = app.settings.motion;
        let view = self.0.get_or_init(|| {
            cx.new(|_| RunTiles {
                clock,
                motion,
                ink,
                pacer: Rc::default(),
            })
        });
        view.update(cx, |tiles, _| {
            tiles.clock = clock;
            tiles.motion = motion;
            tiles.ink = ink;
        });
        view.clone().into_any_element()
    }
}

impl Render for RunTiles {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let animate =
            self.motion.animated() && self.clock.resumed_at.is_some() && window.is_visible();
        let phase = if animate {
            let interval = if self.motion.expressive() && window.is_window_active() {
                Duration::from_millis(16)
            } else {
                BALANCED_DECOR_INTERVAL
            };
            self.pacer.schedule(window, cx.entity_id(), now, interval);
            self.clock.now_s(now) * self.motion.travel(1.0, 0.72)
        } else {
            self.pacer.cancel();
            0.0
        };
        let ink = self.ink;
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let (sin, cos) = (phase * TAU).sin_cos();
                for (x, y, wave) in [(0., 0., cos), (7., 0., sin), (7., 7., -cos), (0., 7., -sin)] {
                    let origin = bounds.origin + point(px(x), px(y));
                    let tile = Bounds::new(origin, size(px(5.), px(5.)));
                    window.paint_quad(
                        fill(tile, with_alpha(ink, 0.60 + 0.38 * wave)).corner_radii(px(1.5)),
                    );
                }
            },
        )
        .size(px(12.0))
        .flex_shrink_0()
    }
}

/// Self-contained GPUI view for the sidebar DNA helix so its idle ambient
/// animation repaints only this 40×22 px widget instead of rebuilding the
/// entire `UtterApp` root tree on every display refresh.
pub struct DnaHelixView {
    state: DnaState,
    theme: UtterTheme,
    motion: MotionMode,
    active: bool,
    visible: bool,
    decor_live: bool,
    pulse_seq: u64,
    last_tick: Instant,
    pacer: Rc<DecorPacer>,
}

impl DnaHelixView {
    pub fn new(theme: UtterTheme, motion: MotionMode) -> Self {
        let mut state = DnaState::new();
        if !motion.animated() {
            state.rest();
        }
        Self {
            state,
            theme,
            motion,
            active: false,
            visible: true,
            decor_live: motion.animated(),
            pulse_seq: 0,
            last_tick: Instant::now(),
            pacer: Rc::new(DecorPacer::default()),
        }
    }

    pub fn sync(
        &mut self,
        theme: UtterTheme,
        motion: MotionMode,
        active: bool,
        visible: bool,
        decor_live: bool,
        pulse_seq: u64,
    ) -> bool {
        let visual_changed = self.theme.mode != theme.mode
            || self.theme.accent != theme.accent
            || self.theme.fg != theme.fg
            || (self.theme.dark_factor - theme.dark_factor).abs() > 1e-4
            || (self.theme.contrast_factor - theme.contrast_factor).abs() > 1e-4
            || self.motion != motion
            || self.active != active
            || self.visible != visible
            || self.decor_live != decor_live
            || self.pulse_seq != pulse_seq;
        self.theme = theme;
        if self.motion != motion {
            self.motion = motion;
            if !motion.animated() {
                self.state.rest();
            } else if !motion.expressive() {
                self.state.settle_flash();
            }
        }
        if pulse_seq != self.pulse_seq {
            self.pulse_seq = pulse_seq;
            if motion.animated() {
                self.state.pulse();
            }
        }
        self.active = active;
        self.visible = visible;
        self.decor_live = decor_live;
        self.state.set_active(active);
        if !decor_live || !visible {
            self.pacer.cancel();
        }
        visual_changed
    }

    pub fn pause(&mut self) {
        self.decor_live = false;
        self.pacer.cancel();
    }
}

impl Render for DnaHelixView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let dt = now
            .saturating_duration_since(self.last_tick)
            .as_secs_f32()
            .min(0.1);
        self.last_tick = now;
        let animate =
            self.decor_live && self.visible && self.motion.animated() && window.is_visible();
        if animate {
            self.state.set_active(self.active);
            self.state.tick(dt, self.motion);
            let interval = if self.motion.expressive() && window.is_window_active() {
                Duration::from_millis(16)
            } else {
                BALANCED_DECOR_INTERVAL
            };
            self.pacer.schedule(window, cx.entity_id(), now, interval);
        } else {
            self.pacer.cancel();
        }
        render_dna_helix(self.theme, &self.state)
    }
}

/// Exact 7x7 Dot-Matrix intensity function matching `src/lib/matrix-loader.ts` (`computeIntensity`).
pub fn matrix_intensity(phase: AgentPhase, row: usize, col: usize, t: f32) -> f32 {
    const CORNER_DISTANCE: f32 = 4.242_640_5; // hypot(3, 3)
    const OUTSIDE_MARGIN: f32 = 1.2;

    let loop_seconds = match phase {
        AgentPhase::Thinking => 2.4_f32,
        AgentPhase::Reasoning => 1.7_f32,
        AgentPhase::Writing => 1.1_f32,
        AgentPhase::Done => 1.0_f32,
    };
    let u = if phase == AgentPhase::Done {
        0.0
    } else {
        (t / loop_seconds).rem_euclid(1.0)
    };

    let r = row as f32;
    let c = col as f32;

    match phase {
        AgentPhase::Thinking => {
            // Seamless periodic concentric ring wave that crosses the corners and loops continuously
            let dist = (c - 3.0).hypot(r - 3.0);
            let ring = traveling_pulse(dist, u, CORNER_DISTANCE, OUTSIDE_MARGIN, 2, 1.5);
            let core = if dist < 0.8 {
                0.4 + 0.35 * (0.5 + 0.5 * (u * TAU).cos())
            } else {
                0.0
            };
            ring.max(core).min(1.0)
        }
        AgentPhase::Reasoning => {
            // Y-branch neural flow pulsing from top branches down the stem
            const NODES: [(usize, usize, f32); 7] = [
                (1, 1, 0.0),
                (1, 5, 0.0),
                (2, 2, 1.0),
                (2, 4, 1.0),
                (3, 3, 2.0),
                (4, 3, 3.0),
                (5, 3, 4.0),
            ];
            let Some((_, _, step)) = NODES.iter().find(|&&(nr, nc, _)| nr == row && nc == col)
            else {
                return 0.0;
            };
            0.25 + 0.75 * traveling_pulse(*step, u, 4.0, OUTSIDE_MARGIN, 2, 0.9)
        }
        AgentPhase::Writing => {
            // Three horizontal text lines typing left to right
            let line = match row {
                1 => Some((5usize, 0.0_f32)),
                3 => Some((6usize, 0.33_f32)),
                5 => Some((4usize, 0.66_f32)),
                _ => None,
            };
            let Some((len, offset)) = line else {
                return 0.0;
            };
            if col < 1 || col > len {
                return 0.0;
            }
            let span = (len - 1) as f32;
            let margin = 1.5_f32;
            let cycle = (u + offset).rem_euclid(1.0);
            let head = cycle * (span + 2.0 * margin) - margin;
            let fade = loop_fade(head + margin, span + 2.0 * margin, margin);
            let p = (col - 1) as f32;
            let tip = (-(p - head).powi(2) * 1.2).exp();
            let behind = head - p;
            let tail = if behind > 0.0 {
                0.65 * (-behind * 0.35).exp()
            } else {
                0.0
            };
            0.14_f32.max(tip.max(tail) * fade)
        }
        AgentPhase::Done => {
            // Crisp checkmark drawing in smoothly
            const CHECK: [(usize, usize, f32); 6] = [
                (3, 1, 0.0),
                (4, 2, 1.0),
                (5, 3, 2.0),
                (4, 4, 3.0),
                (3, 5, 4.0),
                (2, 6, 5.0),
            ];
            let Some((_, _, step)) = CHECK.iter().find(|&&(nr, nc, _)| nr == row && nc == col)
            else {
                return 0.0;
            };
            0.1 + 0.9 * smoothstep((t * 14.0 - *step) / 1.2)
        }
    }
}

/// The source stays in the conversation. Only commit complete paragraphs to
/// the Markdown renderer, keeping the last partial one until the stream ends.
pub(super) struct ReplyReveal {
    pub message: String,
    pub visible: usize,
    scanned: usize,
    blank_line: bool,
    blocks: usize,
    starts: std::collections::VecDeque<(usize, Instant)>,
    now: Instant,
    mode: MotionMode,
}

impl ReplyReveal {
    pub fn new(message: &str, prefix: &str, mode: MotionMode) -> Self {
        Self {
            message: message.to_owned(),
            visible: prefix.len(),
            scanned: prefix.len(),
            blank_line: prefix.ends_with('\n'),
            blocks: if prefix.is_empty() {
                0
            } else {
                super::markdown::markdown_blocks_streaming(message, prefix).len()
            },
            starts: Default::default(),
            now: Instant::now(),
            mode,
        }
    }

    pub fn advance(&mut self, content: &str, streaming: bool, now: Instant) -> bool {
        self.now = now;
        let mut end = self.visible;
        if streaming {
            // Do not rescan long replies or miss CRLF/space-only separators split across packets.
            for (i, &byte) in content.as_bytes()[self.scanned..].iter().enumerate() {
                if byte == b'\n' {
                    if self.blank_line {
                        end = self.scanned + i + 1;
                    }
                    self.blank_line = true;
                } else if !matches!(byte, b' ' | b'\t' | b'\r') {
                    self.blank_line = false;
                }
            }
            // If an unbroken single paragraph, bullet list, or code block streams
            // past 360 bytes with no blank line yet, release through the latest
            // newline (or safe UTF-8 boundary) so the UI doesn't hide the entire
            // reply behind "Thinking..." until Done.
            if end == self.visible && content.len().saturating_sub(self.visible) >= 360 {
                let tail = &content[self.visible..];
                if let Some(nl) = tail.rfind('\n') {
                    end = self.visible + nl + 1;
                } else if let Some(sp) = tail.rfind(' ') {
                    end = self.visible + sp + 1;
                }
            }
        } else {
            end = content.len();
        }
        self.scanned = content.len();
        if end > self.visible {
            self.visible = end;
            // Keep a single Markdown document: lists, fences and references may
            // span several blank lines. Only new top-level blocks get an entrance.
            let count =
                super::markdown::markdown_blocks_for(&self.message, &content[..end], streaming)
                    .len();
            let step = Duration::from_secs_f32(self.mode.travel(0.145, 0.075));
            let latest = now + step * 5;
            for index in self.blocks..count {
                let start = self
                    .starts
                    .back()
                    .map_or(now, |&(_, prev)| (prev + step).max(now));
                self.starts.push_back((index, start.min(latest)));
                if start >= latest {
                    break;
                }
            }
            self.blocks = count;
        }
        let duration = self.mode.duration(MotionCue::Paragraph);
        while self
            .starts
            .front()
            .is_some_and(|&(_, at)| now.saturating_duration_since(at).as_secs_f32() >= duration)
        {
            self.starts.pop_front();
        }
        !self.starts.is_empty()
    }

    pub fn progress(&self, block: usize) -> f32 {
        self.starts
            .iter()
            .rev()
            .find(|&&(index, _)| index <= block)
            .map_or(1.0, |&(_, at)| {
                self.mode.progress(
                    MotionCue::Paragraph,
                    self.now.saturating_duration_since(at).as_secs_f32(),
                )
            })
    }
}

pub(super) struct AccordionTrack {
    pub track: MotionTrack,
    pub height: Rc<Cell<Pixels>>,
}

/// Crisp 2×2 chasing dot spinner for active plan steps (matching Utter's
/// four-tile clockwise chasing light language). Stays legible and still in
/// `MotionMode::None`.
pub(super) fn render_plan_spinner(phase: f32, animated: bool, ink: Rgba) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let (sin, cos) = if animated {
                (phase * TAU).sin_cos()
            } else {
                (0.35_f32, 0.85_f32)
            };
            let dot = 3.8_f32;
            let gap = 2.4_f32;
            let total = dot * 2.0 + gap;
            let ox = f32::from(bounds.origin.x) + (f32::from(bounds.size.width) - total) * 0.5;
            let oy = f32::from(bounds.origin.y) + (f32::from(bounds.size.height) - total) * 0.5;
            for (x, y, wave) in [
                (0.0, 0.0, cos),
                (dot + gap, 0.0, sin),
                (dot + gap, dot + gap, -cos),
                (0.0, dot + gap, -sin),
            ] {
                let alpha = if animated {
                    (0.32 + 0.68 * (0.5 + 0.5 * wave)).clamp(0.24, 1.0)
                } else {
                    (0.46 + 0.44 * (0.5 + 0.5 * wave)).clamp(0.42, 0.92)
                };
                let rect = Bounds::new(point(px(ox + x), px(oy + y)), size(px(dot), px(dot)));
                window.paint_quad(fill(rect, with_alpha(ink, alpha)).corner_radii(px(dot * 0.5)));
            }
        },
    )
    .size(px(14.0))
    .flex_shrink_0()
    .into_any_element()
}

/// Samples the main stage background color at `screen_y` inside a window of
/// height `viewport_h`, matching `render_stage_gradient` pixel-for-pixel on
/// gradient themes (e.g. Obsidian) and crossfades, and returning `theme.bg`
/// on solid themes.
pub(super) fn stage_bg_at(theme: UtterTheme, screen_y: f32, viewport_h: f32) -> Rgba {
    if !theme.has_gradient() {
        return theme.bg;
    }
    let stage_top = 38.0_f32;
    let stage_h = (viewport_h - stage_top - 10.0).max(1.0);
    let frac = ((screen_y - stage_top) / stage_h).clamp(0.0, 1.0);
    let scaled = frac * 4.0;
    let idx = (scaled.floor() as usize).min(3);
    let local_t = (scaled - idx as f32).clamp(0.0, 1.0);
    let grad = hover_mix(theme.grad_stage[idx], theme.grad_stage[idx + 1], local_t);
    hover_mix(theme.bg, grad, theme.gradient_strength.clamp(0.0, 1.0))
}

/// Minimal rounded vertical scrollbar thumb painted over the live activity feed
/// when actions overflow the bounded scroll viewport. Reads `ScrollHandle`
/// post-layout at paint time so Frame 1 and `MotionMode::None` stay in sync.
pub(super) fn render_live_feed_scrollbar(
    scroll: ScrollHandle,
    hover_p: f32,
    theme: UtterTheme,
) -> AnyElement {
    let thumb_color = with_alpha(
        hover_mix(theme.muted, theme.fg, hover_p * 0.45),
        0.24 + 0.26 * hover_p,
    );
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let max_y = f32::from(scroll.max_offset().y).max(0.0);
            let viewport_h = f32::from(scroll.bounds().size.height).max(0.0);
            if max_y <= 4.0 || viewport_h <= 16.0 {
                return;
            }
            let scroll_y = (-f32::from(scroll.offset().y)).clamp(0.0, max_y);
            let pad_v = 4.0_f32;
            let track_h = (f32::from(bounds.size.height) - pad_v * 2.0).max(16.0);
            let content_h = viewport_h + max_y;
            let thumb_h = ((viewport_h / content_h) * track_h).clamp(24.0, track_h);
            let frac = (scroll_y / max_y).clamp(0.0, 1.0);
            let thumb_y = f32::from(bounds.origin.y) + pad_v + frac * (track_h - thumb_h);
            let w = 4.0_f32;
            let thumb_x = f32::from(bounds.origin.x) + (f32::from(bounds.size.width) - w) * 0.5;
            let rect = Bounds::new(point(px(thumb_x), px(thumb_y)), size(px(w), px(thumb_h)));
            window.paint_quad(fill(rect, thumb_color).corner_radii(px(w * 0.5)));
        },
    )
    .size_full()
    .into_any_element()
}

/// Soft vertical top/bottom edge fade over overflowing live activity rows.
/// Reads live `ScrollHandle` geometry at paint time (working on Frame 1 and in
/// `MotionMode::None`) and matches the Obsidian stage gradient seamlessly.
pub(super) fn render_live_feed_edge_fade(
    scroll: ScrollHandle,
    top: bool,
    theme: UtterTheme,
) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let max_y = f32::from(scroll.max_offset().y).max(0.0);
            if max_y <= 4.0 {
                return;
            }
            let scroll_y = (-f32::from(scroll.offset().y)).clamp(0.0, max_y);
            let distance = if top {
                scroll_y
            } else {
                (max_y - scroll_y).max(0.0)
            };
            if distance <= 2.0 {
                return;
            }
            let alpha = (distance / 24.0).clamp(0.0, 1.0);
            let viewport_h = f32::from(window.viewport_size().height);
            let sample_y = if top {
                f32::from(bounds.top())
            } else {
                f32::from(bounds.bottom())
            };
            let bg = stage_bg_at(theme, sample_y, viewport_h);
            let grad = if top {
                linear_gradient(
                    180.0,
                    linear_color_stop(with_alpha(bg, alpha), 0.0),
                    linear_color_stop(with_alpha(bg, 0.0), 1.0),
                )
            } else {
                linear_gradient(
                    180.0,
                    linear_color_stop(with_alpha(bg, 0.0), 0.0),
                    linear_color_stop(with_alpha(bg, alpha), 1.0),
                )
            };
            window.paint_quad(fill(bounds, grad));
        },
    )
    .size_full()
    .into_any_element()
}

/// The live clock uses whole seconds; retain subsecond precision in the history.
pub(super) fn thought_time(elapsed: Duration, live: bool) -> String {
    let secs = elapsed.as_secs();
    let minutes = secs / 60;
    let seconds = secs % 60;
    match (minutes, live) {
        (0, true) => format!("{seconds}s"),
        (_, true) => format!("{minutes}m {seconds}s"),
        (0, false) => format!("{seconds}.{}s", elapsed.subsec_millis() / 100),
        (_, false) => format!("{minutes}m {seconds}.{}s", elapsed.subsec_millis() / 100),
    }
}

/// A narrow highlight crosses the text, then clears it before the next pass.
/// The shared phase clock already pauses when hidden and slows in Balanced.
pub(super) fn shimmer_label(label: SharedString, age: f32, base: Rgba, peak: Rgba) -> StyledText {
    let count = label.chars().count().max(1) as f32;
    let radius = (count * 0.28).clamp(2.5, 8.0);
    let center = lerp(-radius, count + radius, (age / 1.45).fract() * 1.4);
    StyledText::new(label.clone()).with_highlights(label.char_indices().enumerate().map(
        |(i, (offset, ch))| {
            let distance = (i as f32 + 0.5 - center).abs();
            let glow = smoothstep((1.0 - distance / radius).max(0.0));
            (
                offset..offset + ch.len_utf8(),
                HighlightStyle {
                    color: Some(hover_mix(base, peak, glow).into()),
                    ..Default::default()
                },
            )
        },
    ))
}

fn matrix_grid(
    theme: UtterTheme,
    phase: AgentPhase,
    phase_elapsed_s: f32,
    dot: Hsla,
) -> impl IntoElement {
    let idle_dot = theme.matrix_dot_idle.into();
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let cell = px(3.0);
            let step = px(4.5);
            let pad = px(2.0);
            for row in 0..7 {
                for col in 0..7 {
                    let intensity = matrix_intensity(phase, row, col, phase_elapsed_s);
                    let color: Hsla = if intensity > 0.08 {
                        Hsla {
                            a: intensity,
                            ..dot
                        }
                    } else {
                        idle_dot
                    };
                    let x = bounds.origin.x + pad + step * col as f32;
                    let y = bounds.origin.y + pad + step * row as f32;
                    window.paint_quad(
                        fill(Bounds::new(point(x, y), size(cell, cell)), color)
                            .corner_radii(px(1.0)),
                    );
                }
            }
        },
    )
    .size(px(34.0))
    .flex_shrink_0()
}

/// Exact 7x7 Dot-Matrix Streaming Status Pill (`src/lib/matrix-loader.ts` + `.matrix-pill`).
/// Renders a true left-to-right per-character shimmer sweep on active labels; with
/// `shimmer` off the label stays plain (the elapsed counter still updates).
pub fn render_matrix_pill(
    theme: UtterTheme,
    phase: AgentPhase,
    label: &str,
    phase_elapsed_s: f32,
    total_elapsed_s: f32,
    opacity: f32,
    shimmer: bool,
) -> impl IntoElement {
    let df = theme.dark_factor.clamp(0.0, 1.0);
    let to_rgb = |c: Rgba| [c.r * 255.0, c.g * 255.0, c.b * 255.0];

    let (dot_c, border_color) = match phase {
        AgentPhase::Thinking => (
            hover_mix(theme.accent, theme.accent_ink, 0.45 * df),
            with_alpha(theme.accent, lerp(0.65, 0.72, df)),
        ),
        AgentPhase::Reasoning => (
            hover_mix(theme.violet, theme.accent_ink, 0.72 * df),
            with_alpha(hover_mix(theme.violet, theme.accent_ink, df), 0.62),
        ),
        AgentPhase::Writing => (
            hover_mix(theme.accent, theme.accent_ink, df),
            with_alpha(theme.accent, lerp(0.72, 0.78, df)),
        ),
        AgentPhase::Done => (theme.fg, with_alpha(theme.fg, lerp(0.36, 0.32, df))),
    };
    let dot_rgb = to_rgb(dot_c);

    let dot = hsla_from_rgb(dot_rgb[0], dot_rgb[1], dot_rgb[2], 1.0);
    let grid = matrix_grid(theme, phase, phase_elapsed_s, dot);

    let label_el = div()
        .text_size(typography::MD)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.fg)
        .child(if phase == AgentPhase::Done || !shimmer {
            StyledText::new(label.to_owned())
        } else {
            shimmer_label(
                label.to_owned().into(),
                phase_elapsed_s,
                with_alpha(theme.fg, lerp(0.78, 0.72, df)).into(),
                theme.fg,
            )
        });

    div()
        .self_start()
        .opacity(opacity.clamp(0.0, 1.0))
        .flex()
        .items_center()
        .gap_2p5()
        .pl_2()
        .pr_3()
        .py_1p5()
        .rounded(radius::MD)
        .when(theme.contrast, |el| {
            el.border(px(1.5)).border_color(border_color)
        })
        .bg(theme.surface)
        .shadow(theme.shadow_sm())
        .child(grid)
        .child(label_el)
        .child(
            div()
                .font_family(FONT_MONO)
                .text_size(typography::SM)
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.muted)
                .child(format!("{total_elapsed_s:.1}s")),
        )
}

/// Evaluates a point along a rounded-rectangle perimeter at distance `dist`.
pub fn rounded_rect_point(w: f32, h: f32, r: f32, dist: f32) -> (f32, f32) {
    let r = r.max(0.0).min(w * 0.5).min(h * 0.5);
    let arc = FRAC_PI_2 * r;
    let across = (w - 2.0 * r).max(0.0);
    let down = (h - 2.0 * r).max(0.0);
    let total = (2.0 * across + 2.0 * down + 4.0 * arc).max(1.0);
    let mut s = ((dist % total) + total) % total;

    if s <= across {
        return (r + s, 0.0);
    }
    s -= across;
    if s <= arc && r > 0.0 {
        let a = -FRAC_PI_2 + s / r;
        return (w - r + a.cos() * r, r + a.sin() * r);
    }
    s -= arc;
    if s <= down {
        return (w, r + s);
    }
    s -= down;
    if s <= arc && r > 0.0 {
        let a = s / r;
        return (w - r + a.cos() * r, h - r + a.sin() * r);
    }
    s -= arc;
    if s <= across {
        return (w - r - s, h);
    }
    s -= across;
    if s <= arc && r > 0.0 {
        let a = FRAC_PI_2 + s / r;
        return (r + a.cos() * r, h - r + a.sin() * r);
    }
    s -= arc;
    if s <= down {
        return (0.0, h - r - s);
    }
    s -= down;
    if r > 0.0 {
        let a = PI + s / r;
        return (r + a.cos() * r, r + a.sin() * r);
    }
    (r, 0.0)
}

/// Orbiting light trail, twinkle head, hover lap and click pulses.
pub fn render_star_border(theme: UtterTheme, star: &StarBorderState) -> impl IntoElement {
    paint_star_border(theme, star, true)
}

/// Carry the click pulse through Send becoming Stop, without orbiting the Stop button.
pub(super) fn render_star_border_pulse(
    theme: UtterTheme,
    star: &StarBorderState,
) -> impl IntoElement {
    paint_star_border(theme, star, false)
}

fn paint_star_border(theme: UtterTheme, star: &StarBorderState, orbit: bool) -> impl IntoElement {
    let df = theme.dark_factor.clamp(0.0, 1.0);
    let (phase, motion, boost, flash, time) = (
        star.phase_norm,
        star.motion_norm,
        star.boost,
        star.flash,
        star.time,
    );
    let pulses: [Option<StarBorderPulse>; StarBorderState::MAX_PULSES] =
        std::array::from_fn(|i| star.pulses.get(i).copied());

    canvas(
        move |_bounds, _window, _cx| {},
        move |bounds, _, window, _cx| {
            let ox: f32 = bounds.origin.x.into();
            let oy: f32 = bounds.origin.y.into();
            let w: f32 = bounds.size.width.into();
            let h: f32 = bounds.size.height.into();
            if w < 4.0 || h < 4.0 {
                return;
            }

            let radius = f32::from(radius::MD);
            let arc = FRAC_PI_2 * radius;
            let total =
                (2.0 * (w - 2.0 * radius).max(0.0) + 2.0 * (h - 2.0 * radius).max(0.0) + 4.0 * arc)
                    .max(1.0);

            let glow = (0.32 + 0.30 * boost).min(0.85);

            let head_rgb = [
                theme.cloud.r * 255.0,
                theme.cloud.g * 255.0,
                theme.cloud.b * 255.0,
            ];
            let tail_c = hover_mix(theme.accent_ink, theme.accent, 0.35 + 0.15 * df);
            let tail_rgb = [tail_c.r * 255.0, tail_c.g * 255.0, tail_c.b * 255.0];

            let draw_trail =
                |window: &mut Window, start_head: f32, len: f32, sign: f32, strength: f32| {
                    if len < 0.5 || strength <= 0.01 {
                        return;
                    }
                    let steps = ((len / 4.2).ceil() as usize).clamp(4, 24);
                    let (mut px0, mut py0) = rounded_rect_point(w, h, radius, start_head);
                    for i in 1..=steps {
                        let d = start_head - sign * len * (i as f32 / steps as f32);
                        let (px1, py1) = rounded_rect_point(w, h, radius, d);
                        let u = 1.0 - (i as f32 - 0.5) / (steps as f32);
                        let fade = (u * u * strength).clamp(0.0, 1.0);
                        let tone = mix_rgb(tail_rgb, head_rgb, u);

                        // Soft outer glow stroke
                        let mut halo_pb = PathBuilder::stroke(px(1.8 + 3.2 * glow));
                        halo_pb.move_to(point(px(ox + px0), px(oy + py0)));
                        halo_pb.line_to(point(px(ox + px1), px(oy + py1)));
                        if let Ok(path) = halo_pb.build() {
                            window.paint_path(
                                path,
                                hsla_from_rgb(tone[0], tone[1], tone[2], fade * 0.22 * glow),
                            );
                        }

                        // Crisp inner filament
                        let mut pb = PathBuilder::stroke(px(1.65));
                        pb.move_to(point(px(ox + px0), px(oy + py0)));
                        pb.line_to(point(px(ox + px1), px(oy + py1)));
                        if let Ok(path) = pb.build() {
                            window.paint_path(path, hsla_from_rgb(tone[0], tone[1], tone[2], fade));
                        }
                        px0 = px1;
                        py0 = py1;
                    }
                };

            let draw_head = |window: &mut Window, hx: f32, hy: f32, strength: f32, twinkle: f32| {
                if strength <= 0.01 {
                    return;
                }
                // Soft outer bloom
                let bloom_r = (5.5 + 4.5 * glow) * twinkle;
                window.paint_quad(
                    fill(
                        Bounds::new(
                            point(px(ox + hx - bloom_r), px(oy + hy - bloom_r)),
                            size(px(bloom_r * 2.0), px(bloom_r * 2.0)),
                        ),
                        hsla_from_rgb(
                            head_rgb[0],
                            head_rgb[1],
                            head_rgb[2],
                            0.16 * glow * strength,
                        ),
                    )
                    .corner_radii(px(bloom_r)),
                );

                // Crisp core
                let core_r = 2.2 * twinkle;
                window.paint_quad(
                    fill(
                        Bounds::new(
                            point(px(ox + hx - core_r), px(oy + hy - core_r)),
                            size(px(core_r * 2.0), px(core_r * 2.0)),
                        ),
                        hsla_from_rgb(
                            head_rgb[0],
                            head_rgb[1],
                            head_rgb[2],
                            (0.95 * strength).min(1.0),
                        ),
                    )
                    .corner_radii(px(core_r)),
                );

                // 4-point star cross-spikes (`star-border.ts` lines 461-472)
                let spike = (3.6 + 2.4 * glow) * twinkle;
                let mut h_pb = PathBuilder::stroke(px(0.95));
                h_pb.move_to(point(px(ox + hx - spike), px(oy + hy)));
                h_pb.line_to(point(px(ox + hx + spike), px(oy + hy)));
                if let Ok(path) = h_pb.build() {
                    window.paint_path(
                        path,
                        hsla_from_rgb(
                            head_rgb[0],
                            head_rgb[1],
                            head_rgb[2],
                            (0.78 * strength).min(1.0),
                        ),
                    );
                }
                let mut v_pb = PathBuilder::stroke(px(0.95));
                v_pb.move_to(point(px(ox + hx), px(oy + hy - spike)));
                v_pb.line_to(point(px(ox + hx), px(oy + hy + spike)));
                if let Ok(path) = v_pb.build() {
                    window.paint_path(
                        path,
                        hsla_from_rgb(
                            head_rgb[0],
                            head_rgb[1],
                            head_rgb[2],
                            (0.78 * strength).min(1.0),
                        ),
                    );
                }
            };

            // Full-perimeter flash ring on send click / hover boost (gated on Contrast per IDENTITY.md)
            let ring_alpha = flash * 0.28 + if orbit { boost * 0.12 } else { 0.0 };
            if theme.contrast && ring_alpha > 0.01 {
                window.paint_quad(
                    outline(
                        Bounds::new(point(px(ox), px(oy)), size(px(w), px(h))),
                        hsla_from_rgb(head_rgb[0], head_rgb[1], head_rgb[2], ring_alpha),
                        BorderStyle::Solid,
                    )
                    .corner_radii(px(radius)),
                );
            }

            if orbit {
                let head = phase * total;
                let speed = (motion * StarBorderState::DURATION).clamp(0.8, 2.2);
                let tail = (total * 0.34 * speed).min(total * 0.62);
                let intensity = (1.0 + 0.32 * boost + 0.48 * flash).min(1.45);
                draw_trail(window, head, tail, 1.0, intensity.min(1.0));
                let (hx, hy) = rounded_rect_point(w, h, radius, head);
                let twinkle = 0.82 + 0.18 * (time * 6.1).sin() * (time * 2.7).sin();
                draw_head(window, hx, hy, intensity.min(1.15), twinkle);
            }

            // Bidirectional click-pulse waves
            for p in pulses.iter().flatten() {
                let progress = (p.age / 0.65).clamp(0.0, 1.0);
                let fade = (1.0 - progress).powi(2);
                let travel = (total * 0.5) * (1.0 - (1.0 - (p.age / 0.5).min(1.0)).powi(2));
                let tail = travel.min(total * 0.20);
                let origin = p.origin_norm * total;
                for way in [-1.0_f32, 1.0] {
                    let front = origin + way * travel;
                    draw_trail(window, front, tail, way, fade);
                    let (cx, cy) = rounded_rect_point(w, h, radius, front);
                    draw_head(window, cx, cy, fade * 0.85, 0.85);
                }
            }
        },
    )
    .absolute()
    .inset_0()
}

/// Tilted (-9deg, the brand slant) accretion-disk ring around `(cx, cy)` with two
/// opposed comet arcs and twinkling star heads. `open` grows the arc span from 0 to
/// ~143deg, `spin` is the head angle in radians. Used by the first-launch intro.
pub fn render_accretion(
    theme: UtterTheme,
    cx: f32,
    cy: f32,
    r: f32,
    open: f32,
    spin: f32,
    alpha: f32,
) -> impl IntoElement {
    let head_c = color_mix(theme.cloud, theme.violet, theme.dark_factor);
    let tail_c = theme.accent;
    let ring_c = theme.line_strong;
    canvas(
        move |_bounds, _window, _cx| {},
        move |bounds, _, window, _cx| {
            if alpha <= 0.01 || open <= 0.01 || r <= 1.0 {
                return;
            }
            let ox: f32 = bounds.origin.x.into();
            let oy: f32 = bounds.origin.y.into();
            let rx = r * 1.95;
            let ry = r * 0.5;
            let tilt = (-9.0_f32).to_radians();
            let (ct, st) = (tilt.cos(), tilt.sin());
            let at = |a: f32| -> (f32, f32) {
                let ex = a.cos() * rx;
                let ey = a.sin() * ry;
                (ox + cx + ex * ct - ey * st, oy + cy + ex * st + ey * ct)
            };
            let pt = |(x, y): (f32, f32)| point(px(x), px(y));

            let mut ring = PathBuilder::stroke(px(1.0));
            ring.move_to(pt(at(0.0)));
            for i in 1..=96 {
                ring.line_to(pt(at(TAU * i as f32 / 96.0)));
            }
            ring.close();
            if let Ok(path) = ring.build() {
                window.paint_path(path, with_alpha(ring_c, 0.35 * alpha * open));
            }

            const STEPS: usize = 24;
            let span = 2.5 * open;
            for k in 0..2 {
                let head = spin + k as f32 * PI;
                let mut prev = at(head);
                for i in 1..=STEPS {
                    let a = head - span * (i as f32 / STEPS as f32);
                    let next = at(a);
                    let u = 1.0 - (i as f32 - 0.5) / STEPS as f32;
                    // Far side of the disk (upper half, behind the hole) sits dimmer
                    let depth = 0.62 + 0.38 * a.sin();
                    let fade = (u * u * alpha * depth).clamp(0.0, 1.0);

                    let mut halo = PathBuilder::stroke(px(4.5));
                    halo.move_to(pt(prev));
                    halo.line_to(pt(next));
                    if let Ok(path) = halo.build() {
                        window.paint_path(path, with_alpha(tail_c, fade * 0.18));
                    }
                    let mut core = PathBuilder::stroke(px(1.5));
                    core.move_to(pt(prev));
                    core.line_to(pt(next));
                    if let Ok(path) = core.build() {
                        window.paint_path(path, with_alpha(color_mix(head_c, tail_c, u), fade));
                    }
                    prev = next;
                }

                let (hx, hy) = at(head);
                let twinkle = 0.82 + 0.18 * (spin * 7.3 + k as f32 * 1.7).sin();
                let bloom = 7.0 * twinkle;
                window.paint_quad(
                    fill(
                        Bounds::new(
                            point(px(hx - bloom), px(hy - bloom)),
                            size(px(bloom * 2.0), px(bloom * 2.0)),
                        ),
                        with_alpha(head_c, 0.16 * alpha),
                    )
                    .corner_radii(px(bloom)),
                );
                let core_r = 2.1 * twinkle;
                window.paint_quad(
                    fill(
                        Bounds::new(
                            point(px(hx - core_r), px(hy - core_r)),
                            size(px(core_r * 2.0), px(core_r * 2.0)),
                        ),
                        with_alpha(head_c, 0.95 * alpha),
                    )
                    .corner_radii(px(core_r)),
                );
                let spike = 5.5 * twinkle;
                for (dx, dy) in [(spike, 0.0), (0.0, spike)] {
                    let mut pb = PathBuilder::stroke(px(0.95));
                    pb.move_to(point(px(hx - dx), px(hy - dy)));
                    pb.line_to(point(px(hx + dx), px(hy + dy)));
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, with_alpha(head_c, 0.8 * alpha));
                    }
                }
            }
        },
    )
    .absolute()
    .inset_0()
}

/// Soft Blurple radial bloom centered at `(cx, cy)`, built from stacked translucent discs.
pub fn render_intro_glow(
    theme: UtterTheme,
    cx: f32,
    cy: f32,
    radius: f32,
    intensity: f32,
) -> impl IntoElement {
    let color = theme.accent;
    let base = lerp(0.030, 0.045, theme.dark_factor);
    canvas(
        move |_bounds, _window, _cx| {},
        move |bounds, _, window, _cx| {
            if intensity <= 0.01 || radius <= 1.0 {
                return;
            }
            let ox: f32 = bounds.origin.x.into();
            let oy: f32 = bounds.origin.y.into();
            const DISCS: usize = 14;
            for i in 0..DISCS {
                let r = radius * (1.0 - i as f32 / DISCS as f32);
                window.paint_quad(
                    fill(
                        Bounds::new(
                            point(px(ox + cx - r), px(oy + cy - r)),
                            size(px(r * 2.0), px(r * 2.0)),
                        ),
                        with_alpha(color, base * intensity),
                    )
                    .corner_radii(px(r)),
                );
            }
        },
    )
    .absolute()
    .inset_0()
}

/// Dashed request/response line with two counter-travelling Blurple pulses.
pub fn render_signal_line(theme: UtterTheme, t: f32) -> impl IntoElement {
    let base = theme.line_strong;
    let out_c = theme.accent;
    let back_c = theme.accent_ink;
    canvas(
        move |_bounds, _window, _cx| {},
        move |bounds, _, window, _cx| {
            let ox: f32 = bounds.origin.x.into();
            let oy: f32 = bounds.origin.y.into();
            let w: f32 = bounds.size.width.into();
            let h: f32 = bounds.size.height.into();
            if w < 8.0 {
                return;
            }
            let y = oy + h * 0.5 - 1.5;
            let u_out = (t / 1.9).rem_euclid(1.0);
            let u_back = (t / 1.9 + 0.5).rem_euclid(1.0);
            let mut x = 0.0_f32;
            while x < w {
                let dash = 6.0_f32.min(w - x);
                let pos = (x + dash * 0.5) / w;
                let a = traveling_pulse(pos, u_out, 1.0, 0.18, 1, 70.0);
                let b = traveling_pulse(1.0 - pos, u_back, 1.0, 0.18, 1, 70.0);
                let color = if a >= b {
                    color_mix(out_c, base, a)
                } else {
                    color_mix(back_c, base, b)
                };
                window.paint_quad(
                    fill(
                        Bounds::new(point(px(ox + x), px(y)), size(px(dash), px(3.0))),
                        color,
                    )
                    .corner_radii(px(1.5)),
                );
                x += 11.0;
            }
        },
    )
    .h(px(20.0))
    .flex_1()
}

#[cfg(test)]
mod motion_tests {
    // Explicit imports: `gpui::*` exports a `test` macro that would shadow `#[test]`.
    use super::{
        BALANCED_DECOR_INTERVAL, DecorClock, HoverSet, MotionCue, MotionMode, MotionTrack,
        next_decor_due,
    };
    use std::time::{Duration, Instant};

    #[test]
    fn thought_time_respects_minute_boundaries() {
        let elapsed = std::time::Duration::from_millis;
        assert_eq!(super::thought_time(elapsed(59_990), true), "59s");
        assert_eq!(super::thought_time(elapsed(60_000), true), "1m 0s");
        assert_eq!(super::thought_time(elapsed(4_270), false), "4.2s");
        assert_eq!(super::thought_time(elapsed(59_990), false), "59.9s");
        assert_eq!(super::thought_time(elapsed(64_250), false), "1m 4.2s");
    }

    #[test]
    fn reply_reveal_commits_paragraphs_not_individual_deltas() {
        let now = Instant::now();
        let at = |ms| now + Duration::from_millis(ms);
        let mut reveal = super::ReplyReveal::new("paragraphs", "", MotionMode::Full);
        assert!(!reveal.advance("你好\r\n ", true, now));
        assert_eq!(reveal.visible, 0);
        let text = "你好\r\n \r\nSecond\n\nThird";
        assert!(reveal.advance(text, true, at(30)));
        assert_eq!(&text[..reveal.visible], "你好\r\n \r\nSecond\n\n");
        assert!(reveal.advance(text, true, at(100)));
        assert!(reveal.progress(0) > 0.0);
        assert_eq!(reveal.progress(1), 0.0);
        assert!(reveal.advance(text, false, at(200)));
        assert_eq!(reveal.visible, text.len());
        assert!(reveal.progress(1) > 0.0);
        assert_eq!(reveal.progress(2), 0.0);
        assert!(!reveal.advance(text, false, at(1000)));
        assert_eq!(reveal.progress(2), 1.0);
    }

    #[test]
    fn burst_stagger_is_bounded_and_does_not_replay_history() {
        let now = Instant::now();
        let mut reveal = super::ReplyReveal::new("burst", "Earlier\n\n", MotionMode::Balanced);
        let text = format!("Earlier\n\n{}", "Paragraph.\n\n".repeat(100));
        assert!(reveal.advance(&text, false, now));
        assert_eq!(reveal.progress(0), 1.0);
        assert_eq!(reveal.progress(1), 0.0);
        assert!(!reveal.advance(&text, false, now + Duration::from_millis(700)));
        assert_eq!(reveal.progress(100), 1.0);
    }

    #[test]
    fn decor_clock_pause_resumes_without_jump() {
        let t0 = Instant::now();
        let mut clock = DecorClock::new(t0);
        let pause_at = t0 + Duration::from_secs(3);
        clock.set_running(false, pause_at);
        let paused = clock.now_s(pause_at);
        assert!((paused - 3.0).abs() < 1e-3);
        // Ten minutes minimized: the clock holds still, then continues from where it stopped.
        let resume_at = pause_at + Duration::from_secs(600);
        assert_eq!(clock.now_s(resume_at), paused);
        clock.set_running(true, resume_at);
        let later = clock.now_s(resume_at + Duration::from_millis(500));
        assert!((later - (paused + 0.5)).abs() < 1e-3);
    }

    #[test]
    fn balanced_motion_keeps_the_logical_cadence_on_early_display_ticks() {
        let start = Instant::now();
        let interval = BALANCED_DECOR_INTERVAL;
        let first = next_decor_due(None, start, interval);
        let early = first - Duration::from_millis(5);
        assert_eq!(
            next_decor_due(Some(first), early, interval),
            start + interval * 2
        );
        let resume = start + Duration::from_secs(30);
        assert_eq!(
            next_decor_due(Some(first), resume, interval),
            resume + interval
        );
    }

    #[test]
    fn none_settles_open_closed_and_delayed_tracks_on_first_paint() {
        let mode = MotionMode::None;
        let mut open = 0.37;
        let mut closed = 0.63;
        assert!(!mode.approach(MotionCue::Sidebar, &mut open, true, 0.0));
        assert!(!mode.approach(MotionCue::PopoverOut, &mut closed, false, 0.0));
        assert_eq!((open, closed), (1.0, 0.0));
        assert_eq!(mode.reveal(MotionCue::StarterRow, -0.5), (1.0, 0.0));
        assert_eq!(mode.stagger(100, 3), 0.0);

        let mut hover = HoverSet::default();
        hover.set("code:copy", true);
        hover.tick(0.016, MotionMode::Full);
        let before = hover.progress("code:copy", 0.22);
        assert!(before > 0.0 && before < 1.0);
        hover.tick(0.0, mode);
        assert!(!hover.is_animating());
        assert_eq!(hover.progress("code:copy", 0.22), 1.0);
        hover.set("code:copy", false);
        assert_eq!(hover.progress("code:copy", 0.22), 0.0);
        hover.tick(0.0, mode);
        hover.tick(0.016, MotionMode::Full);
        assert!(!hover.is_animating(), "leaving None must not replay hover");
    }

    #[test]
    fn position_track_retargets_from_the_current_paint() {
        let t = Instant::now();
        let cue = MotionCue::SettingsSelection;
        let mode = MotionMode::Full;
        let outward = MotionTrack::retarget(None, 0.0, 2.0, t, mode, cue);
        let reversal_at = t + Duration::from_millis(85);
        let reverse = MotionTrack::retarget(Some(outward), 2.0, 0.0, reversal_at, mode, cue);
        let midpoint = outward.sample(reversal_at, mode, cue);
        assert!(midpoint > 0.0 && midpoint < 2.0);
        assert_eq!(reverse.sample(reversal_at, mode, cue), midpoint);
        assert_eq!(reverse.sample(reversal_at, MotionMode::None, cue), 0.0);
        assert!(!reverse.running(reversal_at, MotionMode::None, cue));
    }
}
