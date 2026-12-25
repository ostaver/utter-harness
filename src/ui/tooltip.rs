use super::app::UtterApp;
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::{cell::Cell, rc::Rc};

pub(super) trait ControlHint {
    fn hint(self, label: &'static str, cx: &Context<UtterApp>) -> Self;
    fn modal_hint(self, label: &'static str, cx: &Context<UtterApp>) -> Self;
    fn context_hint(self, label: &'static str, cx: &Context<UtterApp>) -> Self;
}

impl ControlHint for Stateful<Div> {
    fn hint(self, label: &'static str, cx: &Context<UtterApp>) -> Self {
        attach(self.aria_label(label), Some(label), false, cx)
    }

    fn modal_hint(self, label: &'static str, cx: &Context<UtterApp>) -> Self {
        attach(self.aria_label(label), Some(label), true, cx)
    }

    fn context_hint(self, label: &'static str, cx: &Context<UtterApp>) -> Self {
        attach(self.aria_label(label), None, false, cx)
    }
}

// Keep GPUI's delayed hover and dismissal, but anchor to the whole control
// rather than the pointer, which can rest against either edge of the button.
fn attach(
    button: Stateful<Div>,
    label: Option<&'static str>,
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
    label: Option<&'static str>,
    modal: bool,
    target: Bounds<Pixels>,
}

impl Render for Hint {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(owner) = self.owner.upgrade() else {
            return div();
        };
        if !self.modal && owner.read(cx).has_blocking_modal() {
            return div();
        }
        let theme = owner.read(cx).theme();
        let (content, corner) = match self.label {
            Some(label) => (
                div()
                    .whitespace_nowrap()
                    .px_2p5()
                    .py_1()
                    .text_size(px(11.2))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg)
                    .child(label),
                Anchor::TopCenter,
            ),
            None => (
                owner.update(cx, |app, _| {
                    let used = app.estimate_chat_tokens();
                    app.context_hint_body(used)
                }),
                Anchor::TopLeft,
            ),
        };
        let card = content
            .rounded(px(7.0))
            .when(theme.contrast, |el| {
                el.border(px(1.5)).border_color(theme.line_strong)
            })
            .bg(theme.surface)
            .shadow(theme.shadow_md());
        div().child(
            anchored()
                .attach(self.target, corner)
                .anchor(if self.label.is_some() {
                    Anchor::BottomCenter
                } else {
                    Anchor::BottomLeft
                })
                .offset(point(px(0.0), px(-8.0)))
                .snap_to_window_with_margin(px(12.0))
                .child(card),
        )
    }
}
