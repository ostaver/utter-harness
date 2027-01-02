use crate::theme::{hover_mix, radius, typography};
use crate::ui::animations::HOVER_CONTROL;
use crate::ui::app::UtterApp;
use crate::ui::text_input::{InlineHint, TextBuffer, TextInputEvent};
use gpui::prelude::FluentBuilder;
use gpui::*;

#[derive(Default)]
pub(in crate::ui) struct PredictionUi {
    // Ranks refer to the immutable current offer; retirement resets this state.
    inserted: Option<usize>,
    popup: Option<Picker>,
}

struct Picker {
    selected: usize,
    scroll: ScrollHandle,
}

#[derive(Debug, PartialEq, Eq)]
enum Suggestion {
    Complete(usize),
    More(usize),
}

#[derive(Debug, PartialEq, Eq)]
enum PredictionKey {
    Insert(usize),
    Open(usize),
    Select(usize),
}

fn at_draft_end(input: &TextBuffer) -> bool {
    input.cursor == input.value.len() && !input.has_selection() && !input.value.contains('\n')
}

impl PredictionUi {
    pub(in crate::ui) fn close(&mut self) {
        self.popup = None;
    }

    pub(in crate::ui) fn is_open(&self) -> bool {
        self.popup.is_some()
    }

    fn suggestion(&self, input: &TextBuffer, choices: &[String]) -> Option<Suggestion> {
        if self.is_open() || choices.is_empty() || !at_draft_end(input) {
            return None;
        }
        let typed = input.value.as_str();
        if choices.len() > 1
            && let Some(i) = self.inserted
            && choices.get(i)? == typed
        {
            return Some(Suggestion::More(i));
        }
        if let Some(i) = choices
            .iter()
            .position(|s| s.len() > typed.len() && s.starts_with(typed))
        {
            return Some(Suggestion::Complete(i));
        }
        if choices.len() > 1 {
            return choices
                .iter()
                .position(|s| s == typed)
                .map(Suggestion::More);
        }
        None
    }

    fn key(&self, key: &str, input: &TextBuffer, choices: &[String]) -> Option<PredictionKey> {
        if let Some(picker) = &self.popup {
            let count = choices.len();
            return match key {
                "up" => Some(PredictionKey::Select((picker.selected + count - 1) % count)),
                "down" => Some(PredictionKey::Select((picker.selected + 1) % count)),
                "enter" | "tab" => Some(PredictionKey::Insert(picker.selected)),
                _ => None,
            };
        }
        if !matches!(key, "tab" | "right") {
            return None;
        }
        match self.suggestion(input, choices)? {
            Suggestion::Complete(i) => Some(PredictionKey::Insert(i)),
            Suggestion::More(i) if key == "tab" => Some(PredictionKey::Open(i)),
            _ => None,
        }
    }

    fn can_pick(&self, input: &TextBuffer, choices: &[String]) -> bool {
        self.popup
            .as_ref()
            .is_some_and(|p| p.selected < choices.len())
            && choices.len() > 1
            && at_draft_end(input)
            && choices.contains(&input.value)
    }
}

