# Utter Harness visual identity

Read before changing layout, typography, color, icons or motion. For GPUI event handling, layering and frame scheduling, see [Frontend](docs/FRONTEND.md).

Keep the workspace quiet and precise. Use space and type weight to group content, subtle hairlines and surface contrast to separate it, and directional shadows to show depth. In **Default** contrast, framed surfaces, cards, inputs, modals, and dividers use quiet `1 px` hairlines (`UtterTheme::hairline`); **Strong** contrast steps up edge weight (`1.5 px`), brightens secondary text, strengthens elevated controls, and adds accent focus rings. Reserve strong contrast for reading, focus and the next action. No decorative gradients, neon halos, glossy blur or multicolor status badges.

## Color tokens

Use `UtterTheme` from [theme.rs](src/theme.rs), not hex literals in views. The classic Utter palettes anchor on **Blurple** `#635bff`, **Violet** `#533afd`, **Navy** `#0a2540`, and **Cloud** `#f6f9fc`. Additional presets cover **Paper** and **Stone** (warm/neutral light), **Cursor** (matte obsidian `#101010` + warm peach `#ffc799`), **Graphite**, **Espresso**, **Pine**, and **Arctic** (neutral, warm, forest, and slate dark), and **Obsidian** (a 180° vertical metallic gradient built from `#D8DBE0` → `#8A8F98` → `#3B3F46` → `#17191D` → `#050506`, using full-range stops for swatches/rim sheen and readability-tuned stage stops behind text). Always paint text and icons sitting on solid `accent` fills with `on_accent` rather than hardcoding white.

`Auto` follows system appearance. Midnight is a deeper Navy, and Cursor is neutral obsidian black. These are the resolved Default-contrast token values (hex):

| Token | Light | Paper | Stone | Dark | Midnight | Cursor | Graphite | Espresso | Pine | Arctic | Obsidian |
|---|---|---|---|---|---|---|---|---|---|---|---|
| `bg` | `f6f9fc` | `f8f5f0` | `f2f2ef` | `0a2540` | `05121f` | `101010` | `141416` | `161311` | `0f1613` | `1b2029` | `17191d` |
| `sidebar` | `edf2f7` | `f0ece5` | `e9e9e5` | `071c31` | `030d18` | `171717` | `19191c` | `1c1815` | `131c18` | `161b23` | `121418` |
| `surface` | `fafcfe` | `fcfaf7` | `f7f7f5` | `102f4d` | `0a1c30` | `1b1b1b` | `1e1e22` | `211c19` | `17221d` | `222834` | `212429` |
| `surface_2` | `e4ebf3` | `e7e2d9` | `dfe0db` | `183a5c` | `122741` | `282828` | `2a2a30` | `2d2622` | `213029` | `2c3442` | `2e3239` |
| `card_bg` | `fafcfe` | `fcfaf7` | `f7f7f5` | `102f4d` | `0a1c30` | `101010` | `1a1a1d` | `1d1916` | `141d19` | `202631` | `191c21` |
| `line` | `c7d3e0` | `d4ccc0` | `cbccc6` | `284c6e` | `1d3a57` | `272727` | `2d2d34` | `332b26` | `25362e` | `323b4b` | `363a42` |
| `line_strong` | `9fb1c4` | `afa495` | `a3a59d` | `41688d` | `33526f` | `3f3f3f` | `464652` | `4d4139` | `3a5247` | `49566c` | `565c66` |
| `fg` | `0a2540` | `1e1b18` | `1c1d1b` | `f6f9fc` | `f6f9fc` | `ffffff` | `ededf0` | `f5efe9` | `e8f0ec` | `e5e9f0` | `f2f4f7` |
| `muted` | `465d75` | `5a5146` | `52554e` | `9eb3c8` | `8da3ba` | `969696` | `9a9aa6` | `a39589` | `8ea79c` | `9eaaba` | `a3a8b3` |
| `accent` | `635bff` | `b84f36` | `2f6f57` | `635bff` | `635bff` | `ffc799` | `6e9eff` | `d9a46c` | `6ec49a` | `81b6d9` | `d8dbe0` |
| `accent_hover` | `533afd` | `9e402a` | `265c48` | `533afd` | `533afd` | `ffd6b3` | `86afff` | `e3b685` | `88d1ad` | `99c6e3` | `e9ecf0` |
| `on_accent` | `f6f9fc` | `fcfaf7` | `f7f7f5` | `f6f9fc` | `f6f9fc` | `101010` | `101216` | `161311` | `0c1410` | `131820` | `050506` |
| `accent_ink`, `danger` | `533afd` | `993e28` | `235643` | `b2aeff` | `b2aeff` | `ffc799` | `90b5ff` | `e0b280` | `85d0ab` | `95c4e2` | `d8dbe0` |
| `accent_soft` | `e6e6fe` | `f6e4de` | `deebe5` | `1b316a` | `14224e` | `281f17` | `1b2640` | `2c2219` | `182d23` | `22313f` | `2c3037` |
| `code_bg` | `edf2f7` | `f0ece5` | `e8e9e4` | `071b30` | `020a14` | `0b0b0b` | `0f0f11` | `110e0c` | `0b100e` | `151921` | `0d0e11` |
| `code_head` | `e2e9f2` | `e5dfd6` | `ddded8` | `0d2945` | `081a2e` | `161616` | `17171a` | `1a1613` | `121a16` | `1d222c` | `1b1e23` |

