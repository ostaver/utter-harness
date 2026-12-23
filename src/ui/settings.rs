//! Settings popover UI state, Escape-dismissal logic, and tabbed Settings rendering.

use crate::app_text::Language;
use crate::assets::FONT_MONO;
use crate::models::{MIN_PREDICTION_TIMEOUT_MS, MotionMode, ProviderMode};
use crate::theme::{ThemeMode, UtterTheme, hover_mix, with_alpha};
use crate::ui::animations::{HOVER_CONTROL, HOVER_ICON, MotionCue, MotionTrack};
use crate::ui::app::{PopoverExit, UtterApp};
use crate::ui::text_input::TextInput;
use crate::ui::tooltip::ControlHint;
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::time::Instant;

/// Sections inside the Settings popover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    General,
    Model,
    Harness,
    Providers,
}

impl SettingsTab {
    /// All settings tabs in display order.
    pub const ALL: [Self; 4] = [Self::General, Self::Model, Self::Harness, Self::Providers];
}

/// Ephemeral UI state for the Settings popover (not persisted to disk).
#[derive(Debug, Clone, Default)]
pub struct SettingsUiState {
    pub active_tab: SettingsTab,
    pub confirm_reset: bool,
    pane_opened_at: Option<Instant>,
    menu_opened_at: Option<Instant>,
    motion_selection: Option<MotionTrack>,
    selections: [Option<MotionTrack>; 6],
}

impl SettingsUiState {
    /// Switches the active Settings tab and clears any armed reset confirmation.
    pub fn select_tab(&mut self, tab: SettingsTab) {
        if self.active_tab != tab {
            self.pane_opened_at = Some(Instant::now());
            self.menu_opened_at = None;
        }
        self.active_tab = tab;
        self.confirm_reset = false;
    }

    pub(super) fn motion_changed(&mut self, old: MotionMode, new: MotionMode, now: Instant) {
        self.selections.fill(None);
        self.motion_selection = (old.animated() && new.animated()).then(|| {
            MotionTrack::retarget(
                self.motion_selection,
                motion_slot(old),
                motion_slot(new),
                now,
                old,
                MotionCue::SettingsSelection,
            )
        });
        self.pane_opened_at = None;
        self.menu_opened_at = None;
    }

    /// Arms the two-step "Reset defaults" confirmation.
    pub fn arm_reset(&mut self) {
        self.confirm_reset = true;
    }

    /// Clears an armed reset confirmation, returning `true` if one was active.
    pub fn cancel_reset(&mut self) -> bool {
        std::mem::replace(&mut self.confirm_reset, false)
    }

    /// Resets transient confirmation state when Settings closes while preserving `active_tab`.
    pub fn on_close(&mut self) {
        self.confirm_reset = false;
        self.pane_opened_at = None;
        self.menu_opened_at = None;
        self.motion_selection = None;
        self.selections.fill(None);
    }
}

#[derive(Clone, Copy)]
enum Selector {
    Section,
    Language,
    Theme,
    Contrast,
    Reasoning,
    ProviderMode,
}

struct Choice<T> {
    value: T,
    id: &'static str,
    label: &'static str,
    dot: Option<Rgba>,
}

impl<T> Choice<T> {
    fn new(value: T, id: &'static str, label: &'static str) -> Self {
        Self {
            value,
            id,
            label,
            dot: None,
        }
    }
}

fn motion_slot(mode: MotionMode) -> f32 {
    match mode {
        MotionMode::Full => 0.0,
        MotionMode::Balanced => 1.0,
        MotionMode::None => 2.0,
    }
}

/// Next dismissal step when pressing `Escape` while Settings-related UI may be open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsDismissStep {
    CloseModelDropdown,
    CancelResetConfirm,
    CloseSettings,
    None,
}

/// Resolves Settings Escape precedence: model dropdown -> reset confirmation -> popover.
pub fn dismiss_step(
    model_dropdown_open: bool,
    confirm_reset: bool,
    settings_open: bool,
) -> SettingsDismissStep {
    if model_dropdown_open {
        SettingsDismissStep::CloseModelDropdown
    } else if settings_open && confirm_reset {
        SettingsDismissStep::CancelResetConfirm
    } else if settings_open {
        SettingsDismissStep::CloseSettings
    } else {
        SettingsDismissStep::None
    }
}

impl UtterApp {
    pub(super) fn settings_motion_running(&self, now: Instant) -> bool {
        let mode = self.settings.motion;
        let ui = &self.settings_ui;
        self.settings_open
            && (ui
                .selections
                .iter()
                .chain([&ui.motion_selection])
                .flatten()
                .any(|track| track.running(now, mode, MotionCue::SettingsSelection))
                || ui.pane_opened_at.is_some_and(|at| {
                    mode.progress(MotionCue::SettingsPane, self.motion_age(at)) < 1.0
                })
                || (self.model_dropdown_open
                    && ui.menu_opened_at.is_some_and(|at| {
                        mode.progress(MotionCue::PopoverIn, self.motion_age(at)) < 1.0
                    })))
    }

    fn selector<T: Copy + PartialEq + 'static, const N: usize>(
        &mut self,
        group: Selector,
        current: impl Into<Option<T>>,
        choices: [Choice<T>; N],
        select: fn(&mut Self, T, &mut Context<Self>),
        theme: UtterTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let slot = group as usize;
        let selected = current
            .into()
            .and_then(|v| choices.iter().position(|c| c.value == v));
        let mode = self.settings.motion;
        let track = self.settings_ui.selections[slot];
        let position = selected.map(|index| {
            let target = index as f32;
            track
                .filter(|t| t.to_value() == target)
                .map_or(target, |t| {
                    t.sample(Instant::now(), mode, MotionCue::SettingsSelection)
                })
        });

