use super::{
    animations::{HOVER_CONTROL, MotionCue},
    app::UtterApp,
    tooltip::ControlHint,
};
use crate::{
    app_text::Language,
    theme::{UtterTheme, radius, typography, with_alpha},
};
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::{cell::Cell, collections::HashMap, rc::Rc, time::Instant};

// Overrides belong to the local session, never to imported or exported messages.
#[derive(Default)]
pub(super) struct ChatApprovals {
    pub(super) by_chat: HashMap<String, bool>,
    pub(super) pending: Option<bool>,
    pub(super) opened: Option<Instant>,
    anchor: Rc<Cell<Bounds<Pixels>>>,
    cursor: Option<usize>,
}

impl ChatApprovals {
    fn mode(&self, id: Option<&str>) -> Option<bool> {
        match id {
            Some(id) => self.by_chat.get(id).copied(),
            None => self.pending,
        }
    }

    fn select(&mut self, id: Option<&str>, mode: Option<bool>) {
        match (id, mode) {
            (Some(id), Some(value)) => {
                self.by_chat.insert(id.to_owned(), value);
            }
            (Some(id), None) => {
                self.by_chat.remove(id);
            }
            (None, mode) => self.pending = mode,
        }
    }

    pub(super) fn start_chat(&mut self, id: &str) {
        if let Some(value) = self.pending.take() {
            self.by_chat.insert(id.to_owned(), value);
        }
    }
}

const MODES: [Option<bool>; 3] = [Some(false), None, Some(true)];
const TOGGLE: &str = "cmp:permissions";

fn label(mode: Option<bool>, text: Language) -> (&'static str, &'static str, &'static str) {
    match mode {
        Some(false) => ("chat-review", "icons/lock.svg", text.chat_review()),
        None => ("chat-auto", "icons/shield.svg", text.chat_auto()),
        Some(true) => ("chat-turbo", "icons/shield-alert.svg", text.chat_turbo()),
    }
}

fn mark(path: &'static str, size: f32, ink: Rgba) -> impl IntoElement {
    svg()
        .path(path)
        .size(px(size))
        .flex_shrink_0()
        .text_color(ink)
}

impl UtterApp {
    pub(super) fn chat_auto_approve(&self, id: Option<&str>) -> bool {
        self.approvals
            .mode(id)
            .unwrap_or(self.settings.harness_auto_approve)
    }

    fn choose_approval(&mut self, mode: Option<bool>, cx: &mut Context<Self>) {
        if self.approvals.opened.take().is_some() && !self.streaming() && !self.has_blocking_modal()
        {
            self.approvals.select(self.active_id.as_deref(), mode);
            self.pending_composer_focus = true;
            cx.notify();
        }
    }

