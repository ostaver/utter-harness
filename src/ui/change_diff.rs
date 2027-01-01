use super::{app::UtterApp, syntax::CodeText};
use crate::assets::FONT_MONO;
use crate::theme::{UtterTheme, spacing, typography, with_alpha};
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::{borrow::Cow, ops::Range, sync::Arc};

// Virtualization bounds the number of rows painted, not the cost of shaping one
// minified line. Keep the display limit separate from the syntax cache budget.
const MAX_ROWS: usize = 32_768;
const MAX_LINE_BYTES: usize = 16 * 1024;
const MAX_HIGHLIGHT_LINE_BYTES: usize = 2048;
const TOKEN_BUDGET: usize = 2 * 1024 * 1024;

pub(super) struct ChangeDiff {
    rows: Vec<Row>,
    columns: usize,
    digits: usize,
}

enum Row {
    Hunk(SharedString),
    Note(SharedString),
    Source {
        old: Option<u32>,
        new: Option<u32>,
        code: CodeText,
    },
}

fn hunk_ranges(header: &str) -> Option<(Range<u32>, Range<u32>)> {
    fn span(s: &str) -> Option<Range<u32>> {
        let (start, count) = s.split_once(',').unwrap_or((s, "1"));
        let start = start.parse::<u32>().ok()?;
        let count = count.parse::<u32>().ok()?;
        Some(start..start.checked_add(count)?)
    }

    let (ranges, _) = header.strip_prefix("@@ -")?.split_once(" @@")?;
    let (old, new) = ranges.split_once(" +")?;
    Some((span(old)?, span(new)?))
}

fn expand_tabs(text: &str) -> Cow<'_, str> {
    if !text.contains('\t') {
        return Cow::Borrowed(text);
    }
    let mut expanded = String::with_capacity(text.len());
    let mut column = 0;
    for ch in text.chars() {
        if ch == '\t' {
            let pad = 4 - column % 4;
            expanded.push_str(&"    "[..pad]);
            column += pad;
        } else {
            expanded.push(ch);
            column += 1;
        }
    }
    Cow::Owned(expanded)
}

impl ChangeDiff {
    /// Prepared on the blocking worker. Only visible rows need GPUI text runs,
    /// and a theme change doesn't invalidate the parsed diff or syntax tokens.
    pub(super) fn new(diff: &str, path: &str, text: crate::app_text::Language) -> Self {
        let too_large = text.changes_diff_large();
        let language = path.rsplit(['/', '\\', '.']).next().unwrap_or_default();
        let mut budget = TOKEN_BUDGET;
        let mut rows = Vec::new();
        let (mut old, mut new) = (0..0, 0..0);
        let mut largest = 1u32;
        let mut columns = 0;

        for line in diff.lines() {
            if rows.len() == MAX_ROWS || line.len() > MAX_LINE_BYTES {
                return Self::notice(too_large);
            }
            // Read source prefixes *inside* a hunk first: removing `-- ...`
            // or adding `++ ...` otherwise looks exactly like a file header.
            let numbers = match line.as_bytes().first() {
                Some(b'-') if !old.is_empty() => Some((old.next(), None)),
                Some(b'+') if !new.is_empty() => Some((None, new.next())),
                Some(b' ') if !old.is_empty() && !new.is_empty() => Some((old.next(), new.next())),
                _ if line.starts_with("--- ") || line.starts_with("+++ ") => continue,
                _ => None,
            };
            let text = expand_tabs(if numbers.is_some() { &line[1..] } else { line });
            if text.len() > MAX_LINE_BYTES {
                return Self::notice(too_large);
            }
            // Reserve two cells for potentially wide fallback glyphs. All rows
            // get the same minimum width, including GPUI's measurement row.
            let cells = text
                .chars()
                .map(|ch| if ch.is_ascii() { 1 } else { 2 })
                .sum::<usize>();
            columns = columns.max(cells);
            rows.push(if let Some((old, new)) = numbers {
                largest = largest.max(old.max(new).unwrap_or_default());
                let code = if text.len() <= MAX_HIGHLIGHT_LINE_BYTES && text.len() <= budget {
                    let code = CodeText::new(&text, language);
                    budget = budget.saturating_sub(code.approx_bytes());
                    code
                } else {
                    CodeText::new(&text, "")
                };
                Row::Source { old, new, code }
            } else if line.starts_with("@@") {
                (old, new) = hunk_ranges(line).unwrap_or_default();
                Row::Hunk(text.as_ref().into())
            } else {
                // Preserve tool messages and `\ No newline ...` without
                // consuming either side's next line number.
                Row::Note(text.as_ref().into())
            });
        }
        if rows.is_empty() || diff.trim().is_empty() {
            return Self::notice(text.changes_diff_empty());
        }
        Self {
            rows,
            columns,
            digits: (largest.ilog10() as usize + 1).max(3),
        }
    }

    fn notice(message: &'static str) -> Self {
        Self {
            rows: vec![Row::Note(SharedString::new_static(message))],
            columns: message.len(),
            digits: 0,
        }
    }

