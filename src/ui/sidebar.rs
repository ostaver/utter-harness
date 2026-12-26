use crate::app_text::Language;
use crate::assets::FONT_MONO;
use crate::models::Conversation;
use crate::theme::{
    UtterTheme, ease_glide, hover_mix, mix_shadows, radius, spacing, typography, with_alpha,
};
use crate::ui::animations::{HOVER_CARD, HOVER_CONTROL, HOVER_ICON, render_ruled_scrollbar};
use crate::ui::app::UtterApp;
use crate::ui::icons::Icon;
use crate::ui::tooltip::ControlHint;
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

impl UtterApp {
    pub fn render_sidebar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let text = self.settings.language;
        let theme = self.theme();
        let caret = self.caret_on();
        let motion = self.settings.motion;
        let sb_eased = self.sidebar_anim;
        let sidebar_w = px(280.0 * sb_eased);
        let slide_ml = px(-motion.travel(280.0, 32.0) * (1.0 - sb_eased));
        let sr_eased = ease_glide(self.search_anim);
        let search_fp = ease_glide(self.sidebar_search_focus_anim);
        let has_query = !self.search_query.trim().is_empty();
        self.refresh_sidebar_search(cx);
        self.reveal_renaming_row(cx);
        let row_count = self.sidebar_row_count();
        // uniform_list sizes every row like the measured one; never measure the
        // inline rename row.
        let measure_row = usize::from(
            row_count > 1
                && self.renaming_chat_id.as_deref()
                    == Some(self.chats[self.sidebar_chat_index(0)].id.as_str()),
        );
        let chat_scroll_handle = self.sidebar_search.base_handle();
        let chat_scroll_y: f32 = chat_scroll_handle.offset().y.into();
        let chat_max_scroll_y: f32 = f32::from(chat_scroll_handle.max_offset().y).max(0.0);
        let show_chat_scrollbar = row_count > 0 && chat_max_scroll_y > 4.0;
        if !show_chat_scrollbar {
            self.sidebar_search.scrollbar_dragging = false;
        }
        let chat_scrollbar_dragging = self.sidebar_search.scrollbar_dragging;
        let chat_scrollbar_hp = self.hover_p("sb:scrollbar", HOVER_CONTROL, cx);

        let status_label = self
            .active_generation()
            .map_or_else(|| text.status_ready(), |run| run.status.label(text));
        let recent: SharedString = if text == Language::English {
            text.recent().to_uppercase().into()
        } else {
            text.recent().into()
        };

