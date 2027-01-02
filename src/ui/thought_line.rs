//! One virtual list item per tool chain. Keep the underlying transcript intact for
//! history, model context, restore, and Find (which addresses individual messages).
use super::animations::{HOVER_CONTROL, MotionCue, shimmer_label, thought_time};
use super::app::UtterApp;
use super::generation::Generation;
use super::tooltip::ControlHint;
use crate::models::{Message, Role, ToolInfo};
use crate::theme::{hover_mix, radius, typography};
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::ops::Range;
use std::time::{Duration, Instant};

pub(super) fn requests_tools(msg: &Message) -> bool {
    msg.role == Role::Assistant
        && msg
            .tool_calls
            .as_ref()
            .is_some_and(|calls| !calls.is_empty())
}

#[derive(Default)]
pub(super) struct ActivityRows {
    ends: Vec<usize>,
    last_id: String,
    split: Option<usize>,
}

impl ActivityRows {
    // Streaming deltas and tool updates don't change boundaries. Only rebuild on a
    // structural change, including a retry that replaces the tail at the same length.
    pub fn refresh(&mut self, messages: &[Message], split: Option<usize>, reset: bool) -> usize {
        let last = messages.last().map_or("", |m| m.id.as_str());
        if !reset
            && self.ends.last().copied().unwrap_or(0) == messages.len()
            && self.last_id == last
            && self.split == split
        {
            return self.ends.len();
        }
        self.ends.clear();
        self.last_id.clear();
        self.last_id.push_str(last);
        self.split = split;
        let mut i = 0;
        while i < messages.len() {
            i += 1;
            while requests_tools(&messages[i - 1]) {
                let first_tool = i;
                while i < messages.len() && split != Some(i - 1) && messages[i].role == Role::Tool {
                    i += 1;
                }
                if i == first_tool
                    || split == Some(i - 1)
                    || i == messages.len()
                    || messages[i].role != Role::Assistant
                {
                    break;
                }
                i += 1;
            }
            self.ends.push(i);
        }
        self.ends.len()
    }

    pub fn len(&self) -> usize {
        self.ends.len()
    }

    pub fn range(&self, row: usize) -> Option<Range<usize>> {
        let end = *self.ends.get(row)?;
        Some(if row == 0 { 0 } else { self.ends[row - 1] }..end)
    }
}

pub(super) fn action_icon(tool: &str) -> &'static str {
    match tool {
        "bash" => "icons/code.svg",
        "terminal" => "icons/terminal.svg",
        "edit" | "write_file" => "icons/edit.svg",
        "grep" | "glob" | "web_search" => "icons/search.svg",
        "web_fetch" => "icons/globe.svg",
        "list_dir" => "icons/book-open.svg",
        _ => "icons/file-text.svg",
    }
}

pub(super) fn action_args(info: &ToolInfo) -> &str {
    match info.name.as_str() {
        "read_file" | "list_dir" | "edit" | "write_file" => info
            .args
            .trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or(&info.args),
        _ => &info.args,
    }
}

// Parallel operations can finish out of order. Prefer work still in progress;
// keep the last result in the past tense while the model reads it.
fn current_action(turn: &[Message]) -> Option<&ToolInfo> {
    let mut actions = turn.iter().rev().filter_map(|msg| msg.tool_info.as_ref());
    let latest = actions.next()?;
    if latest.running {
        return Some(latest);
    }
    Some(actions.find(|info| info.running).unwrap_or(latest))
}

// Never bury a failure, an approval in progress, or a running operation in a group.
fn completed_action(msg: &Message) -> Option<&str> {
    let info = msg.tool_info.as_ref()?;
    (msg.role == Role::Tool && !info.running && !info.is_error && msg.error != Some(true))
        .then_some(info.name.as_str())
}

