#![allow(dead_code)]

use gpui::{BoxShadow, Hsla, Rgba, point, px, rgb, rgba};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Light,
    Dark,
    /// Deeper navy variant of the dark palette (same hue family).
    Midnight,
    /// Follows the OS light/dark appearance.
    Auto,
}

impl ThemeMode {
    /// Quick toggle used by the sidebar button: always lands on an explicit
    /// mode (from `Auto`, the opposite of the currently resolved look).
    pub fn quick_toggle(self, system_dark: bool) -> Self {
        match self {
            Self::Light => Self::Dark,
            Self::Dark | Self::Midnight => Self::Light,
            Self::Auto => {
                if system_dark {
                    Self::Light
                } else {
                    Self::Dark
                }
            }
        }
    }
}

/// A concrete palette look — `ThemeMode::Auto` resolves to one of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeLook {
    Light,
    Dark,
    Midnight,
}

impl ThemeMode {
    /// Resolves the stored preference into the concrete look to render.
    pub fn resolve(self, system_dark: bool) -> ThemeLook {
        match self {
            Self::Light => ThemeLook::Light,
            Self::Dark => ThemeLook::Dark,
            Self::Midnight => ThemeLook::Midnight,
            Self::Auto => {
                if system_dark {
                    ThemeLook::Dark
                } else {
                    ThemeLook::Light
                }
            }
        }
    }
}

impl ThemeLook {
    pub fn is_dark(self) -> bool {
        matches!(self, Self::Dark | Self::Midnight)
    }
}

/// Strict 4-color Blurple / Violet / Navy / Cloud palette matching Utter's `global.css`.
#[derive(Debug, Clone, Copy)]
pub struct UtterTheme {
    pub mode: ThemeLook,
    /// Continuous 0.0 (Light) ..= 1.0 (Dark) factor for smooth shadow/syntax crossfades.
    pub dark_factor: f32,
    pub bg: Rgba,
    pub sidebar: Rgba,
    pub surface: Rgba,
    pub surface_2: Rgba,
    pub line: Rgba,
    pub line_strong: Rgba,
    pub fg: Rgba,
    pub muted: Rgba,
    pub accent: Rgba,
    pub accent_hover: Rgba,
    pub accent_ink: Rgba,
    pub accent_soft: Rgba,
    pub danger: Rgba,
    pub code_bg: Rgba,
    pub code_head: Rgba,
    pub cloud: Rgba,
    pub navy: Rgba,
    pub violet: Rgba,
    pub overlay: Rgba,
    pub selection: Rgba,
    pub glass_bg: Rgba,
    pub slant_line_a: Rgba,
    pub slant_line_b: Rgba,
    pub matrix_dot_idle: Rgba,
    /// Settings → Contrast: draw `line` edges, dividers and focus rings.
    pub contrast: bool,
}

impl UtterTheme {
    pub fn for_mode(mode: ThemeLook) -> Self {
        match mode {
            ThemeLook::Light => Self::light(),
            ThemeLook::Dark => Self::dark(),
            ThemeLook::Midnight => Self::midnight(),
        }
    }

    pub fn is_dark(&self) -> bool {
        self.mode.is_dark()
    }

    pub fn light() -> Self {
        Self {
            mode: ThemeLook::Light,
            dark_factor: 0.0,
            bg: rgb(0xf6f9fc),
            sidebar: rgb(0xedf2f7),
            surface: rgb(0xfafcfe),
            surface_2: rgb(0xe4ebf3),
            line: rgb(0xc7d3e0),
            line_strong: rgb(0x9fb1c4),
            fg: rgb(0x0a2540),
            muted: rgb(0x465d75),
            accent: rgb(0x635bff),
            accent_hover: rgb(0x533afd),
            accent_ink: rgb(0x533afd),
            accent_soft: rgb(0xe6e6fe),
            danger: rgb(0x533afd),
            code_bg: rgb(0xedf2f7),
            code_head: rgb(0xe2e9f2),
            cloud: rgb(0xf6f9fc),
            navy: rgb(0x0a2540),
            violet: rgb(0x533afd),
            overlay: rgba(0x0a25408f),
            selection: rgba(0x635bff52),
            glass_bg: rgba(0xf6f9fce0),
            slant_line_a: rgba(0x635bff24),
            slant_line_b: rgba(0x533afd0f),
            matrix_dot_idle: rgba(0x0a254021),
            contrast: false,
        }
    }