        // Equal slots keep hit targets fixed while the fill travels underneath.
        let mut row = div().relative().flex().when_some(position, |row, x| {
            row.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(relative(x / N as f32))
                    .w(relative(1.0 / N as f32))
                    .px(px(1.5))
                    .child(
                        div()
                            .size_full()
                            .rounded(px(5.0))
                            .bg(theme.accent)
                            .shadow(theme.shadow_sm()),
                    ),
            )
        });
        for (
            index,
            Choice {
                value,
                id,
                label,
                dot,
            },
        ) in choices.into_iter().enumerate()
        {
            let hp = self.hover_p(id, HOVER_CONTROL, cx);
            let coverage = position.map_or(0.0, |x| (1.0 - (x - index as f32).abs()).max(0.0));
            // Change ink as the moving fill crosses the label, not on mouse-down.
            let ink = ((coverage - 0.4) * 5.0).clamp(0.0, 1.0);
            row = row.child(
                div()
                    .id(id)
                    .cursor_pointer()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_1()
                    .mx(px(1.5))
                    .py(px(5.8))
                    .px(px(4.0))
                    .rounded(px(5.0))
                    .bg(with_alpha(theme.surface_2, hp * (1.0 - coverage)))
                    .text_size(px(11.2))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hover_mix(
                        hover_mix(theme.muted, theme.fg, hp),
                        theme.cloud,
                        ink,
                    ))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.set_hover(id, *hovered, cx)
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(from) = selected
                                && from != index
                                && mode.animated()
                            {
                                this.settings_ui.selections[slot] = Some(MotionTrack::retarget(
                                    track.filter(|t| t.to_value() == from as f32),
                                    from as f32,
                                    index as f32,
                                    Instant::now(),
                                    mode,
                                    MotionCue::SettingsSelection,
                                ));
                            }
                            select(this, value, cx);
                        }),
                    )
                    .child(div().min_w_0().truncate().child(label))
                    .when_some(dot, |el, color| {
                        el.child(
                            div()
                                .size(px(5.0))
                                .rounded_full()
                                .flex_shrink_0()
                                .bg(hover_mix(color, theme.cloud, ink)),
                        )
                    }),
            );
        }
        div()
            .py(px(3.0))
            .px(px(1.5))
            .rounded(px(7.0))
            .when(theme.contrast, |el| {
                el.border(px(1.5)).border_color(theme.line)
            })
            .bg(theme.bg)
            .child(row)
    }

    /// Renders the floating tabbed Settings popover anchored below the header.
    pub fn render_settings_popover(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme();
        let text = self.settings.language;
        let motion = self.settings.motion;
        let (p, rise) = self.popover_reveal_exit(PopoverExit::Settings);
        let pane_opacity = self.settings_ui.pane_opened_at.map_or(1.0, |at| {
            let (p, _) = motion.reveal(MotionCue::SettingsPane, self.motion_age(at));
            1.0 - (1.0 - p) * motion.travel(0.23, 0.10)
        });
        let hp_set_close = self.hover_p("set:close", HOVER_ICON, cx);

        let primary_key_reenter = self.effective_provider_mode() == ProviderMode::ApiKey
            && (!self.settings.api_key.is_empty() || !self.env.api_key.is_empty())
            && self.env.effective_api_key(&self.settings).is_empty();
        let abl_key_reenter = (!self.settings.abl_api_key.is_empty()
            || !self.env.abl_api_key.is_empty())
            && self.env.effective_abl_key(&self.settings).is_empty();
        let providers_attention =
            self.settings.secrets_unavailable || primary_key_reenter || abl_key_reenter;

        // Debug keys are wider than English labels, especially in four-way selectors.
        let preferred_width = match text {
            Language::English => 384.0,
            Language::DevTerms => 456.0,
        };
        let pop_w = (window.viewport_size().width - px(48.0))
            .min(px(preferred_width))
            .max(px(300.0));
        let max_pop_h = (window.viewport_size().height - px(self.popover_anchor_top() + 18.0))
            .max(px(160.0))
            .min(px(660.0));

        let tab_bar = self.selector(
            Selector::Section,
            self.settings_ui.active_tab,
            SettingsTab::ALL.map(|tab| {
                let (id, label, dot) = match tab {
                    SettingsTab::General => {
                        ("settings-tab-general", text.settings_tab_general(), None)
                    }
                    SettingsTab::Model => ("settings-tab-model", text.settings_tab_model(), None),
                    SettingsTab::Harness => (
                        "settings-tab-harness",
                        text.settings_tab_harness(),
                        self.settings.harness_enabled.then_some(theme.accent),
                    ),
                    SettingsTab::Providers => (
                        "settings-tab-providers",
                        text.settings_tab_providers(),
                        providers_attention.then_some(theme.danger),
                    ),
                };
                Choice {
                    value: tab,
                    id,
                    label,
                    dot,
                }
            }),
            |this, tab, cx| {
                this.settings_ui.select_tab(tab);
                this.model_dropdown_open = false;
                cx.notify();
            },
            theme,
            cx,
        );

        let tab_body = match self.settings_ui.active_tab {
            SettingsTab::General => self.render_settings_general_tab(theme, cx),
            SettingsTab::Model => self.render_settings_model_tab(theme, window, cx),
            SettingsTab::Harness => self.render_harness_settings(window, cx),
            SettingsTab::Providers => self.render_settings_providers_tab(
                theme,
                window,
                cx,
                primary_key_reenter,
                abl_key_reenter,
            ),
        };

        div()
            .id("settings-popover")
            .occlude()
            .absolute()
            .right(px(30.0))
            .top(px(
                self.popover_anchor_top() - rise * motion.travel(8.0, 3.0)
            ))
            .opacity(p)
            .w(pop_w)
            .max_h(max_pop_h)
            .rounded(px(7.0))
            .when(theme.contrast, |el| {
                el.border(px(1.5)).border_color(theme.line_strong)
            })
            .bg(theme.surface)
            .shadow(theme.shadow_lg())
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    if this.model_dropdown_open {
                        this.model_dropdown_open = false;
                        cx.notify();
                    }
                }),
            )
            // Pinned Header + 4-Tab Bar
            .child(
                div()
                    .flex_shrink_0()
                    .px_4()
                    .pt_3p5()
                    .pb_3()
                    .when(theme.contrast, |el| {
                        el.border_b(px(1.5)).border_color(theme.line)
                    })
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(theme.fg)
                                            .child(text.settings()),
                                    )
                                    .child(
                                        div()
                                            .px_1p5()
                                            .py(px(1.5))
                                            .rounded(px(4.5))
                                            .when(theme.contrast, |el| {
                                                el.border_1().border_color(theme.line)
                                            })
                                            .bg(theme.bg)
                                            .font_family(FONT_MONO)
                                            .text_size(px(10.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.muted)
                                            .child(text.settings_shortcut_hint()),
                                    ),
                            )
                            .child(
                                div()
                                    .id("settings-close")
                                    .hint(text.close_panel(), cx)
                                    .cursor_pointer()
                                    .flex()
                                    .size(px(24.0))
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(6.0))
                                    .bg(hover_mix(
                                        gpui::rgba(0x00000000),
                                        theme.surface_2,
                                        hp_set_close,
                                    ))
                                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                        this.set_hover("set:close", *hovered, cx);
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.close_settings();
                                            cx.notify();
                                        }),
                                    )
                                    .child(
                                        svg().path("icons/close.svg").size(px(14.0)).text_color(
                                            hover_mix(theme.muted, theme.fg, hp_set_close),
                                        ),
                                    ),
                            ),
                    )
                    .child(tab_bar),
            )
            // Scrollable Tab Body
            .child(
                div()
                    .id("settings-tab-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_4()
                    .py_3()
                    .flex()
                    .flex_col()
                    .gap_3p5()
                    .opacity(pane_opacity)
                    .child(tab_body),
            )
            // Pinned Footer
            .child(self.render_settings_footer(theme, cx))
    }

    fn render_settings_general_tab(
        &mut self,
        theme: UtterTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = self.settings.language;
        let language_row = self.selector(
            Selector::Language,
            text,
            [
                Choice::new(Language::English, "language-english", "English"),
                Choice::new(Language::DevTerms, "language-dev-terms", "DevTerms"),
            ],
            Self::set_language,
            theme,
            cx,
        );
        let theme_row = self.selector(
            Selector::Theme,
            self.theme_mode,
            [
                Choice::new(ThemeMode::Light, "theme-light", text.theme_light()),
                Choice::new(ThemeMode::Dark, "theme-dark", text.theme_dark()),
                Choice::new(ThemeMode::Midnight, "theme-midnight", text.theme_midnight()),
                Choice::new(ThemeMode::Auto, "theme-auto", text.theme_auto()),
            ],
            Self::set_theme_mode,
            theme,
            cx,
        );
        let contrast_row = self.selector(
            Selector::Contrast,
            self.settings.contrast,
            [
                Choice::new(false, "contrast-off", text.contrast_off()),
                Choice::new(true, "contrast-on", text.contrast_on()),
            ],
            Self::set_contrast,
            theme,
            cx,
        );

        let mode = self.settings.motion;
        let position = self
            .settings_ui
            .motion_selection
            .map_or(motion_slot(mode), |track| {
                track.sample(Instant::now(), mode, MotionCue::SettingsSelection)
            });
        let mut motion_row = div().relative().flex().child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(relative(position / 3.0))
                .w(relative(1.0 / 3.0))
                .px(px(1.5))
                .child(
                    div()
                        .size_full()
                        .rounded(px(5.0))
                        .when(theme.contrast, |el| {
                            el.border(px(1.5))
                                .border_color(with_alpha(theme.accent, 0.42))
                        })
                        .bg(theme.accent_soft)
                        .when(mode.expressive(), |el| el.shadow(theme.shadow_sm())),
                ),
        );
        for (choice, id, key, label) in [
            (
                MotionMode::Full,
                "motion-full",
                "set:jelly:motion-full",
                text.motion_full(),
            ),
            (
                MotionMode::Balanced,
                "motion-balanced",
                "set:jelly:motion-balanced",
                text.motion_balanced(),
            ),
            (
                MotionMode::None,
                "motion-none",
                "set:jelly:motion-none",
                text.motion_none(),
            ),
        ] {
            let hp = self.hover_p(key, HOVER_CONTROL, cx);
            motion_row = motion_row.child(
                div()
                    .id(id)
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .justify_center()
                    .items_center()
                    .cursor_pointer()
                    .py(px(5.8))
                    .px_1()
                    .mx(px(1.5))
                    .rounded(px(5.0))
                    .text_size(px(11.2))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if mode == choice {
                        theme.accent_ink
                    } else {
                        hover_mix(theme.muted, theme.fg, hp)
                    })
                    .when(mode != choice, |el| {
                        el.bg(with_alpha(theme.line, hp * 0.24))
                    })
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.set_hover(key, *hovered, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.set_motion(choice, cx);
                        }),
                    )
                    .child(div().min_w_0().truncate().child(label)),
            );
        }

        let composer = self.settings.composer;

        div()
            .flex()
            .flex_col()
            .gap_3p5()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(section_label(theme, text.settings_language()))
                    .child(language_row),
            )
            // Theme jelly-radio (Light / Dark / Midnight / Auto)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(section_label(theme, text.settings_theme()))
                    .child(theme_row),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(section_label(theme, text.settings_contrast()))
                    .child(contrast_row),
            )
            // Motion selector with a shared position track.
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(section_label(theme, text.settings_motion()))
                    .child(
                        div()
                            .p(px(3.0))
                            .rounded(px(7.0))
                            .when(theme.contrast, |el| {
                                el.border(px(1.5)).border_color(theme.line)
                            })
                            .bg(theme.bg)
                            .child(motion_row),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.muted)
                            .child(text.motion_description(mode)),
                    ),
            )
            .child(self.settings_toggle(
                "send-enter-toggle",
                text.settings_send_on_enter(),
                self.settings.send_on_enter,
                theme,
                cx,
                |this, on, cx| this.set_send_on_enter(on, cx),
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(self.settings_toggle(
                        "predictions-toggle",
                        text.settings_predictions(),
                        composer.predictions,
                        theme,
                        cx,
                        |this, on, cx| {
                            this.settings.composer.predictions = on;
                            this.sync_predictions();
                            this.persist();
                            cx.notify();
                        },
                    ))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.muted)
                            .child(text.settings_predictions_hint()),
                    ),
            )
            .when(composer.predictions, |el| {
                el.child(self.settings_toggle(
                    "prediction-alternatives-toggle",
                    text.settings_prediction_alternatives(),
                    composer.prediction_alternatives,
                    theme,
                    cx,
                    |this, on, cx| {
                        this.settings.composer.prediction_alternatives = on;
                        this.sync_predictions();
                        this.persist();
                        cx.notify();
                    },
                ))
                .child(self.prediction_timeout_row(theme, cx))
            })
            .into_any_element()
    }

    pub(super) fn settings_toggle(
        &self,
        id: &'static str,
        label: &'static str,
        on: bool,
        theme: UtterTheme,
        cx: &mut Context<Self>,
        change: impl Fn(&mut Self, bool, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let hp = self.hover_p(id, HOVER_CONTROL, cx);
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_between()
            .cursor_pointer()
            .rounded(px(7.0))
            .when(theme.contrast, |el| {
                el.border(px(1.5)).border_color(if on {
                    theme.accent
                } else {
                    hover_mix(theme.line, theme.accent, hp * 0.4)
                })
            })
            .bg(if on {
                theme.accent_soft
            } else {
                hover_mix(theme.bg, theme.surface_2, hp)
            })
            .px_3()
            .py(px(7.0))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                this.set_hover(id, *hovered, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| change(this, !on, cx)),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if on { theme.accent_ink } else { theme.fg })
                    .child(label),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .h(px(18.0))
                    .w(px(34.0))
                    .rounded_full()
                    .bg(if on { theme.accent } else { theme.line_strong })
                    .items_center()
                    .px(px(2.0))
                    .when(on, |el| el.justify_end())
                    .child(div().size(px(14.0)).rounded_full().bg(theme.surface)),
            )
    }

    fn prediction_timeout_row(&self, theme: UtterTheme, cx: &mut Context<Self>) -> Div {
        let timeout = self.settings.composer.prediction_timeout_ms;
        let mut button = |id: &'static str, label, delta| {
            super::harness::stepper_btn(
                theme,
                id,
                label,
                adjusted_prediction_timeout(timeout, delta) == timeout,
                self.hover_p(id, HOVER_CONTROL, cx),
                cx.listener(move |this, hovered: &bool, _, cx| {
                    this.set_hover(id, *hovered, cx);
                }),
                cx.listener(move |this, _, _, cx| {
                    let ms = &mut this.settings.composer.prediction_timeout_ms;
                    *ms = adjusted_prediction_timeout(*ms, delta);
                    this.schedule_persist();
                    cx.notify();
                }),
            )
            .into_any_element()
        };
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(section_label(
                theme,
                self.settings.language.settings_prediction_timeout(),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(button("prediction-timeout-minus", "−", -1_000))
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(11.5))
                            .min_w(px(58.0))
                            .flex()
                            .justify_center()
                            .child(format!("{timeout} ms")),
                    )
                    .child(button("prediction-timeout-plus", "+", 1_000)),
            )
    }

    fn render_settings_model_tab(
        &mut self,
        theme: UtterTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = self.settings.language;
        let caret = self.caret_on();

        let sys_focused = self
            .system_prompt_input
            .read(cx)
            .focus_handle
            .is_focused(window);
        let sys_view = self.system_prompt_input.update(cx, |ti, cx| {
            ti.render_styled(theme, window, cx, px(68.0), px(12.0), caret)
                .into_any_element()
        });

        let default_model = self.effective_default_model().to_string();
        let mut model_choices: Vec<(String, String)> =
            vec![(String::new(), text.server_default(&default_model))];
        for m in &self.models {
            if m.id != default_model {
                model_choices.push((m.id.clone(), m.id.clone()));
            }
        }

        let selected_label = model_choices
            .iter()
            .find(|(val, _)| *val == self.settings.model)
            .map(|(_, lbl)| lbl.clone())
            .unwrap_or_else(|| {
                if self.settings.model.is_empty() {
                    text.server_default(&default_model)
                } else {
                    self.settings.model.clone()
                }
            });
        let dropdown_open = self.model_dropdown_open;
        let motion = self.settings.motion;
        let menu_opacity = self.settings_ui.menu_opened_at.map_or(1.0, |at| {
            let (p, _) = motion.reveal(MotionCue::PopoverIn, self.motion_age(at));
            1.0 - (1.0 - p) * motion.travel(0.28, 0.14)
        });
        let hp_model = self.hover_p("set:model", HOVER_CONTROL, cx);

        let choices = [
            Choice::new("", "reas-auto", text.reasoning_auto()),
            Choice::new("low", "reas-low", text.reasoning_low()),
            Choice::new("medium", "reas-medium", text.reasoning_med()),
            Choice::new("high", "reas-high", text.reasoning_high()),
            Choice::new("max", "reas-max", text.reasoning_max()),
        ];
        let effort = choices
            .iter()
            .find(|c| c.value == self.settings.reasoning_effort)
            .map(|c| c.value);
        let reasoning_row = self.selector(
            Selector::Reasoning,
            effort,
            choices,
            |this, value, cx| {
                value.clone_into(&mut this.settings.reasoning_effort);
                this.persist();
                cx.notify();
            },
            theme,
            cx,
        );

        let temp_pct = (self.settings.temperature as f32 / 2.0).clamp(0.0, 1.0);
        let temp_dragging = self.temp_slider_dragging;
        let temp_bounds_cell = self.temp_slider_bounds.clone();
        let hp_temp_knob = self.hover_p("set:temp-knob", HOVER_ICON, cx);

        div()
            .flex()
            .flex_col()
            .gap_3p5()
            // Model selector dropdown
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(section_label(theme, text.model()))
                    .child(
                        div()
                            .id("model-select-trigger")
                            .cursor_pointer()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .px_2p5()
                            .py_2()
                            .rounded(px(7.0))
                            .when(theme.contrast, |el| {
                                el.border(px(1.5)).border_color(hover_mix(
                                    if dropdown_open {
                                        theme.accent
                                    } else {
                                        theme.line
                                    },
                                    theme.accent,
                                    hp_model,
                                ))
                            })
                            .bg(if dropdown_open {
                                theme.accent_soft
                            } else {
                                hover_mix(theme.bg, theme.surface_2, hp_model)
                            })
                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                this.set_hover("set:model", *hovered, cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    // Must stop the popover root's close-on-click
                                    // handler, or it immediately re-closes the
                                    // menu this just opened (bubble phase runs
                                    // child -> parent) and the list never shows.
                                    cx.stop_propagation();
                                    this.model_dropdown_open = !this.model_dropdown_open;
                                    this.settings_ui.menu_opened_at =
                                        this.model_dropdown_open.then(Instant::now);
                                    cx.notify();
                                }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(FONT_MONO)
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.fg)
                                    .child(selected_label),
                            )
                            .child(
                                svg()
                                    .path(if dropdown_open {
                                        "icons/chevron-up.svg"
                                    } else {
                                        "icons/chevron-down.svg"
                                    })
                                    .size(px(13.0))
                                    .flex_shrink_0()
                                    .text_color(theme.muted),
                            ),
                    )
                    .when(dropdown_open, |el| {
                        el.child(
                            div()
                                .id("model-select-menu")
                                .opacity(menu_opacity)
                                .max_h(px(196.0))
                                .overflow_y_scroll()
                                .rounded(px(7.0))
                                .when(theme.contrast, |el| {
                                    el.border(px(1.5)).border_color(theme.line_strong)
                                })
                                .bg(theme.bg)
                                .p_1()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .children(model_choices.into_iter().enumerate().map(
                                    |(i, (val, label))| {
                                        let selected = self.settings.model == val;
                                        let val_clone = val.clone();
                                        let key = format!(
                                            "set:model-opt:{}",
                                            if val.is_empty() { "default" } else { &val }
                                        );
                                        let hp = self.hover_p(&key, HOVER_CONTROL, cx);
                                        div()
                                            .id(("model-opt", i))
                                            .cursor_pointer()
                                            .w_full()
                                            .px_2()
                                            .py_1p5()
                                            .rounded(px(5.0))
                                            .bg(if selected {
                                                theme.accent_soft
                                            } else {
                                                hover_mix(
                                                    gpui::rgba(0x00000000),
                                                    theme.surface_2,
                                                    hp,
                                                )
                                            })
                                            .on_hover(cx.listener(
                                                move |this, hovered: &bool, _, cx| {
                                                    this.set_hover(&key, *hovered, cx);
                                                },
                                            ))
                                            .font_family(FONT_MONO)
                                            .text_size(px(11.0))
                                            .font_weight(if selected {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::MEDIUM
                                            })
                                            .text_color(if selected {
                                                theme.accent_ink
                                            } else {
                                                theme.fg
                                            })
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.settings.model = val_clone.clone();
                                                    this.session_model_override = None;
                                                    this.model_dropdown_open = false;
                                                    this.persist();
                                                    cx.notify();
                                                }),
                                            )
                                            .child(div().w_full().truncate().child(label))
                                    },
                                )),
                        )
                    }),
            )
            // Reasoning effort 5-way jelly-radio
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(section_label(theme, text.reasoning_effort()))
                    .child(reasoning_row),
            )
            // Interactive Temperature Range Slider (0.0 .. 2.0 in 0.1 steps)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(section_label(theme, text.temperature()))
                            .child(
                                div()
                                    .px_1p5()
                                    .py(px(2.0))
                                    .rounded(px(5.0))
                                    .when(theme.contrast, |el| {
                                        el.border(px(1.5)).border_color(theme.line)
                                    })
                                    .bg(theme.bg)
                                    .font_family(FONT_MONO)
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg)
                                    .child(format!("{:.1}", self.settings.temperature)),
                            ),
                    )
                    .child(
                        div()
                            .id("temp-slider-track")
                            .cursor_pointer()
                            .relative()
                            .flex()
                            .items_center()
                            .h(px(20.0))
                            .w_full()
                            .px(px(8.0))
                            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                this.set_hover("set:temp-knob", *h, cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    if ev.click_count >= 2 {
                                        this.settings.temperature = 0.7;
                                        this.temp_slider_dragging = false;
                                        this.persist();
                                        cx.notify();
                                        return;
                                    }
                                    this.temp_slider_dragging = true;
                                    this.apply_temperature_drag(ev.position.x.into());
                                    cx.notify();
                                }),
                            )
                            // Bounds tracker + window-level capture drag as an absolute leaf canvas inside the inner rail
                            .child({
                                let entity = cx.entity().downgrade();
                                let bounds_cell = temp_bounds_cell.clone();
                                div()
                                    .relative()
                                    .flex()
                                    .items_center()
                                    .w_full()
                                    .h_full()
                                    .child(
                                        canvas(
                                            move |bounds, _, _| {
                                                bounds_cell.set(Some(bounds));
                                            },
                                            move |_, _, window, _| {
                                                if temp_dragging {
                                                    let move_ent = entity.clone();
                                                    window.on_mouse_event(
                                                        move |ev: &MouseMoveEvent, phase, _, cx| {
                                                            if phase != DispatchPhase::Capture {
                                                                return;
                                                            }
                                                            let _ =
                                                                move_ent.update(cx, |this, cx| {
                                                                    if !this.temp_slider_dragging {
                                                                        return;
                                                                    }
                                                                    if ev.pressed_button
                                                                        != Some(MouseButton::Left)
                                                                    {
                                                                        this.temp_slider_dragging =
                                                                            false;
                                                                        this.persist();
                                                                        cx.notify();
                                                                        return;
                                                                    }
                                                                    this.apply_temperature_drag(
                                                                        ev.position.x.into(),
                                                                    );
                                                                    cx.notify();
                                                                });
                                                        },
                                                    );
                                                    let up_ent = entity.clone();
                                                    window.on_mouse_event(
                                                        move |ev: &MouseUpEvent, phase, _, cx| {
                                                            if phase != DispatchPhase::Capture
                                                                || ev.button != MouseButton::Left
                                                            {
                                                                return;
                                                            }
                                                            let _ =
                                                                up_ent.update(cx, |this, cx| {
                                                                    if this.temp_slider_dragging {
                                                                        this.temp_slider_dragging =
                                                                            false;
                                                                        this.persist();
                                                                        cx.notify();
                                                                    }
                                                                });
                                                        },
                                                    );
                                                }
                                            },
                                        )
                                        .absolute()
                                        .inset_0(),
                                    )
                                    // Track rail + proportional fill
                                    .child(
                                        div()
                                            .w_full()
                                            .h(px(6.0))
                                            .rounded(px(4.0))
                                            .when(theme.contrast, |el| {
                                                el.border_1().border_color(theme.line)
                                            })
                                            .bg(theme.bg)
                                            .overflow_hidden()
                                            .child(
                                                div()
                                                    .h_full()
                                                    .w(relative(temp_pct))
                                                    .bg(theme.accent),
                                            ),
                                    )
                                    // Continuous aligned knob centered on `temp_pct`
                                    .child(
                                        div()
                                            .id("temp-slider-knob")
                                            .absolute()
                                            .left(relative(temp_pct))
                                            .ml(px(-8.0))
                                            .size(px(16.0))
                                            .rounded(px(5.0))
                                            .bg(hover_mix(
                                                theme.accent,
                                                theme.accent_hover,
                                                hp_temp_knob.max(if temp_dragging {
                                                    1.0
                                                } else {
                                                    0.0
                                                }),
                                            ))
                                            .when(theme.contrast, |el| {
                                                el.border_2().border_color(theme.fg)
                                            })
                                            .shadow(theme.shadow_sm()),
                                    )
                            }),
                    ),
            )
            // System prompt
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(section_label(theme, text.system_prompt()))
                    .child(
                        div()
                            .rounded(px(7.0))
                            .when(theme.contrast, |el| {
                                el.border(px(1.5)).border_color(if sys_focused {
                                    theme.accent
                                } else {
                                    theme.line
                                })
                            })
                            .bg(theme.focus_fill(theme.bg, if sys_focused { 1.0 } else { 0.0 }))
                            .child(sys_view),
                    ),
            )
            // Note
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme.muted)
                    .child(text.changes_next_message()),
            )
            .into_any_element()
    }

    fn render_settings_providers_tab(
        &mut self,
        theme: UtterTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
        primary_key_reenter: bool,
        abl_key_reenter: bool,
    ) -> AnyElement {
        let text = self.settings.language;
        let caret = self.caret_on();
        let mode = self.effective_provider_mode();
        let hp_refresh_models = self.hover_p("set:refresh-models", HOVER_CONTROL, cx);

        let mode_selector = self.selector(
            Selector::ProviderMode,
            mode,
            [
                Choice::new(
                    ProviderMode::ChatGpt,
                    "settings-provider-chatgpt",
                    text.chatgpt_mode(),
                ),
                Choice::new(
                    ProviderMode::ApiKey,
                    "settings-provider-apikey",
                    text.api_key_mode(),
                ),
            ],
            Self::set_provider_mode,
            theme,
            cx,
        );

        let primary_section = if mode == ProviderMode::ChatGpt {
            let signed_in = self.settings.chatgpt_auth.is_signed_in();
            let signing_in = self.chatgpt_signing_in();
            let hp_cta = self.hover_p("set:chatgpt-signin", HOVER_CONTROL, cx);
            let hp_signout = self.hover_p("set:chatgpt-signout", HOVER_CONTROL, cx);
            let hp_cancel = self.hover_p("set:chatgpt-cancel", HOVER_CONTROL, cx);
            let hp_reopen = self.hover_p("set:chatgpt-reopen", HOVER_CONTROL, cx);

            let card = if signed_in {
                let connected_label = self
                    .settings
                    .chatgpt_auth
                    .account_label()
                    .map(|acct| text.chatgpt_connected_as(acct))
                    .unwrap_or_else(|| text.chatgpt_connected().to_string());
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded(px(7.0))
                    .when(theme.contrast, |el| {
                        el.border(px(1.5)).border_color(theme.accent_soft_border())
                    })
                    .bg(theme.bg)
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .size(px(7.0))
                                    .rounded_full()
                                    .bg(theme.accent),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg)
                                    .child(connected_label),
                            ),
                    )
                    .child(
                        div()
                            .id("set-chatgpt-signout")
                            .flex_shrink_0()
                            .cursor_pointer()
                            .px_2()
                            .py_1()
                            .rounded(px(6.0))
                            .bg(hover_mix(
                                gpui::rgba(0x00000000),
                                theme.surface_2,
                                hp_signout,
                            ))
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hover_mix(theme.muted, theme.fg, hp_signout))
                            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                this.set_hover("set:chatgpt-signout", *h, cx);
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
                    .py_2()
                    .rounded(px(7.0))
                    .when(theme.contrast, |el| {
                        el.border(px(1.5)).border_color(theme.line)
                    })
                    .bg(theme.bg)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().size(px(7.0)).rounded_full().bg(theme.accent))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.fg)
                                    .child(text.chatgpt_signing_in()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .when(self.chatgpt_sign_in_url.is_some(), |el| {
                                el.child(
                                    div()
                                        .id("set-chatgpt-reopen")
                                        .cursor_pointer()
                                        .px_2()
                                        .py_1()
                                        .rounded(px(6.0))
                                        .bg(hover_mix(
                                            theme.accent_soft,
                                            theme.surface_2,
                                            hp_reopen * 0.4,
                                        ))
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.accent_ink)
                                        .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                            this.set_hover("set:chatgpt-reopen", *h, cx);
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
                                    .id("set-chatgpt-cancel")
                                    .cursor_pointer()
                                    .px_2()
                                    .py_1()
                                    .rounded(px(6.0))
                                    .bg(hover_mix(
                                        gpui::rgba(0x00000000),
                                        theme.surface_2,
                                        hp_cancel,
                                    ))
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hover_mix(theme.muted, theme.fg, hp_cancel))
                                    .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                        this.set_hover("set:chatgpt-cancel", *h, cx);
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
                    .gap_1p5()
                    .child(
                        div()
                            .id("set-chatgpt-signin")
                            .cursor_pointer()
                            .self_start()
                            .px_3()
                            .py_1p5()
                            .rounded(px(7.0))
                            .when(theme.contrast, |el| {
                                el.border(px(1.5)).border_color(theme.violet)
                            })
                            .bg(hover_mix(theme.accent, theme.accent_hover, hp_cta))
                            .shadow(theme.shadow_cta())
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.cloud)
                            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                this.set_hover("set:chatgpt-signin", *h, cx);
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
                    .when_some(self.chatgpt_sign_in_error.as_ref(), |el, err| {
                        el.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.danger)
                                .child(err.clone()),
                        )
                    })
                    .into_any_element()
            };

            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(card)
                .child(
                    div()
                        .text_size(px(11.0))
                        .line_height(relative(1.45))
                        .text_color(theme.muted)
                        .child(text.chatgpt_plan_hint()),
                )
                .into_any_element()
        } else {
            let effective_base = self.env.effective_api_base_url(&self.settings);
            let presets = [
                ("set:preset:openai", "OpenAI", "https://api.openai.com/v1"),
                ("set:preset:mistral", "Mistral", "https://api.mistral.ai/v1"),
                (
                    "set:preset:openrouter",
                    "OpenRouter",
                    "https://openrouter.ai/api/v1",
                ),
                ("set:preset:ollama", "Ollama", "http://localhost:11434/v1"),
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
                        .rounded(px(5.0))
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
                            hover_mix(theme.bg, theme.surface_2, hp)
                        })
                        .text_size(px(10.5))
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
            let f_api_key = provider_field(
                &self.api_key_input,
                text.label_api_key(),
                theme,
                caret,
                window,
                cx,
            );
            let f_api_url = provider_field(
                &self.api_base_url_input,
                text.label_api_base_url(),
                theme,
                caret,
                window,
                cx,
            );
            div()
                .flex()
                .flex_col()
                .gap_2p5()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(10.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.muted)
                                .child(text.provider_presets()),
                        )
                        .child(preset_row),
                )
                .child(f_api_url)
                .child(f_api_key)
                .when(primary_key_reenter, |el| {
                    el.child(
                        div()
                            .text_color(theme.danger)
                            .text_size(px(11.0))
                            .child(text.reenter_key()),
                    )
                })
                .into_any_element()
        };

        let f_abl_key = provider_field(
            &self.abl_key_input,
            text.label_abl_key(),
            theme,
            caret,
            window,
            cx,
        );
        let f_abl_url = provider_field(
            &self.abl_base_url_input,
            text.label_abl_base_url(),
            theme,
            caret,
            window,
            cx,
        );
        let f_abl_model = provider_field(
            &self.abl_model_input,
            text.label_abl_model(),
            theme,
            caret,
            window,
            cx,
        );
        let f_searxng_url = provider_field(
            &self.searxng_endpoint_input,
            text.label_searxng_url(),
            theme,
            caret,
            window,
            cx,
        );

        let web_cfg = self.env.build_web_runtime_config(&self.settings);
        let configured_search =
            crate::harness::web::providers::configured_provider_summary(&web_cfg);
        let active_backend = self
            .settings
            .web_search_provider
            .trim()
            .to_ascii_lowercase();
        let mut backend_options: Vec<(&'static str, &'static str, &'static str)> =
            vec![("set:web:auto", "", text.web_search_auto())];
        for id in configured_search.iter().copied().chain([
            crate::harness::web::providers::SearchProviderId::DuckDuckGo,
            crate::harness::web::providers::SearchProviderId::Bing,
            crate::harness::web::providers::SearchProviderId::Wikipedia,
        ]) {
            let key: &'static str = match id {
                crate::harness::web::providers::SearchProviderId::Tavily => "set:web:tavily",
                crate::harness::web::providers::SearchProviderId::Exa => "set:web:exa",
                crate::harness::web::providers::SearchProviderId::Brave => "set:web:brave",
                crate::harness::web::providers::SearchProviderId::Perplexity => {
                    "set:web:perplexity"
                }
                crate::harness::web::providers::SearchProviderId::Kagi => "set:web:kagi",
                crate::harness::web::providers::SearchProviderId::Firecrawl => "set:web:firecrawl",
                crate::harness::web::providers::SearchProviderId::Jina => "set:web:jina",
                crate::harness::web::providers::SearchProviderId::Searxng => "set:web:searxng",
                crate::harness::web::providers::SearchProviderId::Ollama => "set:web:ollama",
                crate::harness::web::providers::SearchProviderId::OpenAi => "set:web:openai",
                crate::harness::web::providers::SearchProviderId::Anthropic => "set:web:anthropic",
                crate::harness::web::providers::SearchProviderId::Gemini => "set:web:gemini",
                crate::harness::web::providers::SearchProviderId::DuckDuckGo => "set:web:ddg",
                crate::harness::web::providers::SearchProviderId::Bing => "set:web:bing",
                crate::harness::web::providers::SearchProviderId::Wikipedia => "set:web:wiki",
            };
            backend_options.push((key, id.as_str(), id.display_name()));
        }
        let mut web_backend_row = div().flex().flex_wrap().gap_1();
        for (hover_key, slug, label) in backend_options {
            let selected = (slug.is_empty()
                && (active_backend.is_empty() || active_backend == "auto"))
                || (!slug.is_empty() && active_backend == slug);
            let hp = self.hover_p(hover_key, HOVER_CONTROL, cx);
            web_backend_row = web_backend_row.child(
                div()
                    .id(hover_key)
                    .cursor_pointer()
                    .px_2()
                    .py_0p5()
                    .rounded(px(5.0))
                    .when(theme.contrast, |el| {
                        el.border(px(1.5)).border_color(if selected {
                            theme.accent
                        } else {
                            hover_mix(theme.line, theme.accent, hp * 0.5)
                        })
                    })
                    .bg(if selected {
                        theme.accent_soft
                    } else {
                        hover_mix(theme.bg, theme.surface_2, hp)
                    })
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if selected {
                        theme.accent_ink
                    } else {
                        hover_mix(theme.muted, theme.fg, hp)
                    })
                    .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                        this.set_hover(hover_key, *h, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.settings.web_search_provider = slug.to_string();
                            this.persist();
                            cx.notify();
                        }),
                    )
                    .child(label),
            );
        }
        let web_hint = if configured_search.is_empty() {
            text.web_search_keyless_hint().to_string()
        } else {
            let names: Vec<&str> = configured_search
                .iter()
                .map(|id| id.display_name())
                .collect();
            text.web_search_priority_hint(&names.join(", "))
        };

        div()
            .flex()
            .flex_col()
            .gap_2p5()
            .when(self.settings.secrets_unavailable, |el| {
                el.child(
                    div()
                        .text_color(theme.danger)
                        .text_size(px(11.0))
                        .child(text.credentials_unavailable()),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(section_label(theme, text.provider_connection()))
                    .child(mode_selector),
            )
            .child(primary_section)
            .child(f_abl_key)
            .child(f_abl_url)
            .when(abl_key_reenter, |el| {
                el.child(
                    div()
                        .text_color(theme.danger)
                        .text_size(px(11.0))
                        .child(text.reenter_key()),
                )
            })
            .child(f_abl_model)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .pt_1()
                    .child(section_label(theme, text.label_web_search_backend()))
                    .child(web_backend_row)
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.muted)
                            .child(web_hint),
                    ),
            )
            .child(f_searxng_url)
            .child(
                div()
                    .id("refresh-models-btn")
                    .cursor_pointer()
                    .self_start()
                    .mt_0p5()
                    .px_2p5()
                    .py_1()
                    .rounded(px(6.0))
                    .when(theme.contrast, |el| {
                        el.border(px(1.5)).border_color(hover_mix(
                            theme.accent_soft_border().into(),
                            theme.accent,
                            hp_refresh_models,
                        ))
                    })
                    .bg(hover_mix(
                        theme.accent_soft,
                        theme.surface_2,
                        hp_refresh_models * 0.4,
                    ))
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.accent_ink)
                    .on_hover(cx.listener(|this, h: &bool, _, cx| {
                        this.set_hover("set:refresh-models", *h, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.refresh_models(cx);
                            let msg = this.settings.language.toast_refreshing_models();
                            this.show_toast(msg, None, cx);
                        }),
                    )
                    .child(text.refresh_models()),
            )
            .into_any_element()
    }

    fn render_settings_footer(&mut self, theme: UtterTheme, cx: &mut Context<Self>) -> Div {
        let text = self.settings.language;
        let hp_export_all = self.hover_p("set:export-all", HOVER_CONTROL, cx);
        let hp_import = self.hover_p("set:import", HOVER_CONTROL, cx);

        let reset_controls = if self.settings_ui.confirm_reset {
            let hp_reset_confirm = self.hover_p("set:reset-confirm", HOVER_CONTROL, cx);
            let hp_reset_cancel = self.hover_p("set:reset-cancel", HOVER_CONTROL, cx);
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .id("settings-reset-confirm-btn")
                        .cursor_pointer()
                        .px_2p5()
                        .py_1p5()
                        .rounded(px(7.0))
                        .when(theme.contrast, |el| {
                            el.border(px(1.5)).border_color(theme.danger)
                        })
                        .bg(hover_mix(
                            theme.accent_soft,
                            theme.surface_2,
                            hp_reset_confirm * 0.35,
                        ))
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .whitespace_nowrap()
                        .text_color(theme.danger)
                        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                            this.set_hover("set:reset-confirm", *hovered, cx);
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.reset_settings(cx);
                            }),
                        )
                        .child(text.settings_reset_confirm()),
                )
                .child(footer_quiet_btn(
                    "settings-reset-cancel-btn",
                    text.settings_reset_cancel(),
                    hp_reset_cancel,
                    theme,
                    cx.listener(|this, hovered: &bool, _, cx| {
                        this.set_hover("set:reset-cancel", *hovered, cx);
                    }),
                    cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.settings_ui.cancel_reset();
                        cx.notify();
                    }),
                ))
        } else {
            let hp_reset = self.hover_p("set:reset", HOVER_CONTROL, cx);
            div().child(footer_quiet_btn(
                "settings-reset-btn",
                text.reset_defaults(),
                hp_reset,
                theme,
                cx.listener(|this, hovered: &bool, _, cx| {
                    this.set_hover("set:reset", *hovered, cx);
                }),
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.settings_ui.arm_reset();
                    cx.notify();
                }),
            ))
        };

        div()
            .flex_shrink_0()
            .when(theme.contrast, |el| {
                el.border_t(px(1.5)).border_color(theme.line)
            })
            .px_4()
            .py_2p5()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(reset_controls)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(footer_quiet_btn(
                        "export-all-btn",
                        text.export_all(),
                        hp_export_all,
                        theme,
                        cx.listener(|this, hovered: &bool, _, cx| {
                            this.set_hover("set:export-all", *hovered, cx);
                        }),
                        cx.listener(|this, _, _, cx| {
                            this.export_all_chats(cx);
                        }),
                    ))
                    .child(footer_quiet_btn(
                        "import-btn",
                        text.import_btn(),
                        hp_import,
                        theme,
                        cx.listener(|this, hovered: &bool, _, cx| {
                            this.set_hover("set:import", *hovered, cx);
                        }),
                        cx.listener(|this, _, _, cx| {
                            this.import_chats(cx);
                        }),
                    )),
            )
    }
}

