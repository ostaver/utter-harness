use crate::app_text::Language;
use crate::assets::FONT_MONO;
use crate::models::SuggestionKind;
use crate::theme::{
    color_mix, ease_crossfade, ease_glide, hover_mix, mix_shadows, radius, reveal, scale_shadows,
    typography, with_alpha,
};
use crate::ui::animations::{HOVER_CONTROL, HOVER_ICON, MotionCue};
use crate::ui::app::{CompletionOverrides, ModalKind, ToastAction, UtterApp};
use crate::ui::book_cache::{BookReadiness, IndexVersion};
use crate::ui::icons::Icon;
use crate::ui::settings::{bar_fill_progress, static_input_preview};
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::time::Instant;

fn modal_scrim(overlay: Rgba, progress: f32) -> Hsla {
    with_alpha(overlay, overlay.a * progress.clamp(0.0, 1.0))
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

    pub fn render_toast(&mut self, above_modal: bool, cx: &mut Context<Self>) -> impl IntoElement {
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
        // When no modal is open, the toast sits inside the main stage below the header;
        // when lifted above a modal overlay, anchor below the titlebar centered in the window.
        let top_y = if above_modal {
            crate::ui::titlebar::TITLEBAR_HEIGHT + 8.0
        } else {
            68.0 + 44.0 * ease_glide(self.thread_find_anim)
        };
        let hp_close = self.hover_p("toast:close", HOVER_ICON, cx);

        div()
            .absolute()
            .top(px(top_y - travel))
            .opacity(enter.min(exit))
            .left_0()
            .right_0()
            .px_4()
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
                    .rounded(radius::MD)
                    .border(px(theme.border_width()))
                    .border_color(theme.border_strong())
                    .bg(theme.surface)
                    .shadow(theme.shadow_lg())
                    .text_size(typography::SM)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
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
                    .child(div().min_w_0().flex_shrink(1.0).child(message))
                    .when_some(label, |el, label| {
                        let hp = self.hover_p("toast:action", HOVER_CONTROL, cx);
                        el.child(
                            div()
                                .id("toast-action-btn")
                                .flex_shrink_0()
                                .cursor_pointer()
                                .px_2p5()
                                .py_1()
                                .rounded(radius::SM)
                                .when(theme.contrast, |el| {
                                    el.border(px(1.5)).border_color(theme.violet)
                                })
                                .bg(hover_mix(theme.accent, theme.accent_hover, hp))
                                .shadow(mix_shadows(
                                    &theme.shadow_cta(),
                                    &theme.shadow_cta_hover(),
                                    hp,
                                ))
                                .text_size(typography::CAPTION)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.on_accent)
                                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                    this.set_hover("toast:action", *hovered, cx);
                                }))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.activate_toast_action(cx);
                                    }),
                                )
                                .child(label),
                        )
                    })
                    .child(
                        div()
                            .id("toast-dismiss")
                            .flex_shrink_0()
                            .cursor_pointer()
                            .flex()
                            .size(px(20.0))
                            .items_center()
                            .justify_center()
                            .rounded(radius::SM)
                            .bg(hover_mix(gpui::rgba(0x00000000), theme.surface_2, hp_close))
                            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                this.set_hover("toast:close", *h, cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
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
            self.close_book_index_modal(cx);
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
        let interactive = self.book_index_open;
        let raw_p = self.modal_anim_progress(ModalKind::BookIndex);
        let (p, rise) = reveal(raw_p);
        let travel = self.settings.motion.travel(14.0, 4.0);
        let readiness = self.book_readiness(cx);
        let status = readiness.status(text);
        let version = readiness.version();
        let ready = version.is_some();
        let books = readiness.books();
        let can_submit = ready && self.can_submit();

        let search_fp = ease_glide(self.book_search_focus_anim);
        let search_view = ready.then(|| {
            if interactive {
                self.book_search_input.update(cx, |ti, cx| {
                    ti.render_styled(theme, window, cx, px(30.0), typography::SM, caret)
                        .into_any_element()
                })
            } else {
                static_input_preview(&self.book_search_input, px(30.0), typography::SM, theme, cx)
            }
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
            .when(interactive, |el| el.occlude())
            .bg(modal_scrim(theme.overlay, p))
            .flex()
            .items_center()
            .justify_center()
            .p_5()
            .when(interactive, |el| {
                el.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_book_index_modal(cx);
                    }),
                )
            })
            .child(
                div()
                    .id("book-index-card")
                    .mt(px(rise * travel))
                    .opacity(p)
                    .w((window.viewport_size().width - px(40.0)).min(px(672.0)))
                    .max_h(
                        (window.viewport_size().height
                            - px(crate::ui::titlebar::TITLEBAR_HEIGHT + 40.0))
                        .max(px(280.0))
                        .min(px(620.0)),
                    )
                    .rounded(radius::XL)
                    .border(px(theme.border_width()))
                    .border_color(theme.border_strong())
                    .bg(theme.surface)
                    .shadow(scale_shadows(&theme.shadow_lg(), p))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .when(interactive, |el| {
                        el.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    })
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
                                            .rounded(radius::SM)
                                            .when(theme.contrast, |el| {
                                                el.border(px(1.5)).border_color(theme.violet)
                                            })
                                            .bg(theme.accent)
                                            .child(
                                                svg()
                                                    .path("icons/book-open.svg")
                                                    .size(px(17.0))
                                                    .text_color(theme.on_accent),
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
                                                            .text_size(typography::TITLE)
                                                            .font_weight(FontWeight::BOLD)
                                                            .text_color(theme.fg)
                                                            .child(title),
                                                    )
                                                    .when(ready, |row| {
                                                        row.child(
                                                            div()
                                                                .flex_none()
                                                                .px_2()
                                                                .py_0p5()
                                                                .rounded(radius::XS)
                                                                .when(theme.contrast, |el| {
                                                                    el.border_1().border_color(
                                                                        theme.accent_soft_border(),
                                                                    )
                                                                })
                                                                .bg(theme.accent_soft)
                                                                .font_family(FONT_MONO)
                                                                .text_size(typography::MICRO)
                                                                .font_weight(FontWeight::BOLD)
                                                                .text_color(theme.accent_ink)
                                                                .child(context_label),
                                                        )
                                                    }),
                                            )
                                            .when(ready, |header| {
                                                header.child(
                                                    div()
                                                        .text_size(typography::SM)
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
                                    .rounded(radius::SM)
                                    .bg(hover_mix(
                                        gpui::rgba(0x00000000),
                                        theme.surface_2,
                                        hp_close,
                                    ))
                                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                        this.set_hover("bi:close", *hovered, cx);
                                    }))
                                    .when(interactive, |el| {
                                        el.on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                this.close_book_index_modal(cx);
                                            }),
                                        )
                                    })
                                    .child(Icon::Close.render(
                                        px(15.0),
                                        hover_mix(theme.muted, theme.fg, hp_close),
                                        hp_close,
                                    )),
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
                                .py_3()
                                .text_size(typography::MD)
                                .text_color(theme.muted)
                                .child(status)
                                .when(matches!(readiness, BookReadiness::Failed), |row| {
                                    row.child(
                                        div()
                                            .id("book-index-retry")
                                            .flex_none()
                                            .cursor_pointer()
                                            .rounded(radius::SM)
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
                                        .rounded(radius::MD)
                                        .when(theme.contrast, |el| {
                                            el.border(px(1.5)).border_color(hover_mix(
                                                theme.line,
                                                theme.accent,
                                                search_fp,
                                            ))
                                        })
                                        .bg(theme.focus_fill(theme.bg, search_fp))
                                        .child(Icon::Search.render(
                                            px(14.0),
                                            hover_mix(theme.muted, theme.accent_ink, search_fp),
                                            search_fp,
                                        ))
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
                                                    .rounded(radius::SM)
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
                                .py_3()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .when(rows.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .py_6()
                                            .text_center()
                                            .text_size(typography::MD)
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
                                            .rounded(radius::SM)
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
                                                                        .py_0p5()
                                                                        .rounded(radius::XS)
                                                                        .bg(theme.accent_soft)
                                                                        .text_size(
                                                                            typography::MICRO,
                                                                        )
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
                                                                    .text_size(typography::MD)
                                                                    .font_weight(FontWeight::BOLD)
                                                                    .text_color(theme.fg)
                                                                    .child(ch_title),
                                                            )
                                                            .child(
                                                                div()
                                                                    .flex_none()
                                                                    .font_family(FONT_MONO)
                                                                    .text_size(typography::CAPTION)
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
                                                                        .py_0p5()
                                                                        .rounded(radius::XS)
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
                                                                        .text_size(
                                                                            typography::CAPTION,
                                                                        )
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
                                                            .rounded(radius::SM)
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
                                                            .text_size(typography::CAPTION)
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(theme.on_accent)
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
                                                            .rounded(radius::SM)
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
                                                            .text_size(typography::CAPTION)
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
        let interactive = self.pending_import.is_some();
        let raw_p = self.modal_anim_progress(ModalKind::Import);
        let (p, rise) = reveal(raw_p);
        let travel = self.settings.motion.travel(12.0, 4.0);
        let Some(conflicts) = self
            .pending_import
            .as_ref()
            .map(|pending| pending.conflicts)
            .or(self.import_exit_conflicts)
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
            .when(interactive, |el| el.occlude())
            .bg(modal_scrim(theme.overlay, p))
            .flex()
            .items_center()
            .justify_center()
            .p_5()
            .when(interactive, |el| {
                el.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_import_modal(cx);
                    }),
                )
            })
            .child(
                div()
                    .id("import-modal-card")
                    .mt(px(rise * travel))
                    .opacity(p)
                    .w(px(460.0))
                    .max_w(relative(0.92))
                    .max_h(relative(0.88))
                    .overflow_y_scroll()
                    .rounded(radius::XL)
                    .border(px(theme.border_width()))
                    .border_color(theme.border_strong())
                    .bg(theme.surface)
                    .p_5()
                    .shadow(scale_shadows(&theme.shadow_lg(), p))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .when(interactive, |el| {
                        el.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    })
                    .child(
                        div()
                            .text_size(typography::TITLE)
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme.fg)
                            .child(text.import_conflict_title()),
                    )
                    .child(
                        div()
                            .text_size(typography::MD)
                            .line_height(typography::LEADING_NORMAL)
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
                                    .rounded(radius::MD)
                                    .when(theme.contrast, |el| {
                                        el.border(px(1.5)).border_color(theme.line)
                                    })
                                    .text_size(typography::SM)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hover_mix(theme.muted, theme.fg, hp_cancel))
                                    .bg(hover_mix(theme.surface, theme.surface_2, hp_cancel))
                                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                        this.set_hover("import:cancel", *hovered, cx);
                                    }))
                                    .when(interactive, |el| {
                                        el.on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                this.close_import_modal(cx);
                                            }),
                                        )
                                    })
                                    .child(text.cancel()),
                            )
                            .child(
                                div()
                                    .id("import-modal-keep")
                                    .cursor_pointer()
                                    .px_3()
                                    .py_1p5()
                                    .rounded(radius::MD)
                                    .when(theme.contrast, |el| {
                                        el.border(px(1.5)).border_color(theme.line_strong)
                                    })
                                    .text_size(typography::SM)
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
                                    .px_4()
                                    .py_1p5()
                                    .rounded(radius::MD)
                                    .when(theme.contrast, |el| {
                                        el.border(px(1.5)).border_color(theme.violet)
                                    })
                                    .bg(hover_mix(theme.accent, theme.accent_hover, hp_replace))
                                    .text_size(typography::SM)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.on_accent)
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
        let interactive = self.suggestion_modal.is_some();
        let raw_p = self.modal_anim_progress(ModalKind::Suggestion);
        let (p, rise) = reveal(raw_p);
        let travel = self.settings.motion.travel(12.0, 4.0);
        let (kind, formatted, abl_model) = if let Some((_, sug)) = self.suggestion_modal.clone() {
            let abl_model = self.env.effective_abl_model(&self.settings).to_string();
            let formatted = text.format_response_suggestion(&sug, Some(&abl_model));
            (sug.kind, formatted, abl_model)
        } else if let Some((formatted, abl_model)) = self.suggestion_exit.clone() {
            (SuggestionKind::Abliterated, formatted, abl_model)
        } else {
            return div().into_any_element();
        };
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
            .when(interactive, |el| el.occlude())
            .bg(modal_scrim(theme.overlay, p))
            .flex()
            .items_center()
            .justify_center()
            .p_5()
            .when(interactive, |el| {
                el.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_suggestion_modal(cx);
                    }),
                )
            })
            .child(
                div()
                    .id("suggestion-modal-card")
                    .mt(px(rise * travel))
                    .opacity(p)
                    .w(px(432.0))
                    .max_w(relative(0.92))
                    .max_h(relative(0.88))
                    .overflow_y_scroll()
                    .rounded(radius::XL)
                    .border(px(theme.border_width()))
                    .border_color(theme.border_strong())
                    .bg(theme.surface)
                    .p_5()
                    .shadow(scale_shadows(&theme.shadow_lg(), p))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .when(interactive, |el| {
                        el.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    })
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
                                            .rounded(radius::SM)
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
                                                    .text_size(typography::MICRO)
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(theme.accent_ink)
                                                    .child(eyebrow),
                                            )
                                            .child(
                                                div()
                                                    .text_size(typography::TITLE)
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
                                    .rounded(radius::SM)
                                    .bg(hover_mix(
                                        gpui::rgba(0x00000000),
                                        theme.surface_2,
                                        hp_close,
                                    ))
                                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                        this.set_hover("sug:close", *hovered, cx);
                                    }))
                                    .when(interactive, |el| {
                                        el.on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                this.close_suggestion_modal(cx);
                                            }),
                                        )
                                    })
                                    .child(Icon::Close.render(
                                        px(15.0),
                                        hover_mix(theme.muted, theme.fg, hp_close),
                                        hp_close,
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .text_size(typography::MD)
                            .line_height(typography::LEADING_NORMAL)
                            .text_color(theme.muted)
                            .child(formatted.description),
                    )
                    .when(!abl_model.trim().is_empty(), |el| {
                        el.child(
                            div()
                                .self_start()
                                .px_2p5()
                                .py_1()
                                .rounded(radius::SM)
                                .when(theme.contrast, |el| {
                                    el.border(px(1.5)).border_color(theme.line)
                                })
                                .bg(theme.bg)
                                .font_family(FONT_MONO)
                                .text_size(typography::CAPTION)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.fg)
                                .child(abl_model.clone()),
                        )
                    })
                    .child(
                        div()
                            .pt_3()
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
                                    .rounded(radius::MD)
                                    .when(theme.contrast, |el| {
                                        el.border(px(1.5)).border_color(hover_mix(
                                            gpui::rgba(0x00000000),
                                            theme.line,
                                            hp_dismiss,
                                        ))
                                    })
                                    .text_size(typography::SM)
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
                                    .when(interactive, |el| {
                                        el.on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                this.close_suggestion_modal(cx);
                                            }),
                                        )
                                    })
                                    .child(text.dismiss()),
                            )
                            .child(
                                div()
                                    .id("sug-modal-once")
                                    .cursor_pointer()
                                    .px_3()
                                    .py_1p5()
                                    .rounded(radius::MD)
                                    .when(theme.contrast, |el| {
                                        el.border(px(1.5)).border_color(hover_mix(
                                            theme.line_strong,
                                            theme.accent,
                                            hp_once,
                                        ))
                                    })
                                    .bg(hover_mix(theme.bg, theme.surface_2, hp_once))
                                    .text_size(typography::SM)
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
                                    .px_4()
                                    .py_1p5()
                                    .rounded(radius::MD)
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
                                    .text_size(typography::SM)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.on_accent)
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

    pub fn render_usage_modal(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        const COL_W: f32 = 12.0;
        const ROW_H: f32 = 14.0;
        const DAY_LABELS: [&str; 7] = ["M", "T", "W", "T", "F", "S", "S"];

        let text = self.settings.language;
        let theme = self.theme();
        let motion = self.settings.motion;
        let interactive = self.usage_open;
        let raw_p = self.modal_anim_progress(ModalKind::Usage);
        let (p, rise) = reveal(raw_p);
        let travel = motion.travel(14.0, 4.0);
        let bars_at = self.usage_bars_opened_at;
        let activity = self.activity_summary();
        let now_unix = chrono::Utc::now().timestamp();

        let checked_line = if self.usage_checking {
            text.usage_checking().to_string()
        } else if let Some(inst) = self.usage_checked_instant {
            let elapsed = inst.elapsed().as_millis() as u64;
            let display_ms = if elapsed < 1_000 {
                self.usage_quota
                    .as_ref()
                    .and_then(|q| q.latency_ms)
                    .or(self.usage_last_latency_ms)
                    .unwrap_or(elapsed)
            } else {
                elapsed
            };
            text.usage_checked_ago(&crate::usage::format_checked_ago(display_ms))
        } else {
            text.usage_not_checked().to_string()
        };

        let is_chatgpt_mode =
            self.effective_provider_mode() == crate::models::ProviderMode::ChatGpt;
        let provider_label = self
            .usage_quota
            .as_ref()
            .map(|q| q.provider_label.clone())
            .unwrap_or_else(|| {
                if is_chatgpt_mode {
                    "OpenAI Codex".to_string()
                } else {
                    self.active_provider_summary()
                }
            });
        let plan_badge = self
            .usage_quota
            .as_ref()
            .and_then(|q| q.plan_type.clone())
            .map(|p| p.to_ascii_uppercase())
            .or_else(|| Some(text.usage_local_badge().to_string()));
        let windows = self
            .usage_quota
            .as_ref()
            .map(|q| q.windows.clone())
            .unwrap_or_default();
        let has_windows = !windows.is_empty();
        let usage_error = self.usage_error.clone();

        let cost_str = crate::usage::format_cost_compact(activity.estimated_cost_usd);
        let activity_meta = format!(
            "{} · {} · {}",
            cost_str,
            text.usage_requests_count(activity.total_requests),
            text.usage_last_53_weeks()
        );
        let total_tokens_badge = (activity.total_tokens > 0).then(|| {
            format!(
                "{} tok",
                crate::usage::format_compact_tokens(activity.total_tokens)
            )
        });

        let hovered_detail = self
            .usage_hovered_day
            .and_then(|idx| activity.days.get(idx).and_then(|d| d.as_ref()))
            .map(|day| {
                text.usage_day_detail(
                    &day.date.format("%Y-%m-%d").to_string(),
                    day.requests,
                    &crate::usage::format_compact_tokens(day.tokens),
                    &crate::usage::format_cost_compact(day.cost_usd),
                )
            });

        let hp_close = self.hover_p("usage:close", HOVER_ICON, cx);
        let hp_refresh = self.hover_p("usage:refresh", HOVER_CONTROL, cx);
        let hp_chatgpt_link = self.hover_p("usage:chatgpt-link", HOVER_CONTROL, cx);

        let level_color = |level: u8| -> Hsla {
            match level {
                1 => color_mix(theme.accent, theme.surface_2, 0.32).into(),
                2 => color_mix(theme.accent, theme.surface_2, 0.56).into(),
                3 => color_mix(theme.accent, theme.surface_2, 0.78).into(),
                _ => theme.accent.into(),
            }
        };

        let mut month_row = div()
            .relative()
            .ml(px(22.0))
            .w(px(activity.weeks as f32 * COL_W))
            .h(px(16.0));
        for &(col, label) in &activity.month_labels {
            month_row = month_row.child(
                div()
                    .absolute()
                    .left(px(col as f32 * COL_W))
                    .top_0()
                    .font_family(FONT_MONO)
                    .text_size(typography::MICRO)
                    .text_color(theme.muted)
                    .child(label),
            );
        }

        let mut day_rail = div().w(px(18.0)).flex().flex_col();
        for label in DAY_LABELS {
            day_rail = day_rail.child(
                div()
                    .h(px(ROW_H))
                    .flex()
                    .items_center()
                    .font_family(FONT_MONO)
                    .text_size(typography::MICRO)
                    .text_color(theme.muted)
                    .child(label),
            );
        }

        let idle_dot = with_alpha(theme.muted, 0.42);
        let mut grid_cols = div()
            .id("usage-heatmap-grid")
            .flex()
            .items_start()
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !*hovered && this.usage_hovered_day.is_some() {
                    this.usage_hovered_day = None;
                    cx.notify();
                }
            }));

        for week in 0..activity.weeks {
            let mut col = div().w(px(COL_W)).flex().flex_col();
            for dow in 0..7 {
                let slot = week * 7 + dow;
                let cell = &activity.days[slot];
                let is_hovered = self.usage_hovered_day == Some(slot);
                let cell_el = match cell {
                    None => div().w(px(COL_W)).h(px(ROW_H)).into_any_element(),
                    Some(day) => {
                        let inner = if day.requests == 0 {
                            div()
                                .size(px(if is_hovered { 4.5 } else { 2.5 }))
                                .rounded_full()
                                .bg(if is_hovered {
                                    theme.accent_ink.into()
                                } else {
                                    idle_dot
                                })
                        } else {
                            div()
                                .size(px(if is_hovered { 9.5 } else { 8.5 }))
                                .rounded(px(2.0))
                                .bg(level_color(day.level))
                        };
                        div()
                            .id(("usage-day", slot))
                            .w(px(COL_W))
                            .h(px(ROW_H))
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                if *hovered {
                                    if this.usage_hovered_day != Some(slot) {
                                        this.usage_hovered_day = Some(slot);
                                        cx.notify();
                                    }
                                } else if this.usage_hovered_day == Some(slot) {
                                    this.usage_hovered_day = None;
                                    cx.notify();
                                }
                            }))
                            .child(inner)
                            .into_any_element()
                    }
                };
                col = col.child(cell_el);
            }
            grid_cols = grid_cols.child(col);
        }

        let mut quota_rows = div().flex().flex_col().gap_1p5().pl_5();
        if has_windows {
            for (bar_idx, w) in windows.into_iter().enumerate() {
                let bp = bar_fill_progress(bars_at, bar_idx, motion);
                let bar_w = 196.0f32;
                let fill_w = (bar_w * w.used_fraction() * bp).clamp(0.0, bar_w);
                let rem_pct = w.remaining_percent();
                let reset_str = w.format_reset(now_unix);
                let bar_color = if w.used_percent >= 85.0 {
                    theme.accent_hover
                } else {
                    theme.accent
                };
                quota_rows = quota_rows.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .w(px(76.0))
                                .flex_none()
                                .font_family(FONT_MONO)
                                .text_size(typography::SM)
                                .text_color(theme.muted)
                                .child(w.label),
                        )
                        .child(
                            div()
                                .w(px(bar_w))
                                .h(px(14.0))
                                .flex_none()
                                .rounded(px(3.0))
                                .bg(theme.surface_2)
                                .overflow_hidden()
                                .child(div().h_full().w(px(fill_w)).bg(bar_color)),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .font_family(FONT_MONO)
                                .text_size(typography::SM)
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.accent_ink)
                                        .child(format!("{rem_pct}%")),
                                )
                                .when_some(reset_str, |el, reset| {
                                    el.child(div().text_color(theme.muted).child(reset))
                                }),
                        ),
                );
            }
        } else {
            let bar_w = 196.0f32;
            let ref_7d = activity.rolling_7d.requests.max(1) as f32;
            let ref_53w = activity.total_requests.max(1) as f32;
            let local_rows = [
                (
                    text.usage_window_5h(),
                    if activity.rolling_5h.requests == 0 {
                        0.0
                    } else {
                        (activity.rolling_5h.requests as f32 / ref_7d).clamp(0.06, 1.0)
                    },
                    text.usage_requests_count(activity.rolling_5h.requests),
                    format!(
                        "{} tok",
                        crate::usage::format_compact_tokens(activity.rolling_5h.tokens)
                    ),
                ),
                (
                    text.usage_window_7d(),
                    if activity.rolling_7d.requests == 0 {
                        0.0
                    } else {
                        (activity.rolling_7d.requests as f32 / ref_53w).clamp(0.06, 1.0)
                    },
                    text.usage_requests_count(activity.rolling_7d.requests),
                    format!(
                        "{} tok",
                        crate::usage::format_compact_tokens(activity.rolling_7d.tokens)
                    ),
                ),
            ];
            for (bar_idx, (label, frac, reqs_str, toks_str)) in local_rows.into_iter().enumerate() {
                let bp = bar_fill_progress(bars_at, bar_idx, motion);
                quota_rows = quota_rows.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .w(px(76.0))
                                .flex_none()
                                .font_family(FONT_MONO)
                                .text_size(typography::SM)
                                .text_color(theme.muted)
                                .child(label),
                        )
                        .child(
                            div()
                                .w(px(bar_w))
                                .h(px(14.0))
                                .flex_none()
                                .rounded(px(3.0))
                                .bg(theme.surface_2)
                                .overflow_hidden()
                                .child(div().h_full().w(px(bar_w * frac * bp)).bg(theme.accent)),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .font_family(FONT_MONO)
                                .text_size(typography::SM)
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.accent_ink)
                                        .child(reqs_str),
                                )
                                .child(div().text_color(theme.muted).child(toks_str)),
                        ),
                );
            }
        }

        div()
            .id("usage-modal-backdrop")
            .absolute()
            .top(px(crate::ui::titlebar::TITLEBAR_HEIGHT))
            .left_0()
            .right_0()
            .bottom_0()
            .when(interactive, |el| el.occlude())
            .bg(modal_scrim(theme.overlay, p))
            .flex()
            .items_center()
            .justify_center()
            .p_5()
            .when(interactive, |el| {
                el.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_usage_modal(cx);
                    }),
                )
            })
            .child(
                div()
                    .id("usage-modal-card")
                    .mt(px(rise * travel))
                    .opacity(p)
                    .w((window.viewport_size().width - px(40.0)).min(px(748.0)))
                    .max_h(
                        (window.viewport_size().height
                            - px(crate::ui::titlebar::TITLEBAR_HEIGHT + 40.0))
                        .max(px(300.0))
                        .min(px(520.0)),
                    )
                    .rounded(radius::XL)
                    .border(px(theme.border_width()))
                    .border_color(theme.border_strong())
                    .bg(theme.surface)
                    .shadow(scale_shadows(&theme.shadow_lg(), p))
                    .p_5()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    // Top header row: "Usage" + Refresh + Close
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .font_family(FONT_MONO)
                                            .text_size(typography::TITLE)
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(theme.accent_ink)
                                            .child(text.usage_modal_title()),
                                    )
                                    .child(
                                        div()
                                            .font_family(FONT_MONO)
                                            .text_size(typography::CAPTION)
                                            .text_color(theme.muted)
                                            .child(checked_line),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .id("usage-refresh-btn")
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .px_2p5()
                                            .py_1()
                                            .rounded(radius::SM)
                                            .border(px(theme.border_width()))
                                            .border_color(hover_mix(
                                                theme.hairline(),
                                                theme.accent,
                                                hp_refresh,
                                            ))
                                            .bg(hover_mix(theme.bg, theme.surface_2, hp_refresh))
                                            .font_family(FONT_MONO)
                                            .text_size(typography::CAPTION)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.fg)
                                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                                this.set_hover("usage:refresh", *hovered, cx);
                                            }))
                                            .when(interactive, |el| {
                                                el.on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(|this, _, _, cx| {
                                                        this.usage_bars_opened_at = this
                                                            .settings
                                                            .motion
                                                            .animated()
                                                            .then(Instant::now);
                                                        this.refresh_usage_quota(cx);
                                                    }),
                                                )
                                            })
                                            .child(
                                                svg()
                                                    .path("icons/regenerate.svg")
                                                    .size(px(12.0))
                                                    .text_color(theme.accent_ink),
                                            )
                                            .child(text.usage_refresh()),
                                    )
                                    .child(
                                        div()
                                            .id("usage-modal-close")
                                            .cursor_pointer()
                                            .flex()
                                            .size(px(28.0))
                                            .items_center()
                                            .justify_center()
                                            .rounded(radius::SM)
                                            .bg(hover_mix(
                                                gpui::rgba(0x00000000),
                                                theme.surface_2,
                                                hp_close,
                                            ))
                                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                                this.set_hover("usage:close", *hovered, cx);
                                            }))
                                            .when(interactive, |el| {
                                                el.on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(|this, _, _, cx| {
                                                        this.close_usage_modal(cx);
                                                    }),
                                                )
                                            })
                                            .child(Icon::Close.render(
                                                px(15.0),
                                                hover_mix(theme.muted, theme.fg, hp_close),
                                                hp_close,
                                            )),
                                    ),
                            ),
                    )
                    // Provider quota block
                    .child(
                        div()
                            .rounded(radius::LG)
                            .border(px(theme.border_width()))
                            .border_color(theme.hairline())
                            .bg(theme.code_bg)
                            .px_4()
                            .py_3()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                svg()
                                                    .path("icons/check.svg")
                                                    .size(px(13.0))
                                                    .text_color(theme.accent_ink),
                                            )
                                            .child(
                                                div()
                                                    .font_family(FONT_MONO)
                                                    .text_size(typography::MD)
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(theme.fg)
                                                    .child(provider_label),
                                            )
                                            .when_some(plan_badge, |el, badge| {
                                                el.child(
                                                    div()
                                                        .px_1p5()
                                                        .py_0p5()
                                                        .rounded(radius::XS)
                                                        .bg(theme.accent_soft)
                                                        .font_family(FONT_MONO)
                                                        .text_size(typography::MICRO)
                                                        .font_weight(FontWeight::BOLD)
                                                        .text_color(theme.accent_ink)
                                                        .child(badge),
                                                )
                                            }),
                                    )
                                    .when(is_chatgpt_mode, |el| {
                                        el.child(
                                            div()
                                                .id("usage-open-chatgpt-link")
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .gap_1()
                                                .px_2()
                                                .py_0p5()
                                                .rounded(radius::SM)
                                                .bg(hover_mix(
                                                    gpui::rgba(0x00000000),
                                                    theme.surface_2,
                                                    hp_chatgpt_link,
                                                ))
                                                .font_family(FONT_MONO)
                                                .text_size(typography::CAPTION)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.accent_ink)
                                                .on_hover(cx.listener(
                                                    |this, hovered: &bool, _, cx| {
                                                        this.set_hover(
                                                            "usage:chatgpt-link",
                                                            *hovered,
                                                            cx,
                                                        );
                                                    },
                                                ))
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(|_, _, _, cx| {
                                                        cx.stop_propagation();
                                                        crate::theme::open_external_url(
                                                            crate::usage::CHATGPT_SETTINGS_USAGE_URL,
                                                            cx,
                                                        );
                                                    }),
                                                )
                                                .child(text.usage_open_chatgpt_settings())
                                                .child(
                                                    svg()
                                                        .path("icons/external-link.svg")
                                                        .size(px(11.0))
                                                        .text_color(theme.accent_ink),
                                                ),
                                        )
                                    }),
                            )
                            .child(quota_rows)
                            .when(!has_windows, |el| {
                                el.child(
                                    div()
                                        .pl_5()
                                        .pt_0p5()
                                        .font_family(FONT_MONO)
                                        .text_size(typography::CAPTION)
                                        .text_color(theme.muted)
                                        .child(usage_error.unwrap_or_else(|| {
                                            text.usage_quota_unavailable().to_string()
                                        })),
                                )
                            }),
                    )
                    // Activity section header + 53-week heatmap
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2p5()
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .justify_between()
                                    .gap_3()
                                    .child(
                                        div()
                                            .flex()
                                            .items_baseline()
                                            .gap_2p5()
                                            .child(
                                                div()
                                                    .font_family(FONT_MONO)
                                                    .text_size(typography::MD)
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(theme.accent_ink)
                                                    .child(text.usage_activity_heading()),
                                            )
                                            .child(
                                                div()
                                                    .font_family(FONT_MONO)
                                                    .text_size(typography::SM)
                                                    .text_color(theme.muted)
                                                    .child(activity_meta),
                                            ),
                                    )
                                    .when_some(total_tokens_badge, |el, badge| {
                                        el.child(
                                            div()
                                                .font_family(FONT_MONO)
                                                .text_size(typography::CAPTION)
                                                .text_color(theme.muted)
                                                .child(badge),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .rounded(radius::LG)
                                    .border(px(theme.border_width()))
                                    .border_color(theme.hairline())
                                    .bg(theme.code_bg)
                                    .px_4()
                                    .py_3()
                                    .flex()
                                    .flex_col()
                                    .gap_1p5()
                                    .child(month_row)
                                    .child(
                                        div()
                                            .flex()
                                            .items_start()
                                            .gap_1()
                                            .child(day_rail)
                                            .child(grid_cols),
                                    )
                                    .child(
                                        div()
                                            .pt_1p5()
                                            .h(px(18.0))
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap_3()
                                            .child(
                                                div()
                                                    .font_family(FONT_MONO)
                                                    .text_size(typography::CAPTION)
                                                    .text_color(theme.muted)
                                                    .child(hovered_detail.unwrap_or_default()),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_1()
                                                    .font_family(FONT_MONO)
                                                    .text_size(typography::MICRO)
                                                    .text_color(theme.muted)
                                                    .child(text.usage_legend_less())
                                                    .child(
                                                        div()
                                                            .size(px(8.0))
                                                            .rounded(px(2.0))
                                                            .bg(theme.surface_2),
                                                    )
                                                    .child(
                                                        div()
                                                            .size(px(8.0))
                                                            .rounded(px(2.0))
                                                            .bg(level_color(1)),
                                                    )
                                                    .child(
                                                        div()
                                                            .size(px(8.0))
                                                            .rounded(px(2.0))
                                                            .bg(level_color(2)),
                                                    )
                                                    .child(
                                                        div()
                                                            .size(px(8.0))
                                                            .rounded(px(2.0))
                                                            .bg(level_color(3)),
                                                    )
                                                    .child(
                                                        div()
                                                            .size(px(8.0))
                                                            .rounded(px(2.0))
                                                            .bg(level_color(4)),
                                                    )
                                                    .child(text.usage_legend_more()),
                                            ),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }
}
