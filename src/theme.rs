#![allow(dead_code)]

use gpui::{BoxShadow, Hsla, Rgba, point, px, rgb, rgba};
use serde::{Deserialize, Serialize};

/// Shared corner geometry for controls and surfaces. See IDENTITY.md.
pub(crate) mod radius {
    use gpui::{Pixels, px};

    pub const XS: Pixels = px(4.0);
    pub const SM: Pixels = px(6.0);
    pub const MD: Pixels = px(8.0);
    pub const LG: Pixels = px(10.0);
    pub const XL: Pixels = px(12.0);
    /// Concentric outer & inner radii for the double-bezel glass composer.
    pub const COMPOSER_OUTER: Pixels = px(22.0);
    pub const COMPOSER_INNER: Pixels = px(18.0);

    // The 28 px brand tile uses a quarter of its side.
    pub const LOGO: Pixels = px(7.0);
}

/// Shared typography scale and line-height tiers. See IDENTITY.md.
pub(crate) mod typography {
    use gpui::{DefiniteLength, Pixels, px, relative};

    pub const MICRO: Pixels = px(10.0);
    pub const CAPTION: Pixels = px(11.0);
    pub const SM: Pixels = px(12.0);
    pub const MD: Pixels = px(13.0);
    pub const BODY: Pixels = px(14.0);
    pub const TITLE: Pixels = px(16.0);
    pub const HEADING: Pixels = px(18.0);
    pub const DISPLAY: Pixels = px(22.0);
    pub const HERO: Pixels = px(30.0);
    pub const SPLASH: Pixels = px(40.0);

    pub const LEADING_TIGHT: DefiniteLength = relative(1.25);
    pub const LEADING_SNUG: DefiniteLength = relative(1.4);
    pub const LEADING_NORMAL: DefiniteLength = relative(1.5);
    pub const LEADING_RELAXED: DefiniteLength = relative(1.65);
}

/// Shared spacing scale on a 4 px base grid (with 2 px half-steps up to 12 px). See IDENTITY.md.
pub(crate) mod spacing {
    use gpui::{Pixels, px};

    pub const XXS: Pixels = px(2.0);
    pub const XS: Pixels = px(4.0);
    pub const SM: Pixels = px(6.0);
    pub const MD: Pixels = px(8.0);
    pub const MD_PLUS: Pixels = px(10.0);
    pub const LG: Pixels = px(12.0);
    pub const XL: Pixels = px(16.0);
    pub const XXL: Pixels = px(20.0);
    pub const XXXL: Pixels = px(24.0);
    pub const SECTION: Pixels = px(32.0);
    pub const LOOSE: Pixels = px(40.0);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Light,
    /// Warm editorial off-white palette with muted terracotta accent.
    Paper,
    /// Neutral warm-gray daylight palette with deep sage accent.
    Stone,
    Dark,
    /// Deeper navy variant of the dark palette (same hue family).
    Midnight,
    /// Matte obsidian neutral dark palette with crisp white ink and warm peach accent.
    Cursor,
    /// Neutral zinc-charcoal dark palette with calm steel-blue accent.
    Graphite,
    /// Warm dark umber palette with muted brass/sand accent.
    Espresso,
    /// Low-glare deep forest slate palette with sage-mint accent.
    Pine,
    /// Cool dusty slate-blue palette with glacial-blue accent.
    Arctic,
    /// Atmospheric vertical silver-to-gunmetal-to-obsidian gradient dark palette.
    Obsidian,
    /// Follows the OS light/dark appearance.
    Auto,
}

impl ThemeMode {
    /// Quick toggle used by the sidebar button: always lands on an explicit
    /// mode (from `Auto`, the opposite of the currently resolved look).
    pub fn quick_toggle(self, system_dark: bool) -> Self {
        match self {
            Self::Light | Self::Paper | Self::Stone => Self::Dark,
            Self::Dark
            | Self::Midnight
            | Self::Cursor
            | Self::Graphite
            | Self::Espresso
            | Self::Pine
            | Self::Arctic
            | Self::Obsidian => Self::Light,
            Self::Auto => {
                if system_dark {
                    Self::Light
                } else {
                    Self::Dark
                }
            }
        }
    }

    /// True when this explicit mode is one of the dark theme presets.
    pub fn is_dark_preset(self) -> bool {
        matches!(
            self,
            Self::Dark
                | Self::Midnight
                | Self::Cursor
                | Self::Graphite
                | Self::Espresso
                | Self::Pine
                | Self::Arctic
                | Self::Obsidian
        )
    }

    /// True when this explicit mode is one of the light theme presets.
    pub fn is_light_preset(self) -> bool {
        matches!(self, Self::Light | Self::Paper | Self::Stone)
    }
}

/// A concrete palette look — `ThemeMode::Auto` resolves to one of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeLook {
    Light,
    Paper,
    Stone,
    Dark,
    Midnight,
    Cursor,
    Graphite,
    Espresso,
    Pine,
    Arctic,
    Obsidian,
}

impl ThemeLook {
    pub const ALL: [Self; 11] = [
        Self::Light,
        Self::Paper,
        Self::Stone,
        Self::Dark,
        Self::Midnight,
        Self::Cursor,
        Self::Graphite,
        Self::Espresso,
        Self::Pine,
        Self::Arctic,
        Self::Obsidian,
    ];
}

impl ThemeMode {
    /// Resolves the stored preference into the concrete look to render.
    pub fn resolve(self, system_dark: bool) -> ThemeLook {
        match self {
            Self::Light => ThemeLook::Light,
            Self::Paper => ThemeLook::Paper,
            Self::Stone => ThemeLook::Stone,
            Self::Dark => ThemeLook::Dark,
            Self::Midnight => ThemeLook::Midnight,
            Self::Cursor => ThemeLook::Cursor,
            Self::Graphite => ThemeLook::Graphite,
            Self::Espresso => ThemeLook::Espresso,
            Self::Pine => ThemeLook::Pine,
            Self::Arctic => ThemeLook::Arctic,
            Self::Obsidian => ThemeLook::Obsidian,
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
        matches!(
            self,
            Self::Dark
                | Self::Midnight
                | Self::Cursor
                | Self::Graphite
                | Self::Espresso
                | Self::Pine
                | Self::Arctic
                | Self::Obsidian
        )
    }
}

/// Color token palette for Utter's themes.
#[derive(Debug, Clone, Copy)]
pub struct UtterTheme {
    pub mode: ThemeLook,
    /// Continuous 0.0 (Light) ..= 1.0 (Dark) factor for smooth shadow/syntax crossfades.
    pub dark_factor: f32,
    pub bg: Rgba,
    pub sidebar: Rgba,
    pub surface: Rgba,
    pub surface_2: Rgba,
    /// Grouped settings card fill (blends cleanly across themes).
    pub card_bg: Rgba,
    pub line: Rgba,
    pub line_strong: Rgba,
    pub fg: Rgba,
    pub muted: Rgba,
    pub accent: Rgba,
    pub accent_hover: Rgba,
    /// High-contrast foreground ink painted on top of solid `accent` fills.
    pub on_accent: Rgba,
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
    /// Base RGB for dark-mode drop shadows.
    pub shadow_dark: Rgba,
    /// Continuous `0.0` (solid theme) ..= `1.0` (gradient theme, e.g. `Obsidian`).
    pub gradient_strength: f32,
    /// Full-range reference gradient stops (0%, 25%, 50%, 75%, 100%) for swatches & rim sheen.
    pub grad_stops: [Rgba; 5],
    /// Readability-tuned vertical stage gradient stops (0%, 25%, 50%, 75%, 100%).
    pub grad_stage: [Rgba; 5],
    /// Settings → Contrast: `false` = Default (subtle hairlines), `true` = Strong (crisp edges,
    /// stronger focus rings, boosted secondary text and control separation).
    pub contrast: bool,
    /// Continuous `0.0` (Default) ..= `1.0` (Strong) factor for smooth contrast crossfades.
    pub contrast_factor: f32,
}

impl UtterTheme {
    pub fn for_mode(mode: ThemeLook) -> Self {
        match mode {
            ThemeLook::Light => Self::light(),
            ThemeLook::Paper => Self::paper(),
            ThemeLook::Stone => Self::stone(),
            ThemeLook::Dark => Self::dark(),
            ThemeLook::Midnight => Self::midnight(),
            ThemeLook::Cursor => Self::cursor(),
            ThemeLook::Graphite => Self::graphite(),
            ThemeLook::Espresso => Self::espresso(),
            ThemeLook::Pine => Self::pine(),
            ThemeLook::Arctic => Self::arctic(),
            ThemeLook::Obsidian => Self::obsidian(),
        }
    }