fn adjusted_prediction_timeout(ms: u64, delta: i64) -> u64 {
    ms.saturating_add_signed(delta)
        .max(MIN_PREDICTION_TIMEOUT_MS)
}

fn provider_field(
    input: &Entity<TextInput>,
    label: &str,
    theme: UtterTheme,
    caret: bool,
    window: &mut Window,
    cx: &mut Context<UtterApp>,
) -> Div {
    let focused = input.read(cx).focus_handle.is_focused(window);
    let view = input.update(cx, |ti, cx| {
        ti.render_styled(theme, window, cx, px(28.0), px(11.5), caret)
            .into_any_element()
    });
    labeled_box(theme, label, focused, view)
}

fn section_label(theme: UtterTheme, text: &str) -> Div {
    div()
        .text_size(px(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.muted)
        .child(text.to_string())
}

fn labeled_box(theme: UtterTheme, label: &str, focused: bool, child: AnyElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted)
                .child(label.to_string()),
        )
        .child(
            div()
                .rounded(px(7.0))
                .when(theme.contrast, |el| {
                    el.border(px(1.5))
                        .border_color(if focused { theme.accent } else { theme.line })
                })
                .bg(theme.focus_fill(theme.bg, if focused { 1.0 } else { 0.0 }))
                .child(child),
        )
}