        div()
            .relative()
            .w(sidebar_w)
            .h_full()
            .flex_shrink_0()
            .overflow_hidden()
            .bg(theme.sidebar)
            .when(theme.has_gradient(), |el| {
                el.child(crate::ui::animations::render_chrome_gradient(theme))
            })
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .w(px(280.0))
                    .ml(slide_ml)
                    .h_full()
                    .when(motion.expressive(), |el| el.opacity(sb_eased))
                    .when(!theme.has_gradient(), |el| el.bg(theme.sidebar))
                    // Top bar: Utter logo + Search + Collapse
                    .child(
                        div()
                            .flex()
                            .h(px(56.0))
                            .flex_shrink_0()
                            .items_center()
                            .justify_between()
                            .px_3()
                            .child(
                                div()
                                    .id("brand-logo")
                                    .hint(text.new_chat_hint(), cx)
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap_2p5()
                                    .pl_0p5()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.new_chat(cx);
                                        }),
                                    )
                                    .child(
                                        div()
                                            .size(px(28.0))
                                            .rounded(radius::LOGO)
                                            .when(theme.contrast, |el| {
                                                el.border(px(1.5)).border_color(theme.violet_60())
                                            })
                                            .bg(theme.accent)
                                            .overflow_hidden()
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                svg()
                                                    .path("utter-swirl.svg")
                                                    .size_full()
                                                    .text_color(theme.on_accent),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_baseline()
                                            .text_size(typography::TITLE)
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(theme.fg)
                                            .child("Utter")
                                            .child(div().text_color(theme.accent).child(".")),
                                    ),
                            )
                            .child({
                                let hp_search_tgl =
                                    self.hover_p("sb:search-toggle", HOVER_ICON, cx);
                                let hp_collapse = self.hover_p("sb:collapse", HOVER_ICON, cx);
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .id("search-toggle")
                                            .hint(
                                                if self.search_open {
                                                    text.close_search()
                                                } else {
                                                    text.search_chats()
                                                },
                                                cx,
                                            )
                                            .cursor_pointer()
                                            .flex()
                                            .size(px(32.0))
                                            .items_center()
                                            .justify_center()
                                            .rounded(radius::SM)
                                            .when(self.search_open, |el| {
                                                el.shadow(theme.shadow_sm())
                                            })
                                            .when(theme.contrast, |el| {
                                                el.border(px(1.5)).border_color(
                                                    if self.search_open {
                                                        theme.line_strong
                                                    } else {
                                                        hover_mix(
                                                            gpui::rgba(0x00000000),
                                                            theme.line,
                                                            hp_search_tgl,
                                                        )
                                                    },
                                                )
                                            })
                                            .bg(hover_mix(
                                                if self.search_open {
                                                    theme.surface
                                                } else {
                                                    gpui::rgba(0x00000000)
                                                },
                                                theme.surface_2,
                                                hp_search_tgl,
                                            ))
                                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                                this.set_hover("sb:search-toggle", *hovered, cx);
                                            }))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _, window, cx| {
                                                    this.search_open = !this.search_open;
                                                    if this.search_open {
                                                        let fh = this
                                                            .search_input
                                                            .read(cx)
                                                            .focus_handle
                                                            .clone();
                                                        fh.focus(window, cx);
                                                    } else {
                                                        this.search_query.clear();
                                                        this.search_input
                                                            .update(cx, |ti, cx| ti.clear(cx));
                                                    }
                                                    cx.notify();
                                                }),
                                            )
                                            .child(Icon::Search.render(
                                                px(16.0),
                                                if self.search_open {
                                                    theme.accent_ink
                                                } else {
                                                    hover_mix(theme.muted, theme.fg, hp_search_tgl)
                                                },
                                                hp_search_tgl.max(sr_eased),
                                            )),
                                    )
                                    .child(
                                        div()
                                            .id("collapse-sidebar")
                                            .hint(text.collapse_sidebar(), cx)
                                            .cursor_pointer()
                                            .flex()
                                            .size(px(32.0))
                                            .items_center()
                                            .justify_center()
                                            .rounded(radius::SM)
                                            .when(theme.contrast, |el| {
                                                el.border(px(1.5)).border_color(hover_mix(
                                                    gpui::rgba(0x00000000),
                                                    theme.line,
                                                    hp_collapse,
                                                ))
                                            })
                                            .bg(hover_mix(
                                                gpui::rgba(0x00000000),
                                                theme.surface_2,
                                                hp_collapse,
                                            ))
                                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                                this.set_hover("sb:collapse", *hovered, cx);
                                            }))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    this.sidebar_collapsed = true;
                                                    this.persist();
                                                    cx.notify();
                                                }),
                                            )
                                            .child(Icon::Sidebar.render(
                                                px(17.0),
                                                hover_mix(theme.muted, theme.fg, hp_collapse),
                                                hp_collapse,
                                            )),
                                    )
                            }),
                    )
                    // Smooth animated Search Drawer
                    .when(self.search_anim > 0.01, |el| {
                        let has_q = !self.search_query.is_empty();
                        let hp_clear = self.hover_p("sb:search-clear", HOVER_ICON, cx);
                        let search_view = self.search_input.update(cx, |ti, cx| {
                            ti.render_styled(theme, window, cx, px(28.0), typography::SM, caret)
                                .into_any_element()
                        });
                        el.child(
                            div()
                                .h(px(42.0 * sr_eased))
                                .when(motion.expressive(), |el| el.opacity(sr_eased))
                                .overflow_hidden()
                                .px_3()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .pl_2p5()
                                        .pr_1()
                                        .rounded(radius::MD)
                                        .border(px(theme.border_width()))
                                        .border_color(hover_mix(
                                            theme.hairline(),
                                            theme.accent,
                                            search_fp,
                                        ))
                                        .bg(theme.focus_fill(theme.surface, search_fp))
                                        .child(Icon::Search.render(
                                            px(14.0),
                                            hover_mix(theme.muted, theme.accent_ink, search_fp),
                                            sr_eased.max(search_fp),
                                        ))
                                        .child(div().flex_1().min_w_0().child(search_view))
                                        .when(has_q, |b| {
                                            b.child(
                                                div()
                                                    .id("sidebar-search-clear")
                                                    .hint(text.clear_search(), cx)
                                                    .cursor_pointer()
                                                    .flex()
                                                    .size(px(20.0))
                                                    .flex_shrink_0()
                                                    .items_center()
                                                    .justify_center()
                                                    .rounded(radius::SM)
                                                    .bg(hover_mix(
                                                        gpui::rgba(0x00000000),
                                                        theme.surface_2,
                                                        hp_clear,
                                                    ))
                                                    .on_hover(cx.listener(
                                                        |this, h: &bool, _, cx| {
                                                            this.set_hover(
                                                                "sb:search-clear",
                                                                *h,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.search_query.clear();
                                                            this.search_input
                                                                .update(cx, |ti, cx| ti.clear(cx));
                                                            cx.notify();
                                                        }),
                                                    )
                                                    .child(Icon::Close.render(
                                                        px(11.0),
                                                        hover_mix(theme.muted, theme.fg, hp_clear),
                                                        hp_clear,
                                                    )),
                                            )
                                        }),
                                ),
                        )
                    })
                    // Primary CTA: New chat + tactile Ctrl + K keycaps
                    .child({
                        let hp_new_chat = self.hover_p("sb:new-chat", HOVER_CONTROL, cx);
                        div().px_3().child(
                            div()
                                .id("new-chat-btn")
                                .hint(text.new_chat_hint(), cx)
                                .cursor_pointer()
                                .flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .rounded(radius::MD)
                                .px_4()
                                .py_2p5()
                                .text_size(typography::BODY)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.on_accent)
                                .bg(hover_mix(theme.accent, theme.accent_hover, hp_new_chat))
                                .when(theme.contrast, |el| {
                                    el.border(px(1.5)).border_color(hover_mix(
                                        theme.violet,
                                        theme.accent,
                                        hp_new_chat,
                                    ))
                                })
                                .shadow(mix_shadows(
                                    &theme.shadow_cta(),
                                    &theme.shadow_cta_hover(),
                                    hp_new_chat,
                                ))
                                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                    this.set_hover("sb:new-chat", *hovered, cx);
                                }))
                                .active(|s| s.shadow(theme.shadow_cta_active()))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.new_chat(cx);
                                    }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(Icon::New.render(
                                            px(16.0),
                                            theme.on_accent,
                                            hp_new_chat,
                                        ))
                                        .child(text.new_chat()),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .flex_shrink_0()
                                        .child(kbd_key("Ctrl", theme))
                                        .child(
                                            div()
                                                .font_family(FONT_MONO)
                                                .text_size(typography::MICRO)
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(crate::theme::with_alpha(
                                                    theme.on_accent,
                                                    0.62,
                                                ))
                                                .child("+"),
                                        )
                                        .child(kbd_key("K", theme)),
                                ),
                        )
                    })
                    // Conversation list: virtualized, only visible rows are built.
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .mt_5()
                            .when(!self.chats.is_empty(), |el| {
                                el.child(
                                    div().px_3().child(
                                        div()
                                            .px_2p5()
                                            .pb_2()
                                            .font_family(FONT_MONO)
                                            .text_size(typography::CAPTION)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.muted)
                                            .child(recent),
                                    ),
                                )
                            })
                            .when(row_count == 0, |el| {
                                el.child(
                                    div().px_3().child(
                                        div()
                                            .px_2p5()
                                            .pt_2()
                                            .text_size(typography::SM)
                                            .line_height(typography::LEADING_NORMAL)
                                            .text_color(theme.muted)
                                            .child(if has_query {
                                                text.no_matching_conversations()
                                            } else {
                                                text.no_conversations()
                                            }),
                                    ),
                                )
                            })
                            .child(
                                div()
                                    .id("chat-list-wrap")
                                    .relative()
                                    .flex_1()
                                    .min_h_0()
                                    .w_full()
                                    .flex()
                                    .flex_col()
                                    .when(chat_scrollbar_dragging, |el| {
                                        let entity = cx.entity().downgrade();
                                        el.child(
                                            canvas(
                                                move |_, _, _| {},
                                                move |_, _, window, _| {
                                                    let move_ent = entity.clone();
                                                    window.on_mouse_event(
                                                        move |ev: &MouseMoveEvent, phase, _, cx| {
                                                            if phase != DispatchPhase::Capture {
                                                                return;
                                                            }
                                                            let _ = move_ent.update(cx, |this, cx| {
                                                                if !this
                                                                    .sidebar_search
                                                                    .scrollbar_dragging
                                                                {
                                                                    return;
                                                                }
                                                                if ev.pressed_button
                                                                    != Some(MouseButton::Left)
                                                                {
                                                                    this.sidebar_search
                                                                        .scrollbar_dragging = false;
                                                                    cx.notify();
                                                                    return;
                                                                }
                                                                this.apply_sidebar_scrollbar_drag(
                                                                    ev.position.y.into(),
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
                                                                    if this
                                                                        .sidebar_search
                                                                        .scrollbar_dragging
                                                                    {
                                                                        this.sidebar_search
                                                                            .scrollbar_dragging =
                                                                            false;
                                                                        cx.notify();
                                                                    }
                                                                });
                                                        },
                                                    );
                                                },
                                            )
                                            .absolute()
                                            .size_0(),
                                        )
                                    })
                                    .child(
                                        uniform_list(
                                            "chat-list-scroll",
                                            row_count,
                                            cx.processor(
                                                move |this, rows: Range<usize>, window, cx| {
                                                    rows.map(|row| {
                                                        this.render_chat_row(
                                                            row, theme, caret, window, cx,
                                                        )
                                                    })
                                                    .collect::<Vec<_>>()
                                                },
                                            ),
                                        )
                                        .track_scroll(&self.sidebar_search.scroll)
                                        .with_width_from_item(Some(measure_row))
                                        .flex_1()
                                        .pl_3()
                                        .pr(if show_chat_scrollbar {
                                            spacing::XXL
                                        } else {
                                            spacing::LG
                                        })
                                        .pb_4(),
                                    )
                                    .when(show_chat_scrollbar, |el| {
                                        el.child(
                                            div()
                                                .id("sidebar-chat-scrollbar")
                                                .cursor_pointer()
                                                .absolute()
                                                .top_0()
                                                .bottom_0()
                                                .right(px(2.0))
                                                .w(px(12.0))
                                                .on_hover(cx.listener(
                                                    |this, hovered: &bool, _, cx| {
                                                        this.set_hover(
                                                            "sb:scrollbar",
                                                            *hovered,
                                                            cx,
                                                        );
                                                    },
                                                ))
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(
                                                        |this, ev: &MouseDownEvent, _, cx| {
                                                            cx.stop_propagation();
                                                            this.begin_sidebar_scrollbar_drag(
                                                                ev.position.y.into(),
                                                            );
                                                            cx.notify();
                                                        },
                                                    ),
                                                )
                                                .child(render_ruled_scrollbar(
                                                    theme,
                                                    chat_scroll_y,
                                                    chat_max_scroll_y,
                                                    chat_scrollbar_hp,
                                                    chat_scrollbar_dragging,
                                                )),
                                        )
                                    }),
                            ),
                    )
                    // Sidebar footer: DNA helix, status and theme toggle.
                    .child(
                        div()
                            .mx_3()
                            .flex_shrink_0()
                            .border_t(px(theme.border_width()))
                            .border_color(theme.hairline())
                            .py_3()
                            .px_0p5()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_center()
                                    .gap_2()
                                    .child(self.dna_helix.clone())
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .text_size(typography::CAPTION)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.muted)
                                            .child(status_label),
                                    ),
                            )
                            .child({
                                let hp_settings = self.hover_p("sb:settings", HOVER_ICON, cx);
                                let settings_p = self.settings_ui.modal_progress(
                                    self.settings_open,
                                    std::time::Instant::now(),
                                    motion,
                                );
                                let settings_morph = hp_settings.max(settings_p);
                                let hp_theme = self.hover_p("sb:theme", HOVER_CONTROL, cx);
                                let clear = gpui::rgba(0x00000000);
                                let border_alpha =
                                    0.55 + 0.45 * theme.contrast_factor.clamp(0.0, 1.0);
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .id("sidebar-settings-btn")
                                            .hint(text.settings_hint(), cx)
                                            .cursor_pointer()
                                            .flex()
                                            .size(px(32.0))
                                            .items_center()
                                            .justify_center()
                                            .rounded(radius::SM)
                                            .border(px(theme.border_width()))
                                            .border_color(hover_mix(
                                                hover_mix(
                                                    clear,
                                                    theme.border_strong(),
                                                    hp_settings * border_alpha,
                                                ),
                                                theme.accent,
                                                settings_p,
                                            ))
                                            .bg(hover_mix(
                                                hover_mix(clear, theme.surface_2, hp_settings),
                                                theme.accent_soft,
                                                settings_p,
                                            ))
                                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                                this.set_hover("sb:settings", *hovered, cx);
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
                                    )
                                    .child(
                                        div()
                                            .id("theme-toggle")
                                            .hint(
                                                if self.theme_mode.quick_toggle(self.system_dark)
                                                    == crate::theme::ThemeMode::Light
                                                {
                                                    text.switch_light()
                                                } else {
                                                    text.switch_dark()
                                                },
                                                cx,
                                            )
                                            .cursor_pointer()
                                            .flex()
                                            .size(px(32.0))
                                            .items_center()
                                            .justify_center()
                                            .rounded(radius::SM)
                                            .border(px(theme.border_width()))
                                            .border_color(hover_mix(
                                                clear,
                                                theme.border_strong(),
                                                hp_theme * border_alpha,
                                            ))
                                            .bg(hover_mix(clear, theme.surface_2, hp_theme))
                                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                                this.set_hover("sb:theme", *hovered, cx);
                                            }))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    this.toggle_theme(cx);
                                                }),
                                            )
                                            .child(Icon::Theme.render_scaled(
                                                px(16.0),
                                                1.0 + 0.125 * hp_theme,
                                                hover_mix(theme.muted, theme.fg, hp_theme),
                                                1.0 - theme.dark_factor,
                                            )),
                                    )
                            }),
                    ),
            )
    }

    /// One virtualized conversation row (`row` indexes the visible rows).
    fn render_chat_row(
        &mut self,
        row: usize,
        theme: UtterTheme,
        caret: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chat = &self.chats[self.sidebar_chat_index(row)];
        let id = chat.id.clone();
        let title = chat.title.clone();
        let is_active = self.active_id.as_deref() == Some(id.as_str());
        // Fixed-height slot: the trailing pad replaces the old `gap_1` between rows.
        let slot = div().flex().flex_col().size_full().pb_1();
        if self.renaming_chat_id.as_deref() == Some(id.as_str()) {
            let rename_view = self.rename_input.update(cx, |ti, cx| {
                ti.render_styled(theme, window, cx, px(32.0), typography::MD, caret)
                    .into_any_element()
            });
            return slot
                .child(
                    div()
                        .id(SharedString::from(format!("chat-row-rename-{id}")))
                        .flex()
                        .flex_col()
                        .justify_center()
                        .flex_1()
                        .rounded(radius::SM)
                        .when(theme.contrast, |el| {
                            el.border(px(1.5)).border_color(theme.accent)
                        })
                        .bg(theme.surface)
                        .child(rename_view),
                )
                .into_any_element();
        }
        let id_select = id.clone();
        let id_rename = id.clone();
        let title_rename = title.clone();
        let id_delete = id.clone();
        slot.child({
            let row_hover_key = format!("sb:chat:{}", id);
            let row_hp = self.hover_p(&row_hover_key, HOVER_CARD, cx);
            let rename_hover_key = format!("sb:rename:{}", id);
            let rename_hp = self.hover_p(&rename_hover_key, HOVER_ICON, cx);
            let del_hover_key = format!("sb:del:{}", id);
            let del_hp = self.hover_p(&del_hover_key, HOVER_ICON, cx);
            let row_id = SharedString::from(format!("chat-row-{id}"));
            let rename_id = SharedString::from(format!("chat-rename-{id}"));
            let del_id = SharedString::from(format!("chat-del-{id}"));
            div()
                .id(row_id)
                .relative()
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_between()
                .gap_1()
                .rounded(radius::SM)
                .border(px(theme.border_width()))
                .border_color(if is_active {
                    theme.border_strong()
                } else {
                    hover_mix(gpui::rgba(0x00000000), theme.hairline(), row_hp)
                })
                .bg(hover_mix(
                    if is_active {
                        theme.surface
                    } else {
                        gpui::rgba(0x00000000)
                    },
                    theme.surface,
                    row_hp,
                ))
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    this.set_hover(&row_hover_key, *hovered, cx);
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.select_chat(id_select.clone(), cx);
                    }),
                )
                // The active marker paints inside the fixed-height virtual row.
                .when(is_active, |el| {
                    let (opacity, rest) = self.chrome_selection_reveal();
                    let inset = 6.0 + self.settings.motion.travel(3.0, 0.0) * rest;
                    el.child(
                        div()
                            .absolute()
                            .left(px(4.0))
                            .top(px(inset))
                            .bottom(px(inset))
                            .w(px(3.0))
                            .rounded_full()
                            .bg(with_alpha(theme.accent, 0.62 + 0.38 * opacity)),
                    )
                })
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap_2p5()
                        .pl_3()
                        .py_2()
                        .child(Icon::Chat.render(
                            px(16.0),
                            if is_active {
                                theme.accent_ink
                            } else {
                                theme.muted
                            },
                            row_hp,
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(typography::MD)
                                .font_weight(if is_active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(if is_active { theme.fg } else { theme.muted })
                                .child(title),
                        ),
                )
                .when(is_active || row_hp > 0.05, |el| {
                    el.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_0p5()
                            .pr_1()
                            .flex_shrink_0()
                            .opacity(if is_active {
                                0.85 + 0.15 * row_hp
                            } else {
                                row_hp
                            })
                            .child(
                                div()
                                    .id(rename_id)
                                    .hint(self.settings.language.rename_chat(), cx)
                                    .cursor_pointer()
                                    .flex()
                                    .size(px(26.0))
                                    .items_center()
                                    .justify_center()
                                    .rounded(radius::SM)
                                    .when(theme.contrast, |el| {
                                        el.border(px(1.5)).border_color(hover_mix(
                                            gpui::rgba(0x00000000),
                                            theme.line,
                                            rename_hp,
                                        ))
                                    })
                                    .bg(hover_mix(
                                        gpui::rgba(0x00000000),
                                        theme.surface_2,
                                        rename_hp,
                                    ))
                                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                        this.set_hover(&rename_hover_key, *hovered, cx);
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            if this.start_rename(
                                                id_rename.clone(),
                                                title_rename.clone(),
                                                cx,
                                            ) {
                                                let fh =
                                                    this.rename_input.read(cx).focus_handle.clone();
                                                fh.focus(window, cx);
                                            }
                                        }),
                                    )
                                    .child(Icon::Rename.render(
                                        px(13.5),
                                        hover_mix(theme.muted, theme.fg, rename_hp),
                                        rename_hp,
                                    )),
                            )
                            .child(
                                div()
                                    .id(del_id)
                                    .hint(self.settings.language.delete_chat(), cx)
                                    .cursor_pointer()
                                    .flex()
                                    .size(px(26.0))
                                    .items_center()
                                    .justify_center()
                                    .rounded(radius::SM)
                                    .when(theme.contrast, |el| {
                                        el.border(px(1.5)).border_color(hover_mix(
                                            gpui::rgba(0x00000000),
                                            theme.accent,
                                            del_hp,
                                        ))
                                    })
                                    .bg(hover_mix(
                                        gpui::rgba(0x00000000),
                                        theme.accent_soft,
                                        del_hp,
                                    ))
                                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                        this.set_hover(&del_hover_key, *hovered, cx);
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.delete_chat(&id_delete, cx);
                                        }),
                                    )
                                    .child(Icon::Trash.render(
                                        px(13.5),
                                        hover_mix(theme.muted, theme.accent_ink, del_hp),
                                        del_hp,
                                    )),
                            ),
                    )
                })
        })
        .into_any_element()
    }
}