    pub fn dark() -> Self {
        Self {
            mode: ThemeLook::Dark,
            dark_factor: 1.0,
            bg: rgb(0x0a2540),
            sidebar: rgb(0x071c31),
            surface: rgb(0x102f4d),
            surface_2: rgb(0x183a5c),
            line: rgb(0x284c6e),
            line_strong: rgb(0x41688d),
            fg: rgb(0xf6f9fc),
            muted: rgb(0x9eb3c8),
            accent: rgb(0x635bff),
            accent_hover: rgb(0x533afd),
            accent_ink: rgb(0xb2aeff),
            accent_soft: rgb(0x1b316a),
            danger: rgb(0xb2aeff),
            code_bg: rgb(0x071b30),
            code_head: rgb(0x0d2945),
            cloud: rgb(0xf6f9fc),
            navy: rgb(0x0a2540),
            violet: rgb(0x533afd),
            overlay: rgba(0x030c18b8),
            selection: rgba(0x635bff66),
            glass_bg: rgba(0x0a2540db),
            slant_line_a: rgba(0x635bff3d),
            slant_line_b: rgba(0xf6f9fc0f),
            matrix_dot_idle: rgba(0xf6f9fc24),
            contrast: false,
        }
    }

    /// `Midnight`: the dark palette pushed one step deeper — same Navy hue
    /// family, near-black surfaces for low-light rooms. `dark_factor` stays
    /// 1.0 so shadow/syntax interpolation behaves exactly like `Dark`.
    pub fn midnight() -> Self {
        Self {
            mode: ThemeLook::Midnight,
            dark_factor: 1.0,
            bg: rgb(0x05121f),
            sidebar: rgb(0x030d18),
            surface: rgb(0x0a1c30),
            surface_2: rgb(0x122741),
            line: rgb(0x1d3a57),
            line_strong: rgb(0x33526f),
            fg: rgb(0xf6f9fc),
            muted: rgb(0x8da3ba),
            accent: rgb(0x635bff),
            accent_hover: rgb(0x533afd),
            accent_ink: rgb(0xb2aeff),
            accent_soft: rgb(0x14224e),
            danger: rgb(0xb2aeff),
            code_bg: rgb(0x020a14),
            code_head: rgb(0x081a2e),
            cloud: rgb(0xf6f9fc),
            navy: rgb(0x0a2540),
            violet: rgb(0x533afd),
            overlay: rgba(0x030c18cc),
            selection: rgba(0x635bff66),
            glass_bg: rgba(0x05121fe0),
            slant_line_a: rgba(0x635bff3d),
            slant_line_b: rgba(0xf6f9fc0d),
            matrix_dot_idle: rgba(0xf6f9fc20),
            contrast: false,
        }
    }

    /// Borderless focus cue: tints `base` halfway toward `accent_soft` at full focus `p`.
    /// With contrast on, focus shows through the edge instead and the fill stays `base`.
    pub fn focus_fill(&self, base: Rgba, p: f32) -> Rgba {
        if self.contrast {
            base
        } else {
            hover_mix(base, self.accent_soft, 0.5 * p)
        }
    }

    pub fn accent_soft_border(&self) -> Hsla {
        let mut c: Hsla = self.violet.into();
        c.a = 0.45;
        c
    }

    pub fn violet_60(&self) -> Hsla {
        let mut c: Hsla = self.violet.into();
        c.a = 0.60;
        c
    }

    fn card_sheen(&self) -> BoxShadow {
        BoxShadow {
            color: color_mix(rgba(0xf6f9fc14), rgba(0xf6f9fce6), self.dark_factor).into(),
            offset: point(px(0.0), px(1.0)),
            blur_radius: px(0.0),
            spread_radius: px(0.0),
            inset: true,
        }
    }

    /// Muted semantic green for unified diff additions (blends continuously with `dark_factor`).
    pub fn diff_add(&self) -> Rgba {
        color_mix(rgb(0x6ce5b1), rgb(0x0f766e), self.dark_factor)
    }

    /// Muted semantic red for unified diff deletions (blends continuously with `dark_factor`).
    pub fn diff_del(&self) -> Rgba {
        color_mix(rgb(0xff7b89), rgb(0xc81e3a), self.dark_factor)
    }

    fn shadow_sm_light(&self) -> Vec<BoxShadow> {
        vec![
            self.card_sheen(),
            BoxShadow {
                color: rgba(0x0a25400f).into(),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: rgba(0x0a254012).into(),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(6.0),
                spread_radius: px(-2.0),
                inset: false,
            },
        ]
    }

    fn shadow_sm_dark(&self) -> Vec<BoxShadow> {
        vec![
            self.card_sheen(),
            BoxShadow {
                color: rgba(0x030c1873).into(),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: rgba(0x030c186b).into(),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(6.0),
                spread_radius: px(-2.0),
                inset: false,
            },
        ]
    }

    /// `--card-sheen, --shadow-sm` from `global.css`: crisp directional Navy shadow, zero neon glow.
    pub fn shadow_sm(&self) -> Vec<BoxShadow> {
        let t = self.dark_factor.clamp(0.0, 1.0);
        if t <= 0.0 {
            self.shadow_sm_light()
        } else if t >= 1.0 {
            self.shadow_sm_dark()
        } else {
            mix_shadows(&self.shadow_sm_light(), &self.shadow_sm_dark(), t)
        }
    }

