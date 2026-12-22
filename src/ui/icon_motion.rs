use gpui::*;

pub(super) fn paperclip(path: &mut PathBuilder, p: impl Fn(f32, f32) -> Point<Pixels>, t: f32) {
    // Tuck the clip down and left to leave room for a growing add mark.
    let s = 1.0 - 0.22 * t;
    let clip = |x: f32, y: f32| p(2.0 + (x - 2.0) * s, 22.0 + (y - 22.0) * s);
    let radius = |r| clip(r, r) - clip(0.0, 0.0);
    path.move_to(clip(20.5, 11.5));
    path.line_to(clip(12.0, 20.0));
    path.arc_to(radius(5.5), px(0.0), false, true, clip(4.2, 12.2));
    path.line_to(clip(12.7, 3.7));
    path.arc_to(radius(4.0), px(0.0), false, true, clip(18.4, 9.4));
    path.line_to(clip(9.9, 17.9));
    path.arc_to(radius(2.5), px(0.0), false, true, clip(6.4, 14.4));
    path.line_to(clip(14.2, 6.6));
    let x = 16.0 + 3.0 * t;
    let y = 4.0 + t;
    path.move_to(p(x - 3.0 * t, y));
    path.line_to(p(x + 3.0 * t, y));
    path.move_to(p(x, y - 3.0 * t));
    path.line_to(p(x, y + 3.0 * t));
}

pub(super) fn atom(path: &mut PathBuilder, p: impl Fn(f32, f32) -> Point<Pixels>, t: f32) {
    let radius = 2.0 + t;
    let reach = 9.0 + 1.5 * t;
    let minor = 3.7 - 0.5 * t;
    let d = reach * std::f32::consts::FRAC_1_SQRT_2;
    for (a, b, angle, x, y) in [
        (radius, radius, 0.0, radius, 0.0),
        (reach, minor, 45.0, d, d),
        (reach, minor, -45.0, d, -d),
    ] {
        let radii = p(a, b) - p(0.0, 0.0);
        let start = p(12.0 - x, 12.0 - y);
        path.move_to(start);
        path.arc_to(radii, px(angle), false, true, p(12.0 + x, 12.0 + y));
        path.arc_to(radii, px(angle), false, true, start);
        path.close();
    }
}

pub(super) fn rounded_square(
    path: &mut PathBuilder,
    p: impl Fn(f32, f32) -> Point<Pixels>,
    inset: f32,
    radius: f32,
) {
    let r = p(radius, radius) - p(0.0, 0.0);
    let a = inset + radius;
    let b = 24.0 - a;
    let far = 24.0 - inset;
    path.move_to(p(a, inset));
    for (x, y, u, v) in [
        (b, inset, far, a),
        (far, b, b, far),
        (a, far, inset, b),
        (inset, a, a, inset),
    ] {
        path.line_to(p(x, y));
        path.arc_to(r, px(0.0), false, true, p(u, v));
    }
    path.close();
}

pub(super) fn download(path: &mut PathBuilder, p: impl Fn(f32, f32) -> Point<Pixels>, t: f32) {
    let tip = 15.0 + 2.0 * t;
    path.move_to(p(12.0, tip - 12.0));
    path.line_to(p(12.0, tip));
    path.move_to(p(7.0, tip - 5.0));
    path.line_to(p(12.0, tip));
    path.line_to(p(17.0, tip - 5.0));
    path.move_to(p(5.0, 20.0));
    path.line_to(p(19.0, 20.0));
}

pub(super) fn settings(path: &mut PathBuilder, p: impl Fn(f32, f32) -> Point<Pixels>, t: f32) {
    // Unfold each of the eight teeth onto its nearest slider stroke, clockwise
    // from the top. Keep the hub intact as the middle slider's thumb.
    let strokes = [
        (9.0, 4.0, 9.0, 8.0),
        (13.0, 6.0, 20.0, 6.0),
        (14.5, 12.0, 20.0, 12.0),
        (18.0, 18.0, 20.0, 18.0),
        (14.0, 16.0, 14.0, 20.0),
        (14.0, 18.0, 4.0, 18.0),
        (9.5, 12.0, 4.0, 12.0),
        (4.0, 6.0, 9.0, 6.0),
    ];
    for (i, (x, y, u, v)) in strokes.into_iter().enumerate() {
        let (sin, cos) = (i as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
        let tooth = |a: f32, r: f32, s: f32| {
            let gx = 12.0 + a * cos + r * sin;
            let gy = 12.0 + a * sin - r * cos;
            p(
                gx + (x + (u - x) * s - gx) * t,
                gy + (y + (v - y) * s - gy) * t,
            )
        };
        path.move_to(tooth(-3.06, 7.39, 0.0));
        path.curve_to(tooth(-2.0, 9.0, 0.25), tooth(-2.0, 7.8, 0.125));
        path.cubic_bezier_to(
            tooth(2.0, 9.0, 0.75),
            tooth(-2.0, 11.67, 0.4),
            tooth(2.0, 11.67, 0.6),
        );
        path.curve_to(tooth(3.06, 7.39, 1.0), tooth(2.0, 7.8, 0.875));
    }
    let r = 3.2 - 0.7 * t;
    let radii = p(r, r) - p(0.0, 0.0);
    path.move_to(p(12.0 - r, 12.0));
    path.arc_to(radii, px(0.0), false, true, p(12.0 + r, 12.0));
    path.arc_to(radii, px(0.0), false, true, p(12.0 - r, 12.0));
    path.close();
}

pub(super) fn trash(path: &mut PathBuilder, p: impl Fn(f32, f32) -> Point<Pixels>, t: f32) {
    let lid = |x: f32, y: f32| p(x - 0.5 * t, y - t * (0.5 + (x - 4.0) * 0.12));
    path.move_to(lid(4.0, 7.0));
    path.line_to(lid(20.0, 7.0));
    path.move_to(lid(9.0, 7.0));
    path.line_to(lid(9.0, 5.0));
    path.curve_to(lid(10.0, 4.0), lid(9.0, 4.0));
    path.line_to(lid(14.0, 4.0));
    path.curve_to(lid(15.0, 5.0), lid(15.0, 4.0));
    path.line_to(lid(15.0, 7.0));
    path.move_to(p(6.0, 7.0 + t));
    path.line_to(p(7.0, 19.0));
    path.curve_to(p(9.0, 21.0), p(7.0, 21.0));
    path.line_to(p(15.0, 21.0));
    path.curve_to(p(17.0, 19.0), p(17.0, 21.0));
    path.line_to(p(18.0, 7.0 + t));
    for x in [10.0, 14.0] {
        path.move_to(p(x, 11.0));
        path.line_to(p(x, 17.0));
    }
}