/// Delay before re-running an unchanged query after the chats changed, so a
/// streaming reply does not restart the search on every token.
const RESEARCH_DELAY: Duration = Duration::from_millis(200);

/// Cached sidebar search results plus the virtual list's scroll position.
/// The filter runs off the UI thread; render only reads `rows`.
#[derive(Default)]
pub struct SidebarSearch {
    pub scroll: UniformListScrollHandle,
    /// Trimmed query the cached hits answer; empty means no results yet.
    query: String,
    /// `chats_rev` the cached hits were computed against.
    searched_rev: u64,
    /// Matching chat ids, in `chats` order.
    hit_ids: Vec<String>,
    /// `hit_ids` resolved to current `chats` indexes as of `rows_rev`.
    rows: Vec<usize>,
    rows_rev: u64,
    /// `(query, generation)` of the running search; results from any other
    /// generation are stale and dropped.
    in_flight: Option<(String, u64)>,
    generation: u64,
    task: Option<Task<()>>,
    /// Rename already scrolled into view, so its input stays mounted.
    rename_shown: Option<String>,
    /// Whether the user is dragging the sidebar chat list scrollbar thumb.
    pub scrollbar_dragging: bool,
    /// Pointer offset from the top edge of the thumb during a drag.
    scrollbar_drag_offset: f32,
}