    fn shadow_md_light(&self) -> Vec<BoxShadow> {
        vec![
            self.card_sheen(),
            BoxShadow {
                color: rgba(0x0a25400f).into(),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: rgba(0x0a254024).into(),
                offset: point(px(0.0), px(10.0)),
                blur_radius: px(24.0),
                spread_radius: px(-10.0),
                inset: false,
            },
        ]
    }

    fn shadow_md_dark(&self) -> Vec<BoxShadow> {
        vec![
            self.card_sheen(),
            BoxShadow {
                color: rgba(0x030c1880).into(),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: rgba(0x030c189e).into(),
                offset: point(px(0.0), px(14.0)),
                blur_radius: px(28.0),
                spread_radius: px(-10.0),
                inset: false,
            },
        ]
    }

    /// `--card-sheen, --shadow-md` from `global.css`.
    pub fn shadow_md(&self) -> Vec<BoxShadow> {
        let t = self.dark_factor.clamp(0.0, 1.0);
        if t <= 0.0 {
            self.shadow_md_light()
        } else if t >= 1.0 {
            self.shadow_md_dark()
        } else {
            mix_shadows(&self.shadow_md_light(), &self.shadow_md_dark(), t)
        }
    }

    fn shadow_lg_light(&self) -> Vec<BoxShadow> {
        vec![
            self.card_sheen(),
            BoxShadow {
                color: rgba(0x0a254012).into(),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: rgba(0x0a254033).into(),
                offset: point(px(0.0), px(22.0)),
                blur_radius: px(44.0),
                spread_radius: px(-14.0),
                inset: false,
            },
        ]
    }

    fn shadow_lg_dark(&self) -> Vec<BoxShadow> {
        vec![
            self.card_sheen(),
            BoxShadow {
                color: rgba(0x030c188c).into(),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: rgba(0x030c18c7).into(),
                offset: point(px(0.0), px(26.0)),
                blur_radius: px(52.0),
                spread_radius: px(-14.0),
                inset: false,
            },
        ]
    }

    /// `--card-sheen, --shadow-lg` from `global.css`.
    pub fn shadow_lg(&self) -> Vec<BoxShadow> {
        let t = self.dark_factor.clamp(0.0, 1.0);
        if t <= 0.0 {
            self.shadow_lg_light()
        } else if t >= 1.0 {
            self.shadow_lg_dark()
        } else {
            mix_shadows(&self.shadow_lg_light(), &self.shadow_lg_dark(), t)
        }
    }

    fn shadow_cta_light() -> Vec<BoxShadow> {
        vec![
            BoxShadow {
                color: rgba(0xf6f9fc3d).into(),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: true,
            },
            BoxShadow {
                color: rgba(0x0a25403d).into(),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: rgba(0x0a254042).into(),
                offset: point(px(0.0), px(6.0)),
                blur_radius: px(14.0),
                spread_radius: px(-6.0),
                inset: false,
            },
        ]
    }

    fn shadow_cta_dark() -> Vec<BoxShadow> {
        vec![
            BoxShadow {
                color: rgba(0xf6f9fc38).into(),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: true,
            },
            BoxShadow {
                color: rgba(0x040e1cb3).into(),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: rgba(0x040e1ca6).into(),
                offset: point(px(0.0), px(6.0)),
                blur_radius: px(14.0),
                spread_radius: px(-6.0),
                inset: false,
            },
        ]
    }

    /// `--shadow-cta` from `global.css`: inset top highlight + 2px bottom lip + directional depth.
    pub fn shadow_cta(&self) -> Vec<BoxShadow> {
        let t = self.dark_factor.clamp(0.0, 1.0);
        if t <= 0.0 {
            Self::shadow_cta_light()
        } else if t >= 1.0 {
            Self::shadow_cta_dark()
        } else {
            mix_shadows(&Self::shadow_cta_light(), &Self::shadow_cta_dark(), t)
        }
    }

