use crate::app_text::Language;
use crate::assets::FONT_MONO;
use crate::models::SuggestionKind;
use crate::theme::{ease_crossfade, hover_mix, mix_shadows, with_alpha};
use crate::ui::animations::{HOVER_CONTROL, HOVER_ICON, MotionCue};
use crate::ui::app::{CompletionOverrides, ToastAction, UtterApp};
use crate::ui::book_cache::{BookReadiness, IndexVersion};
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::time::Instant;

fn modal_scrim(overlay: Rgba, progress: f32) -> Hsla {
    with_alpha(overlay, overlay.a * (0.60 + 0.40 * progress))
}

impl UtterApp {
    fn activate_toast_action(&mut self, cx: &mut Context<Self>) {
        let Some(action) = self
            .toast
            .as_mut()
            .and_then(|toast| toast.take_action(Instant::now()))
        else {
            return;
        };
        self.toast = None;
        cx.notify();
        match action {
            ToastAction::UndoDelete(chat, pos) => self.undo_delete(chat, pos, cx),
            ToastAction::OpenFolder(folder) => {
                #[cfg(not(windows))]
                let task = self.rt.spawn_blocking(move || open::that(folder));
                cx.spawn(async move |this, cx| {
                    #[cfg(windows)]
                    let result = crate::theme::open_export_folder(folder).await;
                    #[cfg(not(windows))]
                    let result = task
                        .await
                        .unwrap_or_else(|err| Err(std::io::Error::other(err)));
                    if let Err(err) = result {
                        let _ = this.update(cx, |this, cx| {
                            let text = this.settings.language;
                            let message = if err.kind() == std::io::ErrorKind::PermissionDenied {
                                text.export_folder_denied().to_string()
                            } else {
                                text.toast_open_folder_failed(&err.to_string())
                            };
                            this.show_toast(message, None, cx);
                        });
                    }
                })
                .detach();
            }
        }
    }