impl UtterApp {
    pub(super) fn composer_hint(&self, cx: &App) -> Option<InlineHint<'_>> {
        if self.has_blocking_modal() {
            return None;
        }
        let input = self.composer_input.read(cx);
        if input.value.trim_start().starts_with("!!") {
            return None;
        }
        if let Some(sel) = self.slash_palette.selected_item() {
            let trigger: std::borrow::Cow<'_, str> = match sel {
                super::SlashSelection::Command(cmd) => cmd.trigger.into(),
                super::SlashSelection::LocalSkill(skill) => format!("/skill:{}", skill.name).into(),
            };
            let suffix = trigger.strip_prefix(&input.value)?.to_owned();
            return (!suffix.is_empty() && at_draft_end(input)).then(|| InlineHint {
                suffix: suffix.into(),
                marker: None,
            });
        }
        let choices = self.prediction_choices();
        let suffix = match self.prediction_ui.suggestion(input, choices)? {
            Suggestion::Complete(i) => choices[i][input.value.len()..].into(),
            Suggestion::More(_) => self
                .settings
                .language
                .prediction_more(choices.len() - 1)
                .into(),
        };
        Some(InlineHint {
            suffix,
            marker: Some(self.prediction_paint_marker()),
        })
    }

    fn can_pick_prediction(&self, cx: &App) -> bool {
        !self.has_blocking_modal()
            && !self.slash_palette.is_open()
            && self
                .prediction_ui
                .can_pick(self.composer_input.read(cx), self.prediction_choices())
    }

    pub(super) fn sync_prediction_popup(&mut self, window: &Window, cx: &App) {
        if self.prediction_ui.is_open()
            && (!self.composer_input.read(cx).focus_handle.is_focused(window)
                || !self.can_pick_prediction(cx))
        {
            self.prediction_ui.close();
        }
    }

    fn insert_prediction(&mut self, rank: usize, cx: &mut Context<Self>) {
        let choice = &self.prediction_choices()[rank];
        self.composer_input
            .update(cx, |input, cx| input.complete(choice, cx));
        self.prediction_ui.close();
        self.prediction_ui.inserted = Some(rank);
        self.prediction_accepted(rank);
        cx.notify();
    }

    pub(in crate::ui) fn prediction_input_event(
        &mut self,
        event: &TextInputEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        match event {
            TextInputEvent::Change(val) => {
                self.prediction_ui.close();
                self.prediction_ui.inserted = None;
                if !val.is_empty() {
                    self.cancel_pending_prediction();
                }
            }
            TextInputEvent::Submit(_) if self.prediction_ui.is_open() => {
                if self.can_pick_prediction(cx)
                    && let Some(picker) = &self.prediction_ui.popup
                {
                    self.insert_prediction(picker.selected, cx);
                } else {
                    self.prediction_ui.close();
                    cx.notify();
                }
                return true;
            }
            _ => {}
        }
        false
    }

    // Capture before TextInput can move a soft-wrapped caret, emit Submit, or
    // let Tab bubble to the window's focus traversal. Never use painted state.
    pub(super) fn prediction_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        if ks.modifiers.shift
            || ks.modifiers.alt
            || ks.modifiers.control
            || ks.modifiers.platform
            || self.has_blocking_modal()
            || self.slash_palette.is_open()
        {
            return;
        }
        let key = ks.key.as_str();
        if !matches!(key, "tab" | "right" | "enter" | "up" | "down") {
            return;
        }
        self.sync_prediction_popup(window, cx);
        // Repeating Right at the end of normal navigation isn't an explicit
        // acceptance. Likewise holding Enter after picking must not submit.
        if event.is_held && matches!(key, "tab" | "right" | "enter") {
            if self.prediction_ui.is_open()
                || (key != "right" && self.prediction_ui.inserted.is_some())
            {
                cx.stop_propagation();
            }
            return;
        }
        if !self.prediction_ui.is_open() && !matches!(key, "tab" | "right") {
            return;
        }
        match self
            .prediction_ui
            .key(key, self.composer_input.read(cx), self.prediction_choices())
        {
            Some(PredictionKey::Insert(rank)) => self.insert_prediction(rank, cx),
            Some(PredictionKey::Open(selected)) => {
                let scroll = ScrollHandle::new();
                scroll.scroll_to_item(selected);
                self.prediction_ui.popup = Some(Picker { selected, scroll });
                cx.notify();
            }
            Some(PredictionKey::Select(rank)) => {
                if let Some(picker) = &mut self.prediction_ui.popup {
                    picker.selected = rank;
                    picker.scroll.scroll_to_item(rank);
                    cx.notify();
                }
            }
            None => return,
        }
        cx.stop_propagation();
    }

    pub(super) fn prediction_popup(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let picker = self.prediction_ui.popup.as_ref()?;
        let theme = self.theme();
        let bw = theme.border_width();
        let marker = self.prediction_paint_marker();
        Some(
            div()
                .id("prediction-menu")
                .occlude()
                .absolute()
                .bottom(relative(1.0))
                .mb_2()
                .left_0()
                .right_0()
                .max_h(
                    (window.viewport_size().height - px(268.0))
                        .max(px(120.0))
                        .min(px(360.0)),
                )
                .rounded(radius::LG)
                .border(px(bw))
                .border_color(theme.glass_border_color(0.2))
                .bg(theme.surface)
                .shadow(theme.shadow_lg())
                .overflow_hidden()
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.prediction_ui.close();
                    cx.notify();
                }))
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .flex()
                .flex_col()
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            if bounds.intersects(&window.content_mask().bounds) {
                                marker.shown();
                            }
                        },
                    )
                    .absolute()
                    .size_full(),
                )
                .child(
                    div()
                        .id("prediction-scroll")
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&picker.scroll)
                        .p_1p5()
                        .children(self.prediction_choices().iter().enumerate().map(
                            |(rank, label)| {
                                let selected = picker.selected == rank;
                                let key = format!("cmp:prediction:{rank}");
                                let hp = self.hover_p(&key, HOVER_CONTROL, cx);
                                div()
                                    .id(("prediction", rank))
                                    .cursor_pointer()
                                    .role(Role::Button)
                                    .rounded(radius::SM)
                                    .px_2p5()
                                    .py_2()
                                    .text_size(typography::BODY)
                                    .text_color(theme.fg)
                                    .bg(if selected {
                                        theme.accent_soft
                                    } else {
                                        hover_mix(theme.surface, theme.surface_2, hp)
                                    })
                                    .when(theme.contrast, |el| {
                                        el.border(px(1.5)).border_color(if selected {
                                            theme.accent
                                        } else {
                                            gpui::rgba(0x00000000)
                                        })
                                    })
                                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                        this.set_hover(&key, *hovered, cx);
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            window.prevent_default();
                                            if this.can_pick_prediction(cx)
                                                && rank < this.prediction_choices().len()
                                            {
                                                this.insert_prediction(rank, cx);
                                            }
                                        }),
                                    )
                                    .child(label.clone())
                            },
                        )),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Picker, PredictionKey, PredictionUi, ScrollHandle, Suggestion, TextBuffer};

    #[test]
    fn strict_prefix_uses_first_match_and_yields_to_navigation() {
        let choices = ["Ship".into(), "試す".into(), "試合".into()];
        let ui = PredictionUi::default();
        let mut input = TextBuffer::new(true);
        assert_eq!(
            ui.suggestion(&input, &choices),
            Some(Suggestion::Complete(0))
        );
        input.set_value("試");
        assert_eq!(
            ui.suggestion(&input, &choices),
            Some(Suggestion::Complete(1))
        );
        input.set_cursor(0, false);
        assert_eq!(ui.suggestion(&input, &choices), None);
        input.set_cursor(input.value.len(), true);
        assert_eq!(ui.suggestion(&input, &choices), None);
        for draft in ["/", "@", " ", "S\n"] {
            input.set_value(draft);
            assert_eq!(ui.suggestion(&input, &choices), None);
        }
    }

    #[test]
    fn right_does_not_steal_navigation_and_tab_reopens_at_exact_choice() {
        let choices = ["Go".into(), "Stop".into()];
        let mut input = TextBuffer::new(true);
        input.set_value("St");
        let mut ui = PredictionUi::default();
        assert_eq!(
            ui.key("right", &input, &choices),
            Some(PredictionKey::Insert(1))
        );
        input.set_cursor(0, false);
        assert_eq!(ui.key("right", &input, &choices), None);
        input.set_value("Stop");
        assert_eq!(ui.key("right", &input, &choices), None);
        assert_eq!(
            ui.key("tab", &input, &choices),
            Some(PredictionKey::Open(1))
        );
        ui.popup = Some(Picker {
            selected: 1,
            scroll: ScrollHandle::new(),
        });
        assert_eq!(
            ui.key("down", &input, &choices),
            Some(PredictionKey::Select(0))
        );
        assert_eq!(
            ui.key("enter", &input, &choices),
            Some(PredictionKey::Insert(1))
        );
        assert_eq!(ui.key("right", &input, &choices), None);
    }

    #[test]
    fn accepted_short_choice_lists_alternatives_instead_of_extending_again() {
        let choices = ["Go".into(), "Go further".into()];
        let mut input = TextBuffer::new(true);
        input.set_value("Go");
        let mut ui = PredictionUi::default();
        assert_eq!(
            ui.suggestion(&input, &choices),
            Some(Suggestion::Complete(1))
        );
        ui.inserted = Some(0);
        assert_eq!(ui.suggestion(&input, &choices), Some(Suggestion::More(0)));
        assert_eq!(ui.suggestion(&input, &choices[..1]), None);
        ui.popup = Some(Picker {
            selected: 1,
            scroll: ScrollHandle::new(),
        });
        assert_eq!(ui.suggestion(&input, &choices), None);
        assert!(ui.can_pick(&input, &choices));
        assert!(!ui.can_pick(&input, &[]));
        input.set_cursor(0, false);
        assert!(!ui.can_pick(&input, &choices));
        input.set_value("Go!");
        assert!(!ui.can_pick(&input, &choices));
    }
}
