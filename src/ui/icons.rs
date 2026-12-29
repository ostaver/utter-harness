use super::icon_motion;
use gpui::*;

#[derive(Clone, Copy)]
pub(super) enum Icon {
    Book,
    Compact,
    New,
    Export,
    Rename,
    Theme,
    Settings,
    Search,
    Close,
    Sidebar,
    Chat,
    Trash,
    Attach,
    Slash,
    Atom,
    Bolt,
    Send,
    Stop,
    ScrollDown,
    Fork,
}

impl Icon {
    pub(super) fn render(self, size: Pixels, color: Rgba, t: f32) -> AnyElement {
        self.render_scaled(size, 1.0, color, t)
    }

    /// Renders at fixed SVG raster `size` scaled via GPU transform (`scale_factor`),
    /// avoiding GPU SVG atlas churn during hover/press animations.
    pub(super) fn render_scaled(
        self,
        size: Pixels,
        scale_factor: f32,
        color: Rgba,
        t: f32,
    ) -> AnyElement {
        let asset = match self {
            Self::Book => "icons/book.svg",
            Self::Compact => "icons/compact.svg",
            Self::New => "icons/plus.svg",
            Self::Export => "icons/download.svg",
            Self::Rename => "icons/edit.svg",
            Self::Theme if t == 1.0 => "icons/moon.svg",
            Self::Theme => "icons/sun.svg",
            Self::Settings if t == 1.0 => "icons/settings-active.svg",
            Self::Settings => "icons/settings.svg",
            Self::Search => "icons/search.svg",
            Self::Close => "icons/close.svg",
            Self::Sidebar if t == 1.0 => "icons/sidebar-collapsed.svg",
            Self::Sidebar => "icons/sidebar-open.svg",
            Self::Chat => "icons/chat-bubble.svg",
            Self::Trash => "icons/trash.svg",
            Self::Attach => "icons/paperclip.svg",
            Self::Slash => "icons/slash.svg",
            Self::Atom => "icons/atom.svg",
            Self::Bolt => "icons/bolt.svg",
            Self::Send => "icons/arrow-right.svg",
            Self::Stop => "icons/stop-square.svg",
            Self::ScrollDown => "icons/arrow-down.svg",
            Self::Fork => "icons/git-branch.svg",
        };
        if t == 0.0 || (t == 1.0 && matches!(self, Self::Theme | Self::Settings | Self::Sidebar)) {
            let mut el = svg()
                .path(asset)
                .size(size)
                .flex_shrink_0()
                .text_color(color);
            if (scale_factor - 1.0).abs() > 0.001 {
                el = el.with_transformation(Transformation::scale(gpui::size(
                    scale_factor,
                    scale_factor,
                )));
            }
            return el.into_any_element();
        }
        let draw_size = size * scale_factor;
        // Interpolate the SVG's 24-unit outlines directly, not a new raster asset per frame.
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let scale = draw_size / 24.0;
                let offset = (size - draw_size) * 0.5;
                let p =
                    |x: f32, y: f32| bounds.origin + point(offset + scale * x, offset + scale * y);
                let width = match self {
                    Self::New | Self::Close | Self::Send | Self::Stop | Self::ScrollDown => 2.6,
                    Self::Atom => 2.2,
                    Self::Sidebar => 2.3,
                    Self::Search => 2.4,
                    Self::Settings => 2.3 + 0.2 * t,
                    _ => 2.5,
                };
                let mut path = PathBuilder::stroke(scale * width);
                if let PathStyle::Stroke(style) = &mut path.style {
                    style.line_cap = LineCap::Round;
                    style.line_join = LineJoin::Round;
                }
                let line = |path: &mut PathBuilder, x, y, u, v| {
                    path.move_to(p(x, y));
                    path.line_to(p(u, v));
                };
                match self {
                    Self::Settings => icon_motion::settings(&mut path, p, t),
                    Self::Trash => icon_motion::trash(&mut path, p, t),
                    Self::Attach => icon_motion::paperclip(&mut path, p, t),
                    Self::Atom => icon_motion::atom(&mut path, p, t),
                    Self::Slash => {
                        icon_motion::rounded_square(&mut path, p, 3.5 - 0.5 * t, 3.0 + 0.5 * t);
                        line(
                            &mut path,
                            14.2 + 0.6 * t,
                            8.0 - 0.5 * t,
                            9.8 - 0.6 * t,
                            16.0 + 0.5 * t,
                        );
                    }
                    Self::Bolt => {
                        path.move_to(p(13.0 + t, 2.0));
                        path.line_to(p(4.5 - 0.5 * t, 13.5 + 0.5 * t));
                        path.line_to(p(11.0 - 0.5 * t, 13.5 + 0.5 * t));
                        path.line_to(p(10.0 - t, 22.0));
                        path.line_to(p(19.5 + 0.5 * t, 10.5 - 0.5 * t));
                        path.line_to(p(13.0 + 0.5 * t, 10.5 - 0.5 * t));
                        path.close();
                    }
                    Self::Send | Self::ScrollDown => {
                        let arrow = |x, y| match self {
                            Self::Send => p(y, x),
                            _ => p(x, y),
                        };
                        let tip = 19.0 + 2.0 * t;
                        let wing = tip - (6.0 + 0.5 * t);
                        path.move_to(arrow(12.0, tip - 14.0));
                        path.line_to(arrow(12.0, tip));
                        path.move_to(arrow(6.0 - t, wing));
                        path.line_to(arrow(12.0, tip));
                        path.line_to(arrow(18.0 + t, wing));
                    }
                    Self::Stop => icon_motion::rounded_square(&mut path, p, 6.0 - t, 2.0 + 1.5 * t),
                    Self::Close => {
                        let a = 6.0 + 1.5 * t;
                        let b = 24.0 - a;
                        line(&mut path, a, a, b, b);
                        line(&mut path, b, a, a, b);
                    }
                    Self::Sidebar => {
                        let r = point(scale * 3.5, scale * 3.5);
                        path.move_to(p(7.0, 4.0));
                        for (x, y, u, v) in [
                            (17.0, 4.0, 20.5, 7.5),
                            (20.5, 16.5, 17.0, 20.0),
                            (7.0, 20.0, 3.5, 16.5),
                            (3.5, 7.5, 7.0, 4.0),
                        ] {
                            path.line_to(p(x, y));
                            path.arc_to(r, px(0.0), false, true, p(u, v));
                        }
                        path.close();
                        let x = 8.0 + 6.5 * t;
                        line(&mut path, x, 8.0, x, 16.0);
                    }
                    Self::Search => {
                        let c = 11.0 - 0.5 * t;
                        let r = 7.0 + 0.8 * t;
                        let radii = point(scale * r, scale * r);
                        path.move_to(p(c - r, c));
                        path.arc_to(radii, px(0.0), false, true, p(c + r, c));
                        path.arc_to(radii, px(0.0), false, true, p(c - r, c));
                        path.close();
                        // Starts at 16.5 at t=0 to match the static `icons/search.svg` handle.
                        let start = 16.5 - 0.55 * t;
                        line(&mut path, start, start, 20.5 + 0.5 * t, 20.5 + 0.5 * t);
                    }
                    Self::Chat => {
                        let r = 8.0 + t;
                        let radii = point(scale * r, scale * r);
                        path.move_to(p(12.0 + r, 12.0));
                        path.arc_to(radii, px(0.0), false, true, p(12.0, 12.0 + r));
                        path.line_to(p(5.0 - 0.5 * t, 20.0 + t));
                        path.line_to(p(4.0 - 0.7 * t, 16.4 + 0.4 * t));
                        path.arc_to(radii, px(0.0), true, true, p(12.0 + r, 12.0));
                        path.close();
                    }
                    Self::Book => {
                        for side in [-1.0, 1.0] {
                            let edge = 12.0 + side * (8.0 + 1.5 * t);
                            let top = 3.0 - t;
                            path.move_to(p(12.0, 3.0 + 3.0 * t));
                            let corner = edge - 2.5 * side;
                            path.curve_to(p(corner, top), p(12.0 + side * 3.0, top));
                            path.curve_to(p(edge, top + 2.5), p(edge, top));
                            path.line_to(p(edge, 21.0 - 3.0 * t));
                            path.curve_to(p(corner, 19.0 - 2.0 * t), p(edge, 19.0 - 2.0 * t));
                            path.curve_to(
                                p(12.0, 19.0 + 2.0 * t),
                                p(12.0 + side * 3.0, 19.0 - 2.0 * t),
                            );
                        }
                        line(&mut path, 12.0, 3.0 + 3.0 * t, 12.0, 19.0 + 2.0 * t);
                    }
                    Self::Compact => {
                        line(&mut path, 4.0 + 3.0 * t, 12.0, 20.0 - 3.0 * t, 12.0);
                        for side in [-1.0, 1.0] {
                            let tip = 12.0 + side * (3.0 - t);
                            line(&mut path, 12.0, 12.0 + side * (8.0 + 2.0 * t), 12.0, tip);
                            path.move_to(p(9.0, tip + side * 3.0));
                            path.line_to(p(12.0, tip));
                            path.line_to(p(15.0, tip + side * 3.0));
                        }
                    }
                    Self::New => {
                        let r = 7.0 + 2.0 * t;
                        line(&mut path, 12.0, 12.0 - r, 12.0, 12.0 + r);
                        line(&mut path, 12.0 - r, 12.0, 12.0 + r, 12.0);
                    }
                    Self::Fork => {
                        let r = 2.5 + 0.3 * t;
                        let radii = point(scale * r, scale * r);
                        for (cx, cy) in [(7.0, 6.0), (17.0 + 0.8 * t, 8.0 - 0.5 * t), (7.0, 18.0)] {
                            path.move_to(p(cx - r, cy));
                            path.arc_to(radii, px(0.0), false, true, p(cx + r, cy));
                            path.arc_to(radii, px(0.0), false, true, p(cx - r, cy));
                            path.close();
                        }
                        line(&mut path, 7.0, 8.5 + 0.3 * t, 7.0, 15.5 - 0.3 * t);
                        path.move_to(p(17.0 + 0.8 * t, 10.5 - 0.2 * t));
                        path.curve_to(p(7.0, 15.5), p(17.0 + 0.8 * t, 15.5));
                    }
                    Self::Export => icon_motion::download(&mut path, p, t),
                    Self::Rename => {
                        let x = 2.0 * t;
                        path.move_to(p(4.0 + x, 20.0));
                        path.line_to(p(8.0 + x, 20.0));
                        path.line_to(p(18.0 + x, 10.0));
                        path.cubic_bezier_to(p(14.0 + x, 6.0), p(20.7 + x, 7.3), p(16.7 + x, 3.3));
                        path.line_to(p(4.0 + x, 16.0));
                        path.close();
                        line(&mut path, 13.5 + x, 6.5, 17.5 + x, 10.5);
                        line(&mut path, 4.0 - 1.5 * t, 20.0, 4.0 + x, 20.0);
                    }
                    Self::Theme => {
                        // Pull the sun's upper-right quarter inward to cut out the crescent.
                        let t = t.min(1.0);
                        let m = |x, y, u: f32, v: f32| p(x + (u - x) * t, y + (v - y) * t);
                        path.move_to(m(12.0, 7.5, 10.0, 3.5));
                        path.cubic_bezier_to(
                            m(16.5, 12.0, 20.5, 14.0),
                            m(14.5, 7.5, 8.0, 10.0),
                            m(16.5, 9.5, 14.0, 16.0),
                        );
                        path.cubic_bezier_to(
                            m(12.0, 16.5, 12.0, 21.0),
                            m(16.5, 14.5, 20.0, 18.0),
                            m(14.5, 16.5, 16.0, 21.0),
                        );
                        path.cubic_bezier_to(
                            m(7.5, 12.0, 3.0, 12.0),
                            m(9.5, 16.5, 7.0, 21.0),
                            m(7.5, 14.5, 3.0, 17.0),
                        );
                        path.cubic_bezier_to(
                            m(12.0, 7.5, 10.0, 3.5),
                            m(7.5, 9.5, 3.0, 8.0),
                            m(9.5, 7.5, 6.0, 4.0),
                        );
                        path.close();
                        if t < 0.5 {
                            let mut rays = PathBuilder::stroke(scale * width * (1.0 - 2.0 * t));
                            if let PathStyle::Stroke(style) = &mut rays.style {
                                style.line_cap = LineCap::Round;
                            }
                            for i in 0..8 {
                                let (y, x) = (i as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
                                let ray = |r| p(12.0 + x * r, 12.0 + y * r);
                                rays.move_to(ray(7.8));
                                rays.line_to(ray(10.0 - 4.4 * t));
                            }
                            if let Ok(outline) = rays.build() {
                                window.paint_path(outline, color);
                            }
                        }
                    }
                }
                if let Ok(outline) = path.build() {
                    window.paint_path(outline, color);
                }
            },
        )
        .size(size)
        .flex_shrink_0()
        .into_any_element()
    }
}
