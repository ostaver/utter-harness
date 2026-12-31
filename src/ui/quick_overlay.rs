//! Always-on-top Quick Composer overlay window.
//!
//! Created on demand when toggled via the global shortcut or tray menu and
//! completely removed (`window.remove_window()`) when closed or submitted, so
//! it holds zero GPU swapchain memory and requests zero frames while hidden.

use crate::assets::{FONT_MONO, FONT_SANS};
use crate::models::MotionMode;
use crate::theme::{hover_mix, radius, reveal, typography, with_alpha};
use crate::ui::animations::{HOVER_CONTROL, HOVER_ICON, HoverSet, MotionCue};
use crate::ui::app::UtterApp;
use crate::ui::text_input::{TextInput, TextInputEvent};
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

// On Windows, `WindowKind::PopUp` gets a native DWM shadow and rounded frame
// around the full HWND, so the card fills the window edge-to-edge without an
// outer transparent gutter. On macOS/Linux the card draws its own shadow inside
// a transparent 16 px margin.
#[cfg(target_os = "windows")]
pub const OVERLAY_WIDTH: f32 = 640.0;
#[cfg(not(target_os = "windows"))]
pub const OVERLAY_WIDTH: f32 = 672.0;
#[cfg(target_os = "windows")]
pub const OVERLAY_HEIGHT: f32 = 192.0;
#[cfg(not(target_os = "windows"))]
pub const OVERLAY_HEIGHT: f32 = 224.0;
const OVERLAY_HEADER_H: f32 = 36.0;
const OVERLAY_BODY_MIN_H: f32 = 76.0;

/// Computes `(display_id, bounds)` centered in the upper third of the monitor
/// containing the cursor (falling back to the primary display), clamped cleanly
/// within display bounds.
pub fn quick_overlay_bounds(cx: &App) -> (Option<DisplayId>, Bounds<Pixels>) {
    let target_size = size(px(OVERLAY_WIDTH), px(OVERLAY_HEIGHT));
    let displays = cx.displays();
    let display = crate::tray::cursor_monitor_id()
        .and_then(|monitor_id| displays.iter().find(|d| u64::from(d.id()) == monitor_id))
        .cloned()
        .or_else(|| cx.primary_display())
        .or_else(|| displays.first().cloned());

    if let Some(d) = display {
        let db = d.visible_bounds();
        let ox = f32::from(db.origin.x);
        let oy = f32::from(db.origin.y);
        let dw = f32::from(db.size.width);
        let dh = f32::from(db.size.height);
        let w = OVERLAY_WIDTH.min((dw - 32.0).max(320.0));
        let h = OVERLAY_HEIGHT.min((dh - 32.0).max(160.0));
        let x = ox + (dw - w) * 0.5;
        let y = (oy + dh * 0.22).clamp(oy + 16.0, (oy + dh - h - 16.0).max(oy + 16.0));
        (
            Some(d.id()),
            Bounds::new(point(px(x), px(y)), size(px(w), px(h))),
        )
    } else {
        (None, Bounds::centered(None, target_size, cx))
    }
}

pub struct QuickOverlayView {
    main: WindowHandle<UtterApp>,
    input: Entity<TextInput>,
    // None means an explicitly new chat, not whichever tab is active at send.
    target_chat: Option<String>,
    opened_at: Instant,
    caret_reset_at: Instant,
    hovers: Entity<HoverSet>,
    last_tick_at: Instant,
    frame_was_animating: bool,
}