Even destructive controls stay in the accent family. Only [syntax](src/ui/syntax.rs) and unified diffs (`diff_add()` / `diff_del()` on `UtterTheme`) may use muted semantic tints. Blend shadows (in premultiplied RGBA), canvas colors, gradient strength/stops, and syntax continuously with `dark_factor` (Light, Paper, Stone 0; all dark themes 1); never switch rendering on `is_dark()`. Use `with_alpha` for opacity and premultiplied mixes for fades, especially to transparent. `color_mix(a, b, t)` weights **a** by `t`; `hover_mix(from, to, t)` weights **to**.

## Type and marks

Use the [bundled fonts and artwork](src/assets.rs), including for Cyrillic. `FONT_SANS` is Inter (400–800) for controls and prose (set at the root in [app.rs](src/ui/app.rs)). `FONT_MONO` is JetBrains Mono (400–700) for code, diffs, tool payloads, key hints, badges and numeric readouts.

Use the shared `theme::typography` tokens from [theme.rs](src/theme.rs) for every text size and line height — never raw `text_size(px(...))`, GPUI Tailwind size helpers (`.text_sm()`), or hardcoded pixel `line_height(px(...))`.

| Token | Size | Use |
|---|---:|---|
| `MICRO` | 10 px | Uppercase eyebrows, keycaps, micro badges, chart axis ticks, compact DevTerms labels |
| `CAPTION` | 11 px | Tooltips, timestamps, code block headers, token/quota metadata, helper hints, compact actions |
| `SM` | 12 px | Folder tabs, compact buttons and segmented controls, compact single-line inputs, setting descriptions, secondary chrome |
| `MD` | 13 px | Primary chrome controls, titlebar brand mark, sidebar and settings row titles, modal body copy, activity/thought lines, code blocks, Markdown tables, multiline inputs |
| `BODY` | 14 px | Reading prose (user bubbles and Markdown paragraphs, blockquotes, lists, H4+ headings), main composer input, prediction bar, starter rows, onboarding body |
| `TITLE` | 16 px | Modal and dialog titles, sidebar brand mark, primary stat readouts, Markdown H3 |
| `HEADING` | 18 px | Settings section headings, Markdown H2 |
| `DISPLAY` | 22 px | Empty-chat welcome greeting, Markdown H1 |
| `HERO` | 30 px | Onboarding step titles and compact splash wordmark |
| `SPLASH` | 40 px | First-launch splash wordmark |

Use the four relative line-height tiers for multi-line text:

| Token | Leading | Use |
|---|---:|---|
| `LEADING_TIGHT` | `1.25` | Display, headings, hero titles, Markdown H1–H4 |
| `LEADING_SNUG` | `1.4` | Secondary descriptions, hover preview excerpts, dense helper copy |
| `LEADING_NORMAL` | `1.5` | Form inputs, reasoning text, modal copy, compaction summaries, Markdown tables |
| `LEADING_RELAXED` | `1.65` | Reading prose (user bubbles, Markdown paragraphs/blockquotes/lists), code blocks, onboarding prose |

Keep font weights consistent by role: `NORMAL` (400) for reading prose, body copy, descriptions, greeting and code; `MEDIUM` (500) for resting interactive labels and secondary metadata; `SEMIBOLD` (600) for active/selected chrome, buttons, tooltips and setting row titles; `BOLD` (700) for headings, modal titles, brand marks, micro uppercase badges, keycaps and stat readouts.

- Match the 24×24 outline icons: round caps and joins, consistent 2.3–2.6 strokes, tinted via `text_color`. Don't mix in filled icons.
- Use `utter-swirl.svg` for the app and the monochrome `ostaver-black-hole.svg` with the geometric OSTAVER wordmark in the first-launch intro.

## Geometry and depth

The frameless titlebar is 38 px high and hosts the "Utter Harness" mark, folder tabs (when open) and window controls. Allow 280 px for the expanded sidebar and 56 px for the header directly beneath the titlebar. Align reading and composer columns at a maximum of 768 px. Let wide Markdown tables scroll horizontally.

### Spacing scale

Keep all static padding, margin and gap values on the 4 px base grid (with 2 px half-steps up to 12 px) using GPUI shorthands (`*_0p5()` through `*_8()`) or the matching `theme::spacing` tokens from [theme.rs](src/theme.rs). Never use `_3p5()` (`14 px`), odd pixels, or fractional literals for static spacing.

