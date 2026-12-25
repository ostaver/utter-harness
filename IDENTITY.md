# Utter Harness visual identity

Read before changing layout, typography, color, icons or motion. For GPUI event handling, layering and frame scheduling, see [Frontend](docs/FRONTEND.md).

Keep the workspace quiet and precise. Use space and type weight to group content, subtle hairlines and surface contrast to separate it, and directional shadows to show depth. In **Default** contrast, framed surfaces, cards, inputs, modals, and dividers use quiet `1 px` hairlines (`UtterTheme::hairline`); **Strong** contrast steps up edge weight (`1.5 px`), brightens secondary text, strengthens elevated controls, and adds accent focus rings. Reserve strong contrast for reading, focus and the next action. No decorative gradients, neon halos, glossy blur or multicolor status badges.

## Color tokens

Use `UtterTheme` from [theme.rs](src/theme.rs), not hex literals in views. The classic Utter palettes anchor on **Blurple** `#635bff`, **Violet** `#533afd`, **Navy** `#0a2540`, and **Cloud** `#f6f9fc`. **Cursor** adds a matte obsidian dark palette (`#101010` background, `#ffffff` foreground, `#ffc799` warm peach accent). Always paint text and icons sitting on solid `accent` fills with `on_accent` (`#f6f9fc` on Blurple, `#101010` on Cursor peach) rather than hardcoding white.

`Auto` follows system appearance. Midnight is a deeper Navy, and Cursor is neutral obsidian black. These are the resolved Default-contrast token values (hex):

| Token | Light | Dark | Midnight | Cursor |
|---|---|---|---|---|
| `bg` | `f6f9fc` | `0a2540` | `05121f` | `101010` |
| `sidebar` | `edf2f7` | `071c31` | `030d18` | `171717` |
| `surface` | `fafcfe` | `102f4d` | `0a1c30` | `1b1b1b` |
| `surface_2` | `e4ebf3` | `183a5c` | `122741` | `282828` |
| `card_bg` | `fafcfe` | `102f4d` | `0a1c30` | `101010` |
| `line` | `c7d3e0` | `284c6e` | `1d3a57` | `272727` |
| `line_strong` | `9fb1c4` | `41688d` | `33526f` | `3f3f3f` |
| `fg` | `0a2540` | `f6f9fc` | `f6f9fc` | `ffffff` |
| `muted` | `465d75` | `9eb3c8` | `8da3ba` | `969696` |
| `accent` | `635bff` | `635bff` | `635bff` | `ffc799` |
| `accent_hover` | `533afd` | `533afd` | `533afd` | `ffd6b3` |
| `on_accent` | `f6f9fc` | `f6f9fc` | `f6f9fc` | `101010` |
| `accent_ink`, `danger` | `533afd` | `b2aeff` | `b2aeff` | `ffc799` |
| `accent_soft` | `e6e6fe` | `1b316a` | `14224e` | `281f17` |
| `code_bg` | `edf2f7` | `071b30` | `020a14` | `0b0b0b` |
| `code_head` | `e2e9f2` | `0d2945` | `081a2e` | `161616` |

Even destructive controls stay in the accent family. Only [syntax](src/ui/syntax.rs) and unified diffs (`diff_add()` / `diff_del()` on `UtterTheme`) may use muted semantic tints. Blend shadows (in premultiplied RGBA), canvas colors and syntax continuously with `dark_factor` (Light 0; Dark, Midnight and Cursor 1); never switch rendering on `is_dark()`. Use `with_alpha` for opacity and premultiplied mixes for fades, especially to transparent. `color_mix(a, b, t)` weights **a** by `t`; `hover_mix(from, to, t)` weights **to**.

## Type and marks

Use the [bundled fonts and artwork](src/assets.rs), including for Cyrillic. `FONT_SANS` is Inter (400–800) for controls and prose. `FONT_MONO` is JetBrains Mono (400–700) for code, diffs, tool payloads, key hints and numeric readouts.

- Labels and badges: 9.5–11 px. Tabs, chrome and metadata: 12–13 px. Body and composer: 14 px. Headings: 15 px and up.
- Match the 24×24 outline icons: round caps and joins, consistent 2.3–2.6 strokes, tinted via `text_color`. Don't mix in filled icons.
- Use `utter-swirl.svg` for the app and the monochrome `ostaver-black-hole.svg` with the geometric OSTAVER wordmark for attribution.

## Geometry and depth

The frameless titlebar is 38 px high and hosts the "Utter Harness" mark, folder tabs (when open) and window controls. Allow 280 px for the expanded sidebar and 56 px for the header directly beneath the titlebar. Align reading and composer columns at a maximum of 768 px. Let wide Markdown tables scroll horizontally.

Use the shared `theme::radius` tokens from [theme.rs](src/theme.rs) for squircle corners, not one-off radii. Match the resting shape on hover, selection, focus and animated outlines.

| Token | Radius | Use |
|---|---:|---|
| `XS` | 4 px | Chips, keycaps and tiny badges |
| `SM` | 6 px | Compact icon buttons, inset selection and hover fills, switch tracks |
| `MD` | 8 px | New chat, standard buttons, inputs, segmented tracks, pickers, popovers and provider choices |
| `LG` | 10 px | Grouped cards, previews and message bubbles |
| `XL` | 12 px | Composer and modal dialogs, including onboarding |

The 28 px brand tile uses `LOGO` (7 px). Keep switch knobs, status dots and rings round. Progress bars, chart marks, carets and inset accent strokes follow their own thickness. The window stage and its joining tab fillets use coordinated geometry in [tabs.rs](src/ui/tabs.rs), not button radii.

Separate surfaces by fill (`bg`, `surface`, `surface_2`, `card_bg`, `code_bg`), structural hairlines (`hairline()`), and elevation (`shadow_sm`, `shadow_md`, `shadow_lg`). Use the dedicated CTA and pill variants for their states. Show hover, selection and open state through fill and border weight, and focus with `focus_fill`, which tints the resting fill toward `accent_soft` in Default contrast.

**Settings → Appearance → Contrast** (`Default` vs `Strong`, `UtterTheme::with_contrast`) scales border weight (`1.0 px` → `1.5 px`), strengthens `hairline()` / `line` / `line_strong`, lifts `muted` ink closer to `fg`, increases `surface_2` control separation, and adds `shadow_composer_focus` for a crisp 1 px accent ring on medium elevation. In Strong contrast, `focus_fill` keeps the resting fill and the edge carries focus. Only when Strong contrast is enabled do inactive tabs and the `+` button gain visible `1.5 px` borders, elevated resting fills, and stronger resting text contrast; the main stage border (`stage_border`) and the stroked active folder tab share `stage_stroke` and device-pixel snapping in both Default and Strong modes.

## Motion language

Use the [motion presets](src/ui/animations.rs). Full pairs fade, travel and bounded stagger; Balanced uses shorter transitions, less travel, and quieter status effects. Use `ease_glide` for panels. In a reveal, travel lands before the fade finishes so pixel stepping stops early. Retarget theme crossfades from the painted palette; keep the surfaces blending and protect text contrast through the light/dark handoff.

In None, keep hover and focus readable, carets steady, and loaders recognizable as still artwork. State changes appear at their endpoints: no staging, slides, fades, or animation-delayed unmounts. Direct manipulation and updates to live data remain immediate in every mode.