    fn shadow_cta_hover_light() -> Vec<BoxShadow> {
        vec![
            BoxShadow {
                color: rgba(0xf6f9fc47).into(),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: true,
            },
            BoxShadow {
                color: rgba(0x0a25404d).into(),
                offset: point(px(0.0), px(3.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: rgba(0x0a254052).into(),
                offset: point(px(0.0), px(10.0)),
                blur_radius: px(20.0),
                spread_radius: px(-8.0),
                inset: false,
            },
        ]
    }

    fn shadow_cta_hover_dark() -> Vec<BoxShadow> {
        vec![
            BoxShadow {
                color: rgba(0xf6f9fc47).into(),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: true,
            },
            BoxShadow {
                color: rgba(0x040e1cc7).into(),
                offset: point(px(0.0), px(3.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: rgba(0x040e1cb8).into(),
                offset: point(px(0.0), px(10.0)),
                blur_radius: px(22.0),
                spread_radius: px(-8.0),
                inset: false,
            },
        ]
    }

    /// `--shadow-cta-hover` from `global.css`.
    pub fn shadow_cta_hover(&self) -> Vec<BoxShadow> {
        let t = self.dark_factor.clamp(0.0, 1.0);
        if t <= 0.0 {
            Self::shadow_cta_hover_light()
        } else if t >= 1.0 {
            Self::shadow_cta_hover_dark()
        } else {
            mix_shadows(
                &Self::shadow_cta_hover_light(),
                &Self::shadow_cta_hover_dark(),
                t,
            )
        }
    }

    pub fn shadow_pill_active(&self) -> Vec<BoxShadow> {
        let drop_col = color_mix(rgba(0x02081478), rgba(0x0a254038), self.dark_factor);
        vec![
            BoxShadow {
                color: rgba(0xf6f9fc33).into(),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: true,
            },
            BoxShadow {
                color: drop_col.into(),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: false,
            },
        ]
    }

    /// Active Violet pill shadow (`.composer-pill[data-tone="violet"][data-active="true"]`).
    pub fn shadow_pill_violet_active(&self) -> Vec<BoxShadow> {
        let drop_col = color_mix(rgba(0x02081482), rgba(0x0a254042), self.dark_factor);
        vec![
            BoxShadow {
                color: rgba(0xf6f9fc33).into(),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: true,
            },
            BoxShadow {
                color: drop_col.into(),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: false,
            },
        ]
    }

    /// Subtle suggested ring on inactive composer pill (`global.css:651`).
    pub fn shadow_pill_suggested(&self) -> Vec<BoxShadow> {
        vec![BoxShadow {
            color: with_alpha(self.accent, 0.45),
            offset: point(px(0.0), px(0.0)),
            blur_radius: px(0.0),
            spread_radius: px(1.0),
            inset: false,
        }]
    }

    pub fn shadow_pill_ink(&self) -> Vec<BoxShadow> {
        vec![BoxShadow {
            color: rgba(0x635bff73).into(),
            offset: point(px(0.0), px(2.0)),
            blur_radius: px(0.0),
            spread_radius: px(0.0),
            inset: false,
        }]
    }

    /// `--shadow-cta-active` from `global.css`: crisp tactile pressed state.
    pub fn shadow_cta_active(&self) -> Vec<BoxShadow> {
        vec![BoxShadow {
            color: color_mix(rgba(0x040e1c73), rgba(0x0a25403d), self.dark_factor).into(),
            offset: point(px(0.0), px(1.0)),
            blur_radius: px(2.0),
            spread_radius: px(0.0),
            inset: true,
        }]
    }

    /// Tactile keyboard shortcut keycap shadow (`.kbd-key` in `global.css`).
    pub fn shadow_kbd_key(&self) -> Vec<BoxShadow> {
        let drop_col = color_mix(rgba(0x02081488), rgba(0x0a254047), self.dark_factor);
        vec![
            BoxShadow {
                color: rgba(0xf6f9fc3d).into(),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: true,
            },
            BoxShadow {
                color: drop_col.into(),
                offset: point(px(0.0), px(1.5)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: false,
            },
        ]
    }

    /// Bold double-stroke architectural focus lock (`.composer-card:focus-within`).
    pub fn shadow_composer_focus(&self) -> Vec<BoxShadow> {
        let mut shadows = self.shadow_md();
        shadows.insert(
            1,
            BoxShadow {
                color: self.accent.into(),
                offset: point(px(0.0), px(0.0)),
                blur_radius: px(0.0),
                spread_radius: px(1.0),
                inset: false,
            },
        );
        shadows
    }

    /// `color-mix(in srgb, var(--color-surface-2) 55%, var(--color-surface))`
    pub fn slash_head_bg(&self) -> Rgba {
        color_mix(self.surface_2, self.surface, 0.55)
    }

    /// `color-mix(in srgb, var(--color-accent-soft) 72%, var(--color-surface))`
    pub fn skill_banner_bg(&self) -> Rgba {
        color_mix(self.accent_soft, self.surface, 0.72)
    }

    /// `color-mix(in srgb, var(--color-bg) 72%, var(--color-surface))`
    pub fn compaction_body_bg(&self) -> Rgba {
        color_mix(self.bg, self.surface, 0.72)
    }
}

/// sRGB mix matching CSS `color-mix(in srgb, a ratio_a, b (1 - ratio_a))`, interpolated in
/// premultiplied alpha like CSS: fading to or from `transparent` keeps the visible color's
/// hue instead of dimming through transparent black mid-transition.
pub fn color_mix(a: Rgba, b: Rgba, ratio_a: f32) -> Rgba {
    let t = ratio_a.clamp(0.0, 1.0);
    let wa = a.a * t;
    let wb = b.a * (1.0 - t);
    let alpha = wa + wb;
    if alpha <= f32::EPSILON {
        return Rgba {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        };
    }
    Rgba {
        r: (a.r * wa + b.r * wb) / alpha,
        g: (a.g * wa + b.g * wb) / alpha,
        b: (a.b * wa + b.b * wb) / alpha,
        a: alpha,
    }
}

/// CSS `ease`, `cubic-bezier(0.25, 0.1, 0.25, 1)`: an even ramp in and a long soft settle.
/// Used for hover crossfades so they build up visibly instead of jumping to ~90% at once.
pub fn ease_hover(t: f32) -> f32 {
    cubic_bezier(t, 0.25, 0.1, 0.25, 1.0)
}

/// Returns `c` with overridden alpha channel as `Hsla`.
pub fn with_alpha(c: Rgba, alpha: f32) -> Hsla {
    let mut h: Hsla = c.into();
    h.a = alpha.clamp(0.0, 1.0);
    h
}

/// Blends `from` (idle) → `to` (hovered) by eased hover progress `p` (0 = idle, 1 = hovered).
pub fn hover_mix(from: Rgba, to: Rgba, p: f32) -> Rgba {
    color_mix(to, from, p.clamp(0.0, 1.0))
}

fn linear_srgb(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn encode_srgb(v: f32) -> f32 {
    if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

fn luminance([r, g, b]: [f32; 3]) -> f32 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn rgb_channels(c: Rgba) -> [f32; 3] {
    [c.r, c.g, c.b].map(linear_srgb)
}

/// During a polarity change the interpolated ink can be the same gray as its
/// surface. Pull just that ink away from the surfaces, leaving their blend intact.
fn transition_ink(ink: Rgba, dark_surface: f32, light_surface: f32) -> Rgba {
    const MIN_CONTRAST: f32 = 4.5;
    let channels = rgb_channels(ink);
    let y = luminance(channels);
    let darkest_ink = (dark_surface + 0.05) / MIN_CONTRAST - 0.05;
    let lightest_ink = (light_surface + 0.05) * MIN_CONTRAST - 0.05;
    if y <= darkest_ink || y >= lightest_ink {
        return ink;
    }

    let target = match (darkest_ink >= 0.0, lightest_ink <= 1.0) {
        (true, true) if y - darkest_ink <= lightest_ink - y => darkest_ink,
        (_, true) => lightest_ink,
        (true, false) => darkest_ink,
        // Different surfaces can straddle the crossover. Choose the pole
        // with better worst-case contrast until one tone serves both.
        (false, false) if (dark_surface + 0.05) / 0.05 >= 1.05 / (light_surface + 0.05) => 0.0,
        (false, false) => 1.0,
    };
    let [r, g, b] = channels
        .map(|v| {
            if y > target {
                v * (target / y)
            } else {
                v + (1.0 - v) * ((target - y) / (1.0 - y))
            }
        })
        .map(encode_srgb);
    Rgba { r, g, b, a: ink.a }
}

/// Crossfade the surfaces and shadows while keeping text legible through the
/// light/dark polarity handoff.
pub fn blend_themes(from: UtterTheme, to: UtterTheme, p: f32) -> UtterTheme {
    if p <= 0.0 {
        return from;
    }
    if p >= 1.0 {
        return to;
    }
    let t = p;
    let mix = |a: Rgba, b: Rgba| hover_mix(a, b, t);
    let mut blended = UtterTheme {
        mode: if t < 0.5 { from.mode } else { to.mode },
        dark_factor: lerp(from.dark_factor, to.dark_factor, t),
        bg: mix(from.bg, to.bg),
        sidebar: mix(from.sidebar, to.sidebar),
        surface: mix(from.surface, to.surface),
        surface_2: mix(from.surface_2, to.surface_2),
        line: mix(from.line, to.line),
        line_strong: mix(from.line_strong, to.line_strong),
        fg: mix(from.fg, to.fg),
        muted: mix(from.muted, to.muted),
        accent: mix(from.accent, to.accent),
        accent_hover: mix(from.accent_hover, to.accent_hover),
        accent_ink: mix(from.accent_ink, to.accent_ink),
        accent_soft: mix(from.accent_soft, to.accent_soft),
        danger: mix(from.danger, to.danger),
        code_bg: mix(from.code_bg, to.code_bg),
        code_head: mix(from.code_head, to.code_head),
        cloud: mix(from.cloud, to.cloud),
        navy: mix(from.navy, to.navy),
        violet: mix(from.violet, to.violet),
        overlay: mix(from.overlay, to.overlay),
        selection: mix(from.selection, to.selection),
        glass_bg: mix(from.glass_bg, to.glass_bg),
        slant_line_a: mix(from.slant_line_a, to.slant_line_a),
        slant_line_b: mix(from.slant_line_b, to.slant_line_b),
        matrix_dot_idle: mix(from.matrix_dot_idle, to.matrix_dot_idle),
        contrast: to.contrast,
    };
    if from.dark_factor != to.dark_factor {
        let levels = [
            blended.bg,
            blended.sidebar,
            blended.surface,
            blended.surface_2,
            blended.code_bg,
            blended.code_head,
            blended.accent_soft,
        ]
        .map(|surface| luminance(rgb_channels(surface)));
        let low = levels.into_iter().fold(1.0, f32::min);
        let high = levels.into_iter().fold(0.0, f32::max);
        blended.fg = transition_ink(blended.fg, low, high);
        blended.muted = transition_ink(blended.muted, low, high);
        blended.accent_ink = transition_ink(blended.accent_ink, low, high);
        blended.danger = transition_ink(blended.danger, low, high);
    }
    blended
}

/// Multiplies the alpha channel of each shadow in `shadows` by `alpha_scale.clamp(0.0, 1.0)`
/// so fading modals and popovers never paint full-strength drop shadows on translucent cards.
pub fn scale_shadows(shadows: &[BoxShadow], alpha_scale: f32) -> Vec<BoxShadow> {
    let s = alpha_scale.clamp(0.0, 1.0);
    shadows
        .iter()
        .map(|sh| {
            let mut c = sh.color;
            c.a *= s;
            BoxShadow { color: c, ..*sh }
        })
        .collect()
}

/// Linearly interpolates two equal-length shadow stacks (color, offset, blur, spread)
/// using premultiplied RGBA color blending to avoid gray/muddy fringes during fades.
pub fn mix_shadows(a: &[BoxShadow], b: &[BoxShadow], p: f32) -> Vec<BoxShadow> {
    let t = p.clamp(0.0, 1.0);
    if t <= 0.0 {
        return a.to_vec();
    }
    if t >= 1.0 {
        return b.to_vec();
    }
    a.iter()
        .zip(b.iter())
        .map(|(x, y)| {
            let rx: Rgba = x.color.into();
            let ry: Rgba = y.color.into();
            let c: Hsla = color_mix(ry, rx, t).into();
            BoxShadow {
                color: c,
                offset: point(
                    px(lerp(x.offset.x.as_f32(), y.offset.x.as_f32(), t)),
                    px(lerp(x.offset.y.as_f32(), y.offset.y.as_f32(), t)),
                ),
                blur_radius: px(lerp(x.blur_radius.as_f32(), y.blur_radius.as_f32(), t)),
                spread_radius: px(lerp(x.spread_radius.as_f32(), y.spread_radius.as_f32(), t)),
                inset: x.inset,
            }
        })
        .collect()
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Shortest-path hue interpolation for shadow color blending, normalized to `[0, 1)`.
fn hue_lerp(a: f32, b: f32, t: f32) -> f32 {
    let mut d = b - a;
    if d > 0.5 {
        d -= 1.0;
    } else if d < -0.5 {
        d += 1.0;
    }
    (a + d * t).rem_euclid(1.0)
}

/// Evaluates a 1D cubic Bézier timing function `cubic-bezier(x1, y1, x2, y2)` at `x`.
fn cubic_bezier(x: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    // Solve B_x(t) = x via Newton-Raphson with bisection fallback
    let mut lo = 0.0_f32;
    let mut hi = 1.0_f32;
    let mut t = x;
    for _ in 0..8 {
        let u = 1.0 - t;
        let bx = 3.0 * u * u * t * x1 + 3.0 * u * t * t * x2 + t * t * t;
        let err = bx - x;
        if err.abs() < 1e-5 {
            break;
        }
        let dbx = 3.0 * u * u * x1 + 6.0 * u * t * (x2 - x1) + 3.0 * t * t * (1.0 - x2);
        if dbx.abs() > 1e-6 {
            let next = t - err / dbx;
            if next > lo && next < hi {
                t = next;
                continue;
            }
        }
        if err < 0.0 {
            lo = t;
        } else {
            hi = t;
        }
        t = 0.5 * (lo + hi);
    }
    let u = 1.0 - t;
    3.0 * u * u * t * y1 + 3.0 * u * t * t * y2 + t * t * t
}

/// Exact `--ease-smooth: cubic-bezier(0.22, 1, 0.36, 1)`.
pub fn ease_smooth(t: f32) -> f32 {
    cubic_bezier(t, 0.22, 1.0, 0.36, 1.0)
}

/// Symmetric smoothstep for theme and opacity crossfades.
pub fn ease_crossfade(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Exact `--ease-spring: cubic-bezier(0.34, 1.56, 0.64, 1)`.
pub fn ease_spring(t: f32) -> f32 {
    cubic_bezier(t, 0.34, 1.56, 0.64, 1.0)
}

/// Soft ease-out with a gentle start, `cubic-bezier(0.32, 0.72, 0, 1)`: glides into place
/// without the snap of `ease_smooth`'s steep opening. Used for hovers and panel motion.
pub fn ease_glide(t: f32) -> f32 {
    cubic_bezier(t, 0.32, 0.72, 0.0, 1.0)
}

/// Fade curve for entrances, `cubic-bezier(0.2, 0, 0, 1)`: starts from a true zero and
/// decelerates, so an element never pops in at a visible opacity on its first frame.
pub fn ease_reveal(t: f32) -> f32 {
    cubic_bezier(t, 0.2, 0.0, 0.0, 1.0)
}

/// Fraction of the duration after which a sliding entrance has landed.
const SLIDE_LAND: f32 = 0.7;

/// Remaining travel (`1 → 0`) of an element that slides while fading in, from linear
/// progress `t`. GPUI snaps layout positions to whole device pixels, so a few pixels of
/// travel can only move in visible 1px steps. A quadratic deceleration spaces those
/// steps evenly in time, and landing at 70% of the duration puts the last step while
/// [`ease_reveal`] is still fading, which hides it.
pub fn slide_rest(t: f32) -> f32 {
    let r = 1.0 - (t / SLIDE_LAND).clamp(0.0, 1.0);
    r * r
}

/// `(opacity, remaining travel)` for a slide-and-fade entrance at linear progress `t`.
pub fn reveal(t: f32) -> (f32, f32) {
    (ease_reveal(t), slide_rest(t))
}

/// Converts a GPUI `Rgba` color into a Win32 `COLORREF` (`0x00BBGGRR`).
pub fn rgba_to_colorref(c: Rgba) -> u32 {
    let r = (c.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (c.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (c.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    (b << 16) | (g << 8) | r
}

/// Syncs the native Windows 10/11 window titlebar appearance (dark/light chrome,
/// caption color, and title text color) with Utter's active `ThemeMode`.
#[cfg(target_os = "windows")]
pub fn sync_native_titlebar_theme(window: &gpui::Window, mode: ThemeLook) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::ffi::c_void;

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: isize,
            dw_attribute: u32,
            pv_attribute: *const c_void,
            cb_attribute: u32,
        ) -> i32;
    }

    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_USE_IMMERSIVE_DARK_MODE_PRE_20H1: u32 = 19;
    const DWMWA_CAPTION_COLOR: u32 = 35;
    const DWMWA_TEXT_COLOR: u32 = 36;

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return;
    };
    let hwnd = win32.hwnd.get();

    let dark: i32 = i32::from(mode.is_dark());
    let theme = UtterTheme::for_mode(mode);
    let caption_color = rgba_to_colorref(theme.sidebar);
    let text_color = rgba_to_colorref(theme.fg);

    unsafe {
        let hr = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast::<c_void>(),
            std::mem::size_of::<i32>() as u32,
        );
        if hr != 0 {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE_PRE_20H1,
                (&raw const dark).cast::<c_void>(),
                std::mem::size_of::<i32>() as u32,
            );
        }
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            (&raw const caption_color).cast::<c_void>(),
            std::mem::size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TEXT_COLOR,
            (&raw const text_color).cast::<c_void>(),
            std::mem::size_of::<u32>() as u32,
        );
    }
}

#[cfg(not(target_os = "windows"))]
pub fn sync_native_titlebar_theme(_window: &gpui::Window, _mode: ThemeLook) {}

/// Hands the window icon frames drawn for its exact sizes: the taskbar and Alt+Tab icon
/// (`SM_CXICON` minus the shell's 8px inset, so 24px at 100% scale) and the small caption
/// icon (`SM_CXSMICON`, 16px), both scaled for the window's DPI. Without this, Windows picks
/// the 32px class icon and downsamples it to 24px, which blurs the mark.
#[cfg(target_os = "windows")]
pub fn apply_window_icons(window: &gpui::Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::ffi::c_void;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn LoadImageW(
            instance: *mut c_void,
            name: *const u16,
            kind: u32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> *mut c_void;
        fn GetDpiForWindow(hwnd: isize) -> u32;
        fn GetSystemMetricsForDpi(index: i32, dpi: u32) -> i32;
        fn SendMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    }

    const IMAGE_ICON: u32 = 1;
    const LR_SHARED: u32 = 0x8000;
    const WM_SETICON: u32 = 0x0080;
    const ICON_SMALL: usize = 0;
    const ICON_BIG: usize = 1;
    const SM_CXICON: i32 = 11;
    const SM_CXSMICON: i32 = 49;
    // winresource embeds the app icon as resource ID 1; `MAKEINTRESOURCE(1)` is the ID
    // carried in the pointer value, never dereferenced.
    let app_icon = std::ptr::without_provenance::<u16>(1);

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return;
    };
    let hwnd = win32.hwnd.get();

    unsafe {
        let module = GetModuleHandleW(std::ptr::null());
        let dpi = GetDpiForWindow(hwnd).max(96);
        let big = (GetSystemMetricsForDpi(SM_CXICON, dpi) * 3 / 4).max(16);
        let small = GetSystemMetricsForDpi(SM_CXSMICON, dpi).max(16);
        for (which, size) in [(ICON_BIG, big), (ICON_SMALL, small)] {
            let icon = LoadImageW(module, app_icon, IMAGE_ICON, size, size, LR_SHARED);
            if !icon.is_null() {
                SendMessageW(hwnd, WM_SETICON, which, icon as isize);
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn apply_window_icons(_window: &gpui::Window) {}

/// Open an external `http://` or `https://` URL in the OS default browser.
///
/// On Windows, `gpui_platform_windows::open_url` calls `ShellExecuteW` on a
/// threadpool worker without STA COM initialization, which causes modern
/// default-browser protocol handlers to fail silently. Spawning a dedicated
/// thread with `CoInitializeEx(COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)`
/// ensures `ShellExecuteW` reliably launches the default browser without
/// blocking the UI thread.
#[cfg(target_os = "windows")]
pub fn open_external_url(url: &str, _cx: &mut gpui::App) {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://"))
        || trimmed.contains('\0')
    {
        return;
    }
    let url_owned = trimmed.to_string();
    std::thread::spawn(move || {
        if let Err(err) = shell_open(url_owned.as_ref()) {
            eprintln!("[utter] open_external_url failed: {err}");
        }
    });
}

/// Open only the directory chosen by the export dialog. Run shell handlers on
/// a dedicated STA, not on the UI or a reused multithreaded COM worker.
#[cfg(windows)]
pub(crate) async fn open_export_folder(folder: std::path::PathBuf) -> std::io::Result<()> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("open-export-folder".into())
        .spawn(move || {
            let result = if folder.is_dir() {
                shell_open(folder.as_os_str())
            } else {
                Err(std::io::ErrorKind::NotADirectory.into())
            };
            let _ = tx.send(result);
        })?;
    rx.await.map_err(std::io::Error::other)?
}

#[cfg(windows)]
fn shell_open(target: &std::ffi::OsStr) -> std::io::Result<()> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *const c_void, coinit: u32) -> i32;
        fn CoUninitialize();
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: isize,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show_cmd: i32,
        ) -> isize;
    }

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
    const SW_SHOWNORMAL: i32 = 1;

    let open_w: Vec<u16> = std::ffi::OsStr::new("open")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let target_w: Vec<u16> = target.encode_wide().chain(std::iter::once(0)).collect();

    unsafe {
        let hr = CoInitializeEx(
            std::ptr::null(),
            COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
        );
        let ret = ShellExecuteW(
            0,
            open_w.as_ptr(),
            target_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
        if hr >= 0 {
            CoUninitialize();
        }
        if ret == 5 {
            Err(std::io::ErrorKind::PermissionDenied.into())
        } else if ret <= 32 {
            Err(std::io::Error::other(format!("ShellExecuteW ({ret})")))
        } else {
            Ok(())
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn open_external_url(url: &str, cx: &mut gpui::App) {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://"))
        || trimmed.contains('\0')
    {
        return;
    }
    cx.open_url(trimmed);
}

#[cfg(test)]
mod theme_tests {
    use super::{UtterTheme, scale_shadows};

    #[test]
    fn scale_shadows_scales_alpha_preserving_geometry() {
        let base = UtterTheme::dark().shadow_lg();
        let zero = scale_shadows(&base, 0.0);
        let half = scale_shadows(&base, 0.5);
        let full = scale_shadows(&base, 1.0);
        assert_eq!(zero.len(), base.len());
        for i in 0..base.len() {
            assert_eq!(zero[i].color.a, 0.0);
            assert!((half[i].color.a - base[i].color.a * 0.5).abs() < 1e-5);
            assert!((full[i].color.a - base[i].color.a).abs() < 1e-5);
            assert_eq!(half[i].offset, base[i].offset);
            assert_eq!(half[i].blur_radius, base[i].blur_radius);
            assert_eq!(half[i].spread_radius, base[i].spread_radius);
            assert_eq!(half[i].inset, base[i].inset);
        }
        let clamped_neg = scale_shadows(&base, -2.0);
        let clamped_hi = scale_shadows(&base, 4.0);
        assert_eq!(clamped_neg[0].color.a, 0.0);
        assert!((clamped_hi[0].color.a - base[0].color.a).abs() < 1e-5);
    }
}