| Token | Size | GPUI shorthand | Use |
|---|---:|---|---|
| `XXS` | 2 px | `*_0p5()` | Micro badge vertical padding, hairline stack gaps, segmented track inset |
| `XS` | 4 px | `*_1()` | Tight icon/chip gaps, badge horizontal padding, compact menu divider margins |
| `SM` | 6 px | `*_1p5()` | Compact button/pill vertical padding, icon-to-label gaps, compact list gaps |
| `MD` | 8 px | `*_2()` | Default sibling gap, compact card/table-cell vertical padding, menu row horizontal padding |
| `MD_PLUS` | 10 px | `*_2p5()` | Text input horizontal inset, compact button/row rhythm, stage edge inset |
| `LG` | 12 px | `*_3()` | Standard section/control spacing, settings row vertical padding, Markdown block gap, sidebar outer inset |
| `XL` | 16 px | `*_4()` | Panel and settings card horizontal padding, code block padding, modal section gaps |
| `XXL` | 20 px | `*_5()` | Modal outer padding, header horizontal inset, scrollbar-cleared sidebar right padding |
| `XXXL` | 24 px | `*_6()` | Reading and composer column gutters, inter-message rhythm |
| `SECTION` | 32 px | `*_8()` | Empty-state top offset, onboarding spacious top padding |
| `LOOSE` | 40 px | — | Timeline-rail left clearance, onboarding horizontal padding, composer bottom clearance |

Explicit structural exceptions to the static spacing grid: continuous per-frame motion travel offsets driven by `MotionMode`; coordinated chrome geometry (`TITLEBAR_HEIGHT`, folder tab padding/fillet geometry in [tabs.rs](src/ui/tabs.rs), and macOS traffic-light clearance in [titlebar.rs](src/ui/titlebar.rs)); chart axis offsets aligned to sibling columns (e.g. Usage heatmap month rail); and `1 px` hairline seams inside segmented control tracks so the sliding active pill matches each slot.

### Corner radii

Use the shared `theme::radius` tokens from [theme.rs](src/theme.rs) for squircle corners, not one-off radii. Match the resting shape on hover, selection, focus and animated outlines.

| Token | Radius | Use |
|---|---:|---|
| `XS` | 4 px | Chips, keycaps and tiny badges |
| `SM` | 6 px | Compact icon buttons, inset selection and hover fills, switch tracks |
| `MD` | 8 px | New chat, standard buttons, inputs, segmented tracks, pickers, popovers and provider choices |
| `LG` | 10 px | Grouped cards, active/hovered sidebar chat pills, previews, popovers and toasts |
| `XL` | 12 px | User messages, modal dialogs and conversation options |
| `COMPOSER_OUTER` / `COMPOSER_INNER` | 22 px / 18 px | Concentric double-bezel glass composer outer shell and inner card |

The 28 px brand tile uses `LOGO` (7 px). Send and Stop use `MD`, including the animated outline. Chat activity uses four small squircle tiles. The context meter uses three parallel diagonal bars inside a squircle control. Progress bars, chart marks, carets and inset accent strokes follow their own thickness. The window stage and its joining tab fillets use coordinated geometry in [tabs.rs](src/ui/tabs.rs), not button radii.

Separate surfaces by fill (`bg`, `surface`, `surface_2`, `card_bg`, `code_bg`), structural hairlines (`hairline()`), single-pass analytical SDF glass borders paired with curved inset top-edge specular sheen (`glass_border_color`, `composer_*_border`, `shadow_glass_top_sheen`, `shadow_glass_*` on the double-bezel composer, active/hovered sidebar chat rows, user bubbles, popovers and toasts), and elevation (`shadow_sm`, `shadow_md`, `shadow_lg`, `shadow_glass_*`). Use the dedicated CTA and pill variants for their states. Show hover, selection and open state through fill and border weight, and focus with `focus_fill`, which tints the resting fill toward `accent_soft` in Default contrast.

**Settings → Appearance → Contrast** (`Default` vs `Strong`, `UtterTheme::with_contrast`) scales border weight (`1.0 px` → `1.5 px`), strengthens `hairline()` / `line` / `line_strong`, lifts `muted` ink closer to `fg`, increases `surface_2` control separation, and adds `shadow_composer_focus` for a crisp 1 px accent ring on medium elevation. In Strong contrast, `focus_fill` keeps the resting fill and the edge carries focus. Only when Strong contrast is enabled do inactive tabs and the `+` button gain visible `1.5 px` borders, elevated resting fills, and stronger resting text contrast; the main stage border (`stage_border`) and the stroked active folder tab share `stage_stroke` and device-pixel snapping in both Default and Strong modes.

## Motion language

Use the [motion presets](src/ui/animations.rs). Full pairs fade, travel and bounded stagger; Balanced uses shorter transitions, less travel, and quieter status effects. Use `ease_glide` for panels. In a reveal, travel lands before the fade finishes so pixel stepping stops early. Retarget theme crossfades from the painted palette; keep the surfaces blending and protect text contrast through the light/dark handoff.

In None, keep hover and focus readable, carets steady, and loaders recognizable as still artwork. State changes appear at their endpoints: no staging, slides, fades, or animation-delayed unmounts. Direct manipulation and updates to live data remain immediate in every mode.