impl SidebarSearch {
    /// Clones the underlying `ScrollHandle` without holding the `RefCell` borrow.
    pub fn base_handle(&self) -> ScrollHandle {
        self.scroll.0.borrow().base_handle.clone()
    }
}

/// Thumb/track metrics matching `render_ruled_scrollbar` for hit-testing and dragging.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SidebarScrollbarMetrics {
    track_top: f32,
    thumb_h: f32,
    travel: f32,
}

fn sidebar_scrollbar_metrics(oy: f32, h: f32, max_y: f32) -> Option<SidebarScrollbarMetrics> {
    if max_y <= 4.0 || h < 48.0 {
        return None;
    }
    let track_top = oy + 8.0;
    let track_h = (h - 16.0).max(16.0);
    let viewport_ratio = (h / (h + max_y)).clamp(0.08, 0.85);
    let thumb_h = (track_h * viewport_ratio).max(28.0);
    let travel = (track_h - thumb_h).max(1.0);
    Some(SidebarScrollbarMetrics {
        track_top,
        thumb_h,
        travel,
    })
}

impl UtterApp {
    /// Keeps cached results in step with the query and `chats_rev`. Cheap on
    /// a cache hit; never filters on the UI thread.
    fn refresh_sidebar_search(&mut self, cx: &mut Context<Self>) {
        let query = self.search_query.trim();
        let rev = self.chats_rev;
        let s = &mut self.sidebar_search;
        if query.is_empty() {
            if !s.query.is_empty() || s.in_flight.is_some() {
                *s = SidebarSearch {
                    scroll: s.scroll.clone(),
                    generation: s.generation,
                    rename_shown: s.rename_shown.take(),
                    ..Default::default()
                };
            }
            return;
        }
        // Rows from an older query stay visible while a new search runs, so
        // they must track `chats` too.
        if !s.query.is_empty() && s.rows_rev != rev {
            resolve_rows(&self.chats, &s.hit_ids, &mut s.rows);
            s.rows_rev = rev;
        }
        if s.query == query && s.searched_rev == rev {
            // Back to the cached query: a search for another one is obsolete.
            s.in_flight = None;
            s.task = None;
            return;
        }
        if s.in_flight
            .as_ref()
            .is_some_and(|(pending, _)| pending == query)
        {
            // Already searching this query; a chats change is picked up when
            // it lands and the next render finds `searched_rev` behind.
            return;
        }
        let same_query = s.query == query;
        s.generation += 1;
        let generation = s.generation;
        let query = query.to_string();
        s.in_flight = Some((query.clone(), generation));
        let delay = same_query.then_some(RESEARCH_DELAY);
        s.task = Some(cx.spawn(async move |this, cx| {
            if let Some(delay) = delay {
                cx.background_executor().timer(delay).await;
            }
            // Snapshot after the delay so the search sees the newest chats.
            let Ok((chats, rev)) = this.update(cx, |this, _| (this.chats.clone(), this.chats_rev))
            else {
                return;
            };
            let needle = query.clone();
            let (rows, ids) = cx
                .background_spawn(async move {
                    let rows = filter_chats(&chats, &needle);
                    let ids = rows.iter().map(|&i| chats[i].id.clone()).collect();
                    (rows, ids)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let s = &mut this.sidebar_search;
                if s.in_flight.as_ref().map(|(_, g)| *g) != Some(generation) {
                    return;
                }
                s.in_flight = None;
                s.task = None;
                s.query = query;
                s.searched_rev = rev;
                s.hit_ids = ids;
                s.rows = rows;
                s.rows_rev = rev;
                if this.chats_rev != rev {
                    resolve_rows(&this.chats, &s.hit_ids, &mut s.rows);
                    s.rows_rev = this.chats_rev;
                }
                cx.notify();
            });
        }));
    }

