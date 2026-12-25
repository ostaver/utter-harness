use super::app::UtterApp;
use crate::theme::{radius, typography};
use gpui::*;
use std::{cell::Cell, rc::Rc};

pub(super) trait ControlHint {
    fn hint(self, label: &'static str, cx: &Context<UtterApp>) -> Self;
    fn hint_text(self, label: impl Into<SharedString>, cx: &Context<UtterApp>) -> Self;
    fn modal_hint(self, label: &'static str, cx: &Context<UtterApp>) -> Self;
    fn context_hint(self, label: &'static str, cx: &Context<UtterApp>) -> Self;
}

impl ControlHint for Stateful<Div> {
    fn hint(self, label: &'static str, cx: &Context<UtterApp>) -> Self {
        attach(
            self.aria_label(label),
            Some(SharedString::from(label)),
            false,
            cx,
        )
    }

    fn hint_text(self, label: impl Into<SharedString>, cx: &Context<UtterApp>) -> Self {
        let label = label.into();
        attach(self.aria_label(label.clone()), Some(label), false, cx)
    }

    fn modal_hint(self, label: &'static str, cx: &Context<UtterApp>) -> Self {
        attach(
            self.aria_label(label),
            Some(SharedString::from(label)),
            true,
            cx,
        )
    }

    fn context_hint(self, label: &'static str, cx: &Context<UtterApp>) -> Self {
        attach(self.aria_label(label), None, false, cx)
    }
}

// Keep GPUI's delayed hover and dismissal, but anchor to the whole control
// rather than the pointer, which can rest against either edge of the button.
fn attach(
    button: Stateful<Div>,
    label: Option<SharedString>,
    modal: bool,
    cx: &Context<UtterApp>,
) -> Stateful<Div> {
    let owner = cx.weak_entity();
    let bounds = Rc::new(Cell::new(Bounds::default()));
    let target = bounds.clone();
    button
        .child(
            canvas(move |rect, _, _| target.set(rect), |_, _, _, _| {})
                .absolute()
                .inset_0(),
        )
        .tooltip(move |_, cx| {
            let label = label.clone();
            cx.new(|_| Hint {
                owner: owner.clone(),
                label,
                modal,
                target: bounds.get(),
            })
            .into()
        })
}

struct Hint {
    owner: WeakEntity<UtterApp>,
    label: Option<SharedString>,
    modal: bool,
    target: Bounds<Pixels>,
}

impl Render for Hint {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(owner) = self.owner.upgrade() else {
            return div();
        };
        if !self.modal {
            let app = owner.read(cx);
            if app.has_blocking_modal() || app.tab_context_menu.is_some() {
                return div();
            }
        }
        let theme = owner.read(cx).theme();
        let (content, attach_corner, anchor_corner, offset_y) = match &self.label {
            Some(label) => (
                div()
                    .whitespace_nowrap()
                    .max_w(px(360.0))
                    .overflow_hidden()
                    .text_ellipsis()
                    .px_2p5()
                    .py_1()
                    .text_size(typography::CAPTION)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg)
                    .child(label.clone()),
                Anchor::TopCenter,
                Anchor::BottomCenter,
                px(-8.0),
            ),
            None => (
                owner.update(cx, |app, _| app.context_hint_body()),
                Anchor::TopRight,
                Anchor::BottomRight,
                px(-10.0),
            ),
        };
        let is_popover = self.label.is_none();
        let card = content
            .rounded(if is_popover { radius::MD } else { radius::SM })
            .border(px(theme.border_width()))
            .border_color(theme.border_strong())
            .bg(theme.surface)
            .shadow(if is_popover {
                theme.shadow_lg()
            } else {
                theme.shadow_md()
            });
        div().child(
            anchored()
                .attach(self.target, attach_corner)
                .anchor(anchor_corner)
                .offset(point(px(0.0), offset_y))
                .snap_to_window_with_margin(px(12.0))
                .child(card),
        )
    }
}
