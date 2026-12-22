# Utter Harness visual identity

Read before changing layout, typography, color, icons or motion. For GPUI event handling, layering and frame scheduling, see [Frontend](docs/FRONTEND.md).

Keep the workspace quiet and precise. Use space and type weight to group content, surface contrast to separate it and directional shadows to show depth. With Contrast off (the default), draw no border strokes, outlines, rings or hairline dividers on any element. Reserve strong contrast for reading, focus and the next action. No decorative gradients, neon halos, glossy blur or multicolor status badges.

## Color tokens

Use `UtterTheme` from [theme.rs](src/theme.rs), not hex literals in views. The four anchors are **Blurple** `#635bff` for action, focus and selection; **Violet** `#533afd` for hover and emphasis; **Navy** `#0a2540` for ink, depth and dark backgrounds; **Cloud** `#f6f9fc` for light backgrounds, highlights and dark-mode ink.

`Auto` follows system appearance. Midnight is a deeper Navy, not neutral black. These are the resolved token values (hex):

| Token | Light | Dark | Midnight |
|---|---|---|---|
| `bg` | `f6f9fc` | `0a2540` | `05121f` |
| `sidebar` | `edf2f7` | `071c31` | `030d18` |
| `surface` | `fafcfe` | `102f4d` | `0a1c30` |
| `surface_2` | `e4ebf3` | `183a5c` | `122741` |
| `line` | `c7d3e0` | `284c6e` | `1d3a57` |
| `line_strong` | `9fb1c4` | `41688d` | `33526f` |
| `fg` | `0a2540` | `f6f9fc` | `f6f9fc` |
| `muted` | `465d75` | `9eb3c8` | `8da3ba` |
| `accent` | `635bff` | `635bff` | `635bff` |
| `accent_hover` | `533afd` | `533afd` | `533afd` |
| `accent_ink`, `danger` | `533afd` | `b2aeff` | `b2aeff` |
| `accent_soft` | `e6e6fe` | `1b316a` | `14224e` |
| `code_bg` | `edf2f7` | `071b30` | `020a14` |
| `code_head` | `e2e9f2` | `0d2945` | `081a2e` |

Even destructive controls stay in the accent family. Only [syntax](src/ui/syntax.rs) and unified diffs (`diff_add()` / `diff_del()` on `UtterTheme`) may use muted semantic tints. Blend shadows (in premultiplied RGBA), canvas colors and syntax continuously with `dark_factor` (Light 0, Dark and Midnight 1); never switch rendering on `is_dark()`. Use `with_alpha` for opacity and premultiplied mixes for fades, especially to transparent. `color_mix(a, b, t)` weights **a** by `t`; `hover_mix(from, to, t)` weights **to**.

## Type and marks

Use the [bundled fonts and artwork](src/assets.rs), including for Cyrillic. `FONT_SANS` is Inter (400–800) for controls and prose. `FONT_MONO` is JetBrains Mono (400–700) for code, diffs, tool payloads, key hints and numeric readouts.

- Labels and badges: 9.5–11 px. Tabs, chrome and metadata: 12–13 px. Body and composer: 14 px. Headings: 15 px and up.
- Match the 24×24 outline icons: round caps and joins, consistent 2.3–2.6 strokes, tinted via `text_color`. Don't mix in filled icons.
- Use `utter-swirl.svg` for the app and the monochrome `ostaver-black-hole.svg` with the geometric OSTAVER wordmark for attribution.

## Geometry and depth

The frameless titlebar is 38 px high and hosts the "Utter Harness" mark, folder tabs (when open) and window controls. Allow 280 px for the expanded sidebar and 56 px for the header directly beneath the titlebar. Align reading and composer columns at a maximum of 768 px. Let wide Markdown tables scroll horizontally.

Use 4–5 px corners for chips, keycaps and close buttons; 6–7 px for controls, cards and popovers; 8–9 px for tabs and emblems. Reserve `rounded_full` for details like dots and inset accent bars.

Separate surfaces by fill (`bg`, `surface`, `surface_2`, `code_bg`) and elevation: `shadow_sm`, `shadow_md` or `shadow_lg`, with the subtle top sheen and Navy drop. Use the dedicated CTA and pill variants for their states. Show hover, selection and open state through the fill, and focus with `focus_fill`, which tints the resting fill toward `accent_soft`.

**Settings → Contrast** (`UtterTheme::contrast`) adds edges back. Gate every stroke on it: 1.5 px `line` or `line_strong` edges, accent for focused inputs, and `shadow_composer_focus` for a crisp 1 px accent ring on medium elevation. With Contrast on, `focus_fill` keeps the resting fill and the edge carries focus. The main stage border (`stage_border`) and the stroked active folder tab share device-pixel snapping.

## Motion language

Use the [motion presets](src/ui/animations.rs). Full pairs fade, travel and bounded stagger; Balanced uses shorter transitions, less travel, and quieter status effects. Use `ease_glide` for panels. In a reveal, travel lands before the fade finishes so pixel stepping stops early. Retarget theme crossfades from the painted palette; keep the surfaces blending and protect text contrast through the light/dark handoff.

In None, keep hover and focus readable, carets steady, and loaders recognizable as still artwork. State changes appear at their endpoints: no staging, slides, fades, or animation-delayed unmounts. Direct manipulation and updates to live data remain immediate in every mode.
