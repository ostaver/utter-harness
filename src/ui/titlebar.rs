//! Custom Utter Harness titlebar: the OS caption is hidden and this strip is drawn instead.
//! Left: bold "Utter Harness" pill inside a drag region aligned to the main stage's left edge
//! (inset past the native traffic lights on macOS when not in fullscreen).
//! Middle: folder tabs sitting directly above the main stage, followed by remaining drag space.
//! Right: bold window glyphs (minimize / maximize-restore / close) on Windows/Linux.

use crate::theme::hover_mix;
use crate::theme::radius;
#[cfg(not(target_os = "macos"))]
use crate::ui::animations::HOVER_ICON;
use crate::ui::app::UtterApp;
use crate::ui::tabs::{STAGE_SEAM_OVERLAP, stage_border};
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::cell::Cell;

pub const TITLEBAR_HEIGHT: f32 = 38.0;
const EXPANDED_SIDEBAR_W: f32 = 280.0;
const BRAND_LEFT_PAD: f32 = 8.0;
/// Clears the three native macOS traffic light buttons (positioned at x=12, ~56 px span) plus breathing room.
const MACOS_TRAFFIC_LIGHT_INSET: f32 = 76.0;
const BRAND_RIGHT_GAP: f32 = 10.0;
const DEFAULT_BRAND_PILL_W: f32 = 128.0;

fn brand_left_pad(is_macos: bool, is_fullscreen: bool) -> f32 {
    if is_macos && !is_fullscreen {
        MACOS_TRAFFIC_LIGHT_INSET
    } else {
        BRAND_LEFT_PAD
    }
}

impl UtterApp {
    pub fn render_titlebar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme();
        let brand_w = window.use_state(cx, |_, _| Cell::new(DEFAULT_BRAND_PILL_W));
        let measured_brand_w = brand_w.read(cx).get();
        let left_pad = brand_left_pad(cfg!(target_os = "macos"), window.is_fullscreen());
        let min_left_w = left_pad + measured_brand_w + BRAND_RIGHT_GAP;
        let sb_eased = self.sidebar_anim;
        let expanded_left_w = EXPANDED_SIDEBAR_W.max(min_left_w);
        let left_gutter_w = min_left_w + (expanded_left_w - min_left_w) * sb_eased;
        let stage_left = sb_eased * EXPANDED_SIDEBAR_W + (1.0 - sb_eased) * 10.0;
        let stage_left_gap = (left_gutter_w - stage_left).max(0.0);
        let tabs_visible = self.tab_motion.is_visible();

        let overlay_h = TITLEBAR_HEIGHT + stage_border(theme.contrast_factor) + STAGE_SEAM_OVERLAP;

        #[cfg(not(target_os = "macos"))]
        let window_controls = {
            let maximized = matches!(
                window.window_bounds(),
                WindowBounds::Maximized(_) | WindowBounds::Fullscreen(_)
            );
            let hp_min = self.hover_p("win:min", HOVER_ICON, cx);
            let hp_max = self.hover_p("win:max", HOVER_ICON, cx);
            let hp_close = self.hover_p("win:close", HOVER_ICON, cx);
            let clear = gpui::rgba(0x00000000);
            let resting = hover_mix(theme.muted, theme.fg, 0.45);
            let glyph = |p: f32| hover_mix(resting, theme.fg, p);
            let tint = |p: f32| hover_mix(clear, theme.surface_2, p);

            div()
                .flex()
                .flex_none()
                .items_center()
                .h(px(TITLEBAR_HEIGHT))
                .pr(px(4.0))
                .child(
                    window_control_button(
                        "win-min-btn",
                        "icons/win-min.svg",
                        WindowControlArea::Min,
                        tint(hp_min),
                        glyph(hp_min),
                    )
                    .on_hover(cx.listener(|this, h: &bool, _, cx| {
                        this.set_hover("win:min", *h, cx);
                    })),
                )
                .child(
                    window_control_button(
                        "win-max-btn",
                        if maximized {
                            "icons/win-restore.svg"
                        } else {
                            "icons/win-max.svg"
                        },
                        WindowControlArea::Max,
                        tint(hp_max),
                        glyph(hp_max),
                    )
                    .on_hover(cx.listener(|this, h: &bool, _, cx| {
                        this.set_hover("win:max", *h, cx);
                    })),
                )
                .child(
                    window_control_button(
                        "win-close-btn",
                        "icons/win-close.svg",
                        WindowControlArea::Close,
                        hover_mix(clear, theme.accent_soft, hp_close),
                        hover_mix(resting, theme.danger, hp_close),
                    )
                    .on_hover(cx.listener(|this, h: &bool, _, cx| {
                        this.set_hover("win:close", *h, cx);
                    })),
                )
        };