    pub fn is_dark(&self) -> bool {
        self.mode.is_dark()
    }

    /// True when a vertical background gradient layer should be painted.
    pub fn has_gradient(&self) -> bool {
        self.gradient_strength > 0.005
    }

    /// Effective background color at the top edge of the main stage.
    pub fn stage_top_bg(&self) -> Rgba {
        hover_mix(self.bg, self.grad_stage[0], self.gradient_strength)
    }

    /// Effective background color at the bottom edge of the main stage.
    pub fn stage_bottom_bg(&self) -> Rgba {
        hover_mix(self.bg, self.grad_stage[4], self.gradient_strength)
    }

    /// Effective background color at the top edge of the sidebar/chrome.
    pub fn chrome_top_bg(&self) -> Rgba {
        let top = hover_mix(self.sidebar, self.grad_stage[0], 0.55);
        hover_mix(self.sidebar, top, self.gradient_strength)
    }

    /// Effective background color at the bottom edge of the sidebar/chrome.
    pub fn chrome_bottom_bg(&self) -> Rgba {
        let bot = hover_mix(self.sidebar, self.grad_stage[4], 0.9);
        hover_mix(self.sidebar, bot, self.gradient_strength)
    }

    pub fn light() -> Self {
        let bg = rgb(0xf6f9fc);
        Self {
            mode: ThemeLook::Light,
            dark_factor: 0.0,
            bg,
            sidebar: rgb(0xedf2f7),
            surface: rgb(0xfafcfe),
            surface_2: rgb(0xe4ebf3),
            card_bg: rgb(0xfafcfe),
            line: rgb(0xc7d3e0),
            line_strong: rgb(0x9fb1c4),
            fg: rgb(0x0a2540),
            muted: rgb(0x465d75),
            accent: rgb(0x635bff),
            accent_hover: rgb(0x533afd),
            on_accent: rgb(0xf6f9fc),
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
            shadow_dark: rgb(0x030c18),
            gradient_strength: 0.0,
            grad_stops: [bg; 5],
            grad_stage: [bg; 5],
            contrast: false,
            contrast_factor: 0.0,
        }
    }

    /// `Paper`: warm editorial off-white palette with muted terracotta accent.
    pub fn paper() -> Self {
        let bg = rgb(0xf8f5f0);
        Self {
            mode: ThemeLook::Paper,
            dark_factor: 0.0,
            bg,
            sidebar: rgb(0xf0ece5),
            surface: rgb(0xfcfaf7),
            surface_2: rgb(0xe7e2d9),
            card_bg: rgb(0xfcfaf7),
            line: rgb(0xd4ccc0),
            line_strong: rgb(0xafa495),
            fg: rgb(0x1e1b18),
            muted: rgb(0x5a5146),
            accent: rgb(0xb84f36),
            accent_hover: rgb(0x9e402a),
            on_accent: rgb(0xfcfaf7),
            accent_ink: rgb(0x993e28),
            accent_soft: rgb(0xf6e4de),
            danger: rgb(0x993e28),
            code_bg: rgb(0xf0ece5),
            code_head: rgb(0xe5dfd6),
            cloud: rgb(0xfcfaf7),
            navy: rgb(0x1e1b18),
            violet: rgb(0x9e402a),
            overlay: rgba(0x1e1b188f),
            selection: rgba(0xb84f3640),
            glass_bg: rgba(0xf8f5f0e0),
            slant_line_a: rgba(0xb84f361f),
            slant_line_b: rgba(0x1e1b180a),
            matrix_dot_idle: rgba(0x1e1b1821),
            shadow_dark: rgb(0x1e1b18),
            gradient_strength: 0.0,
            grad_stops: [bg; 5],
            grad_stage: [bg; 5],
            contrast: false,
            contrast_factor: 0.0,
        }
    }

    /// `Stone`: neutral warm-gray daylight palette with deep sage accent.
    pub fn stone() -> Self {
        let bg = rgb(0xf2f2ef);
        Self {
            mode: ThemeLook::Stone,
            dark_factor: 0.0,
            bg,
            sidebar: rgb(0xe9e9e5),
            surface: rgb(0xf7f7f5),
            surface_2: rgb(0xdfe0db),
            card_bg: rgb(0xf7f7f5),
            line: rgb(0xcbccc6),
            line_strong: rgb(0xa3a59d),
            fg: rgb(0x1c1d1b),
            muted: rgb(0x52554e),
            accent: rgb(0x2f6f57),
            accent_hover: rgb(0x265c48),
            on_accent: rgb(0xf7f7f5),
            accent_ink: rgb(0x235643),
            accent_soft: rgb(0xdeebe5),
            danger: rgb(0x235643),
            code_bg: rgb(0xe8e9e4),
            code_head: rgb(0xddded8),
            cloud: rgb(0xf7f7f5),
            navy: rgb(0x1c1d1b),
            violet: rgb(0x265c48),
            overlay: rgba(0x1617158f),
            selection: rgba(0x2f6f5742),
            glass_bg: rgba(0xf2f2efe0),
            slant_line_a: rgba(0x2f6f571f),
            slant_line_b: rgba(0x1c1d1b0a),
            matrix_dot_idle: rgba(0x1c1d1b21),
            shadow_dark: rgb(0x161715),
            gradient_strength: 0.0,
            grad_stops: [bg; 5],
            grad_stage: [bg; 5],
            contrast: false,
            contrast_factor: 0.0,
        }
    }

    pub fn dark() -> Self {
        let bg = rgb(0x0a2540);
        Self {
            mode: ThemeLook::Dark,
            dark_factor: 1.0,
            bg,
            sidebar: rgb(0x071c31),
            surface: rgb(0x102f4d),
            surface_2: rgb(0x183a5c),
            card_bg: rgb(0x102f4d),
            line: rgb(0x284c6e),
            line_strong: rgb(0x41688d),
            fg: rgb(0xf6f9fc),
            muted: rgb(0x9eb3c8),
            accent: rgb(0x635bff),
            accent_hover: rgb(0x533afd),
            on_accent: rgb(0xf6f9fc),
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
            shadow_dark: rgb(0x030c18),
            gradient_strength: 0.0,
            grad_stops: [bg; 5],
            grad_stage: [bg; 5],
            contrast: false,
            contrast_factor: 0.0,
        }
    }