// A silent continuation doesn't break a run of related operations. Commentary does.
fn action_group(messages: &[Message]) -> (usize, usize) {
    let Some(name) = completed_action(&messages[0]) else {
        return (1, 1);
    };
    let mut count = 0;
    let mut end = 0;
    for (i, msg) in messages.iter().enumerate() {
        if requests_tools(msg) && msg.content.trim().is_empty() {
            continue;
        }
        if completed_action(msg) != Some(name) {
            break;
        }
        count += 1;
        end = i + 1;
    }
    (end, count)
}

impl UtterApp {
    fn activity_disclosure(
        &self,
        id: &str,
        label: String,
        icon: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme();
        let open = self.expanded_groups.contains(id);
        let key = format!("activity:{id}");
        let hp = self.hover_p(&key, HOVER_CONTROL, cx);
        let ink = hover_mix(theme.muted, theme.fg, hp);
        let id = id.to_owned();
        div()
            .id(key.clone())
            .flex()
            .items_center()
            .gap_2()
            .min_h(px(26.0))
            .rounded(radius::SM)
            .cursor_pointer()
            .text_size(typography::MD)
            .text_color(ink)
            .role(gpui::Role::Button)
            .aria_expanded(open)
            .when(!self.has_blocking_modal(), |el| el.tab_index(0))
            .focus_visible(|s| s.bg(theme.accent_soft))
            .on_hover(
                cx.listener(move |this, hovered: &bool, _, cx| this.set_hover(&key, *hovered, cx)),
            )
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.expanded_groups.remove(&id) {
                    this.expanded_groups.insert(id.clone());
                    this.cancel_tail_glide();
                    this.messages_scroll.set_follow_mode(FollowMode::Normal);
                }
                cx.notify();
            }))
            .child(svg().path(icon).size(px(14.0)).text_color(ink))
            .child(label)
            .child(
                svg()
                    .path(if open {
                        "icons/chevron-up.svg"
                    } else {
                        "icons/chevron-down.svg"
                    })
                    .size(px(12.0))
                    .text_color(ink),
            )
            .into_any_element()
    }

    fn activity_body(
        &self,
        turn: &[Message],
        tools: bool,
        live: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme();
        let text = self.settings.language;
        let mut body = div().w_full().flex().flex_col().gap_1p5().pt_2();
        let mut remaining = if tools { turn } else { &[] };
        while let Some(msg) = remaining.first() {
            if msg.role != Role::Tool {
                if requests_tools(msg) && !msg.content.trim().is_empty() {
                    body = body.child(
                        div()
                            .id(msg.id.clone())
                            .py_1p5()
                            .child(self.response_markdown(msg, &msg.content, false, None, cx)),
                    );
                }
                remaining = &remaining[1..];
                continue;
            }
            let (end, n) = action_group(remaining);
            let (actions, rest) = remaining.split_at(end);
            remaining = rest;
            if n > 1 {
                let name = completed_action(msg).unwrap();
                body = body.child(self.activity_disclosure(
                    &msg.id,
                    text.activity_group(name, n),
                    action_icon(name),
                    cx,
                ));
                if !self.expanded_groups.contains(&msg.id) {
                    continue;
                }
            }
            for action in actions.iter().filter(|m| m.role == Role::Tool) {
                body = body.child(
                    div()
                        .id(action.id.clone())
                        .when(n > 1, |el| el.pl_6())
                        .child(self.render_tool_action(action, cx)),
                );
            }
        }
        // Provider reasoning is optional source material, never a list of accomplishments.
        let reasoning = || {
            turn.iter().filter_map(|m| {
                m.thinking
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
        };
        if !live && reasoning().next().is_some() {
            let reasoning_key = format!("reasoning:{}", turn[0].id);
            if tools {
                body = body.child(self.activity_disclosure(
                    &reasoning_key,
                    text.work_reasoning().into(),
                    "icons/brain.svg",
                    cx,
                ));
            }
            if !tools || self.expanded_groups.contains(&reasoning_key) {
                body = body.children(reasoning().map(|s| {
                    div()
                        .text_size(typography::MD)
                        .line_height(typography::LEADING_NORMAL)
                        .text_color(theme.muted)
                        .child(s.to_owned())
                }));
            }
        }
        body
    }

    pub(super) fn render_thought_line(
        &self,
        turn: &[Message],
        tools: bool,
        run: Option<&Generation>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme();
        let text = self.settings.language;
        let mode = self.settings.motion;
        let now = Instant::now();
        let first = &turn[0];
        let id = first.id.as_str();
        let live = run.is_some();
        let animated = self.decor_live && mode.animated();
        let open = if live {
            tools && self.expanded_live_work.contains(id)
        } else {
            self.expanded_thinking.contains(id)
        };
        let panel = self
            .thinking_panel
            .as_ref()
            .filter(|p| !live && p.message == id);
        let key = format!("msg:{id}:toggle-think");
        let hp = self.hover_p(&key, HOVER_CONTROL, cx);
        let ink = hover_mix(theme.muted, theme.fg, hp);
        let mut head = div()
            .id(SharedString::from(key.clone()))
            .flex()
            .items_center()
            .max_w_full()
            .pl_2()
            .gap_2()
            .min_h(px(24.0))
            .rounded(radius::SM)
            .text_size(typography::BODY)
            .font_weight(FontWeight::MEDIUM)
            .text_color(ink);
        if let Some(run) = run {
            let label: SharedString = match current_action(turn) {
                Some(info) if info.is_error => text.harness_failed().into(),
                Some(info) => {
                    // A long command or query must not create unbounded glyph runs every frame.
                    let args = action_args(info);
                    let short;
                    let preview = if let Some((end, _)) = args.char_indices().nth(80) {
                        short = format!("{}…", &args[..end]);
                        &short[..]
                    } else {
                        args
                    };
                    text.activity_label(&info.name, preview, info.running)
                        .into()
                }
                None => text.work_live().into(),
            };
            let status = if animated {
                let peak = hover_mix(ink, theme.fg, mode.travel(0.85, 0.45));
                shimmer_label(label, self.pill_phase_s(), ink, peak)
            } else {
                StyledText::new(label)
            };
            head = head
                .child(div().min_w_0().truncate().child(status))
                .when(tools, |el| {
                    let elapsed = run.work_started.unwrap_or(run.started).elapsed();
                    el.child(
                        div()
                            .flex_none()
                            .text_color(theme.muted)
                            .child(thought_time(elapsed, true)),
                    )
                });
        } else {
            let elapsed = if tools {
                turn.last().and_then(|m| m.work_ms)
            } else {
                first.thought_ms
            };
            let label = match elapsed {
                Some(ms) => text.worked_for(&thought_time(Duration::from_millis(ms), false)),
                None if tools => text.work_history().to_owned(),
                None => text.done_thinking().to_owned(),
            };
            head = head.child(label);
        }
        if tools || !live {
            let tid = id.to_owned();
            head = head
                .hint(
                    if open {
                        text.collapse_reasoning()
                    } else {
                        text.expand_reasoning()
                    },
                    cx,
                )
                .role(gpui::Role::Button)
                .aria_expanded(open)
                .cursor_pointer()
                .when(!self.has_blocking_modal(), |el| el.tab_index(0))
                .focus_visible(|s| s.bg(theme.accent_soft))
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    this.set_hover(&key, *hovered, cx)
                }))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !live {
                        this.toggle_thinking(&tid, cx);
                    } else {
                        if !this.expanded_live_work.remove(&tid) {
                            this.expanded_live_work.insert(tid.clone());
                            this.cancel_tail_glide();
                            this.messages_scroll.set_follow_mode(FollowMode::Normal);
                        }
                        cx.notify();
                    }
                }))
                .child(
                    svg()
                        .path(if open {
                            "icons/chevron-down.svg"
                        } else {
                            "icons/chevron-right.svg"
                        })
                        .flex_none()
                        .size(px(10.0))
                        .text_color(ink),
                );
        }
        let mut root = div().flex().flex_col().items_start().w_full().child(head);
        if open || panel.is_some() {
            let body = self.activity_body(turn, tools, live, cx);
            root = root.child(
                div()
                    .w_full()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .when_some(panel, |el, panel| {
                        let progress = panel.track.sample(now, mode, MotionCue::ThinkingPanel);
                        let height = panel.height.clone();
                        let measured = height.get();
                        el.when(measured > px(0.0) || panel.track.to_value() == 1.0, |el| {
                            el.h(measured * progress)
                        })
                        .opacity(progress)
                        .on_children_prepainted(move |bounds, _, _| {
                            if let Some(body) = bounds.first() {
                                height.set(body.size.height);
                            }
                        })
                    })
                    .child(body.flex_shrink_0()),
            );
        }
        root.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{ActivityRows, Message, action_args, action_group, current_action};
    use serde_json::json;

    fn chain() -> Vec<Message> {
        serde_json::from_value(json!([
            {"id":"question","role":"user","content":"Check both files"},
            {"id":"plan","role":"assistant","content":"I'll compare the files.","toolCalls":[{"id":"a","name":"read_file","arguments":"{}"}]},
            {"id":"first","role":"tool","content":"one","toolCallId":"a","toolInfo":{"name":"read_file","args":"a.txt"}},
            {"id":"next","role":"assistant","content":"","toolCalls":[{"id":"b","name":"read_file","arguments":"{}"}]},
            {"id":"second","role":"tool","content":"two","toolCallId":"b","toolInfo":{"name":"read_file","args":"b.txt"}},
            {"id":"answer","role":"assistant","content":"They differ.","workMs":4220},
            {"id":"retry","role":"assistant","content":"Another answer."},
            {"id":"followup","role":"user","content":"Thanks"}
        ])).unwrap()
    }

    #[test]
    fn activity_tracks_live_rounds_without_absorbing_another_answer_or_compaction() {
        let messages = chain();
        let mut rows = ActivityRows::default();
        for end in 2..=6 {
            assert_eq!(rows.refresh(&messages[..end], None, false), 2);
            assert_eq!(rows.range(1), Some(1..end));
        }
        assert_eq!(rows.refresh(&messages, None, false), 4);
        assert_eq!(rows.range(1), Some(1..6));
        assert_eq!(rows.range(2), Some(6..7));
        assert_eq!(rows.range(3), Some(7..8));
        rows.refresh(&messages, Some(2), false);
        assert_eq!(rows.range(1), Some(1..3));
        assert_eq!(rows.range(2), Some(3..6));
    }

    #[test]
    fn live_action_prefers_unfinished_work_and_shows_only_the_filename() {
        let mut messages = chain();
        let first = messages[2].tool_info.as_mut().unwrap();
        first.args = r"C:\project\src\a.txt".into();
        first.running = true;
        assert_eq!(action_args(current_action(&messages).unwrap()), "a.txt");
        messages[2].tool_info.as_mut().unwrap().running = false;
        assert_eq!(action_args(current_action(&messages).unwrap()), "b.txt");
    }

    #[test]
    fn activity_groups_only_uninterrupted_successful_operations() {
        let mut messages = chain();
        assert_eq!(action_group(&messages[2..]), (3, 2));
        messages[3].content = "Now checking the second file.".into();
        assert_eq!(action_group(&messages[2..]), (1, 1));
        messages[3].content.clear();
        messages[4].tool_info.as_mut().unwrap().running = true;
        assert_eq!(action_group(&messages[2..]), (1, 1));
        messages[4].tool_info.as_mut().unwrap().running = false;
        messages[4].tool_info.as_mut().unwrap().is_error = true;
        assert_eq!(action_group(&messages[2..]), (1, 1));
        messages[4].tool_info = None;
        assert_eq!(action_group(&messages[2..]), (1, 1));
    }
}