    pub fn render_toast(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let text = self.settings.language;
        let theme = self.theme();
        let Some(toast) = &self.toast else {
            return div();
        };
        let label = toast.action.as_ref().map(|action| match action {
            ToastAction::UndoDelete(..) => text.toast_undo(),
            ToastAction::OpenFolder(_) => text.open_export_folder(),
        });
        let message = toast.message.clone();
        let now = Instant::now();
        let motion = self.settings.motion;
        let (enter, rise) = toast
            .clock
            .entrance_age(now)
            .map_or((1.0, 0.0), |age| motion.reveal(MotionCue::ToastIn, age));
        let exit = if motion.animated() {
            let remaining = toast.clock.remaining(now).as_secs_f32();
            let fraction = (remaining / motion.duration(MotionCue::ToastOut)).clamp(0.0, 1.0);
            if motion.expressive() {
                ease_crossfade(fraction)
            } else {
                fraction
            }
        } else {
            1.0
        };
        let travel = rise * motion.travel(10.0, 3.0) + (1.0 - exit) * motion.travel(6.0, 0.0);
        // The toast is anchored inside the main stage, which already starts
        // below the folder tab strip.
        let top_y = if self.thread_find_open { 112.0 } else { 68.0 };
        let hp_close = self.hover_p("toast:close", HOVER_ICON, cx);

        div()
            .absolute()
            .top(px(top_y - travel))
            .opacity(enter.min(exit))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                div()
                    .id("toast-card")
                    .occlude()
                    .max_w(px(540.0))
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .pl_4()
                    .pr_2p5()
                    .py_2p5()
                    .rounded(px(7.0))
                    .when(theme.contrast, |el| {
                        el.border(px(1.5)).border_color(theme.line_strong)
                    })
                    .bg(theme.surface)
                    .shadow(theme.shadow_lg())
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg)
                    .on_hover(cx.listener(|this, hovered: &bool, window, cx| {
                        if let Some(toast) = &mut this.toast
                            && toast.clock.set_hovered(
                                *hovered && window.is_window_active() && window.is_visible(),
                                Instant::now(),
                            )
                        {
                            cx.notify();
                        }
                    }))
                    .child(message)
                    .when_some(label, |el, label| {
                        let hp = self.hover_p("toast:action", HOVER_CONTROL, cx);
                        el.child(
                            div()
                                .id("toast-action-btn")
                                .cursor_pointer()
                                .px_2p5()
                                .py_1()
                                .rounded(px(6.0))
                                .when(theme.contrast, |el| {
                                    el.border(px(1.5)).border_color(theme.violet)
                                })
                                .bg(hover_mix(theme.accent, theme.accent_hover, hp))
                                .shadow(mix_shadows(
                                    &theme.shadow_cta(),
                                    &theme.shadow_cta_hover(),
                                    hp,
                                ))
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.cloud)
                                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                    this.set_hover("toast:action", *hovered, cx);
                                }))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| this.activate_toast_action(cx)),
                                )
                                .child(label),
                        )
                    })
                    .child(
                        div()
                            .id("toast-dismiss")
                            .cursor_pointer()
                            .flex()
                            .size(px(20.0))
                            .items_center()
                            .justify_center()
                            .rounded(px(5.0))
                            .bg(hover_mix(gpui::rgba(0x00000000), theme.surface_2, hp_close))
                            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                this.set_hover("toast:close", *h, cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.toast = None;
                                    cx.notify();
                                }),
                            )
                            .child(
                                svg()
                                    .path("icons/close.svg")
                                    .size(px(11.5))
                                    .text_color(hover_mix(theme.muted, theme.fg, hp_close)),
                            ),
                    ),
            )
    }

    fn submit_book_chapter(
        &mut self,
        displayed: &IndexVersion,
        prompt: &str,
        cx: &mut Context<Self>,
    ) {
        if self.is_current_book_index(displayed, cx)
            && self.submit_prompt(prompt.to_owned(), CompletionOverrides::default(), cx)
        {
            self.book_index_open = false;
            self.book_search_query.clear();
            self.book_search_input.update(cx, |ti, cx| ti.clear(cx));
        }
    }

    pub fn render_book_index_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let text = self.settings.language;
        let theme = self.theme();
        let caret = self.caret_on();
        let (p, rise) = self.popover_reveal();
        let travel = self.settings.motion.travel(14.0, 4.0);
        let readiness = self.book_readiness(cx);
        let status = readiness.status(text);
        let version = readiness.version();
        let ready = version.is_some();
        let books = readiness.books();
        let can_submit = ready && self.can_submit();

        let search_focused = self
            .book_search_input
            .read(cx)
            .focus_handle
            .is_focused(window);
        let search_view = ready.then(|| {
            self.book_search_input.update(cx, |ti, cx| {
                ti.render_styled(theme, window, cx, px(30.0), px(12.0), caret)
                    .into_any_element()
            })
        });

        let total_pages: usize = books.iter().map(|b| b.total_pages).sum();
        let total_chars: usize = books.iter().map(|b| b.total_chars).sum();
        let full_context = total_chars <= 720_000;
        let multi_book = books.len() > 1;
        let context_label = if full_context {
            text.book_index_full_context()
        } else {
            text.book_index_hybrid_context()
        };
        let context_label: SharedString = if text == Language::English {
            context_label.to_uppercase().into()
        } else {
            context_label.into()
        };
        let title = books
            .first()
            .map(|b| b.title.clone())
            .unwrap_or_else(|| text.book_index_btn().to_string());
        let hp_close = self.hover_p("bi:close", HOVER_ICON, cx);
        let hp_search_clear = self.hover_p("bi:search-clear", HOVER_ICON, cx);
        let retry_hp = self.hover_p("bi:index-retry", HOVER_CONTROL, cx);

        let chapter_query = crate::ui::sidebar::ChatQuery::new(&self.book_search_query);
        let mut rows: Vec<(String, String, usize, usize, Vec<String>)> = Vec::new();
        for b in books.iter() {
            for ch in &b.chapters {
                let matched = match chapter_query.as_ref() {
                    None => true,
                    Some(query) => {
                        query.matches_text(&ch.title)
                            || query.matches_text(&ch.digest)
                            || ch.key_topics.iter().any(|t| query.matches_text(t))
                            || query.matches_text(&format!("p.{}", ch.start_page))
                    }
                };
                if matched {
                    rows.push((
                        b.title.clone(),
                        ch.title.clone(),
                        ch.start_page,
                        ch.end_page,
                        ch.key_topics.clone(),
                    ));
                }
            }
        }

        div()
            .id("book-index-backdrop")
            .absolute()
            .top(px(crate::ui::titlebar::TITLEBAR_HEIGHT))
            .left_0()
            .right_0()
            .bottom_0()
            .occlude()
            .bg(modal_scrim(theme.overlay, p))
            .flex()
            .items_center()
            .justify_center()
            .p_5()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.book_index_open = false;
                    this.book_search_query.clear();
                    this.book_search_input.update(cx, |ti, cx| ti.clear(cx));
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("book-index-card")
                    .mt(px(rise * travel))
                    .opacity(0.85 + 0.15 * p)
                    .w((window.viewport_size().width - px(40.0)).min(px(672.0)))
                    .max_h(
                        (window.viewport_size().height
                            - px(crate::ui::titlebar::TITLEBAR_HEIGHT + 40.0))
                        .max(px(280.0))
                        .min(px(620.0)),
                    )
                    .rounded(px(7.0))
                    .when(theme.contrast, |el| {
                        el.border(px(1.5)).border_color(theme.line_strong)
                    })
                    .bg(theme.surface)
                    .shadow(theme.shadow_lg())
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    // Header
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .justify_between()
                            .gap_3()
                            .px_5()
                            .py_4()
                            .when(theme.contrast, |el| {
                                el.border_b(px(1.5)).border_color(theme.line)
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        div()
                                            .flex()
                                            .size(px(36.0))
                                            .flex_shrink_0()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(7.0))
                                            .when(theme.contrast, |el| {
                                                el.border(px(1.5)).border_color(theme.violet)
                                            })
                                            .bg(theme.accent)
                                            .child(
                                                svg()
                                                    .path("icons/book-open.svg")
                                                    .size(px(17.0))
                                                    .text_color(theme.cloud),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .gap_0p5()
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .child(
                                                        div()
                                                            .min_w_0()
                                                            .truncate()
                                                            .text_size(px(15.0))
                                                            .font_weight(FontWeight::BOLD)
                                                            .text_color(theme.fg)
                                                            .child(title),
                                                    )
                                                    .when(ready, |row| {
                                                        row.child(
                                                            div()
                                                                .flex_none()
                                                                .px_2()
                                                                .py(px(2.0))
                                                                .rounded(px(5.0))
                                                                .when(theme.contrast, |el| {
                                                                    el.border_1().border_color(
                                                                        theme.accent_soft_border(),
                                                                    )
                                                                })
                                                                .bg(theme.accent_soft)
                                                                .font_family(FONT_MONO)
                                                                .text_size(px(10.0))
                                                                .font_weight(FontWeight::BOLD)
                                                                .text_color(theme.accent_ink)
                                                                .child(context_label),
                                                        )
                                                    }),
                                            )
                                            .when(ready, |header| {
                                                header.child(
                                                    div()
                                                        .text_size(px(12.0))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(theme.muted)
                                                        .child(text.book_index_meta(
                                                            total_pages,
                                                            total_chars,
                                                        )),
                                                )
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .id("book-index-close")
                                    .flex_none()
                                    .cursor_pointer()
                                    .flex()
                                    .size(px(28.0))
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(6.0))
                                    .bg(hover_mix(
                                        gpui::rgba(0x00000000),
                                        theme.surface_2,
                                        hp_close,
                                    ))
                                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                        this.set_hover("bi:close", *hovered, cx);
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.book_index_open = false;
                                            this.book_search_query.clear();
                                            this.book_search_input
                                                .update(cx, |ti, cx| ti.clear(cx));
                                            cx.notify();
                                        }),
                                    )
                                    .child(
                                        svg()
                                            .path("icons/close.svg")
                                            .size(px(15.0))
                                            .text_color(hover_mix(theme.muted, theme.fg, hp_close)),
                                    ),
                            ),
                    )
                    .children(
                        self.render_attachment_progress("bi:attachment-cancel", cx)
                            .map(|progress| div().px_5().pt_2().child(progress)),
                    )
                    .when_some(status, |card, status| {
                        card.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .px_5()
                                .py_3p5()
                                .text_size(px(12.5))
                                .text_color(theme.muted)
                                .child(status)
                                .when(matches!(readiness, BookReadiness::Failed), |row| {
                                    row.child(
                                        div()
                                            .id("book-index-retry")
                                            .flex_none()
                                            .cursor_pointer()
                                            .rounded(px(6.0))
                                            .px_2p5()
                                            .py_1()
                                            .bg(hover_mix(
                                                theme.surface_2,
                                                theme.accent_soft,
                                                retry_hp,
                                            ))
                                            .text_color(theme.accent_ink)
                                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                                this.set_hover("bi:index-retry", *hovered, cx);
                                            }))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.retry_book_index(cx)
                                            }))
                                            .child(text.book_index_retry()),
                                    )
                                }),
                        )
                    })
                    // Search
                    .when_some(search_view, |card, search_view| {
                        card.child(
                            div()
                                .px_5()
                                .py_2p5()
                                .when(theme.contrast, |el| {
                                    el.border_b(px(1.5)).border_color(theme.line)
                                })
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1p5()
                                        .pl_2p5()
                                        .pr_1()
                                        .rounded(px(7.0))
                                        .when(theme.contrast, |el| {
                                            el.border(px(1.5)).border_color(if search_focused {
                                                theme.accent
                                            } else {
                                                theme.line
                                            })
                                        })
                                        .bg(theme.focus_fill(
                                            theme.bg,
                                            if search_focused { 1.0 } else { 0.0 },
                                        ))
                                        .child(
                                            svg()
                                                .path("icons/search.svg")
                                                .size(px(14.0))
                                                .flex_shrink_0()
                                                .text_color(theme.muted),
                                        )
                                        .child(div().flex_1().min_w_0().child(search_view))
                                        .when(!self.book_search_query.trim().is_empty(), |b| {
                                            b.child(
                                                div()
                                                    .id("book-search-clear")
                                                    .cursor_pointer()
                                                    .flex()
                                                    .size(px(22.0))
                                                    .flex_shrink_0()
                                                    .items_center()
                                                    .justify_center()
                                                    .rounded(px(5.0))
                                                    .bg(hover_mix(
                                                        gpui::rgba(0x00000000),
                                                        theme.surface_2,
                                                        hp_search_clear,
                                                    ))
                                                    .on_hover(cx.listener(
                                                        |this, h: &bool, _, cx| {
                                                            this.set_hover(
                                                                "bi:search-clear",
                                                                *h,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.book_search_query.clear();
                                                            this.book_search_input
                                                                .update(cx, |ti, cx| ti.clear(cx));
                                                            cx.notify();
                                                        }),
                                                    )
                                                    .child(
                                                        svg()
                                                            .path("icons/close.svg")
                                                            .size(px(12.0))
                                                            .text_color(hover_mix(
                                                                theme.muted,
                                                                theme.fg,
                                                                hp_search_clear,
                                                            )),
                                                    ),
                                            )
                                        }),
                                ),
                        )
                    })
                    // Chapter list
                    .when_some(version, |card, version| {
                        card.child(
                            div()
                                .id("book-index-list")
                                .flex_1()
                                .overflow_y_scroll()
                                .px_5()
                                .py_3p5()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .when(rows.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .py_6()
                                            .text_center()
                                            .text_size(px(12.5))
                                            .text_color(theme.muted)
                                            .child(text.book_index_no_matches()),
                                    )
                                })
                                .children(rows.into_iter().enumerate().map(
                                    |(i, (book_title, ch_title, start_p, end_p, topics))| {
                                        let study_version = version.clone();
                                        let quiz_version = version.clone();
                                        let study_prompt = Language::English
                                            .book_study_prompt(&ch_title, start_p, end_p);
                                        let quiz_prompt = Language::English
                                            .book_quiz_prompt(&ch_title, start_p, end_p);
                                        let row_key = format!("bi:row:{i}");
                                        let study_key = format!("bi:study:{i}");
                                        let quiz_key = format!("bi:quiz:{i}");
                                        let row_hp = self.hover_p(&row_key, HOVER_CONTROL, cx);
                                        let study_hp = self.hover_p(&study_key, HOVER_CONTROL, cx);
                                        let quiz_hp = self.hover_p(&quiz_key, HOVER_CONTROL, cx);

                                        div()
                                            .id(("bi-row", i))
                                            .rounded(px(6.0))
                                            .when(theme.contrast, |el| {
                                                el.border(px(1.5)).border_color(hover_mix(
                                                    theme.line,
                                                    theme.accent,
                                                    row_hp,
                                                ))
                                            })
                                            .bg(hover_mix(theme.surface, theme.surface_2, row_hp))
                                            .on_hover(cx.listener(
                                                move |this, hovered: &bool, _, cx| {
                                                    this.set_hover(&row_key, *hovered, cx);
                                                },
                                            ))
                                            .px_3()
                                            .py_2p5()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap_3()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .gap_1()
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap_2()
                                                            .when(multi_book, |el| {
                                                                el.child(
                                                                    div()
                                                                        .flex_none()
                                                                        .max_w(px(120.0))
                                                                        .truncate()
                                                                        .px_1p5()
                                                                        .py(px(1.0))
                                                                        .rounded(px(4.0))
                                                                        .bg(theme.accent_soft)
                                                                        .text_size(px(10.0))
                                                                        .font_weight(
                                                                            FontWeight::SEMIBOLD,
                                                                        )
                                                                        .text_color(
                                                                            theme.accent_ink,
                                                                        )
                                                                        .child(book_title),
                                                                )
                                                            })
                                                            .child(
                                                                div()
                                                                    .min_w_0()
                                                                    .truncate()
                                                                    .text_size(px(12.5))
                                                                    .font_weight(FontWeight::BOLD)
                                                                    .text_color(theme.fg)
                                                                    .child(ch_title),
                                                            )
                                                            .child(
                                                                div()
                                                                    .flex_none()
                                                                    .font_family(FONT_MONO)
                                                                    .text_size(px(10.5))
                                                                    .text_color(theme.muted)
                                                                    .child(text.page_range(
                                                                        start_p, end_p,
                                                                    )),
                                                            ),
                                                    )
                                                    .when(!topics.is_empty(), |el| {
                                                        el.child(
                                                            div()
                                                                .flex()
                                                                .flex_wrap()
                                                                .gap_1()
                                                                .children(topics.into_iter().map(
                                                                    |t| {
                                                                        div()
                                                                        .px_1p5()
                                                                        .py(px(1.5))
                                                                        .rounded(px(4.0))
                                                                        .when(
                                                                            theme.contrast,
                                                                            |el| {
                                                                                el.border_1()
                                                                                    .border_color(
                                                                                        theme.line,
                                                                                    )
                                                                            },
                                                                        )
                                                                        .bg(theme.bg)
                                                                        .text_size(px(10.5))
                                                                        .font_weight(
                                                                            FontWeight::SEMIBOLD,
                                                                        )
                                                                        .text_color(theme.muted)
                                                                        .child(t)
                                                                    },
                                                                )),
                                                        )
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_1p5()
                                                    .flex_shrink_0()
                                                    .child(
                                                        div()
                                                            .id(("ch-study", i))
                                                            .when(can_submit, |el| {
                                                                el.cursor_pointer()
                                                            })
                                                            .when(!can_submit, |el| {
                                                                el.opacity(0.45)
                                                            })
                                                            .px_2p5()
                                                            .py_1()
                                                            .rounded(px(6.0))
                                                            .when(theme.contrast, |el| {
                                                                el.border(px(1.5))
                                                                    .border_color(theme.violet)
                                                            })
                                                            .bg(hover_mix(
                                                                theme.accent,
                                                                theme.accent_hover,
                                                                study_hp,
                                                            ))
                                                            .shadow(mix_shadows(
                                                                &theme.shadow_cta(),
                                                                &theme.shadow_cta_hover(),
                                                                study_hp,
                                                            ))
                                                            .text_size(px(11.0))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(theme.cloud)
                                                            .when(can_submit, |el| {
                                                                el.on_hover(cx.listener(
                                                                move |this, hovered: &bool, _, cx| {
                                                                    this.set_hover(
                                                                        &study_key, *hovered, cx,
                                                                    );
                                                                },
                                                            ))
                                                            .on_mouse_down(
                                                                MouseButton::Left,
                                                                cx.listener(move |this, _, _, cx| {
                                                                    this.submit_book_chapter(
                                                                        &study_version,
                                                                        &study_prompt,
                                                                        cx,
                                                                    );
                                                                }),
                                                            )
                                                            })
                                                            .child(text.book_index_study()),
                                                    )
                                                    .child(
                                                        div()
                                                            .id(("ch-quiz", i))
                                                            .when(can_submit, |el| {
                                                                el.cursor_pointer()
                                                            })
                                                            .when(!can_submit, |el| {
                                                                el.opacity(0.45)
                                                            })
                                                            .px_2p5()
                                                            .py_1()
                                                            .rounded(px(6.0))
                                                            .when(theme.contrast, |el| {
                                                                el.border(px(1.5)).border_color(
                                                                    hover_mix(
                                                                        theme.line_strong,
                                                                        theme.accent,
                                                                        quiz_hp,
                                                                    ),
                                                                )
                                                            })
                                                            .bg(hover_mix(
                                                                theme.bg,
                                                                theme.surface_2,
                                                                quiz_hp,
                                                            ))
                                                            .text_size(px(11.0))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(theme.fg)
                                                            .when(can_submit, |el| {
                                                                el.on_hover(cx.listener(
                                                                move |this, hovered: &bool, _, cx| {
                                                                    this.set_hover(
                                                                        &quiz_key, *hovered, cx,
                                                                    );
                                                                },
                                                            ))
                                                            .on_mouse_down(
                                                                MouseButton::Left,
                                                                cx.listener(move |this, _, _, cx| {
                                                                    this.submit_book_chapter(
                                                                        &quiz_version,
                                                                        &quiz_prompt,
                                                                        cx,
                                                                    );
                                                                }),
                                                            )
                                                            })
                                                            .child(text.book_index_quiz()),
                                                    ),
                                            )
                                    },
                                )),
                        )
                    }),
            )
    }

    pub fn render_import_modal(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let text = self.settings.language;
        let theme = self.theme();
        let (p, _) = self.popover_reveal();
        let Some(conflicts) = self
            .pending_import
            .as_ref()
            .map(|pending| pending.conflicts)
        else {
            return div().into_any_element();
        };
        let description = text.import_conflict_description(conflicts);
        let hp_cancel = self.hover_p("import:cancel", HOVER_CONTROL, cx);
        let hp_keep = self.hover_p("import:keep", HOVER_CONTROL, cx);
        let hp_replace = self.hover_p("import:replace", HOVER_CONTROL, cx);

        div()
            .id("import-modal-backdrop")
            .absolute()
            .top(px(crate::ui::titlebar::TITLEBAR_HEIGHT))
            .left_0()
            .right_0()
            .bottom_0()
            .occlude()
            .bg(modal_scrim(theme.overlay, p))
            .flex()
            .items_center()
            .justify_center()
            .p_5()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.pending_import = None;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("import-modal-card")
                    .w(px(460.0))
                    .max_w(relative(0.92))
                    .max_h(relative(0.88))
                    .overflow_y_scroll()
                    .rounded(px(7.0))
                    .when(theme.contrast, |el| {
                        el.border(px(1.5)).border_color(theme.line_strong)
                    })
                    .bg(theme.surface)
                    .p_5()
                    .shadow(theme.shadow_lg())
                    .flex()
                    .flex_col()
                    .gap_4()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .text_size(px(16.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme.fg)
                            .child(text.import_conflict_title()),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .line_height(relative(1.6))
                            .text_color(theme.muted)
                            .child(description),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                div()
                                    .id("import-modal-cancel")
                                    .cursor_pointer()
                                    .px_3()
                                    .py_1p5()
                                    .rounded(px(7.0))
                                    .when(theme.contrast, |el| {
                                        el.border(px(1.5)).border_color(theme.line)
                                    })
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hover_mix(theme.muted, theme.fg, hp_cancel))
                                    .bg(hover_mix(theme.surface, theme.surface_2, hp_cancel))
                                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                        this.set_hover("import:cancel", *hovered, cx);
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.pending_import = None;
                                            cx.notify();
                                        }),
                                    )
                                    .child(text.cancel()),
                            )
                            .child(
                                div()
                                    .id("import-modal-keep")
                                    .cursor_pointer()
                                    .px_3()
                                    .py_1p5()
                                    .rounded(px(7.0))
                                    .when(theme.contrast, |el| {
                                        el.border(px(1.5)).border_color(theme.line_strong)
                                    })
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg)
                                    .bg(hover_mix(theme.bg, theme.surface_2, hp_keep))
                                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                        this.set_hover("import:keep", *hovered, cx);
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.apply_pending_import(false, cx);
                                        }),
                                    )
                                    .child(text.import_keep_newer()),
                            )
                            .child(
                                div()
                                    .id("import-modal-replace")
                                    .cursor_pointer()
                                    .px_3p5()
                                    .py_1p5()
                                    .rounded(px(7.0))
                                    .when(theme.contrast, |el| {
                                        el.border(px(1.5)).border_color(theme.violet)
                                    })
                                    .bg(hover_mix(theme.accent, theme.accent_hover, hp_replace))
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.cloud)
                                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                        this.set_hover("import:replace", *hovered, cx);
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.apply_pending_import(true, cx);
                                        }),
                                    )
                                    .child(text.import_replace_all()),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub fn render_suggestion_modal(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let text = self.settings.language;
        let theme = self.theme();
        let (p, _) = self.popover_reveal();
        let Some((_, sug)) = self.suggestion_modal.clone() else {
            return div().into_any_element();
        };
        let abl_model = self.env.effective_abl_model(&self.settings).to_string();
        let formatted = text.format_response_suggestion(&sug, Some(&abl_model));
        let kind = sug.kind;
        let eyebrow = match kind {
            SuggestionKind::Abliterated => text.abliterated_eyebrow(),
        };
        let eyebrow: SharedString = if text == Language::English {
            eyebrow.to_uppercase().into()
        } else {
            eyebrow.into()
        };
        let hp_close = self.hover_p("sug:close", HOVER_ICON, cx);
        let hp_dismiss = self.hover_p("sug:dismiss", HOVER_CONTROL, cx);
        let hp_once = self.hover_p("sug:once", HOVER_CONTROL, cx);
        let hp_primary = self.hover_p("sug:primary", HOVER_CONTROL, cx);

        div()
            .id("suggestion-modal-backdrop")
            .absolute()
            .top(px(crate::ui::titlebar::TITLEBAR_HEIGHT))
            .left_0()
            .right_0()
            .bottom_0()
            .occlude()
            .bg(modal_scrim(theme.overlay, p))
            .flex()
            .items_center()
            .justify_center()
            .p_5()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.suggestion_modal = None;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("suggestion-modal-card")
                    .w(px(432.0))
                    .max_w(relative(0.92))
                    .max_h(relative(0.88))
                    .overflow_y_scroll()
                    .rounded(px(7.0))
                    .when(theme.contrast, |el| {
                        el.border(px(1.5)).border_color(theme.line_strong)
                    })
                    .bg(theme.surface)
                    .p_5()
                    .shadow(theme.shadow_lg())
                    .flex()
                    .flex_col()
                    .gap_3p5()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .children(self.render_attachment_progress("sug:attachment-cancel", cx))
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap_2p5()
                                    .child(
                                        div()
                                            .flex()
                                            .size(px(36.0))
                                            .flex_shrink_0()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(7.0))
                                            .when(theme.contrast, |el| {
                                                el.border(px(1.5)).border_color(theme.fg)
                                            })
                                            .bg(theme.fg)
                                            .child(
                                                svg()
                                                    .path("icons/bolt.svg")
                                                    .size(px(18.0))
                                                    .text_color(theme.bg),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .gap_0p5()
                                            .child(
                                                div()
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(10.0))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(theme.accent_ink)
                                                    .child(eyebrow),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(15.0))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(theme.fg)
                                                    .child(formatted.title),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .id("sug-modal-close")
                                    .flex_none()
                                    .cursor_pointer()
                                    .flex()
                                    .size(px(28.0))
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(6.0))
                                    .bg(hover_mix(
                                        gpui::rgba(0x00000000),
                                        theme.surface_2,
                                        hp_close,
                                    ))
                                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                        this.set_hover("sug:close", *hovered, cx);
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.suggestion_modal = None;
                                            cx.notify();
                                        }),
                                    )
                                    .child(
                                        svg()
                                            .path("icons/close.svg")
                                            .size(px(15.0))
                                            .text_color(hover_mix(theme.muted, theme.fg, hp_close)),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .line_height(relative(1.6))
                            .text_color(theme.muted)
                            .child(formatted.description),
                    )
                    .when(!abl_model.trim().is_empty(), |el| {
                        el.child(
                            div()
                                .self_start()
                                .px_2p5()
                                .py_1()
                                .rounded(px(6.0))
                                .when(theme.contrast, |el| {
                                    el.border(px(1.5)).border_color(theme.line)
                                })
                                .bg(theme.bg)
                                .font_family(FONT_MONO)
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.fg)
                                .child(abl_model.clone()),
                        )
                    })
                    .child(
                        div()
                            .pt_3p5()
                            .when(theme.contrast, |el| {
                                el.border_t(px(1.5)).border_color(theme.line)
                            })
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                div()
                                    .id("sug-modal-dismiss")
                                    .cursor_pointer()
                                    .px_3()
                                    .py_1p5()
                                    .rounded(px(7.0))
                                    .when(theme.contrast, |el| {
                                        el.border(px(1.5)).border_color(hover_mix(
                                            gpui::rgba(0x00000000),
                                            theme.line,
                                            hp_dismiss,
                                        ))
                                    })
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hover_mix(theme.muted, theme.fg, hp_dismiss))
                                    .bg(hover_mix(
                                        gpui::rgba(0x00000000),
                                        theme.surface_2,
                                        hp_dismiss,
                                    ))
                                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                        this.set_hover("sug:dismiss", *hovered, cx);
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.suggestion_modal = None;
                                            cx.notify();
                                        }),
                                    )
                                    .child(text.dismiss()),
                            )
                            .child(
                                div()
                                    .id("sug-modal-once")
                                    .cursor_pointer()
                                    .px_3()
                                    .py_1p5()
                                    .rounded(px(7.0))
                                    .when(theme.contrast, |el| {
                                        el.border(px(1.5)).border_color(hover_mix(
                                            theme.line_strong,
                                            theme.accent,
                                            hp_once,
                                        ))
                                    })
                                    .bg(hover_mix(theme.bg, theme.surface_2, hp_once))
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg)
                                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                        this.set_hover("sug:once", *hovered, cx);
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            this.apply_suggestion(kind, false, cx);
                                        }),
                                    )
                                    .child(formatted.once_label),
                            )
                            .child(
                                div()
                                    .id("sug-modal-primary")
                                    .cursor_pointer()
                                    .px_3p5()
                                    .py_1p5()
                                    .rounded(px(7.0))
                                    .when(theme.contrast, |el| {
                                        el.border(px(1.5)).border_color(theme.violet)
                                    })
                                    .bg(hover_mix(theme.accent, theme.accent_hover, hp_primary))
                                    .shadow(mix_shadows(
                                        &theme.shadow_cta(),
                                        &theme.shadow_cta_hover(),
                                        hp_primary,
                                    ))
                                    .active(|s| s.shadow(theme.shadow_cta_active()))
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.cloud)
                                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                        this.set_hover("sug:primary", *hovered, cx);
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            this.apply_suggestion(kind, true, cx);
                                        }),
                                    )
                                    .child(formatted.primary_label),
                            ),
                    ),
            )
            .into_any_element()
    }
}
