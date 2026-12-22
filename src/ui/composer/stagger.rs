use crate::commands::SLASH_COMMANDS;
use crate::theme::{ease_crossfade, with_alpha};
use gpui::*;
use std::hash::{BuildHasher, RandomState};
use std::sync::LazyLock;
use std::time::Duration;

const STEP: u64 = 85;
const SCRAMBLE: u64 = 520;
const FOCUS: u64 = 320;
const GLYPHS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789@#$%&*";
static RANDOM: LazyLock<RandomState> = LazyLock::new(RandomState::new);

fn duration(text: &str) -> Duration {
    Duration::from_millis(text.chars().count().saturating_sub(1) as u64 * STEP + SCRAMBLE + FOCUS)
}

pub(super) static DURATION: LazyLock<Duration> = LazyLock::new(|| {
    SLASH_COMMANDS
        .iter()
        .map(|cmd| duration(cmd.trigger))
        .max()
        .unwrap()
});

fn letter(ch: char, index: usize, elapsed: u64) -> (char, f32) {
    let Some(age) = elapsed.checked_sub(index as u64 * STEP) else {
        return (ch, 0.0);
    };
    if ch.is_whitespace() || age >= SCRAMBLE + FOCUS {
        return (ch, 0.0);
    }
    if age < SCRAMBLE {
        let tick = RANDOM.hash_one((ch, index, age / 60)) as usize;
        let blur = ease_crossfade((age as f32 / 160.0).min(1.0));
        (GLYPHS[tick % GLYPHS.len()] as char, blur)
    } else {
        let progress = (age - SCRAMBLE) as f32 / FOCUS as f32;
        (ch, 1.0 - ease_crossfade(progress))
    }
}

pub(super) fn label(text: &'static str, color: Rgba, age: Option<Duration>) -> AnyElement {
    let Some(age) = age.filter(|&age| age < duration(text)) else {
        return text.into_any_element();
    };
    let ms = age.as_millis() as u64;
    let mut display = String::with_capacity(text.len());
    let mut blur = Vec::with_capacity(text.len());
    for (i, ch) in text.chars().enumerate() {
        let (glyph, amount) = letter(ch, i, ms);
        let start = display.len();
        display.push(glyph);
        blur.push((start..display.len(), amount));
    }
    let label = StyledText::new(display).with_highlights(blur.iter().map(|(range, amount)| {
        (
            range.clone(),
            HighlightStyle {
                fade_out: Some(0.78 * amount),
                ..Default::default()
            },
        )
    }));
    let layout = label.layout().clone();
    // Distribute the faded ink around the native glyph. A slightly longer vertical
    // falloff keeps adjacent monospace cells distinct even at peak blur.
    div()
        .relative()
        .child(label)
        .child(
            canvas(
                |_, _, _| (),
                move |_, _, window, _| {
                    let Some(line) = layout.line_layout_for_index(0) else {
                        return;
                    };
                    let baseline = (layout.line_height() + line.ascent() - line.descent()) / 2.0;
                    let origin = layout.bounds().origin + point(px(0.0), baseline);
                    let mut cells = blur.iter();
                    for run in &line.unwrapped_layout.runs {
                        for glyph in run.glyphs.iter() {
                            let Some((_, amount)) =
                                cells.find(|(range, _)| range.contains(&glyph.index))
                            else {
                                continue;
                            };
                            if *amount == 0.0 {
                                continue;
                            }
                            let center = origin + glyph.position;
                            for (x, y, weight) in [
                                (1.0, 0.0, 0.13),
                                (0.0, 1.0, 0.15),
                                (1.0, 1.0, 0.08),
                                (1.0, -1.0, 0.08),
                                (0.0, 2.0, 0.06),
                            ] {
                                let offset = point(px(x), px(y));
                                let ink = with_alpha(color, weight * amount);
                                for pos in [center - offset, center + offset] {
                                    let _ = window.paint_glyph(
                                        pos,
                                        run.font_id,
                                        glyph.id,
                                        line.font_size(),
                                        ink,
                                    );
                                }
                            }
                        }
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
        .into_any_element()
}

#[cfg(test)]
mod motion_tests {
    use super::{GLYPHS, letter};

    #[test]
    fn slash_stagger_refocuses_each_original_letter_after_scrambling() {
        assert_eq!(letter('o', 2, 169), ('o', 0.0));
        let first = letter('o', 2, 170);
        assert!(GLYPHS.contains(&(first.0 as u8)));
        assert_eq!(first.0, letter('o', 2, 229).0);
        assert_eq!(letter('o', 2, 690), ('o', 1.0));
        let (glyph, blur) = letter('o', 2, 850);
        assert_eq!(glyph, 'o');
        assert!(blur > 0.0 && blur < 1.0);
        assert_eq!(letter('o', 2, 1010), ('o', 0.0));
    }
}