impl QuickOverlayView {
    pub fn new(main: WindowHandle<UtterApp>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (language, send_on_enter, target_chat) = main
            .read(cx)
            .map(|a| {
                (
                    a.settings.language,
                    a.settings.send_on_enter,
                    a.active_id.clone(),
                )
            })
            .unwrap_or_default();

        let input = cx.new(|cx| {
            let mut ti = TextInput::new(language.quick_overlay_placeholder(), true, cx)
                .with_submit_on_enter(send_on_enter);
            ti.focus_handle = ti.focus_handle.clone().tab_index(0).tab_stop(true);
            ti
        });
        let hovers = cx.new(|_| HoverSet::default());
        let now = Instant::now();

        cx.observe(&input, |this, _, cx| {
            this.caret_reset_at = Instant::now();
            cx.notify();
        })
        .detach();
        cx.observe(&hovers, |_, _, cx| cx.notify()).detach();

        // Close through the current Window, not a nested update of the same
        // handle: GPUI temporarily removes that handle while delivering input.
        cx.subscribe_in(
            &input,
            window,
            |this, _, event: &TextInputEvent, window, cx| match event {
                TextInputEvent::Submit(_) => this.submit(window, cx),
                TextInputEvent::Escape => window.remove_window(),
                _ => {}
            },
        )
        .detach();

        cx.spawn(async move |this, cx| {
            loop {
                smol::Timer::after(Duration::from_millis(530)).await;
                if this
                    .update(cx, |this, cx| {
                        if this
                            .main
                            .read(cx)
                            .is_ok_and(|a| a.settings.motion.animated())
                        {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        let fh = input.read(cx).focus_handle.clone();
        window.focus(&fh, cx);

        Self {
            main,
            input,
            target_chat,
            opened_at: now,
            caret_reset_at: now,
            hovers,
            last_tick_at: now,
            frame_was_animating: false,
        }
    }

    fn submit(&self, window: &mut Window, cx: &mut Context<Self>) {
        let sent = self.main.update(cx, |app, main_window, cx| {
            let prompt = self.input.read(cx).value.trim().to_owned();
            if !app.submit_from_quick_overlay(prompt, self.target_chat.as_deref(), cx) {
                return false;
            }
            app.on_restored_from_tray(main_window, cx);
            true
        });
        if matches!(sent, Ok(true)) {
            window.remove_window();
        } else {
            cx.notify();
        }
    }

    fn hover_p(&self, key: &str, dur: f32, cx: &mut Context<Self>) -> f32 {
        self.hovers.update(cx, |h, _| h.progress(key, dur))
    }

    fn set_hover(&self, key: &str, hovered: bool, cx: &mut Context<Self>) {
        self.hovers.update(cx, |h, _| h.set(key, hovered));
        cx.notify();
    }

    fn caret_on(&self, motion: MotionMode) -> bool {
        !motion.animated()
            || ((self.caret_reset_at.elapsed().as_secs_f32() / 0.53) as u64).is_multiple_of(2)
    }
}

fn attach_overlay_hint(
    button: Stateful<Div>,
    label: &'static str,
    theme: crate::theme::UtterTheme,
) -> Stateful<Div> {
    let bounds = Rc::new(Cell::new(Bounds::default()));
    let target = bounds.clone();
    button
        .aria_label(label)
        .child(
            canvas(move |rect, _, _| target.set(rect), |_, _, _, _| {})
                .absolute()
                .inset_0(),
        )
        .tooltip(move |_, cx| {
            let bounds = bounds.get();
            cx.new(move |_| OverlayHint {
                label,
                theme,
                target: bounds,
            })
            .into()
        })
}

struct OverlayHint {
    label: &'static str,
    theme: crate::theme::UtterTheme,
    target: Bounds<Pixels>,
}

impl Render for OverlayHint {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let card = div()
            .whitespace_nowrap()
            .px_2p5()
            .py_1()
            .text_size(typography::CAPTION)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.fg)
            .rounded(radius::SM)
            .border(px(theme.border_width()))
            .border_color(theme.border_strong())
            .bg(theme.surface)
            .shadow(theme.shadow_md())
            .child(self.label);
        div().child(
            anchored()
                .attach(self.target, Anchor::TopCenter)
                .anchor(Anchor::BottomCenter)
                .offset(point(px(0.0), px(-8.0)))
                .snap_to_window_with_margin(px(8.0))
                .child(card),
        )
    }
}

impl Render for QuickOverlayView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Ok(app) = self.main.read(cx) else {
            window.remove_window();
            return div().id("quick-overlay-root");
        };
        let theme = app.theme();
        let motion = app.settings.motion;
        let text = app.settings.language;
        let send_on_enter = app.settings.send_on_enter;
        let has_active_chat = app.active_id.is_some() || self.target_chat.is_some();
        let prompt = self.input.read(cx).value.trim();
        let blocker = app.quick_overlay_blocker(self.target_chat.as_deref(), prompt, cx);
        let can_send = blocker.is_none() && !prompt.is_empty();
        let header_label = blocker.map(str::to_owned).unwrap_or_else(|| {
            app.selection_for(self.target_chat.as_deref())
                .model
                .to_owned()
        });
        let now = Instant::now();
        let dt = if self.frame_was_animating {
            now.saturating_duration_since(self.last_tick_at)
                .as_secs_f32()
                .min(0.08)
        } else {
            0.0
        };
        self.last_tick_at = now;
        self.hovers.update(cx, |h, _| h.tick(dt, motion));

        let reveal_p = motion.progress(
            MotionCue::PopoverIn,
            now.saturating_duration_since(self.opened_at).as_secs_f32(),
        );
        let (opacity, rest) = reveal(reveal_p);
        let animating = (!cfg!(target_os = "windows") && motion.animated() && reveal_p < 1.0)
            || self.hovers.read(cx).is_animating();
        if animating {
            window.request_animation_frame();
        }
        self.frame_was_animating = animating;

        let send_key_label = if send_on_enter {
            "Enter"
        } else if cfg!(target_os = "macos") {
            "⌘Enter"
        } else {
            "Ctrl+Enter"
        };

        let hp_open = self.hover_p("ovl:open", HOVER_ICON, cx);
        let hp_close = self.hover_p("ovl:close", HOVER_ICON, cx);
        let hp_new = self.hover_p("ovl:new", HOVER_CONTROL, cx);
        let hp_cur = self.hover_p("ovl:cur", HOVER_CONTROL, cx);
        let hp_send = self.hover_p("ovl:send", HOVER_CONTROL, cx);
        let clear = rgba(0x0000_0000);
        let bw = px(theme.border_width());

        let caret_on = self.caret_on(motion);
        let input_el = self.input.update(cx, |ti, cx| {
            if ti.placeholder != text.quick_overlay_placeholder() {
                ti.placeholder = text.quick_overlay_placeholder().to_owned();
            }
            ti.set_submit_on_enter(send_on_enter);
            ti.render_input(
                theme,
                window,
                cx,
                (px(OVERLAY_BODY_MIN_H), typography::BODY),
                caret_on,
                None,
            )
            .into_any_element()
        });

        div()
            .id("quick-overlay-root")
            .on_key_down(|event: &KeyDownEvent, window, _| {
                if !event.is_held && event.keystroke.key.as_str() == "escape" {
                    window.remove_window();
                }
            })
            .size_full()
            .when(!cfg!(target_os = "windows"), |el| el.p_4().bg(clear))
            .when(cfg!(target_os = "windows"), |el| el.bg(theme.surface))
            .font_family(FONT_SANS)
            .text_color(theme.fg)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .when(!cfg!(target_os = "windows"), |el| {
                        el.mt(px(rest * motion.travel(10.0, 4.0)))
                            .opacity(opacity)
                            .rounded(radius::XL)
                            .shadow(theme.shadow_lg())
                    })
                    .when(cfg!(target_os = "windows"), |el| el.rounded(radius::MD))
                    .border(bw)
                    .border_color(theme.border_strong())
                    .bg(theme.surface)
                    .overflow_hidden()
                    .child(
                        // Header: drag region strictly on left brand/model/spacer, never on buttons.
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .h(px(OVERLAY_HEADER_H))
                            .px_3()
                            .border_b(bw)
                            .border_color(theme.hairline())
                            .bg(theme.surface)
                            .child(
                                div()
                                    .flex()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .items_center()
                                    .gap_2()
                                    .window_control_area(WindowControlArea::Drag)
                                    .child(
                                        svg()
                                            .path("utter-swirl.svg")
                                            .size(px(14.0))
                                            .text_color(theme.accent),
                                    )
                                    .child(
                                        div()
                                            .text_size(typography::MD)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.fg)
                                            .whitespace_nowrap()
                                            .child(text.quick_overlay_title()),
                                    )
                                    .when(!header_label.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded(radius::XS)
                                                .bg(theme.surface_2)
                                                .font_family(FONT_MONO)
                                                .text_size(typography::CAPTION)
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(if blocker.is_some() {
                                                    theme.accent_ink
                                                } else {
                                                    theme.muted
                                                })
                                                .truncate()
                                                .child(header_label),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .gap_1()
                                    .child(attach_overlay_hint(
                                        div()
                                            .id("quick-overlay-open-main")
                                            .role(Role::Button)
                                            .tab_index(0)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .size(px(26.0))
                                            .rounded(radius::SM)
                                            .cursor_pointer()
                                            .bg(hover_mix(clear, theme.surface_2, hp_open))
                                            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                                this.set_hover("ovl:open", *h, cx);
                                            }))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                let _ = this
                                                    .main
                                                    .update(cx, UtterApp::on_restored_from_tray);
                                                if this.input.read(cx).value.is_empty() {
                                                    window.remove_window();
                                                }
                                            }))
                                            .child(
                                                svg()
                                                    .path("icons/maximize.svg")
                                                    .size(px(14.0))
                                                    .text_color(hover_mix(
                                                        theme.muted,
                                                        theme.fg,
                                                        hp_open,
                                                    )),
                                            ),
                                        text.quick_overlay_open_main(),
                                        theme,
                                    ))
                                    .child(attach_overlay_hint(
                                        div()
                                            .id("quick-overlay-close")
                                            .role(Role::Button)
                                            .tab_index(0)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .size(px(26.0))
                                            .rounded(radius::SM)
                                            .cursor_pointer()
                                            .bg(hover_mix(clear, theme.accent_soft, hp_close))
                                            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                                this.set_hover("ovl:close", *h, cx);
                                            }))
                                            .on_click(|_, window, _| window.remove_window())
                                            .child(
                                                svg()
                                                    .path("icons/close.svg")
                                                    .size(px(14.0))
                                                    .text_color(hover_mix(
                                                        theme.muted,
                                                        theme.danger,
                                                        hp_close,
                                                    )),
                                            ),
                                        text.quick_overlay_close(),
                                        theme,
                                    )),
                            ),
                    )
                    .child(
                        // Multiline prompt body
                        div()
                            .flex()
                            .flex_1()
                            .min_h(px(OVERLAY_BODY_MIN_H))
                            .px_4()
                            .py_3()
                            .text_size(typography::BODY)
                            .line_height(typography::LEADING_RELAXED)
                            .child(input_el),
                    )
                    .child(
                        // Footer: target toggle, key hints, and Send button
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .px_3()
                            .py_2()
                            .border_t(bw)
                            .border_color(theme.hairline())
                            .bg(theme.surface)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .when(has_active_chat, |el| {
                                        el.child(
                                            div()
                                                .id("quick-overlay-target-new")
                                                .role(Role::Button)
                                                .tab_index(0)
                                                .px_2p5()
                                                .py_1()
                                                .rounded(radius::MD)
                                                .cursor_pointer()
                                                .text_size(typography::SM)
                                                .font_weight(if self.target_chat.is_none() {
                                                    FontWeight::SEMIBOLD
                                                } else {
                                                    FontWeight::MEDIUM
                                                })
                                                .bg(if self.target_chat.is_none() {
                                                    theme.accent_soft
                                                } else {
                                                    hover_mix(clear, theme.surface_2, hp_new)
                                                })
                                                .text_color(if self.target_chat.is_none() {
                                                    theme.accent_ink
                                                } else {
                                                    hover_mix(theme.muted, theme.fg, hp_new)
                                                })
                                                .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                                    this.set_hover("ovl:new", *h, cx);
                                                }))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.target_chat = None;
                                                    cx.notify();
                                                }))
                                                .child(text.quick_overlay_new_chat()),
                                        )
                                        .child(
                                            div()
                                                .id("quick-overlay-target-current")
                                                .role(Role::Button)
                                                .tab_index(0)
                                                .px_2p5()
                                                .py_1()
                                                .rounded(radius::MD)
                                                .cursor_pointer()
                                                .text_size(typography::SM)
                                                .font_weight(if self.target_chat.is_some() {
                                                    FontWeight::SEMIBOLD
                                                } else {
                                                    FontWeight::MEDIUM
                                                })
                                                .bg(if self.target_chat.is_some() {
                                                    theme.accent_soft
                                                } else {
                                                    hover_mix(clear, theme.surface_2, hp_cur)
                                                })
                                                .text_color(if self.target_chat.is_some() {
                                                    theme.accent_ink
                                                } else {
                                                    hover_mix(theme.muted, theme.fg, hp_cur)
                                                })
                                                .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                                    this.set_hover("ovl:cur", *h, cx);
                                                }))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    if let Ok(app) = this.main.read(cx) {
                                                        this.target_chat = app.active_id.clone();
                                                    }
                                                    cx.notify();
                                                }))
                                                .child(text.quick_overlay_current_chat()),
                                        )
                                    })
                                    .when(!has_active_chat, |el| {
                                        el.child(
                                            div()
                                                .px_2p5()
                                                .py_1()
                                                .text_size(typography::SM)
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.muted)
                                                .child(text.quick_overlay_new_chat()),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded(radius::XS)
                                            .border(bw)
                                            .border_color(theme.hairline())
                                            .bg(theme.surface_2)
                                            .font_family(FONT_MONO)
                                            .text_size(typography::MICRO)
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(theme.muted)
                                            .child(text.quick_overlay_esc_hint()),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded(radius::XS)
                                            .border(bw)
                                            .border_color(theme.hairline())
                                            .bg(theme.surface_2)
                                            .font_family(FONT_MONO)
                                            .text_size(typography::MICRO)
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(theme.muted)
                                            .child(send_key_label),
                                    )
                                    .child(
                                        div()
                                            .id("quick-overlay-send")
                                            .role(Role::Button)
                                            .tab_index(0)
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .px_3()
                                            .py_1p5()
                                            .rounded(radius::MD)
                                            .text_size(typography::SM)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .when(can_send, |el| el.cursor_pointer())
                                            .bg(if can_send {
                                                Hsla::from(hover_mix(
                                                    theme.accent,
                                                    theme.accent_hover,
                                                    hp_send,
                                                ))
                                            } else {
                                                with_alpha(theme.surface_2, 0.7)
                                            })
                                            .text_color(if can_send {
                                                theme.on_accent
                                            } else {
                                                theme.muted
                                            })
                                            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                                this.set_hover("ovl:send", *h, cx);
                                            }))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.submit(window, cx);
                                            }))
                                            .child(text.quick_overlay_send())
                                            .child(
                                                svg()
                                                    .path("icons/send-arrow.svg")
                                                    .size(px(12.0))
                                                    .text_color(if can_send {
                                                        theme.on_accent
                                                    } else {
                                                        theme.muted
                                                    }),
                                            ),
                                    ),
                            ),
                    ),
            )
    }
}