    /// `Midnight`: the dark palette pushed one step deeper — same Navy hue
    /// family, near-black surfaces for low-light rooms. `dark_factor` stays
    /// 1.0 so shadow/syntax interpolation behaves exactly like `Dark`.
    pub fn midnight() -> Self {
        let bg = rgb(0x05121f);
        Self {
            mode: ThemeLook::Midnight,
            dark_factor: 1.0,
            bg,
            sidebar: rgb(0x030d18),
            surface: rgb(0x0a1c30),
            surface_2: rgb(0x122741),
            card_bg: rgb(0x0a1c30),
            line: rgb(0x1d3a57),
            line_strong: rgb(0x33526f),
            fg: rgb(0xf6f9fc),
            muted: rgb(0x8da3ba),
            accent: rgb(0x635bff),
            accent_hover: rgb(0x533afd),
            on_accent: rgb(0xf6f9fc),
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
            shadow_dark: rgb(0x030c18),
            gradient_strength: 0.0,
            grad_stops: [bg; 5],
            grad_stage: [bg; 5],
            contrast: false,
            contrast_factor: 0.0,
        }
    }

    /// `Cursor`: matte obsidian (`#101010`) neutral dark palette with crisp `#FFFFFF` ink
    /// and warm peach (`#FFC799`) accent.
    pub fn cursor() -> Self {
        let bg = rgb(0x101010);
        Self {
            mode: ThemeLook::Cursor,
            dark_factor: 1.0,
            bg,
            sidebar: rgb(0x171717),
            surface: rgb(0x1b1b1b),
            surface_2: rgb(0x282828),
            card_bg: rgb(0x101010),
            line: rgb(0x272727),
            line_strong: rgb(0x3f3f3f),
            fg: rgb(0xffffff),
            muted: rgb(0x969696),
            accent: rgb(0xffc799),
            accent_hover: rgb(0xffd6b3),
            on_accent: rgb(0x101010),
            accent_ink: rgb(0xffc799),
            accent_soft: rgb(0x281f17),
            danger: rgb(0xffc799),
            code_bg: rgb(0x0b0b0b),
            code_head: rgb(0x161616),
            cloud: rgb(0xffffff),
            navy: rgb(0x101010),
            violet: rgb(0xe8a873),
            overlay: rgba(0x000000b8),
            selection: rgba(0xffc79947),
            glass_bg: rgba(0x101010e6),
            slant_line_a: rgba(0xffc79914),
            slant_line_b: rgba(0xffffff08),
            matrix_dot_idle: rgba(0xffffff20),
            shadow_dark: rgb(0x000000),
            gradient_strength: 0.0,
            grad_stops: [bg; 5],
            grad_stage: [bg; 5],
            contrast: false,
            contrast_factor: 0.0,
        }
    }

    /// `Graphite`: neutral zinc-charcoal dark palette with calm steel-blue accent.
    pub fn graphite() -> Self {
        let bg = rgb(0x141416);
        Self {
            mode: ThemeLook::Graphite,
            dark_factor: 1.0,
            bg,
            sidebar: rgb(0x19191c),
            surface: rgb(0x1e1e22),
            surface_2: rgb(0x2a2a30),
            card_bg: rgb(0x1a1a1d),
            line: rgb(0x2d2d34),
            line_strong: rgb(0x464652),
            fg: rgb(0xededf0),
            muted: rgb(0x9a9aa6),
            accent: rgb(0x6e9eff),
            accent_hover: rgb(0x86afff),
            on_accent: rgb(0x101216),
            accent_ink: rgb(0x90b5ff),
            accent_soft: rgb(0x1b2640),
            danger: rgb(0x90b5ff),
            code_bg: rgb(0x0f0f11),
            code_head: rgb(0x17171a),
            cloud: rgb(0xededf0),
            navy: rgb(0x141416),
            violet: rgb(0x5584e8),
            overlay: rgba(0x000000b8),
            selection: rgba(0x6e9eff47),
            glass_bg: rgba(0x141416e6),
            slant_line_a: rgba(0x6e9eff1c),
            slant_line_b: rgba(0xededf00a),
            matrix_dot_idle: rgba(0xededf020),
            shadow_dark: rgb(0x000000),
            gradient_strength: 0.0,
            grad_stops: [bg; 5],
            grad_stage: [bg; 5],
            contrast: false,
            contrast_factor: 0.0,
        }
    }

    /// `Espresso`: warm dark umber palette with muted brass/sand accent.
    pub fn espresso() -> Self {
        let bg = rgb(0x161311);
        Self {
            mode: ThemeLook::Espresso,
            dark_factor: 1.0,
            bg,
            sidebar: rgb(0x1c1815),
            surface: rgb(0x211c19),
            surface_2: rgb(0x2d2622),
            card_bg: rgb(0x1d1916),
            line: rgb(0x332b26),
            line_strong: rgb(0x4d4139),
            fg: rgb(0xf5efe9),
            muted: rgb(0xa39589),
            accent: rgb(0xd9a46c),
            accent_hover: rgb(0xe3b685),
            on_accent: rgb(0x161311),
            accent_ink: rgb(0xe0b280),
            accent_soft: rgb(0x2c2219),
            danger: rgb(0xe0b280),
            code_bg: rgb(0x110e0c),
            code_head: rgb(0x1a1613),
            cloud: rgb(0xf5efe9),
            navy: rgb(0x161311),
            violet: rgb(0xc28c55),
            overlay: rgba(0x0a0705b8),
            selection: rgba(0xd9a46c47),
            glass_bg: rgba(0x161311e6),
            slant_line_a: rgba(0xd9a46c1a),
            slant_line_b: rgba(0xf5efe908),
            matrix_dot_idle: rgba(0xf5efe920),
            shadow_dark: rgb(0x0a0705),
            gradient_strength: 0.0,
            grad_stops: [bg; 5],
            grad_stage: [bg; 5],
            contrast: false,
            contrast_factor: 0.0,
        }
    }

    /// `Pine`: low-glare deep forest slate palette with quiet sage-mint accent.
    pub fn pine() -> Self {
        let bg = rgb(0x0f1613);
        Self {
            mode: ThemeLook::Pine,
            dark_factor: 1.0,
            bg,
            sidebar: rgb(0x131c18),
            surface: rgb(0x17221d),
            surface_2: rgb(0x213029),
            card_bg: rgb(0x141d19),
            line: rgb(0x25362e),
            line_strong: rgb(0x3a5247),
            fg: rgb(0xe8f0ec),
            muted: rgb(0x8ea79c),
            accent: rgb(0x6ec49a),
            accent_hover: rgb(0x88d1ad),
            on_accent: rgb(0x0c1410),
            accent_ink: rgb(0x85d0ab),
            accent_soft: rgb(0x182d23),
            danger: rgb(0x85d0ab),
            code_bg: rgb(0x0b100e),
            code_head: rgb(0x121a16),
            cloud: rgb(0xe8f0ec),
            navy: rgb(0x0f1613),
            violet: rgb(0x55a880),
            overlay: rgba(0x050a08b8),
            selection: rgba(0x6ec49a47),
            glass_bg: rgba(0x0f1613e6),
            slant_line_a: rgba(0x6ec49a1a),
            slant_line_b: rgba(0xe8f0ec08),
            matrix_dot_idle: rgba(0xe8f0ec20),
            shadow_dark: rgb(0x050a08),
            gradient_strength: 0.0,
            grad_stops: [bg; 5],
            grad_stage: [bg; 5],
            contrast: false,
            contrast_factor: 0.0,
        }
    }