fn footer_quiet_btn(
    id: impl Into<ElementId>,
    label: &str,
    hp: f32,
    theme: UtterTheme,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .cursor_pointer()
        .px_2p5()
        .py_1p5()
        .rounded(px(7.0))
        .when(theme.contrast, |el| {
            el.border(px(1.5))
                .border_color(hover_mix(gpui::rgba(0x00000000), theme.line, hp))
        })
        .text_size(px(11.0))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .text_color(hover_mix(theme.muted, theme.fg, hp))
        .bg(hover_mix(gpui::rgba(0x00000000), theme.surface_2, hp))
        .on_hover(on_hover)
        .on_mouse_down(MouseButton::Left, on_click)
        .child(label.to_string())
}

#[cfg(test)]
mod settings_ui {
    // Explicit imports: `gpui::*` exports a `test` macro that would shadow `#[test]`.
    use super::{SettingsDismissStep, SettingsTab, SettingsUiState, dismiss_step};

    #[test]
    fn prediction_timeout_stepper_preserves_custom_values_and_never_wraps() {
        assert_eq!(super::adjusted_prediction_timeout(1_250, -1_000), 1_000);
        assert_eq!(super::adjusted_prediction_timeout(1_250, 1_000), 2_250);
        assert_eq!(
            super::adjusted_prediction_timeout(u64::MAX - 1, 1_000),
            u64::MAX
        );
    }