    /// Whether the cached hits (possibly from an earlier query, kept visible
    /// until fresh ones land) drive the list instead of all chats.
    fn sidebar_filtered(&self) -> bool {
        !self.search_query.trim().is_empty() && !self.sidebar_search.query.is_empty()
    }

    /// Scrolls a newly started rename (e.g. `/rename` on an off-screen chat)
    /// into view; a virtualized row's input only receives keys while mounted.
    fn reveal_renaming_row(&mut self, cx: &mut Context<Self>) {
        if self.sidebar_search.rename_shown == self.renaming_chat_id {
            return;
        }
        self.sidebar_search.rename_shown = self.renaming_chat_id.clone();
        let Some(id) = self.renaming_chat_id.as_deref() else {
            return;
        };
        if let Some(row) = (0..self.sidebar_row_count())
            .find(|&row| self.chats[self.sidebar_chat_index(row)].id == id)
        {
            self.sidebar_search
                .scroll
                .scroll_to_item(row, ScrollStrategy::Nearest);
        } else if self.sidebar_filtered() {
            // If an active sidebar search hides the chat being renamed, clear
            // the filter so the inline rename editor mounts and receives keys.
            self.search_query.clear();
            self.search_input.update(cx, |ti, cx| ti.clear(cx));
            if let Some(row) = self.chats.iter().position(|c| c.id == id) {
                self.sidebar_search
                    .scroll
                    .scroll_to_item(row, ScrollStrategy::Nearest);
            }
        }
    }