    /// `Arctic`: cool dusty slate-blue palette (Nord-inspired) with glacial-blue accent.
    pub fn arctic() -> Self {
        let bg = rgb(0x1b2029);
        Self {
            mode: ThemeLook::Arctic,
            dark_factor: 1.0,
            bg,
            sidebar: rgb(0x161b23),
            surface: rgb(0x222834),
            surface_2: rgb(0x2c3442),
            card_bg: rgb(0x202631),
            line: rgb(0x323b4b),
            line_strong: rgb(0x49566c),
            fg: rgb(0xe5e9f0),
            muted: rgb(0x9eaaba),
            accent: rgb(0x81b6d9),
            accent_hover: rgb(0x99c6e3),
            on_accent: rgb(0x131820),
            accent_ink: rgb(0x95c4e2),
            accent_soft: rgb(0x22313f),
            danger: rgb(0x95c4e2),
            code_bg: rgb(0x151921),
            code_head: rgb(0x1d222c),
            cloud: rgb(0xe5e9f0),
            navy: rgb(0x1b2029),
            violet: rgb(0x6a9ec2),
            overlay: rgba(0x0b0e14b8),
            selection: rgba(0x81b6d947),
            glass_bg: rgba(0x1b2029e6),
            slant_line_a: rgba(0x81b6d91a),
            slant_line_b: rgba(0xe5e9f00a),
            matrix_dot_idle: rgba(0xe5e9f022),
            shadow_dark: rgb(0x0b0e14),
            gradient_strength: 0.0,
            grad_stops: [bg; 5],
            grad_stage: [bg; 5],
            contrast: false,
            contrast_factor: 0.0,
        }
    }

    /// `Obsidian`: atmospheric vertical gradient dark palette built from the
    /// `#D8DBE0` → `#8A8F98` → `#3B3F46` → `#17191D` → `#050506` metallic ramp (180°).
    /// Full-range stops drive swatches and specular rim highlights; `grad_stage` keeps
    /// every text surface comfortably above WCAG AA contrast while preserving the vertical sweep.
    pub fn obsidian() -> Self {
        Self {
            mode: ThemeLook::Obsidian,
            dark_factor: 1.0,
            bg: rgb(0x17191d),
            sidebar: rgb(0x121418),
            surface: rgb(0x212429),
            surface_2: rgb(0x2e3239),
            card_bg: rgb(0x191c21),
            line: rgb(0x363a42),
            line_strong: rgb(0x565c66),
            fg: rgb(0xf2f4f7),
            muted: rgb(0xa3a8b3),
            accent: rgb(0xd8dbe0),
            accent_hover: rgb(0xe9ecf0),
            on_accent: rgb(0x050506),
            accent_ink: rgb(0xd8dbe0),
            accent_soft: rgb(0x2c3037),
            danger: rgb(0xd8dbe0),
            code_bg: rgb(0x0d0e11),
            code_head: rgb(0x1b1e23),
            cloud: rgb(0xf2f4f7),
            navy: rgb(0x050506),
            violet: rgb(0x8a8f98),
            overlay: rgba(0x050506cc),
            selection: rgba(0xd8dbe040),
            glass_bg: rgba(0x121418e0),
            slant_line_a: rgba(0xd8dbe014),
            slant_line_b: rgba(0x8a8f980a),
            matrix_dot_idle: rgba(0xd8dbe022),
            shadow_dark: rgb(0x050506),
            gradient_strength: 1.0,
            grad_stops: [
                rgb(0xd8dbe0),
                rgb(0x8a8f98),
                rgb(0x3b3f46),
                rgb(0x17191d),
                rgb(0x050506),
            ],
            grad_stage: [
                rgb(0x353940),
                rgb(0x26292f),
                rgb(0x17191d),
                rgb(0x0c0d10),
                rgb(0x050506),
            ],
            contrast: false,
            contrast_factor: 0.0,
        }
    }

    /// Applies **Default** (`strong == false`) or **Strong** (`strong == true`) contrast
    /// adjustments continuously to border, secondary-text, and elevated-control tokens.
    pub fn with_contrast(mut self, strong: bool) -> Self {
        self.contrast = strong;
        self.contrast_factor = if strong { 1.0 } else { 0.0 };
        if strong {
            self.muted = hover_mix(self.muted, self.fg, 0.32);
            self.line = hover_mix(self.line, self.line_strong, 0.85);
            self.line_strong = hover_mix(self.line_strong, self.fg, 0.22);
            let surface_target = color_mix(self.fg, self.navy, self.dark_factor);
            self.surface_2 = hover_mix(self.surface_2, surface_target, 0.05);
        }
        self
    }

    /// Border width for framed containers and controls: `1.0` in Default, `1.5` in Strong,
    /// smoothly interpolated across contrast transitions.
    pub fn border_width(&self) -> f32 {
        1.0 + 0.5 * self.contrast_factor.clamp(0.0, 1.0)
    }

    /// Subtle structural hairline in Default contrast; full `line` in Strong contrast.
    pub fn hairline(&self) -> Rgba {
        color_mix(
            self.line,
            self.bg,
            lerp(0.68, 1.0, self.contrast_factor.clamp(0.0, 1.0)),
        )
    }

    /// Emphasized edge color for active/hovered controls and modal frames.
    pub fn border_strong(&self) -> Rgba {
        hover_mix(
            self.line,
            self.line_strong,
            self.contrast_factor.clamp(0.0, 1.0),
        )
    }

    /// Crisp single-pass analytical SDF glass border color for active sidebar
    /// chat pills, message bubbles, popovers, and floating cards.
    pub fn glass_border_color(&self, emphasis: f32) -> Rgba {
        let t = self.dark_factor.clamp(0.0, 1.0);
        let cf = self.contrast_factor.clamp(0.0, 1.0);
        let em = emphasis.clamp(0.0, 1.0);

        let dark_edge = hover_mix(self.line, self.line_strong, 0.16 + 0.40 * cf + 0.14 * em);
        let light_edge = hover_mix(self.bg, self.line, 0.54 + 0.32 * cf + 0.12 * em);
        color_mix(dark_edge, light_edge, t)
    }

    /// Whisper-soft analytical SDF border for nested wells, chips, and secondary
    /// controls inside a glass card so inner outlines stay calm and anti-aliased
    /// without overpowering the card rim.
    pub fn subtle_inner_border(&self, emphasis: f32) -> Rgba {
        let t = self.dark_factor.clamp(0.0, 1.0);
        let cf = self.contrast_factor.clamp(0.0, 1.0);
        let em = emphasis.clamp(0.0, 1.0);

        let dark_base = hover_mix(self.surface, self.line, 0.56 + 0.28 * em);
        let dark_edge = hover_mix(dark_base, self.line_strong, 0.65 * cf);
        let light_base = hover_mix(self.bg, self.line, 0.34 + 0.24 * em);
        let light_edge = hover_mix(light_base, self.line_strong, 0.55 * cf);
        color_mix(dark_edge, light_edge, t)
    }

    /// Outer glass bezel fill wrapping the main composer card.
    pub fn composer_bezel_bg(&self) -> Rgba {
        let t = self.dark_factor.clamp(0.0, 1.0);
        let dark_bezel = hover_mix(self.stage_bottom_bg(), self.surface, 0.45);
        let light_bezel = hover_mix(self.bg, self.surface_2, 0.24);
        color_mix(dark_bezel, light_bezel, t)
    }

