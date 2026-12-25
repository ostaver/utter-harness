use crate::assets::FONT_MONO;
use crate::models::SkillId;
use crate::theme::{ease_glide, hover_mix, scale_shadows};
use crate::ui::animations::{HOVER_CONTROL, HOVER_ICON, MotionCue, render_ostaver_wordmark};
use crate::ui::app::{PopoverExit, UtterApp};
use crate::ui::icons::Icon;
use crate::ui::titlebar::TITLEBAR_HEIGHT;
use crate::ui::tooltip::ControlHint;
use gpui::prelude::FluentBuilder;
use gpui::*;

impl UtterApp {
    pub fn render_header(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme();
        let text = self.settings.language;
        let active_title = self
            .active_chat()
            .filter(|c| !c.messages.is_empty())
            .map(|c| c.title.clone())
            .unwrap_or_default();
        let model_badge = self.effective_model().to_owned();
        let collapsed_p = 1.0 - ease_glide(self.sidebar_anim);
        let motion = self.settings.motion;
        let hp_expand = self.hover_p("hdr:expand", HOVER_ICON, cx);
        let hp_new = self.hover_p("hdr:new", HOVER_ICON, cx);
        let hp_export = self.hover_p("hdr:export", HOVER_ICON, cx);
        let hp_settings = self.hover_p("hdr:settings", HOVER_ICON, cx);
        let now = std::time::Instant::now();
        let settings_p = self
            .settings_ui
            .modal_progress(self.settings_open, now, motion);
        let settings_morph = hp_settings.max(settings_p);
        let details_p = if self.details_open {
            ease_glide(self.header_popover_progress(now))
        } else if let Some((PopoverExit::Details, at)) = self.popover_exit {
            1.0 - ease_glide(motion.progress(
                MotionCue::PopoverOut,
                now.saturating_duration_since(at).as_secs_f32(),
            ))
        } else {
            0.0
        };
        let hp_details = self.hover_p("hdr:details", HOVER_CONTROL, cx);
        let stage_tl = self
            .tab_motion
            .stage_tl_radius_with_sidebar(ease_glide(self.sidebar_anim));
        let stage_b = super::tabs::stage_border(theme.contrast);
        let inner_tr = super::tabs::STAGE_RADIUS - stage_b;
        let inner_tl = (stage_tl - stage_b).max(0.0);
        let clear = gpui::rgba(0x00000000);

        div()
            .flex()
            .h(px(56.0))
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .rounded_tl(px(inner_tl))
            .rounded_tr(px(inner_tr))
            .when(theme.contrast, |el| {
                el.border_b(px(1.5)).border_color(theme.line)
            })
            .bg(theme.glass_bg)
            .px(px(20.0))
            // Smoothly animated collapsed sidebar controls (`collapsed-controls-in`)
            .when(collapsed_p > 0.02, |el| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .w(px(68.0 * collapsed_p))
                        .ml(px(-motion.travel(6.0, 0.0) * (1.0 - collapsed_p)))
                        .when(motion.expressive(), |el| el.opacity(collapsed_p))
                        .overflow_hidden()
                        .flex_shrink_0()
                        .child(
                            div()
                                .id("expand-sidebar")
                                .hint(text.expand_sidebar(), cx)
                                .cursor_pointer()
                                .flex()
                                .flex_shrink_0()
                                .size(px(32.0))
                                .items_center()
                                .justify_center()
                                .rounded(px(7.0))
                                .when(theme.contrast, |el| {
                                    el.border(px(1.5))
                                        .border_color(hover_mix(clear, theme.line, hp_expand))
                                })
                                .bg(hover_mix(
                                    gpui::rgba(0x00000000),
                                    theme.surface_2,
                                    hp_expand,
                                ))
                                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                    this.set_hover("hdr:expand", *hovered, cx);
                                }))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.sidebar_collapsed = false;
                                        this.persist();
                                        cx.notify();
                                    }),
                                )
                                .child(Icon::Sidebar.render(
                                    px(17.0),
                                    hover_mix(theme.muted, theme.fg, hp_expand),
                                    1.0 - hp_expand,
                                )),
                        )
                        .child(
                            div()
                                .id("header-new-chat")
                                .hint(text.new_chat_hint(), cx)
                                .cursor_pointer()
                                .flex()
                                .flex_shrink_0()
                                .size(px(32.0))
                                .items_center()
                                .justify_center()
                                .rounded(px(7.0))
                                .when(theme.contrast, |el| {
                                    el.border(px(1.5))
                                        .border_color(hover_mix(clear, theme.line, hp_new))
                                })
                                .bg(hover_mix(gpui::rgba(0x00000000), theme.surface_2, hp_new))
                                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                    this.set_hover("hdr:new", *hovered, cx);
                                }))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.new_chat(cx);
                                    }),
                                )
                                .child(Icon::New.render(
                                    px(16.0),
                                    hover_mix(theme.muted, theme.fg, hp_new),
                                    hp_new,
                                )),
                        ),
                )
            })
            // Active chat title
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg)
                    .child(active_title),
            )
            // Right controls: Export, Settings, Model Badge (Details)
            .child({
                let can_export = self.active_chat().is_some_and(|c| !c.messages.is_empty());
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .id("export-chat-btn")
                            .hint(
                                if can_export {
                                    text.command_export_desc()
                                } else {
                                    text.export_empty_chat()
                                },
                                cx,
                            )
                            .flex()
                            .size(px(32.0))
                            .items_center()
                            .justify_center()
                            .rounded(px(7.0))
                            .when(theme.contrast, |el| {
                                el.border(px(1.5)).border_color(if can_export {
                                    hover_mix(clear, theme.line, hp_export)
                                } else {
                                    clear
                                })
                            })
                            .bg(if can_export {
                                hover_mix(gpui::rgba(0x00000000), theme.surface_2, hp_export)
                            } else {
                                gpui::rgba(0x00000000)
                            })
                            .opacity(if can_export { 1.0 } else { 0.4 })
                            .when(can_export, |el| {
                                el.cursor_pointer()
                                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                        this.set_hover("hdr:export", *hovered, cx);
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.export_active_markdown(cx);
                                        }),
                                    )
                            })
                            .child({
                                let t = if can_export { hp_export } else { 0.0 };
                                Icon::Export.render(
                                    px(16.0),
                                    hover_mix(theme.muted, theme.fg, t),
                                    t,
                                )
                            }),
                    )
                    .when(collapsed_p > 0.02, |el| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .w(px(32.0 * collapsed_p))
                                .when(motion.expressive(), |el| el.opacity(collapsed_p))
                                .overflow_hidden()
                                .flex_shrink_0()
                                .child(
                                    div()
                                        .id("settings-toggle-btn")
                                        .hint(text.settings_hint(), cx)
                                        .cursor_pointer()
                                        .flex()
                                        .flex_shrink_0()
                                        .size(px(32.0))
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(7.0))
                                        .when(theme.contrast, |el| {
                                            el.border(px(1.5)).border_color(hover_mix(
                                                hover_mix(clear, theme.line, hp_settings),
                                                theme.accent,
                                                settings_p,
                                            ))
                                        })
                                        .bg(hover_mix(
                                            hover_mix(
                                                gpui::rgba(0x00000000),
                                                theme.surface_2,
                                                hp_settings,
                                            ),
                                            theme.accent_soft,
                                            settings_p,
                                        ))
                                        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                            this.set_hover("hdr:settings", *hovered, cx);
                                        }))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.toggle_settings(cx);
                                            }),
                                        )
                                        .child(Icon::Settings.render(
                                            px(16.0),
                                            hover_mix(
                                                hover_mix(theme.muted, theme.fg, hp_settings),
                                                theme.accent_ink,
                                                settings_p,
                                            ),
                                            settings_morph,
                                        )),
                                ),
                        )
                    })
                    .child(
                        div()
                            .id("details-toggle-btn")
                            .hint(text.session_details(), cx)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .rounded(px(7.0))
                            .when(theme.contrast, |el| {
                                el.border(px(1.5)).border_color(hover_mix(
                                    hover_mix(theme.line, theme.accent, details_p),
                                    theme.accent,
                                    hp_details,
                                ))
                            })
                            .bg(hover_mix(
                                hover_mix(theme.surface, theme.surface_2, hp_details),
                                theme.accent_soft,
                                details_p,
                            ))
                            .px_2p5()
                            .py(px(5.0))
                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                this.set_hover("hdr:details", *hovered, cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    // Same as the settings toggle: the catcher
                                    // leaves this popover to the button while it
                                    // hovers it, so this is a clean toggle.
                                    cx.stop_propagation();
                                    if this.details_open {
                                        this.begin_popover_exit(PopoverExit::Details);
                                    }
                                    this.details_open = !this.details_open;
                                    if this.details_open {
                                        this.close_settings(cx);
                                        this.start_header_popover(PopoverExit::Details);
                                    }
                                    cx.notify();
                                }),
                            )
                            .child(
                                div()
                                    .max_w(px(220.0))
                                    .truncate()
                                    .font_family(FONT_MONO)
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg)
                                    .child(model_badge),
                            )
                            .child(
                                svg()
                                    .path("icons/chevron-down.svg")
                                    .size(px(12.0))
                                    .text_color(hover_mix(theme.muted, theme.accent_ink, details_p))
                                    .with_transformation(Transformation::rotate(radians(
                                        std::f32::consts::PI * details_p,
                                    ))),
                            ),
                    )
            })
    }

    /// Vertical space reserved between titlebar and main stage (0 now that
    /// folder tabs share the titlebar row).
    pub fn tab_strip_height(&self) -> f32 {
        0.0
    }

    /// Vertical anchor for the header popovers (Details & Settings): below the
    /// main-stage header row, which starts directly beneath the titlebar.
    pub fn popover_anchor_top(&self) -> f32 {
        TITLEBAR_HEIGHT + self.tab_strip_height() + 56.0 + 8.0
    }

    pub(super) fn context_hint_body(&self, used: usize) -> Div {
        let theme = self.theme();
        let text = self.settings.language;
        let limit = self.effective_context_window();
        let tokens = |n: Option<u64>| {
            n.map(|n| format!("{n} {}", text.tokens_unit()))
                .unwrap_or_else(|| text.unavailable().to_string())
        };
        let body = div()
            .w(px(320.0))
            .p_3()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(detail_row_mono(
                theme,
                text.model(),
                self.effective_model().to_owned(),
            ))
            .child(detail_row_mono(theme, text.context_window(), tokens(limit)))
            .child(detail_row_mono(
                theme,
                text.context_used(),
                tokens(Some(used as u64)),
            ))
            .child(detail_row_mono(
                theme,
                text.context_remaining(),
                tokens(limit.map(|n| n.saturating_sub(used as u64))),
            ))
            .when(theme.contrast, |el| {
                el.child(div().h(px(1.0)).my_1().bg(theme.line))
            })
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg)
                    .child(text.session_details()),
            );
        self.session_rows(body, self.active_chat().map_or(0, |c| c.messages.len()))
    }

    fn session_rows<P: ParentElement + FluentBuilder>(&self, panel: P, msg_count: usize) -> P {
        let text = self.settings.language;
        let theme = self.theme();
        let usage = self
            .active_chat()
            .map(|c| c.session_usage())
            .unwrap_or_default();
        let token_count = |tokens: Option<u64>| {
            tokens
                .map(|n| n.to_string())
                .unwrap_or_else(|| text.unavailable().to_string())
        };
        let reasoning = text
            .reasoning_effort_label(&self.effective_reasoning_effort())
            .to_string();
        let start_ctx = match self.active_chat().and_then(|c| c.skill) {
            Some(SkillId::Book) => text.book_skill_context().to_string(),
            Some(SkillId::Goal) => text.goal_skill_context().to_string(),
            None if !self.settings.system_prompt.trim().is_empty() => {
                text.custom_context(self.settings.system_prompt.chars().count())
            }
            None if !self.env.default_system_prompt.trim().is_empty() => {
                text.default_utter().to_string()
            }
            None => text.none_system_prompt().to_string(),
        };
        let workspace_tokens = self.workspace_reported_tokens();
        let provider_summary = self.active_provider_summary();
        panel
            .child(detail_row(theme, text.provider_label(), provider_summary))
            .child(detail_row(theme, text.messages(), msg_count.to_string()))
            .child(detail_row_mono(
                theme,
                text.session_tokens(),
                token_count(usage.reported_tokens),
            ))
            .when_some(workspace_tokens, |el, total| {
                el.child(detail_row_mono(
                    theme,
                    text.workspace_tokens(),
                    total.to_string(),
                ))
            })
            .child(detail_row_mono(
                theme,
                text.cached_input(),
                token_count(usage.cached_input),
            ))
            .child(detail_row_mono(
                theme,
                text.uncached_input(),
                token_count(usage.uncached_input),
            ))
            .when(usage.unclassified_input != 0, |el| {
                el.child(detail_row_mono(
                    theme,
                    text.unclassified_input(),
                    usage.unclassified_input.to_string(),
                ))
            })
            .when(usage.prediction_requests != 0, |el| {
                el.child(detail_row_mono(
                    theme,
                    text.prediction_tokens(),
                    token_count(usage.prediction_tokens),
                ))
                .child(detail_row_mono(
                    theme,
                    text.prediction_requests(),
                    usage.prediction_requests.to_string(),
                ))
            })
            .child(detail_row(theme, text.reasoning_effort(), reasoning))
            .child(detail_row(theme, text.starting_context(), start_ctx))
    }

    pub fn render_details_popover(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let text = self.settings.language;
        let theme = self.theme();
        let (p, rise) = self.popover_reveal_exit(PopoverExit::Details);
        let travel = self.settings.motion.travel(10.0, 3.0);
        let model = if self.session_model_override.is_some() {
            format!(
                "{} ({})",
                self.effective_model(),
                text.session_override_badge()
            )
        } else {
            self.effective_model().to_owned()
        };
        let ctx_win = self.effective_context_window();
        let used_tokens = self.estimate_chat_tokens();
        let msg_count = self.active_chat().map(|c| c.messages.len()).unwrap_or(0);

        let pct = ctx_win
            .filter(|&w| w > 0)
            .map(|w| ((used_tokens as f32 / w as f32) * 100.0).clamp(0.0, 100.0))
            .unwrap_or(0.0);

        let ctx_label = ctx_win
            .map(|w| format!("{w} {}", text.tokens_unit()))
            .unwrap_or_else(|| text.unavailable().to_string());

        let can_compact = msg_count >= 2 && !self.streaming();
        let hp_close = self.hover_p("det:close", HOVER_ICON, cx);
        let hp_compact = self.hover_p("det:compact", HOVER_CONTROL, cx);

        let details_live = self.details_open;
        div()
            .id("details-popover")
            .when(details_live, |el| el.occlude())
            .absolute()
            .right(px(30.0))
            .top(px(self.popover_anchor_top() - rise * travel))
            .opacity(p)
            .w(px(320.0))
            .max_h(
                px(560.0).min(window.viewport_size().height - px(self.popover_anchor_top() + 12.0)),
            )
            .overflow_y_scroll()
            .rounded(px(7.0))
            .when(theme.contrast, |el| {
                el.border(px(1.5)).border_color(theme.line_strong)
            })
            .bg(theme.surface)
            .p_4()
            .shadow(scale_shadows(&theme.shadow_lg(), p))
            .flex()
            .flex_col()
            .gap_3()
            .when(details_live, |el| {
                el.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            })
            // Header
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pb_2p5()
                    .when(theme.contrast, |el| {
                        el.border_b(px(1.5)).border_color(theme.line)
                    })
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme.fg)
                            .child(text.session_details()),
                    )
                    .child(
                        div()
                            .id("details-close")
                            .hint(text.close_panel(), cx)
                            .cursor_pointer()
                            .flex()
                            .size(px(24.0))
                            .items_center()
                            .justify_center()
                            .rounded(px(6.0))
                            .bg(hover_mix(gpui::rgba(0x00000000), theme.surface_2, hp_close))
                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                this.set_hover("det:close", *hovered, cx);
                            }))
                            .when(details_live, |el| {
                                el.on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        if !this.details_open {
                                            return;
                                        }
                                        this.begin_popover_exit(PopoverExit::Details);
                                        this.details_open = false;
                                        cx.notify();
                                    }),
                                )
                            })
                            .child(Icon::Close.render(
                                px(14.0),
                                hover_mix(theme.muted, theme.fg, hp_close),
                                hp_close,
                            )),
                    ),
            )
            // Rows
            .child(detail_row_mono(theme, text.model(), model))
            .child(detail_row_mono(theme, text.context_window(), ctx_label))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.muted)
                                    .child(text.context_used()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .font_family(FONT_MONO)
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.fg)
                                            .child(format!("{used_tokens} {}", text.tokens_unit())),
                                    )
                                    .when(can_compact, |el| {
                                        el.child(
                                            div()
                                                .id("detail-compact-btn")
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .gap_1()
                                                .px_1p5()
                                                .py(px(2.0))
                                                .rounded(px(5.0))
                                                .when(theme.contrast, |el| {
                                                    el.border(px(1.5)).border_color(hover_mix(
                                                        theme.line,
                                                        theme.accent,
                                                        hp_compact,
                                                    ))
                                                })
                                                .bg(hover_mix(
                                                    theme.bg,
                                                    theme.accent_soft,
                                                    hp_compact,
                                                ))
                                                .font_family(FONT_MONO)
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(theme.accent_ink)
                                                .on_hover(cx.listener(
                                                    |this, hovered: &bool, _, cx| {
                                                        this.set_hover("det:compact", *hovered, cx);
                                                    },
                                                ))
                                                .when(details_live, |el| {
                                                    el.on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            if !this.details_open {
                                                                return;
                                                            }
                                                            this.run_compact(None, cx);
                                                        }),
                                                    )
                                                })
                                                .child(
                                                    svg()
                                                        .path("icons/compact.svg")
                                                        .size(px(11.0))
                                                        .text_color(theme.accent_ink),
                                                )
                                                .child(text.compact_action_btn()),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(8.0))
                            .rounded(px(4.0))
                            .when(theme.contrast, |el| {
                                el.border(px(1.5)).border_color(theme.line)
                            })
                            .bg(theme.bg)
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(relative((pct / 100.0) * ease_glide(p)))
                                    .rounded(px(3.0))
                                    .bg(theme.accent),
                            ),
                    ),
            )
            .map(|panel| self.session_rows(panel, msg_count))
            .child({
                let hp_usage = self.hover_p("det:usage", HOVER_CONTROL, cx);
                div()
                    .id("details-usage-btn")
                    .cursor_pointer()
                    .w_full()
                    .px_2p5()
                    .py_1p5()
                    .rounded(px(6.0))
                    .when(theme.contrast, |el| {
                        el.border(px(1.5)).border_color(hover_mix(
                            theme.line,
                            theme.accent,
                            hp_usage,
                        ))
                    })
                    .bg(hover_mix(theme.bg, theme.accent_soft, hp_usage))
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.accent_ink)
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        this.set_hover("det:usage", *hovered, cx);
                    }))
                    .when(details_live, |el| {
                        el.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                if !this.details_open {
                                    return;
                                }
                                cx.stop_propagation();
                                this.open_usage_modal(cx);
                            }),
                        )
                    })
                    .child(text.usage_open_dashboard())
                    .child(
                        svg()
                            .path("icons/chevron-right.svg")
                            .size(px(12.0))
                            .text_color(theme.accent_ink),
                    )
            })
            // Powered by OSTAVER compact vector wordmark
            .child(
                div()
                    .id("ostaver-details-row")
                    .pt_2p5()
                    .when(theme.contrast, |el| {
                        el.border_t(px(1.5)).border_color(theme.line)
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted)
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _, _, cx| {
                            cx.stop_propagation();
                            crate::theme::open_external_url("https://ostaver.com", cx);
                        }),
                    )
                    .child(text.powered_by())
                    .child(render_ostaver_wordmark(
                        "ostaver-details",
                        theme,
                        true,
                        self.wordmark_clock(),
                        self.hover_p("hdr:ostaver", HOVER_CONTROL, cx),
                        Some(Box::new(cx.listener(|this, hovered: &bool, _, cx| {
                            this.set_hover("hdr:ostaver", *hovered, cx);
                        }))),
                    )),
            )
    }
}

fn detail_row(theme: crate::theme::UtterTheme, label: &str, value: String) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex_none()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.muted)
                .child(label.to_string()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_right()
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg)
                .child(value),
        )
}

fn detail_row_mono(theme: crate::theme::UtterTheme, label: &str, value: String) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex_none()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.muted)
                .child(label.to_string()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_right()
                .font_family(FONT_MONO)
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg)
                .child(value),
        )
}