    pub(super) fn approval_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let index = self.approvals.cursor.unwrap_or_else(|| {
            let current = self.approvals.mode(self.active_id.as_deref());
            MODES.iter().position(|m| *m == current).unwrap()
        });
        match key {
            "up" => self.approvals.cursor = Some((index + MODES.len() - 1) % MODES.len()),
            "down" => self.approvals.cursor = Some((index + 1) % MODES.len()),
            "enter" | "space" => self.choose_approval(MODES[index], cx),
            _ => return false,
        }
        cx.notify();
        true
    }

    pub(super) fn render_chat_permissions(
        &self,
        th: &UtterTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = self.settings.language;
        let (_, icon, title) = label(self.approvals.mode(self.active_id.as_deref()), text);
        let enabled = !self.streaming() && !self.has_blocking_modal();
        let open = self.approvals.opened.is_some();
        let anchor = self.approvals.anchor.clone();
        let hp = if open {
            1.0
        } else {
            self.hover_p(TOGGLE, HOVER_CONTROL, cx)
        };
        div()
            .id(TOGGLE)
            .relative()
            .flex()
            .items_center()
            .gap_1()
            .h(px(28.0))
            .px_1p5()
            .rounded(radius::MD)
            .bg(with_alpha(th.surface_2, hp))
            .text_size(typography::SM)
            .font_weight(FontWeight::MEDIUM)
            .text_color(th.fg)
            .whitespace_nowrap()
            .role(Role::Button)
            .aria_label(title)
            .child(
                canvas(move |rect, _, _| anchor.set(rect), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .child(mark(icon, 14.0, th.fg))
            .when(text == Language::English, |el| el.child(title))
            .when(!enabled, |el| el.opacity(0.5))
            .when(enabled, |el| {
                el.cursor_pointer()
                    .tab_index(0)
                    .child(mark(
                        if open {
                            "icons/chevron-up.svg"
                        } else {
                            "icons/chevron-down.svg"
                        },
                        12.0,
                        th.muted,
                    ))
                    .on_hover(
                        cx.listener(|this, hovered, _, cx| this.set_hover(TOGGLE, *hovered, cx)),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.has_blocking_modal() || this.streaming() {
                            return;
                        }
                        this.close_slash_palette();
                        this.prediction_ui.close();
                        this.details_open = false;
                        this.context_popover_opened = None;
                        this.approvals.opened = Some(Instant::now());
                        this.approvals.cursor = None;
                        window.focus(&this.root_focus, cx);
                        cx.notify();
                    }))
            })
            .into_any_element()
    }

    pub(super) fn render_approval_menu(&self, at: Instant, cx: &mut Context<Self>) -> AnyElement {
        let th = self.theme();
        let text = self.settings.language;
        let selected = self.approvals.mode(self.active_id.as_deref());
        let motion = self.settings.motion;
        let (alpha, rise) = motion.reveal(MotionCue::PopoverIn, self.motion_age(at));
        let mut menu = div()
            .id("approval-menu")
            .line_height(typography::LEADING_SNUG)
            .occlude()
            .flex()
            .flex_col()
            .w(px(456.0))
            .p_1()
            .bg(th.surface)
            .rounded(radius::XL)
            .border(px(th.border_width()))
            .border_color(th.border_strong())
            .shadow(th.shadow_lg())
            .opacity(alpha)
            .text_color(th.fg)
            .child(
                div()
                    .id("approval-scope")
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .h(px(24.0))
                    .text_size(typography::MD)
                    .text_color(th.muted)
                    .font_weight(FontWeight::MEDIUM)
                    .child(text.chat_permissions())
                    .child(mark("icons/info.svg", 14.0, th.muted))
                    .hint(text.chat_permissions_hint(), cx),
            );
        for (index, mode) in MODES.into_iter().enumerate() {
            let (id, icon, title) = label(mode, text);
            let hint = match mode {
                Some(false) => text.chat_review_hint(),
                None if self.settings.harness_auto_approve => text.chat_auto_turbo(),
                None => text.chat_auto_review(),
                Some(true) => text.chat_turbo_hint(),
            };
            let hp = if self.approvals.cursor == Some(index) {
                1.0
            } else {
                self.hover_p(id, HOVER_CONTROL, cx)
            };
            menu = menu.child(
                div()
                    .id(id)
                    .role(Role::Button)
                    .aria_label(title)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .min_h(px(54.0))
                    .rounded(radius::MD)
                    .bg(with_alpha(th.surface_2, hp))
                    .on_hover(cx.listener(move |this, hovered, _, cx| {
                        if *hovered {
                            this.approvals.cursor = None;
                        }
                        this.set_hover(id, *hovered, cx);
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| this.choose_approval(mode, cx)))
                    .child(mark(icon, 17.0, th.fg))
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
                                    .gap_1p5()
                                    .text_size(typography::BODY)
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(title)
                                    .when(mode.is_none(), |el| {
                                        el.child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_1()
                                                .px_1p5()
                                                .rounded(radius::XS)
                                                .bg(th.surface_2)
                                                .text_size(typography::SM)
                                                .text_color(th.muted)
                                                .child(text.chat_from_settings())
                                                .child(mark("icons/info.svg", 12.0, th.muted)),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(typography::MD)
                                    .text_color(th.muted)
                                    .child(hint),
                            ),
                    )
                    .child(
                        div()
                            .size(px(16.0))
                            .flex_shrink_0()
                            .when(selected == mode, |el| {
                                el.child(mark("icons/check.svg", 16.0, th.fg))
                            }),
                    ),
            );
        }
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .id("approval-dismiss")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.approvals.opened = None;
                            this.pending_composer_focus = true;
                            cx.notify();
                        }),
                    ),
            )
            .child(
                anchored()
                    .attach(self.approvals.anchor.get(), Anchor::TopRight)
                    .anchor(Anchor::BottomRight)
                    .offset(point(px(0.0), px(-8.0 + rise * motion.travel(6.0, 2.0))))
                    .snap_to_window_with_margin(px(12.0))
                    .child(menu),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::ChatApprovals;

    #[test]
    fn pending_approval_follows_first_send_without_changing_background_chats() {
        let mut modes = ChatApprovals::default();
        modes.select(Some("background"), Some(false));
        modes.select(None, Some(true));
        assert_eq!(modes.mode(Some("unrelated")), None);
        modes.start_chat("new");
        assert_eq!(modes.mode(None), None);
        assert_eq!(modes.mode(Some("new")), Some(true));
        assert_eq!(modes.mode(Some("background")), Some(false));
        modes.select(Some("new"), None);
        assert_eq!(modes.mode(Some("new")), None);
    }
}