    fn sidebar_row_count(&self) -> usize {
        if self.sidebar_filtered() {
            self.sidebar_search.rows.len()
        } else {
            self.chats.len()
        }
    }

    fn sidebar_chat_index(&self, row: usize) -> usize {
        if self.sidebar_filtered() {
            self.sidebar_search.rows[row]
        } else {
            row
        }
    }

    /// Starts dragging or jumps the sidebar chat list scrollbar to `mouse_y`.
    pub(super) fn begin_sidebar_scrollbar_drag(&mut self, mouse_y: f32) {
        let handle = self.sidebar_search.base_handle();
        let bounds = handle.bounds();
        let max_y: f32 = f32::from(handle.max_offset().y).max(0.0);
        let Some(m) =
            sidebar_scrollbar_metrics(bounds.origin.y.into(), bounds.size.height.into(), max_y)
        else {
            return;
        };
        self.sidebar_search.scrollbar_dragging = true;
        let cur_y: f32 = handle.offset().y.into();
        let cur_frac = (-cur_y / max_y).clamp(0.0, 1.0);
        let thumb_top = m.track_top + cur_frac * m.travel;
        if mouse_y >= thumb_top && mouse_y <= thumb_top + m.thumb_h {
            self.sidebar_search.scrollbar_drag_offset = mouse_y - thumb_top;
        } else {
            self.sidebar_search.scrollbar_drag_offset = m.thumb_h * 0.5;
            self.apply_sidebar_scrollbar_drag(mouse_y);
        }
    }

    /// Updates the sidebar chat list scroll offset while dragging the thumb.
    pub(super) fn apply_sidebar_scrollbar_drag(&mut self, mouse_y: f32) {
        let handle = self.sidebar_search.base_handle();
        let bounds = handle.bounds();
        let max_y: f32 = f32::from(handle.max_offset().y).max(0.0);
        let Some(m) =
            sidebar_scrollbar_metrics(bounds.origin.y.into(), bounds.size.height.into(), max_y)
        else {
            return;
        };
        let frac = ((mouse_y - m.track_top - self.sidebar_search.scrollbar_drag_offset) / m.travel)
            .clamp(0.0, 1.0);
        handle.set_offset(point(px(0.0), px(-frac * max_y)));
    }

    /// Chat that Enter in the search box opens: the first cached hit when it
    /// answers the current query and chats, else a direct scan.
    pub(super) fn sidebar_first_match(&self) -> Option<String> {
        let query = self.search_query.trim();
        let s = &self.sidebar_search;
        if !query.is_empty() && s.query == query && s.searched_rev == self.chats_rev {
            return s.rows.first().map(|&i| self.chats[i].id.clone());
        }
        first_match(&self.chats, query).map(|c| c.id.clone())
    }
}