    pub(super) fn render(
        self: &Arc<Self>,
        theme: UtterTheme,
        _cx: &mut Context<UtterApp>,
    ) -> AnyElement {
        let diff = Arc::clone(self);
        let list = uniform_list(
            ("change-diff", Arc::as_ptr(self) as usize),
            self.rows.len(),
            move |range, window, _| {
                let fonts = window.text_system();
                let mono = fonts.resolve_font(&font(FONT_MONO));
                let number_width = fonts.layout_width(mono, typography::SM, '0') * diff.digits;
                let gutter = number_width * 2.0 + spacing::LG * 3.0 + px(theme.border_width());
                let width = gutter
                    + spacing::XXXL
                    + fonts.em_layout_width(mono, typography::MD) * diff.columns
                    + spacing::XL;
                range
                    .map(|ix| diff.rows[ix].render(theme, width, number_width, gutter))
                    .collect()
            },
        )
        .size_full()
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained);

        div()
            .flex_1()
            .min_h(px(0.0))
            .min_w(px(0.0))
            .size_full()
            .overflow_hidden()
            .bg(theme.code_bg)
            .child(list)
            .into_any_element()
    }
}

impl Row {
    fn render(
        &self,
        theme: UtterTheme,
        width: Pixels,
        number_width: Pixels,
        gutter: Pixels,
    ) -> Div {
        let row = div()
            .flex()
            .items_center()
            .w_full()
            .min_w(width)
            .h(spacing::XXXL)
            .pr(spacing::XL)
            .font_family(FONT_MONO)
            .font_weight(FontWeight::NORMAL)
            .text_size(typography::MD)
            .line_height(typography::LEADING_RELAXED)
            .whitespace_nowrap();
        match self {
            Self::Hunk(header) => row
                .pl(gutter + spacing::XXXL)
                .bg(with_alpha(theme.accent, 0.09))
                .text_color(theme.accent_ink)
                .font_weight(FontWeight::MEDIUM)
                .child(header.clone()),
            Self::Note(message) => row
                .pl(spacing::XL)
                .text_color(theme.muted)
                .child(message.clone()),
            Self::Source { old, new, code } => {
                let (sign, tint) = match (old, new) {
                    (None, Some(_)) => ("+", Some(theme.diff_add())),
                    (Some(_), None) => ("-", Some(theme.diff_del())),
                    _ => ("", None),
                };
                let number = |n: Option<u32>| {
                    div()
                        .w(number_width)
                        .text_right()
                        .children(n.map(|n| n.to_string()))
                };
                let ink = tint.unwrap_or(theme.muted);
                row.when_some(tint, |el, color| el.bg(with_alpha(color, 0.11)))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .h_full()
                            .w(gutter)
                            .px(spacing::LG)
                            .gap(spacing::LG)
                            .border_r(px(theme.border_width()))
                            .border_color(theme.hairline())
                            .text_size(typography::SM)
                            .text_color(ink)
                            .when_some(tint, |el, color| el.bg(with_alpha(color, 0.07)))
                            .child(number(*old))
                            .child(number(*new)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(spacing::XXXL)
                            .text_center()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ink)
                            .child(sign),
                    )
                    .child(StyledText::new(code.shared()).with_runs(code.runs(theme)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ChangeDiff, MAX_LINE_BYTES, Row};
    use crate::app_text::Language;

    #[test]
    fn hunk_numbers_follow_each_side_and_header_like_source_is_preserved() {
        let diff = ChangeDiff::new(
            "--- a/file.sql\r\n+++ b/file.sql\r\n@@ -8,3 +10,3 @@ query\r\n context\r\n--- old\r\n\\ No newline at end of file\r\n+++ new\r\n end\r\n@@ -99 +105 @@\r\n-old\r\n+new",
            "file.sql",
            Language::English,
        );
        let source: Vec<_> = diff
            .rows
            .iter()
            .filter_map(|row| match row {
                Row::Source { old, new, code } => Some((*old, *new, code.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(
            source,
            [
                (Some(8), Some(10), "context"),
                (Some(9), None, "-- old"),
                (None, Some(11), "++ new"),
                (Some(10), Some(12), "end"),
                (Some(99), None, "old"),
                (None, Some(105), "new"),
            ]
        );
    }

    #[test]
    fn empty_ranges_and_blank_lines_do_not_invent_numbers() {
        let diff = ChangeDiff::new(
            "@@ -0,0 +1,2 @@\n+\n+\tlet x = 2;\n@@ -20 +21,0 @@\n-",
            "main.rs",
            Language::English,
        );
        assert!(
            matches!(&diff.rows[1], Row::Source { old: None, new: Some(1), code } if code.as_str().is_empty())
        );
        assert!(
            matches!(&diff.rows[2], Row::Source { old: None, new: Some(2), code } if code.as_str() == "    let x = 2;")
        );
        assert!(matches!(
            &diff.rows[4],
            Row::Source {
                old: Some(20),
                new: None,
                ..
            }
        ));
    }

    #[test]
    fn invalid_hunk_does_not_continue_previous_numbering() {
        let diff = ChangeDiff::new(
            "@@ -7,3 +9,3 @@\n ok\n@@ -4294967295,2 +20 @@\n-raw",
            "a.txt",
            Language::English,
        );
        assert!(matches!(diff.rows.last(), Some(Row::Note(text)) if text == "-raw"));
    }

    #[test]
    fn missing_and_oversized_previews_remain_readable_not_code() {
        for input in [
            "",
            "(diff too large to render)",
            &"a".repeat(MAX_LINE_BYTES + 1),
        ] {
            let diff = ChangeDiff::new(input, "a.rs", Language::English);
            assert!(matches!(diff.rows.as_slice(), [Row::Note(text)] if !text.is_empty()));
        }
    }
}