    /// Subtle single-pass analytical SDF border for the composer's outer bezel.
    pub fn composer_bezel_border(&self, focus_p: f32) -> Rgba {
        let t = self.dark_factor.clamp(0.0, 1.0);
        let cf = self.contrast_factor.clamp(0.0, 1.0);
        let fp = focus_p.clamp(0.0, 1.0);

        let dark_edge = hover_mix(
            self.stage_bottom_bg(),
            self.line,
            0.60 + 0.28 * cf + 0.08 * fp,
        );
        let light_edge = hover_mix(self.bg, self.line, 0.26 + 0.34 * cf + 0.08 * fp);
        color_mix(dark_edge, light_edge, t)
    }

    /// Clean elevated inner card fill for the main composer (stays neutral on focus).
    pub fn composer_card_bg(&self) -> Rgba {
        let t = self.dark_factor.clamp(0.0, 1.0);
        let dark_card = hover_mix(self.surface, self.surface_2, 0.16);
        let light_card = self.surface;
        color_mix(dark_card, light_card, t)
    }

    /// Single-pass analytical SDF border for the inner composer card, blending in
    /// the accent focus stroke in Strong contrast.
    pub fn composer_card_border(&self, focus_p: f32) -> Rgba {
        let t = self.dark_factor.clamp(0.0, 1.0);
        let cf = self.contrast_factor.clamp(0.0, 1.0);
        let fp = focus_p.clamp(0.0, 1.0);

        let dark_edge = hover_mix(self.line, self.line_strong, 0.14 + 0.42 * cf + 0.10 * fp);
        let light_edge = hover_mix(self.bg, self.line, 0.62 + 0.30 * cf + 0.10 * fp);
        let base = color_mix(dark_edge, light_edge, t);
        hover_mix(base, self.accent, 0.55 * cf * fp)
    }

    /// Curved 1 px analytical SDF top-edge specular glass highlight rendered just
    /// inside a card's border so the outer border stays crisp while the top interior
    /// edge catches overhead light smoothly around rounded corners.
    pub fn shadow_glass_top_sheen(&self, emphasis: f32) -> Vec<BoxShadow> {
        let t = self.dark_factor.clamp(0.0, 1.0);
        let cf = self.contrast_factor.clamp(0.0, 1.0);
        let em = emphasis.clamp(0.0, 1.0);
        let alpha = lerp(0.95, 0.085 + 0.02 * em + 0.03 * cf, t);
        vec![BoxShadow {
            color: with_alpha(self.cloud, alpha),
            offset: point(px(0.0), px(1.0)),
            blur_radius: px(0.0),
            spread_radius: px(0.0),
            inset: true,
        }]
    }

    /// Subtle top catch-light + soft ambient lift for the composer's outer glass bezel.
    pub fn shadow_glass_bezel(&self) -> Vec<BoxShadow> {
        let t = self.dark_factor.clamp(0.0, 1.0);
        let light = vec![
            BoxShadow {
                color: with_alpha(self.cloud, 0.72),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: true,
            },
            BoxShadow {
                color: rgba(0x0a25400d).into(),
                offset: point(px(0.0), px(4.0)),
                blur_radius: px(14.0),
                spread_radius: px(-6.0),
                inset: false,
            },
        ];
        let dark = vec![
            BoxShadow {
                color: with_alpha(self.cloud, 0.025),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: true,
            },
            BoxShadow {
                color: with_alpha(self.shadow_dark, 0.50),
                offset: point(px(0.0), px(6.0)),
                blur_radius: px(18.0),
                spread_radius: px(-8.0),
                inset: false,
            },
        ];
        if t <= 0.0 {
            light
        } else if t >= 1.0 {
            dark
        } else {
            mix_shadows(&light, &dark, t)
        }
    }