/// Maps `ids` to their current `chats` indexes (ascending), dropping deleted
/// chats. Reuses `rows` when every index still holds the same id.
fn resolve_rows(chats: &[Arc<Conversation>], ids: &[String], rows: &mut Vec<usize>) {
    if rows.len() == ids.len()
        && rows
            .iter()
            .zip(ids)
            .all(|(&i, id)| chats.get(i).is_some_and(|c| &c.id == id))
    {
        return;
    }
    let index: HashMap<&str, usize> = chats
        .iter()
        .enumerate()
        .map(|(i, c)| (c.id.as_str(), i))
        .collect();
    rows.clear();
    rows.extend(ids.iter().filter_map(|id| index.get(id.as_str()).copied()));
    rows.sort_unstable();
}

/// Indexes of chats whose title or message content contains `query`
/// (Unicode case-insensitive); a blank query matches every chat.
pub fn filter_chats(chats: &[Arc<Conversation>], query: &str) -> Vec<usize> {
    let Some(q) = ChatQuery::new(query) else {
        return (0..chats.len()).collect();
    };
    chats
        .iter()
        .enumerate()
        .filter(|(_, c)| q.matches(c))
        .map(|(i, _)| i)
        .collect()
}

/// First chat [`filter_chats`] would list.
pub fn first_match<'a>(chats: &'a [Arc<Conversation>], query: &str) -> Option<&'a Conversation> {
    match ChatQuery::new(query) {
        None => chats.first(),
        Some(q) => chats.iter().find(|c| q.matches(c)),
    }
    .map(Arc::as_ref)
}

/// Unicode case-insensitive substring matcher, built once per query. The regex
/// path matches without allocating; the oversized-query fallback lowercases text.
pub enum ChatQuery {
    Regex(regex::Regex),
    /// Query too large for the regex size limit: lowercase and scan.
    Lower(String),
}

impl ChatQuery {
    /// `None` for a blank query, which matches every conversation.
    pub fn new(query: &str) -> Option<Self> {
        let q = query.trim();
        if q.is_empty() {
            return None;
        }
        Some(
            match regex::RegexBuilder::new(&regex::escape(q))
                .case_insensitive(true)
                .build()
            {
                Ok(re) => Self::Regex(re),
                Err(_) => Self::Lower(q.to_lowercase()),
            },
        )
    }

    pub fn matches_text(&self, text: &str) -> bool {
        self.is_match(text)
    }

    fn is_match(&self, text: &str) -> bool {
        match self {
            Self::Regex(re) => re.is_match(text),
            Self::Lower(q) => text.to_lowercase().contains(q.as_str()),
        }
    }

    pub fn matches(&self, chat: &Conversation) -> bool {
        if self.is_match(&chat.title) {
            return true;
        }
        if chat.is_unloaded() {
            return crate::storage::conversation_text_matches_on_disk(&chat.id, |t| {
                self.is_match(t)
            });
        }
        chat.messages.iter().any(|m| {
            self.is_match(&m.content)
                || m.thinking.as_deref().is_some_and(|t| self.is_match(t))
                || m.attachments.iter().any(|f| self.is_match(&f.name))
                || m.tool_info.as_ref().is_some_and(|i| {
                    self.is_match(&i.name)
                        || self.is_match(&i.args)
                        || i.summary.as_deref().is_some_and(|s| self.is_match(s))
                })
        })
    }
}

fn kbd_key(label: &str, theme: crate::theme::UtterTheme) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .min_w(px(20.0))
        .h(px(20.0))
        .px_1p5()
        .rounded(radius::XS)
        .when(theme.contrast, |el| {
            el.border_1()
                .border_color(crate::theme::with_alpha(theme.on_accent, 0.34))
        })
        .bg(crate::theme::with_alpha(theme.on_accent, 0.14))
        .shadow(theme.shadow_kbd_key())
        .font_family(FONT_MONO)
        .text_size(typography::MICRO)
        .font_weight(FontWeight::BOLD)
        .text_color(theme.on_accent)
        .child(label.to_string())
}

#[cfg(test)]
mod tests {
    use crate::models::{Conversation, Message, Role};
    use std::sync::Arc;
    use std::time::Instant;

    const LATIN: &[&str] = &[
        "the", "model", "streams", "tokens", "through", "a", "bounded", "channel", "while",
        "harness", "tools", "read", "files", "and", "Rust", "renders", "frames", "quietly",
    ];
    const CYRILLIC: &[&str] = &[
        "Здраво",
        "разговор",
        "порака",
        "пребарување",
        "модел",
        "одговор",
        "Скопје",
        "книга",
        "јазик",
        "ѓавол",
        "љубов",
        "њива",
        "ќерка",
        "џамија",
        "Ѕвезда",
        "и",
    ];

    fn message(role: Role, content: String) -> Message {
        serde_json::from_value(serde_json::json!({
            "id": uuid::Uuid::new_v4().to_string(),
            "role": role,
            "content": content,
        }))
        .unwrap()
    }

    fn chat(title: &str, messages: Vec<Message>) -> Conversation {
        Conversation {
            id: uuid::Uuid::new_v4().to_string(),
            title: title.into(),
            messages,
            created_at: 0,
            updated_at: 0,
            skill: None,
            compaction: None,
            goal: None,
            prediction_usage: Vec::new(),
            unloaded_meta: None,
        }
    }

    /// `chats` conversations x `per_chat` ~400-byte messages of mixed Latin/Cyrillic words.
    fn fixture(chats: usize, per_chat: usize) -> Vec<Arc<Conversation>> {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        (0..chats)
            .map(|c| {
                let messages = (0..per_chat)
                    .map(|m| {
                        let mut text = String::with_capacity(448);
                        while text.len() < 400 {
                            let words = if next(2) == 0 { LATIN } else { CYRILLIC };
                            text.push_str(words[next(words.len())]);
                            text.push(' ');
                        }
                        let role = if m % 2 == 0 {
                            Role::User
                        } else {
                            Role::Assistant
                        };
                        message(role, text)
                    })
                    .collect();
                Arc::new(chat(&format!("Chat {c} разговор"), messages))
            })
            .collect()
    }

