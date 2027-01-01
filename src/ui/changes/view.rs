use super::{Dashboard, Review, Scope, State, Status, Turn, UtterApp};
use crate::app_text::Language;
use crate::models::Conversation;
use crate::theme::{UtterTheme, hover_mix, radius, typography};
use crate::ui::{animations::HOVER_CONTROL, tooltip::ControlHint};
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::collections::HashSet;

fn icon(asset: &'static str, color: Rgba) -> Svg {
    svg()
        .path(asset)
        .size(px(15.))
        .flex_shrink_0()
        .text_color(color)
}

fn status(status: Status, text: Language, theme: UtterTheme) -> (&'static str, Rgba) {
    match status {
        Status::Restored => (text.harness_restored(), theme.muted),
        Status::Checking => (text.changes_checking(), theme.muted),
        Status::LaterWrite | Status::LaterTurn => (text.changes_superseded(), theme.muted),
        Status::Disk(State::Clean) => (text.changes_verified(), theme.accent_ink),
        Status::Disk(State::Changed) => (text.changes_conflict(), theme.danger),
        Status::Disk(State::Deleted) => (text.changes_deleted(), theme.danger),
        Status::Legacy | Status::Disk(State::Unavailable) => (text.changes_blocked(), theme.muted),
    }
}

impl UtterApp {
    fn change_action(
        &self,
        id: &'static str,
        label: &'static str,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = self.theme();
        let p = self.hover_p(id, HOVER_CONTROL, cx);
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label)
            .flex()
            .items_center()
            .justify_center()
            .gap_1()
            .rounded(radius::SM)
            .h(px(30.))
            .px_2()
            .flex_shrink_0()
            .text_size(typography::SM)
            .font_weight(FontWeight::MEDIUM)
            .bg(hover_mix(theme.surface_2, theme.accent_soft, p))
            .text_color(hover_mix(theme.fg, theme.accent_ink, p))
            .when(theme.contrast, |el| {
                el.border_1().border_color(theme.border_strong())
            })
            .when(enabled, |el| {
                el.tab_index(0).cursor_pointer().on_hover(
                    cx.listener(move |this, hovered: &bool, _, cx| {
                        this.set_hover(id, *hovered, cx)
                    }),
                )
            })
            .when(!enabled, |el| el.opacity(0.45))
    }

    pub(in crate::ui) fn changes_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.settings.language;
        self.change_action("hdr:changes", t.changes_title(), true, cx)
            .hint(
                if self.streaming() {
                    t.changes_wait()
                } else {
                    t.changes_title()
                },
                cx,
            )
            .child(icon("icons/git-branch.svg", self.theme().muted))
            .child(t.changes_button())
            .on_click(cx.listener(|this, _, window, cx| this.open_changes(window, cx)))
    }

    pub(in crate::ui) fn render_changes(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme();
        let t = self.settings.language;
        let d = self.changes.as_ref().unwrap();
        let Some(chat) = self.chats.iter().find(|c| c.id == d.chat_id) else {
            return div().into_any_element();
        };
        let browsing = matches!(d.review, Review::Browse);
        let body = match &d.review {
            Review::Confirm(_, writes) => {
                let mut paths = HashSet::new();
                let mut list = div()
                    .id("changes:confirm-files")
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .flex_1();
                for w in writes {
                    if !paths.insert(&w.target) {
                        continue;
                    }
                    list = list.child(
                        div()
                            .flex()
                            .gap_3()
                            .py_2()
                            .border_b_1()
                            .border_color(theme.hairline())
                            .child(
                                div()
                                    .w(px(70.))
                                    .flex_shrink_0()
                                    .text_color(if w.created {
                                        theme.danger
                                    } else {
                                        theme.accent_ink
                                    })
                                    .child(if w.created {
                                        t.changes_remove()
                                    } else {
                                        t.changes_restore()
                                    }),
                            )
                            .child(
                                div()
                                    .min_w(px(0.))
                                    .flex_1()
                                    .child(w.target.display().to_string()),
                            ),
                    );
                }
                div()
                    .flex()
                    .flex_col()
                    .min_h(px(0.))
                    .flex_1()
                    .gap_4()
                    .p_5()
                    .child(t.changes_restore_note())
                    .child(list)
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .justify_end()
                            .child(
                                self.change_action("changes:cancel", t.cancel(), true, cx)
                                    .child(t.cancel())
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.dismiss_changes(cx)),
                                    ),
                            )
                            .child(
                                self.change_action(
                                    "changes:confirm",
                                    t.changes_confirm(),
                                    true,
                                    cx,
                                )
                                .text_color(theme.danger)
                                .child(t.changes_confirm())
                                .on_click(cx.listener(|this, _, _, cx| this.confirm_changes(cx))),
                            ),
                    )
                    .into_any_element()
            }
            Review::Restoring => div().m_auto().child(t.restore_working()).into_any_element(),
            Review::Browse => match d.active() {
                None => div()
                    .m_auto()
                    .text_color(theme.muted)
                    .child(t.changes_empty())
                    .into_any_element(),
                Some(turn) => self.change_browser(d, chat, turn, cx),
            },
        };
        let close = self
            .change_action("changes:close", t.changes_close(), true, cx)
            .modal_hint(t.changes_close(), cx)
            .child(icon("icons/close.svg", theme.fg))
            .on_click(cx.listener(|this, _, _, cx| this.dismiss_changes(cx)));
        div()
            .id("changes:backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .bg(theme.overlay)
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.dismiss_changes(cx)),
            )
            .child(
                div()
                    .id("changes:card")
                    .bg(theme.surface)
                    .text_color(theme.fg)
                    .text_size(typography::MD)
                    .rounded(radius::XL)
                    .border(px(theme.border_width()))
                    .border_color(theme.border_strong())
                    .shadow(theme.shadow_lg())
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .size_full()
                    .max_w(px(1140.))
                    .max_h(px(790.))
                    // A clicked button can disappear in the next frame (e.g.
                    // Restore turn → Confirm). Keep Escape on the modal route.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            window.focus(&this.root_focus, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .px_4()
                            .py_3()
                            .border_b_1()
                            .border_color(theme.hairline())
                            .child(
                                div()
                                    .text_size(typography::TITLE)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(t.changes_title()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_color(theme.muted)
                                    .text_size(typography::SM)
                                    .child(t.changes_scope()),
                            )
                            .when(browsing && d.active().is_some(), |el| {
                                el.child(
                                    self.change_action(
                                        "changes:refresh",
                                        t.changes_refresh(),
                                        true,
                                        cx,
                                    )
                                    .child(t.changes_refresh())
                                    .on_click(cx.listener(|this, _, _, cx| this.check_changes(cx))),
                                )
                            })
                            .when(!matches!(d.review, Review::Restoring), |el| el.child(close)),
                    )
                    .child(body),
            )
            .into_any_element()
    }

    fn change_browser(
        &self,
        d: &Dashboard,
        chat: &Conversation,
        turn: &Turn,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme();
        let t = self.settings.language;
        let current = d.current;
        let prev = current > 0;
        let next = current + 1 < d.turns.len();
        let can_restore = turn.can_restore(chat);
        let bar = div()
            .flex()
            .items_center()
            .px_4()
            .py_2()
            .gap_2()
            .border_b_1()
            .border_color(theme.hairline())
            .child(
                self.change_action("changes:prev", t.changes_prev(), prev, cx)
                    .modal_hint(t.changes_prev(), cx)
                    .child(icon("icons/chevron-left.svg", theme.fg))
                    .when(prev, |el| {
                        el.on_click(
                            cx.listener(move |this, _, _, cx| this.change_turn(current - 1, cx)),
                        )
                    }),
            )
            .child(div().font_weight(FontWeight::SEMIBOLD).child(format!(
                "{} {}",
                t.changes_turn(),
                turn.number
            )))
            .child(
                self.change_action("changes:next", t.changes_next(), next, cx)
                    .modal_hint(t.changes_next(), cx)
                    .child(icon("icons/chevron-right.svg", theme.fg))
                    .when(next, |el| {
                        el.on_click(
                            cx.listener(move |this, _, _, cx| this.change_turn(current + 1, cx)),
                        )
                    }),
            )
            .child(
                div()
                    .min_w(px(0.))
                    .flex_1()
                    .truncate()
                    .text_color(theme.muted)
                    .child(turn.prompt.clone()),
            )
            .child(
                self.change_action("changes:turn", t.changes_undo_turn(), can_restore, cx)
                    .child(t.changes_undo_turn())
                    .when(can_restore, |el| {
                        el.on_click(
                            cx.listener(|this, _, _, cx| this.request_revert(Scope::Turn, cx)),
                        )
                    }),
            );
        let mut tree = div()
            .id(("changes:tree", current))
            .w(relative(0.30))
            .min_w(px(203.))
            .max_w(px(320.))
            .flex_shrink_0()
            .bg(theme.bg)
            .border_r_1()
            .border_color(theme.hairline())
            .overflow_y_scroll()
            .p_2()
            .child(
                div()
                    .px_2()
                    .py_1()
                    .text_color(theme.muted)
                    .text_size(typography::SM)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t.changes_files()),
            );
        for (folder, (dir, indices)) in turn.folders.iter().enumerate() {
            let folded = d.collapsed.contains(&folder);
            let path = dir.display().to_string();
            let label = dir
                .file_name()
                .map_or_else(|| path.clone(), |s| s.to_string_lossy().into_owned());
            tree = tree.child(
                div()
                    .id(("changes:folder", folder))
                    .role(Role::Button)
                    .tab_index(0)
                    .aria_label(path)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap_1()
                    .py_2()
                    .px_1()
                    .text_size(typography::SM)
                    .text_color(theme.muted)
                    .child(icon(
                        if folded {
                            "icons/chevron-right.svg"
                        } else {
                            "icons/chevron-down.svg"
                        },
                        theme.muted,
                    ))
                    .child(icon("icons/folder.svg", theme.muted))
                    .child(div().truncate().min_w(px(0.)).child(label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(d) = &mut this.changes
                            && !d.collapsed.remove(&folder)
                        {
                            d.collapsed.insert(folder);
                        }
                        cx.notify();
                    })),
            );
            if folded {
                continue;
            }
            for &i in indices {
                let entry = &turn.entries[i];
                let Some(info) = entry.info(chat) else {
                    continue;
                };
                let selected = i == d.selected;
                let (label, color) = status(entry.status, t, theme);
                let kind = if info.created_file {
                    t.changes_added()
                } else {
                    t.changes_modified()
                };
                let key = format!("changes:item:{i}");
                let p = self.hover_p(&key, HOVER_CONTROL, cx);
                let name = entry
                    .path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let subtitle = if info.restored {
                    label.to_owned()
                } else if info.accepted {
                    format!("{kind} · {} · {label}", t.changes_accepted())
                } else {
                    format!("{kind} · {label}")
                };
                tree = tree.child(
                    div()
                        .id(("changes:item", i))
                        .role(Role::Button)
                        .tab_index(0)
                        .aria_label(name.clone())
                        .rounded(radius::SM)
                        .cursor_pointer()
                        .py_2()
                        .pl_5()
                        .pr_2()
                        .bg(if selected {
                            theme.accent_soft
                        } else {
                            hover_mix(theme.bg, theme.surface_2, p)
                        })
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if selected { theme.accent_ink } else { theme.fg })
                                .child(name),
                        )
                        .child(
                            div()
                                .text_size(typography::CAPTION)
                                .text_color(color)
                                .child(subtitle),
                        )
                        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                            this.set_hover(&key, *hovered, cx)
                        }))
                        .on_click(cx.listener(move |this, _, _, cx| this.select_change(i, cx))),
                );
            }
        }
        div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .child(bar)
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .child(tree)
                    .child(self.change_detail(d, chat, cx)),
            )
            .into_any_element()
    }

    fn change_detail(
        &self,
        d: &Dashboard,
        chat: &Conversation,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.settings.language;
        let theme = self.theme();
        let Some(entry) = d.selected() else {
            return div().into_any_element();
        };
        let Some(info) = entry.info(chat) else {
            return div().into_any_element();
        };
        let (state, color) = status(entry.status, t, theme);
        let can_open = !matches!(
            entry.status,
            Status::Disk(State::Deleted | State::Unavailable)
        );
        let review = matches!(
            entry.status,
            Status::Legacy | Status::Disk(State::Deleted | State::Changed)
        ) && info.backup_path.is_some();
        let revert = entry.status == Status::Disk(State::Clean)
            && (info.created_file || info.backup_path.is_some());
        let title =
            div()
                .px_4()
                .py_3()
                .border_b_1()
                .border_color(theme.hairline())
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_size(typography::SM)
                                .text_color(theme.muted)
                                .child(t.changes_diff_title()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_size(typography::SM)
                                .text_color(color)
                                .child(state),
                        )
                        .child(
                            self.change_action("changes:editor", t.changes_editor(), can_open, cx)
                                .child(icon("icons/external-link.svg", theme.muted))
                                .child(t.changes_editor())
                                .when(can_open, |el| {
                                    el.on_click(cx.listener(|this, _, _, cx| {
                                        this.open_change_editor(false, cx)
                                    }))
                                }),
                        )
                        .child(
                            self.change_action(
                                "changes:choose",
                                t.changes_choose_editor(),
                                can_open,
                                cx,
                            )
                            .modal_hint(t.changes_choose_editor(), cx)
                            .child(icon("icons/chevron-down.svg", theme.muted))
                            .when(can_open, |el| {
                                el.on_click(
                                    cx.listener(|this, _, _, cx| this.open_change_editor(true, cx)),
                                )
                            }),
                        ),
                )
                .child(
                    div()
                        .id(("changes:path", entry.index))
                        .max_h(px(64.))
                        .overflow_y_scroll()
                        .text_size(typography::SM)
                        .font_weight(FontWeight::MEDIUM)
                        .child(entry.path.display().to_string()),
                );
        let diff = d.diff.as_ref().map_or_else(
            || {
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(theme.muted)
                    .child(t.changes_diff_empty())
                    .into_any_element()
            },
            |diff| diff.render(theme, cx),
        );
        let accept = if info.accepted {
            t.changes_unaccept()
        } else {
            t.changes_accept()
        };
        let undo = if review {
            t.changes_review()
        } else if info.backup_path.is_none() && !info.created_file {
            t.changes_no_backup()
        } else {
            t.harness_revert()
        };
        let footer = div()
            .px_4()
            .py_3()
            .flex()
            .items_center()
            .gap_2()
            .border_t_1()
            .border_color(theme.hairline())
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_size(typography::SM)
                    .text_color(theme.muted)
                    .child(if info.restored {
                        t.harness_restored()
                    } else {
                        t.changes_explain()
                    }),
            )
            .when(!info.restored, |el| {
                el.child(
                    self.change_action("changes:revert", undo, review || revert, cx)
                        .child(undo)
                        .when(review, |el| {
                            el.on_click(
                                cx.listener(|this, _, _, cx| this.review_external_change(cx)),
                            )
                        })
                        .when(revert, |el| {
                            el.on_click(
                                cx.listener(|this, _, _, cx| this.request_revert(Scope::One, cx)),
                            )
                        }),
                )
                .child(
                    self.change_action("changes:accept", accept, true, cx)
                        .text_color(theme.accent_ink)
                        .child(accept)
                        .on_click(cx.listener(|this, _, _, cx| this.accept_change(cx))),
                )
            });
        div()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(title)
            .child(diff)
            .child(footer)
            .into_any_element()
    }
}