    #[test]
    fn default_state_starts_on_general_without_confirm() {
        let state = SettingsUiState::default();
        assert_eq!(state.active_tab, SettingsTab::General);
        assert!(!state.confirm_reset);
        assert_eq!(
            SettingsTab::ALL,
            [
                SettingsTab::General,
                SettingsTab::Model,
                SettingsTab::Harness,
                SettingsTab::Providers,
            ]
        );
    }

    #[test]
    fn arm_reset_and_cancel_reset_double_cancel() {
        let mut state = SettingsUiState::default();
        assert!(!state.cancel_reset());

        state.arm_reset();
        assert!(state.confirm_reset);

        assert!(state.cancel_reset());
        assert!(!state.confirm_reset);
        assert!(!state.cancel_reset());
    }

    #[test]
    fn select_tab_cancels_armed_reset() {
        let mut state = SettingsUiState::default();
        state.arm_reset();
        assert!(state.confirm_reset);

        state.select_tab(SettingsTab::Harness);
        assert_eq!(state.active_tab, SettingsTab::Harness);
        assert!(!state.confirm_reset);

        state.arm_reset();
        state.select_tab(SettingsTab::Harness);
        assert_eq!(state.active_tab, SettingsTab::Harness);
        assert!(!state.confirm_reset);
    }

    #[test]
    fn on_close_cancels_reset_while_preserving_active_tab() {
        let mut state = SettingsUiState::default();
        state.select_tab(SettingsTab::Providers);
        state.arm_reset();

        state.on_close();
        assert_eq!(state.active_tab, SettingsTab::Providers);
        assert!(!state.confirm_reset);
    }

    #[test]
    fn dismiss_step_follows_escape_precedence() {
        assert_eq!(
            dismiss_step(true, true, true),
            SettingsDismissStep::CloseModelDropdown
        );
        assert_eq!(
            dismiss_step(true, false, false),
            SettingsDismissStep::CloseModelDropdown
        );
        assert_eq!(
            dismiss_step(true, false, true),
            SettingsDismissStep::CloseModelDropdown
        );
        assert_eq!(
            dismiss_step(false, true, true),
            SettingsDismissStep::CancelResetConfirm
        );
        assert_eq!(
            dismiss_step(false, false, true),
            SettingsDismissStep::CloseSettings
        );
        assert_eq!(dismiss_step(false, true, false), SettingsDismissStep::None);
        assert_eq!(dismiss_step(false, false, false), SettingsDismissStep::None);
    }
}