    fn old_filter(chats: &[Arc<Conversation>], query: &str) -> Vec<usize> {
        let q = query.trim().to_lowercase();
        chats
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                c.title.to_lowercase().contains(&q)
                    || c.messages
                        .iter()
                        .any(|m| m.content.to_lowercase().contains(&q))
            })
            .map(|(i, _)| i)
            .collect()
    }

    fn small() -> Vec<Arc<Conversation>> {
        vec![
            Arc::new(chat(
                "Rust lifetimes",
                vec![message(Role::User, "borrow checker".into())],
            )),
            Arc::new(chat(
                "Патување",
                vec![
                    message(Role::User, "Каде да одам во ОХРИД?".into()),
                    message(Role::Assistant, "Ѓавато и Ѕвездата на Џамијата".into()),
                ],
            )),
            Arc::new(chat(
                "Groceries",
                vec![message(Role::User, "milk, BREAD".into())],
            )),
        ]
    }

    #[test]
    fn sidebar_search_ignores_latin_case_and_surrounding_space() {
        let chats = small();
        assert_eq!(super::filter_chats(&chats, "  RUST  "), vec![0]);
        assert_eq!(super::filter_chats(&chats, "bread"), vec![2]);
        assert_eq!(super::filter_chats(&chats, "Borrow Checker"), vec![0]);
    }

    #[test]
    fn sidebar_search_folds_macedonian_cyrillic_case() {
        let chats = small();
        assert_eq!(super::filter_chats(&chats, "охрид"), vec![1]);
        assert_eq!(super::filter_chats(&chats, "ПАТУВАЊЕ"), vec![1]);
        // Macedonian-specific letters Ѓ Ѕ Џ fold both ways.
        assert_eq!(super::filter_chats(&chats, "ѓавато"), vec![1]);
        assert_eq!(super::filter_chats(&chats, "ЅВЕЗДАТА НА ЏАМИЈАТА"), vec![1]);
        assert!(super::filter_chats(&chats, "охридско").is_empty());
    }

    #[test]
    fn sidebar_search_matches_title_or_content_and_blank_lists_all() {
        let chats = small();
        // Title-only and content-only hits, in `chats` order.
        assert_eq!(super::filter_chats(&chats, "groceries"), vec![2]);
        assert_eq!(super::filter_chats(&chats, "milk"), vec![2]);
        assert_eq!(super::filter_chats(&chats, "r"), vec![0, 2]);
        assert_eq!(super::filter_chats(&chats, "   "), vec![0, 1, 2]);
        // Regex metacharacters are literal.
        assert!(super::filter_chats(&chats, "mil.").is_empty());
        assert_eq!(super::filter_chats(&chats, "milk, "), vec![2]);
        assert_eq!(
            super::first_match(&chats, "ОХРИД").map(|c| c.title.as_str()),
            Some("Патување")
        );
        assert_eq!(
            super::first_match(&chats, "").map(|c| c.title.as_str()),
            Some("Rust lifetimes")
        );
        assert!(super::first_match(&chats, "nothing").is_none());
    }

    #[test]
    fn sidebar_search_rows_follow_chats_after_insert_and_delete() {
        let mut chats = small();
        let ids: Vec<String> = [0, 2].iter().map(|&i| chats[i].id.clone()).collect();
        let mut rows = vec![0, 2];
        chats.insert(0, Arc::new(chat("New", Vec::new())));
        super::resolve_rows(&chats, &ids, &mut rows);
        assert_eq!(rows, vec![1, 3]);
        chats.remove(1);
        super::resolve_rows(&chats, &ids, &mut rows);
        assert_eq!(rows, vec![2]);
    }

    #[test]
    fn sidebar_scrollbar_metrics_hide_when_not_needed() {
        assert!(super::sidebar_scrollbar_metrics(100.0, 400.0, 0.0).is_none());
        assert!(super::sidebar_scrollbar_metrics(100.0, 400.0, 4.0).is_none());
        assert!(super::sidebar_scrollbar_metrics(100.0, 47.0, 120.0).is_none());
        let m = super::sidebar_scrollbar_metrics(100.0, 400.0, 400.0).unwrap();
        assert_eq!(m.track_top, 108.0);
        assert!((m.thumb_h - 192.0).abs() < 0.01);
        assert!((m.travel - 192.0).abs() < 0.01);
        // Very tall list clamps thumb height to its minimum.
        let tiny = super::sidebar_scrollbar_metrics(0.0, 200.0, 10_000.0).unwrap();
        assert!((tiny.thumb_h - 28.0).abs() < 0.01);
    }

    #[test]
    #[ignore]
    fn perf_sidebar_search() {
        let chats = fixture(2_000, 50);
        for query in ["zzqx", "ЏАМИЈА ЅВЕЗДА", "chat 1999"] {
            let start = Instant::now();
            let hits = old_filter(&chats, query).len();
            println!(
                "perf_sidebar_search: old filter {query:?} hits={hits} {:?}",
                start.elapsed()
            );
            let start = Instant::now();
            let mut rows = super::filter_chats(&chats, query);
            let new_hits = rows.len();
            println!(
                "perf_sidebar_search: new filter {query:?} hits={new_hits} {:?}",
                start.elapsed()
            );
            // Per-frame cost while a reply streams: re-validate cached rows.
            let ids: Vec<String> = rows.iter().map(|&i| chats[i].id.clone()).collect();
            let start = Instant::now();
            super::resolve_rows(&chats, &ids, &mut rows);
            println!(
                "perf_sidebar_search: cached rows check {query:?} {:?}",
                start.elapsed()
            );
        }
    }
}