        #[cfg(target_os = "macos")]
        let window_controls = div().flex_none().w(px(8.0)).h(px(TITLEBAR_HEIGHT));

        div()
            .id("utter-titlebar")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(overlay_h))
            .child(
                // Paint the titlebar chrome only across TITLEBAR_HEIGHT so the extra
                // 2.5px overlap below carries solely the active folder tab's bottom seam.
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(TITLEBAR_HEIGHT))
                    .bg(theme.sidebar),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .items_start()
                    .w_full()
                    .h_full()
                    .child(
                        // Left brand pill & drag zone. Keeps `LEFTMOST_TAB` flush-left with the
                        // main stage (280px) while the sidebar is open, and slides cleanly
                        // right beside "Utter Harness" when the sidebar collapses.
                        div()
                            .flex()
                            .flex_none()
                            .w(px(left_gutter_w))
                            .h(px(TITLEBAR_HEIGHT))
                            .items_center()
                            .pl(px(left_pad))
                            .overflow_hidden()
                            .window_control_area(WindowControlArea::Drag)
                            .on_children_prepainted({
                                let brand_w = brand_w.clone();
                                move |bounds, window, cx| {
                                    if let Some(pill) = bounds.first() {
                                        let w: f32 = pill.size.width.into();
                                        if w > 1.0 && (w - brand_w.read(cx).get()).abs() > 0.5 {
                                            brand_w.read(cx).set(w);
                                            window.refresh();
                                        }
                                    }
                                }
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .gap(px(7.0))
                                    .h(px(26.0))
                                    .pl(px(9.0))
                                    .pr(px(11.0))
                                    .rounded(radius::MD)
                                    .bg(hover_mix(theme.surface_2, theme.line, 0.25))
                                    .child(
                                        svg()
                                            .path("utter-swirl.svg")
                                            .size(px(14.0))
                                            .text_color(theme.accent),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(theme.fg)
                                            .whitespace_nowrap()
                                            .child("Utter Harness"),
                                    ),
                            ),
                    )
                    .when(tabs_visible, |el| {
                        let win_controls_w = if cfg!(target_os = "macos") {
                            8.0
                        } else {
                            124.0
                        };
                        let available_strip_w = (f32::from(window.viewport_size().width)
                            - left_gutter_w
                            - win_controls_w
                            - 24.0)
                            .max(0.0);
                        el.child(self.render_tab_strip(
                            stage_left_gap,
                            available_strip_w,
                            window,
                            cx,
                        ))
                    })
                    .child(
                        // Remaining empty space is draggable; stays at least 24px wide
                        // even when the tab strip overflows so the window stays movable.
                        div()
                            .flex_1()
                            .min_w(px(24.0))
                            .h(px(TITLEBAR_HEIGHT))
                            .window_control_area(WindowControlArea::Drag),
                    )
                    .child(window_controls),
            )
    }
}

/// A native window control: the OS handles clicks via the control area; we paint only
/// a bold rounded glyph and a soft rounded hover tint (no resting fill).
#[cfg(not(target_os = "macos"))]
fn window_control_button(
    id: &'static str,
    icon_path: &'static str,
    area: WindowControlArea,
    tint: Rgba,
    glyph_color: Rgba,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(40.0))
        .h(px(TITLEBAR_HEIGHT))
        .window_control_area(area)
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .w(px(32.0))
                .h(px(26.0))
                .rounded(radius::SM)
                .bg(tint)
                .child(svg().path(icon_path).size(px(13.5)).text_color(glyph_color)),
        )
}

#[cfg(test)]
mod tests {
    use super::{BRAND_LEFT_PAD, MACOS_TRAFFIC_LIGHT_INSET, brand_left_pad};

    #[test]
    fn brand_left_pad_clears_macos_traffic_lights_unless_fullscreen() {
        assert_eq!(brand_left_pad(true, false), MACOS_TRAFFIC_LIGHT_INSET);
        assert_eq!(brand_left_pad(true, true), BRAND_LEFT_PAD);
        assert_eq!(brand_left_pad(false, false), BRAND_LEFT_PAD);
        assert_eq!(brand_left_pad(false, true), BRAND_LEFT_PAD);
    }
}