    /// Soft nesting drop shadow grounding the inner composer card inside its outer bezel.
    pub fn shadow_glass_card(&self) -> Vec<BoxShadow> {
        let t = self.dark_factor.clamp(0.0, 1.0);
        let light = vec![
            BoxShadow {
                color: rgba(0x0a25400f).into(),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(2.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: rgba(0x0a254012).into(),
                offset: point(px(0.0), px(3.0)),
                blur_radius: px(8.0),
                spread_radius: px(-3.0),
                inset: false,
            },
        ];
        let dark = vec![
            BoxShadow {
                color: with_alpha(self.shadow_dark, 0.48),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(2.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: with_alpha(self.shadow_dark, 0.42),
                offset: point(px(0.0), px(3.0)),
                blur_radius: px(8.0),
                spread_radius: px(-2.0),
                inset: false,
            },
        ];
        if t <= 0.0 {
            light
        } else if t >= 1.0 {
            dark
        } else {
            mix_shadows(&light, &dark, t)
        }
    }

    /// Top-lit analytical SDF glass sheen + micro-elevation for active/hovered
    /// sidebar chat pills and user message bubbles.
    pub fn shadow_glass_pill(&self, emphasis: f32) -> Vec<BoxShadow> {
        let t = self.dark_factor.clamp(0.0, 1.0);
        let em = emphasis.clamp(0.0, 1.0);
        let light = vec![
            BoxShadow {
                color: with_alpha(self.cloud, 0.92),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: true,
            },
            BoxShadow {
                color: rgba(0x0a25400e).into(),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(3.0),
                spread_radius: px(-1.0),
                inset: false,
            },
        ];
        let dark = vec![
            BoxShadow {
                color: with_alpha(self.cloud, 0.09 + 0.025 * em),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: true,
            },
            BoxShadow {
                color: with_alpha(self.shadow_dark, 0.36),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(6.0),
                spread_radius: px(-2.0),
                inset: false,
            },
        ];
        if t <= 0.0 {
            light
        } else if t >= 1.0 {
            dark
        } else {
            mix_shadows(&light, &dark, t)
        }
    }

    /// Recessed track fill for segmented pill selectors and dropdown triggers.
    pub fn control_track_bg(&self) -> Rgba {
        let dark_track = color_mix(self.bg, self.surface, 0.60);
        let light_track = color_mix(self.surface_2, self.bg, 0.68);
        color_mix(dark_track, light_track, self.dark_factor)
    }

    /// Elevated neutral fill for active segmented pills and sidebar nav pills.
    pub fn control_active_bg(&self) -> Rgba {
        let cf = self.contrast_factor.clamp(0.0, 1.0);
        let dark_base = hover_mix(self.surface, self.surface_2, lerp(0.84, 1.0, cf));
        let dark_active = hover_mix(dark_base, self.fg, 0.035 * cf);
        let light_active = self.surface;
        color_mix(dark_active, light_active, self.dark_factor)
    }

    /// Subtle elevation shadow for grouped settings cards (flat matte bordered containers
    /// in dark themes without a pale top-edge sheen streak; gentle depth in Light).
    pub fn settings_card_shadow(&self) -> Vec<BoxShadow> {
        let light_weight = (1.0 - self.dark_factor.clamp(0.0, 1.0)) * 0.45;
        if light_weight <= 0.001 {
            Vec::new()
        } else {
            scale_shadows(&self.shadow_sm_light(), light_weight)
        }
    }

    /// Uppercase `#RRGGBB` hex readout for palette swatch previews.
    pub fn hex_rgb(c: Rgba) -> String {
        let r = (c.r.clamp(0.0, 1.0) * 255.0).round() as u8;
        let g = (c.g.clamp(0.0, 1.0) * 255.0).round() as u8;
        let b = (c.b.clamp(0.0, 1.0) * 255.0).round() as u8;
        format!("#{r:02X}{g:02X}{b:02X}")
    }

    /// Soft focus cue: gently tints `base` toward `accent_soft` in Default contrast;
    /// in Strong contrast, focus shows through the crisp edge instead and the fill stays `base`.
    pub fn focus_fill(&self, base: Rgba, p: f32) -> Rgba {
        let weight = 0.18 * p * (1.0 - self.contrast_factor.clamp(0.0, 1.0));
        hover_mix(base, self.accent_soft, weight)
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
            color: with_alpha(self.cloud, lerp(0.90, 0.08, self.dark_factor)),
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
                color: with_alpha(self.shadow_dark, 0.45),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: with_alpha(self.shadow_dark, 0.42),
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
                color: with_alpha(self.shadow_dark, 0.50),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: with_alpha(self.shadow_dark, 0.62),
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
                color: with_alpha(self.shadow_dark, 0.55),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: with_alpha(self.shadow_dark, 0.78),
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

    fn shadow_cta_dark(&self) -> Vec<BoxShadow> {
        vec![
            BoxShadow {
                color: with_alpha(self.cloud, 0.22),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: true,
            },
            BoxShadow {
                color: with_alpha(self.shadow_dark, 0.70),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: with_alpha(self.shadow_dark, 0.65),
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
            self.shadow_cta_dark()
        } else {
            mix_shadows(&Self::shadow_cta_light(), &self.shadow_cta_dark(), t)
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

    fn shadow_cta_hover_dark(&self) -> Vec<BoxShadow> {
        vec![
            BoxShadow {
                color: with_alpha(self.cloud, 0.28),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: true,
            },
            BoxShadow {
                color: with_alpha(self.shadow_dark, 0.78),
                offset: point(px(0.0), px(3.0)),
                blur_radius: px(0.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: with_alpha(self.shadow_dark, 0.72),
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
            self.shadow_cta_hover_dark()
        } else {
            mix_shadows(
                &Self::shadow_cta_hover_light(),
                &self.shadow_cta_hover_dark(),
                t,
            )
        }
    }

    pub fn shadow_pill_active(&self) -> Vec<BoxShadow> {
        let drop_col = color_mix(
            Rgba {
                a: 0.47,
                ..self.shadow_dark
            },
            rgba(0x0a254038),
            self.dark_factor,
        );
        vec![
            BoxShadow {
                color: with_alpha(self.cloud, 0.20),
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
        let drop_col = color_mix(
            Rgba {
                a: 0.51,
                ..self.shadow_dark
            },
            rgba(0x0a254042),
            self.dark_factor,
        );
        vec![
            BoxShadow {
                color: with_alpha(self.cloud, 0.20),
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
            color: with_alpha(self.accent, 0.45),
            offset: point(px(0.0), px(2.0)),
            blur_radius: px(0.0),
            spread_radius: px(0.0),
            inset: false,
        }]
    }

    /// `--shadow-cta-active` from `global.css`: crisp tactile pressed state.
    pub fn shadow_cta_active(&self) -> Vec<BoxShadow> {
        vec![BoxShadow {
            color: color_mix(
                Rgba {
                    a: 0.45,
                    ..self.shadow_dark
                },
                rgba(0x0a25403d),
                self.dark_factor,
            )
            .into(),
            offset: point(px(0.0), px(1.0)),
            blur_radius: px(2.0),
            spread_radius: px(0.0),
            inset: true,
        }]
    }

    /// Tactile keyboard shortcut keycap shadow (`.kbd-key` in `global.css`).
    pub fn shadow_kbd_key(&self) -> Vec<BoxShadow> {
        let on_accent_lum = luminance(rgb_channels(self.on_accent));
        let drop_alpha = lerp(0.16, 0.50, on_accent_lum);
        let top_alpha = lerp(0.08, 0.24, on_accent_lum);
        let drop_col = color_mix(
            Rgba {
                a: drop_alpha,
                ..self.shadow_dark
            },
            Rgba {
                a: drop_alpha * 0.9,
                ..rgb(0x0a2540)
            },
            self.dark_factor,
        );
        vec![
            BoxShadow {
                color: with_alpha(self.cloud, top_alpha),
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
        card_bg: mix(from.card_bg, to.card_bg),
        line: mix(from.line, to.line),
        line_strong: mix(from.line_strong, to.line_strong),
        fg: mix(from.fg, to.fg),
        muted: mix(from.muted, to.muted),
        accent: mix(from.accent, to.accent),
        accent_hover: mix(from.accent_hover, to.accent_hover),
        on_accent: mix(from.on_accent, to.on_accent),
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
        shadow_dark: mix(from.shadow_dark, to.shadow_dark),
        gradient_strength: lerp(from.gradient_strength, to.gradient_strength, t),
        grad_stops: [
            mix(from.grad_stops[0], to.grad_stops[0]),
            mix(from.grad_stops[1], to.grad_stops[1]),
            mix(from.grad_stops[2], to.grad_stops[2]),
            mix(from.grad_stops[3], to.grad_stops[3]),
            mix(from.grad_stops[4], to.grad_stops[4]),
        ],
        grad_stage: [
            mix(from.grad_stage[0], to.grad_stage[0]),
            mix(from.grad_stage[1], to.grad_stage[1]),
            mix(from.grad_stage[2], to.grad_stage[2]),
            mix(from.grad_stage[3], to.grad_stage[3]),
            mix(from.grad_stage[4], to.grad_stage[4]),
        ],
        contrast: if t < 0.5 { from.contrast } else { to.contrast },
        contrast_factor: lerp(from.contrast_factor, to.contrast_factor, t),
    };
    if from.dark_factor != to.dark_factor {
        let levels = [
            blended.bg,
            blended.sidebar,
            blended.surface,
            blended.surface_2,
            blended.card_bg,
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

pub(crate) fn scrub_child_env(cmd: &mut std::process::Command) {
    for key in crate::harness::shell::STRIPPED_CHILD_ENV_VARS {
        cmd.env_remove(key);
    }
}

/// Open a local file with the OS default handler on a background thread.
#[cfg(windows)]
pub(crate) async fn open_local_file(path: std::path::PathBuf) -> std::io::Result<()> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("open-local-file".into())
        .spawn(move || {
            let result = if path.is_file() {
                shell_open(path.as_os_str())
            } else {
                Err(std::io::ErrorKind::NotFound.into())
            };
            let _ = tx.send(result);
        })?;
    rx.await.map_err(std::io::Error::other)?
}

/// Open a local file with the OS default handler on a background thread.
#[cfg(not(windows))]
pub(crate) async fn open_local_file(path: std::path::PathBuf) -> std::io::Result<()> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("open-local-file".into())
        .spawn(move || {
            let result = if path.is_file() {
                open::that(&path)
            } else {
                Err(std::io::ErrorKind::NotFound.into())
            };
            let _ = tx.send(result);
        })?;
    rx.await.map_err(std::io::Error::other)?
}

/// Reveal a file (or open its directory) in the OS file explorer.
#[cfg(windows)]
pub(crate) async fn reveal_in_file_explorer(path: std::path::PathBuf) -> std::io::Result<()> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("reveal-in-explorer".into())
        .spawn(move || {
            use std::os::windows::process::CommandExt;
            let result = if path.is_file() {
                let display = path.to_string_lossy();
                if !display.contains('"') && !display.contains('\0') {
                    let mut cmd = std::process::Command::new("explorer.exe");
                    scrub_child_env(&mut cmd);
                    cmd.raw_arg(format!("/select,\"{display}\""));
                    cmd.spawn().map(|_| ())
                } else if let Some(parent) = path.parent().filter(|p| p.is_dir()) {
                    shell_open(parent.as_os_str())
                } else {
                    Err(std::io::ErrorKind::InvalidInput.into())
                }
            } else if path.is_dir() {
                shell_open(path.as_os_str())
            } else if let Some(parent) = path.parent().filter(|p| p.is_dir()) {
                shell_open(parent.as_os_str())
            } else {
                Err(std::io::ErrorKind::NotFound.into())
            };
            let _ = tx.send(result);
        })?;
    rx.await.map_err(std::io::Error::other)?
}

/// Reveal a file (or open its directory) in the OS file explorer.
#[cfg(target_os = "macos")]
pub(crate) async fn reveal_in_file_explorer(path: std::path::PathBuf) -> std::io::Result<()> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("reveal-in-finder".into())
        .spawn(move || {
            let mut cmd = std::process::Command::new("open");
            scrub_child_env(&mut cmd);
            let result = if path.is_file() {
                cmd.arg("-R").arg(&path).spawn().map(|_| ())
            } else if path.is_dir() {
                cmd.arg(&path).spawn().map(|_| ())
            } else if let Some(parent) = path.parent().filter(|p| p.is_dir()) {
                cmd.arg(parent).spawn().map(|_| ())
            } else {
                Err(std::io::ErrorKind::NotFound.into())
            };
            let _ = tx.send(result);
        })?;
    rx.await.map_err(std::io::Error::other)?
}

/// Reveal a file (or open its directory) in the OS file explorer.
#[cfg(all(not(windows), not(target_os = "macos")))]
pub(crate) async fn reveal_in_file_explorer(path: std::path::PathBuf) -> std::io::Result<()> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("reveal-in-files".into())
        .spawn(move || {
            let target = if path.is_dir() {
                Some(path)
            } else {
                path.parent()
                    .filter(|p| p.is_dir())
                    .map(std::path::PathBuf::from)
            };
            let result = match target {
                Some(dir) => open::that(dir),
                None => Err(std::io::ErrorKind::NotFound.into()),
            };
            let _ = tx.send(result);
        })?;
    rx.await.map_err(std::io::Error::other)?
}

/// Open a system terminal emulator rooted at `dir`.
#[cfg(windows)]
pub(crate) async fn open_in_terminal(dir: std::path::PathBuf) -> std::io::Result<()> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("open-in-terminal".into())
        .spawn(move || {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
            let result = if !dir.is_dir() {
                Err(std::io::ErrorKind::NotADirectory.into())
            } else {
                let mut wt = std::process::Command::new("wt.exe");
                scrub_child_env(&mut wt);
                wt.arg("-d").arg(&dir);
                match wt.spawn() {
                    Ok(_) => Ok(()),
                    Err(_) => {
                        let ps_path = std::env::var_os("SystemRoot")
                            .map(|root| {
                                std::path::PathBuf::from(root)
                                    .join("System32")
                                    .join("WindowsPowerShell")
                                    .join("v1.0")
                                    .join("powershell.exe")
                            })
                            .filter(|p| p.is_file())
                            .unwrap_or_else(|| std::path::PathBuf::from("powershell.exe"));
                        let mut ps = std::process::Command::new(ps_path);
                        scrub_child_env(&mut ps);
                        ps.current_dir(&dir).creation_flags(CREATE_NEW_CONSOLE);
                        ps.spawn().map(|_| ())
                    }
                }
            };
            let _ = tx.send(result);
        })?;
    rx.await.map_err(std::io::Error::other)?
}

/// Open a system terminal emulator rooted at `dir`.
#[cfg(target_os = "macos")]
pub(crate) async fn open_in_terminal(dir: std::path::PathBuf) -> std::io::Result<()> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("open-in-terminal".into())
        .spawn(move || {
            let result = if !dir.is_dir() {
                Err(std::io::ErrorKind::NotADirectory.into())
            } else {
                let mut cmd = std::process::Command::new("open");
                scrub_child_env(&mut cmd);
                cmd.arg("-a").arg("Terminal").arg(&dir);
                cmd.spawn().map(|_| ())
            };
            let _ = tx.send(result);
        })?;
    rx.await.map_err(std::io::Error::other)?
}

/// Open a system terminal emulator rooted at `dir`.
#[cfg(all(not(windows), not(target_os = "macos")))]
pub(crate) async fn open_in_terminal(dir: std::path::PathBuf) -> std::io::Result<()> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("open-in-terminal".into())
        .spawn(move || {
            let result = if !dir.is_dir() {
                Err(std::io::ErrorKind::NotADirectory.into())
            } else {
                let candidates: &[(&str, &[&str])] = &[
                    ("x-terminal-emulator", &[]),
                    ("gnome-terminal", &["--working-directory"]),
                    ("konsole", &["--workdir"]),
                    ("xfce4-terminal", &["--working-directory"]),
                    ("alacritty", &["--working-directory"]),
                    ("kitty", &["--directory"]),
                    ("wezterm", &["start", "--cwd"]),
                    ("xterm", &[]),
                ];
                let mut last_err = std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "no supported terminal emulator found",
                );
                let mut launched = false;
                for (prog, args) in candidates {
                    let mut cmd = std::process::Command::new(prog);
                    scrub_child_env(&mut cmd);
                    cmd.current_dir(&dir);
                    if let Some((flag, rest)) = args.split_last() {
                        if *prog == "wezterm" {
                            cmd.args(rest).arg(*flag).arg(&dir);
                        } else {
                            cmd.args(rest).arg(format!("{flag}={}", dir.display()));
                        }
                    }
                    match cmd.spawn() {
                        Ok(_) => {
                            launched = true;
                            break;
                        }
                        Err(err) => last_err = err,
                    }
                }
                if launched { Ok(()) } else { Err(last_err) }
            };
            let _ = tx.send(result);
        })?;
    rx.await.map_err(std::io::Error::other)?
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
    use super::{
        ThemeLook, ThemeMode, UtterTheme, blend_themes, luminance, rgb_channels, scale_shadows,
        spacing, typography,
    };

    #[test]
    fn typography_and_spacing_scales_are_monotonic_and_grid_aligned() {
        let sizes: [f32; 10] = [
            typography::MICRO,
            typography::CAPTION,
            typography::SM,
            typography::MD,
            typography::BODY,
            typography::TITLE,
            typography::HEADING,
            typography::DISPLAY,
            typography::HERO,
            typography::SPLASH,
        ]
        .map(f32::from);
        for (i, &sz) in sizes.iter().enumerate() {
            assert_eq!(
                sz.fract(),
                0.0,
                "typography step {i} ({sz}) must be integer px"
            );
            if i > 0 {
                assert!(sz > sizes[i - 1], "typography must strictly increase");
            }
        }

        let leadings = [
            typography::LEADING_TIGHT,
            typography::LEADING_SNUG,
            typography::LEADING_NORMAL,
            typography::LEADING_RELAXED,
        ];
        for i in 1..leadings.len() {
            let gpui::DefiniteLength::Fraction(prev) = leadings[i - 1] else {
                panic!("leading tokens must be relative fractions");
            };
            let gpui::DefiniteLength::Fraction(curr) = leadings[i] else {
                panic!("leading tokens must be relative fractions");
            };
            assert!(curr > prev, "leading tiers must strictly increase");
        }

        let steps: [f32; 11] = [
            spacing::XXS,
            spacing::XS,
            spacing::SM,
            spacing::MD,
            spacing::MD_PLUS,
            spacing::LG,
            spacing::XL,
            spacing::XXL,
            spacing::XXXL,
            spacing::SECTION,
            spacing::LOOSE,
        ]
        .map(f32::from);
        for (i, &step) in steps.iter().enumerate() {
            assert_eq!(
                step.fract(),
                0.0,
                "spacing step {i} ({step}) must be integer px"
            );
            if step <= 12.0 {
                assert_eq!(
                    step % 2.0,
                    0.0,
                    "spacing <= 12 px must lie on 2 px half-grid"
                );
            } else {
                assert_eq!(step % 4.0, 0.0, "spacing > 12 px must lie on 4 px grid");
            }
            if i > 0 {
                assert!(step > steps[i - 1], "spacing scale must strictly increase");
            }
        }
    }

    fn contrast_ratio(a: gpui::Rgba, b: gpui::Rgba) -> f32 {
        let la = luminance(rgb_channels(a));
        let lb = luminance(rgb_channels(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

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

    #[test]
    fn cursor_theme_matches_exact_anchors_and_high_contrast_on_accent() {
        let cursor = UtterTheme::cursor();
        assert_eq!(cursor.mode, ThemeLook::Cursor);
        assert!(cursor.is_dark());
        assert_eq!(UtterTheme::hex_rgb(cursor.bg), "#101010");
        assert_eq!(UtterTheme::hex_rgb(cursor.fg), "#FFFFFF");
        assert_eq!(UtterTheme::hex_rgb(cursor.accent), "#FFC799");
        assert_eq!(UtterTheme::hex_rgb(cursor.on_accent), "#101010");
        assert!(ThemeMode::Cursor.is_dark_preset());
        assert!(!ThemeMode::Light.is_dark_preset());
        assert!(!ThemeMode::Auto.is_dark_preset());

        assert!(
            contrast_ratio(cursor.on_accent, cursor.accent) >= 10.0,
            "Cursor on_accent contrast should be AAA (>= 10.0)"
        );
        for look in ThemeLook::ALL {
            let t = UtterTheme::for_mode(look);
            let accent_ratio = contrast_ratio(t.on_accent, t.accent);
            assert!(
                accent_ratio >= 4.4,
                "{look:?} on_accent contrast too low: {accent_ratio}"
            );
        }
    }

    #[test]
    fn obsidian_gradient_stops_match_spec() {
        let obs = UtterTheme::obsidian();
        assert_eq!(obs.mode, ThemeLook::Obsidian);
        assert!(obs.is_dark());
        assert!(obs.has_gradient());
        assert_eq!(obs.gradient_strength, 1.0);
        assert_eq!(
            obs.grad_stops.map(UtterTheme::hex_rgb),
            ["#D8DBE0", "#8A8F98", "#3B3F46", "#17191D", "#050506"]
        );
        // Every other theme stays solid.
        for look in ThemeLook::ALL {
            if look != ThemeLook::Obsidian {
                assert!(!UtterTheme::for_mode(look).has_gradient(), "{look:?}");
            }
        }
        // Blending from a solid theme into Obsidian fades gradient_strength continuously.
        let mid = blend_themes(UtterTheme::cursor(), obs, 0.5);
        assert!((mid.gradient_strength - 0.5).abs() < 1e-4);
        assert!(mid.has_gradient());
    }

    #[test]
    fn default_and_strong_contrast_preserve_legibility_and_boost_separation() {
        for look in ThemeLook::ALL {
            let def = UtterTheme::for_mode(look).with_contrast(false);
            let strong = UtterTheme::for_mode(look).with_contrast(true);
            assert!(!def.contrast);
            assert!(strong.contrast);
            assert_eq!(def.border_width(), 1.0);
            assert_eq!(strong.border_width(), 1.5);

            // Strong contrast increases muted text contrast and border separation against `bg`.
            assert!(
                contrast_ratio(strong.muted, strong.bg) > contrast_ratio(def.muted, def.bg),
                "{look:?} strong muted should have higher contrast against bg"
            );
            assert!(
                contrast_ratio(strong.hairline(), strong.bg)
                    > contrast_ratio(def.hairline(), def.bg),
                "{look:?} strong hairline should have higher contrast against bg"
            );

            // Every ink stays readable across every surface in both Default and Strong modes.
            for t in [def, strong] {
                for ink in [t.fg, t.muted, t.accent_ink] {
                    for surface in [
                        t.bg,
                        t.sidebar,
                        t.surface,
                        t.surface_2,
                        t.card_bg,
                        t.control_track_bg(),
                        t.control_active_bg(),
                        t.composer_card_bg(),
                    ] {
                        let ratio = contrast_ratio(ink, surface);
                        assert!(
                            ratio >= 4.5,
                            "{look:?} contrast={} ink/surface ratio {ratio:.2} < 4.5",
                            t.contrast
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn glass_surfaces_stay_subtle_and_blend_smoothly() {
        for look in ThemeLook::ALL {
            let def = UtterTheme::for_mode(look).with_contrast(false);
            let strong = UtterTheme::for_mode(look).with_contrast(true);
            // Outer bezel border stays quieter than the inner card border against bg.
            let bezel_c = contrast_ratio(def.composer_bezel_border(0.0), def.bg);
            let card_c = contrast_ratio(def.composer_card_border(0.0), def.bg);
            assert!(
                card_c >= bezel_c,
                "{look:?} inner card border ({card_c:.2}) should be at least as crisp as outer bezel ({bezel_c:.2})"
            );
            assert!(
                contrast_ratio(strong.composer_card_border(0.0), strong.bg) >= card_c - 1e-3,
                "{look:?} strong contrast should strengthen composer border"
            );
            assert!(
                contrast_ratio(def.subtle_inner_border(0.0), def.surface)
                    <= contrast_ratio(def.glass_border_color(0.0), def.surface) + 1e-3,
                "{look:?} subtle inner border should stay quieter than glass card rim"
            );
            assert_eq!(def.shadow_glass_top_sheen(0.0).len(), 1);
            assert!(def.shadow_glass_top_sheen(0.0)[0].inset);
        }
        // Smooth polarity blend produces valid shadows without panicking.
        let mid = blend_themes(UtterTheme::light(), UtterTheme::cursor(), 0.5);
        assert_eq!(mid.shadow_glass_bezel().len(), 2);
        assert_eq!(mid.shadow_glass_card().len(), 2);
        assert_eq!(mid.shadow_glass_pill(0.5).len(), 2);
    }

    #[test]
    fn contrast_crossfade_interpolates_continuously_without_frame_zero_snap() {
        for look in ThemeLook::ALL {
            let def = UtterTheme::for_mode(look).with_contrast(false);
            let strong = UtterTheme::for_mode(look).with_contrast(true);
            let mut prev_bw = def.border_width();
            let mut prev_cf = def.contrast_factor;
            let mut prev_hairline = contrast_ratio(def.hairline(), def.bg);

            for step in 1..=16 {
                let p = step as f32 / 16.0;
                let mid = blend_themes(def, strong, p);
                assert!(mid.contrast_factor > prev_cf, "{look:?} step {step}");
                assert!(mid.border_width() > prev_bw, "{look:?} step {step}");
                let hairline_ratio = contrast_ratio(mid.hairline(), mid.bg);
                assert!(
                    hairline_ratio >= prev_hairline - 1e-4,
                    "{look:?} hairline contrast regressed at p={p}: {hairline_ratio} < {prev_hairline}"
                );
                if step == 1 {
                    // Frame 1 must stay near Default instead of jumping straight to Strong.
                    assert!(
                        mid.border_width() < 1.1,
                        "{look:?} frame 1 snapped border_width={}",
                        mid.border_width()
                    );
                }
                prev_bw = mid.border_width();
                prev_cf = mid.contrast_factor;
                prev_hairline = hairline_ratio;
            }
            assert!((prev_bw - 1.5).abs() < 1e-5);
            assert!((prev_cf - 1.0).abs() < 1e-5);
        }
    }
}
