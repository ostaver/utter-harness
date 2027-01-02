//! One virtual list item per tool chain. Keep the underlying transcript intact for
//! history, model context, restore, and Find (which addresses individual messages).
use super::animations::{
    AccordionTrack, HOVER_CONTROL, MotionCue, MotionTrack, render_live_feed_edge_fade,
    render_live_feed_scrollbar, render_plan_spinner, shimmer_label, thought_time,
};
use super::app::UtterApp;
use super::generation::Generation;
use super::tooltip::ControlHint;
use crate::models::{Message, PlanStepStatus, Role, ToolInfo, TurnPlan};
use crate::theme::{hover_mix, radius, typography, with_alpha};
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::f32::consts::FRAC_PI_2;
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
        "list_dir" => "icons/folder.svg",
        "read_skill" => "icons/book-open.svg",
        _ => "icons/file-text.svg",
    }
}

/// Returns `(icon_path, use_accent_tint)` for file-targeted operations.
pub(super) fn file_badge_icon(filename: &str) -> (&'static str, bool) {
    let ext = filename
        .rsplit('.')
        .next()
        .filter(|e| e.len() < filename.len())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("md" | "markdown" | "mdx") => ("icons/file-md.svg", true),
        Some(
            "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go" | "c" | "h" | "cpp"
            | "hpp" | "cc" | "java" | "kt" | "swift" | "rb" | "php" | "cs" | "toml" | "json"
            | "yaml" | "yml" | "sh" | "bash" | "zsh" | "ps1" | "css" | "scss" | "html" | "xml"
            | "sql" | "lua" | "zig",
        ) => ("icons/file-code.svg", false),
        _ => ("icons/file-text.svg", false),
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
        "bash" => info
            .description
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&info.args),
        _ => &info.args,
    }
}

fn strip_exit_code_line(s: &str, expected_code: Option<i32>) -> Option<&str> {
    let rest = s.strip_prefix("exit code: ")?;
    let (code_part, tail) = match rest.split_once('\n') {
        Some((line, after)) => (line.trim_end_matches('\r'), after),
        None => (rest.trim_end_matches('\r'), ""),
    };
    let parsed = code_part.parse::<i32>().ok()?;
    if expected_code.is_some_and(|expected| expected != parsed) {
        return None;
    }
    Some(tail)
}

/// Strips the duplicate `$ <cmd>\nexit code: <N>\n` preface emitted by
/// `BashTool` when rendering `bash` output inside an expanded detail drawer
/// (whose header already shows `$ <cmd>` and the exit code / duration).
/// Leaves `msg.content` untouched for model context and copy.
pub(super) fn strip_bash_display_preface<'a>(content: &'a str, info: &ToolInfo) -> &'a str {
    let args_trimmed = info.args.trim();
    if info.name != "bash" || args_trimmed.is_empty() {
        return content;
    }
    let Some(after_prompt) = content.strip_prefix("$ ") else {
        return content;
    };

    // 1. Exact command match against `info.args.trim()` (handles both single-line
    //    and multi-line untruncated commands without ambiguity).
    if let Some(after_cmd) = after_prompt.strip_prefix(args_trimmed)
        && let Some(after_nl) = after_cmd
            .strip_prefix("\r\n")
            .or_else(|| after_cmd.strip_prefix('\n'))
        && let Some(body) = strip_exit_code_line(after_nl, info.exit_code)
    {
        return body.trim_end_matches(['\r', '\n']);
    }

    // 2. Single-line command (including commands truncated at 120 chars in `info.args`).
    if let Some((_, after_first_line)) = after_prompt.split_once('\n')
        && let Some(body) = strip_exit_code_line(after_first_line, info.exit_code)
    {
        return body.trim_end_matches(['\r', '\n']);
    }

    // 3. Truncated multi-line command: verify the leading prefix matches `info.args`
    //    before scanning forward to the first `exit code: <N>` line.
    if info.args.contains('\n') || info.args.contains('…') {
        let prefix = info
            .args
            .split_once('…')
            .map_or(args_trimmed, |(head, _)| head.trim_start());
        if !prefix.is_empty() && after_prompt.starts_with(prefix) {
            let mut offset = prefix.len();
            while let Some(rel) = after_prompt[offset..].find('\n') {
                let line_start = offset + rel + 1;
                if let Some(body) =
                    strip_exit_code_line(&after_prompt[line_start..], info.exit_code)
                {
                    return body.trim_end_matches(['\r', '\n']);
                }
                offset = line_start;
            }
        }
    }

    content
}

/// Returns `true` for internal UI-state tool updates (`update_plan`) that drive
/// the plan card directly instead of rendering as redundant feed rows.
pub(super) fn is_plan_tool(msg: &Message) -> bool {
    msg.role == Role::Tool
        && msg
            .tool_info
            .as_ref()
            .is_some_and(|info| info.name == "update_plan")
}

/// Extracts the most recent [`TurnPlan`] emitted in a turn, along with the
/// message ID of the first plan message (for stable card entrance animation).
pub(super) fn latest_turn_plan(turn: &[Message]) -> Option<(&str, &TurnPlan)> {
    let first_id = turn
        .iter()
        .find(|m| m.tool_info.as_ref().and_then(|i| i.plan.as_ref()).is_some())
        .map(|m| m.id.as_str())?;
    let plan = turn
        .iter()
        .rev()
        .find_map(|m| m.tool_info.as_ref().and_then(|i| i.plan.as_ref()))?;
    (!plan.steps.is_empty()).then_some((first_id, plan))
}

/// Counts `(added, removed)` content lines in a unified diff string.
pub(super) fn diff_line_stats(diff: &str) -> Option<(usize, usize)> {
    let mut added = 0usize;
    let mut removed = 0usize;
    for line in diff.lines() {
        if line.starts_with("+++ ") || line.starts_with("--- ") {
            continue;
        }
        if line.starts_with('+') {
            added += 1;
        } else if line.starts_with('-') {
            removed += 1;
        }
    }
    (added > 0 || removed > 0).then_some((added, removed))
}

// Parallel operations can finish out of order. Prefer work still in progress;
// keep the last result in the past tense while the model reads it.
fn current_action(turn: &[Message]) -> Option<&ToolInfo> {
    let mut actions = turn
        .iter()
        .rev()
        .filter(|msg| !is_plan_tool(msg))
        .filter_map(|msg| msg.tool_info.as_ref());
    let latest = actions.next()?;
    if latest.running {
        return Some(latest);
    }
    Some(actions.find(|info| info.running).unwrap_or(latest))
}

fn has_visible_actions(turn: &[Message]) -> bool {
    turn.iter()
        .any(|m| m.role == Role::Tool && !is_plan_tool(m))
        || turn
            .iter()
            .any(|m| requests_tools(m) && !m.content.trim().is_empty())
}

fn has_turn_reasoning(turn: &[Message]) -> bool {
    turn.iter()
        .any(|m| m.thinking.as_deref().is_some_and(|s| !s.trim().is_empty()))
}

/// Whether the turn's activity header has collapsible content to reveal.
pub(super) fn can_expand_turn(
    turn: &[Message],
    tools: bool,
    live: bool,
    show_settled_plan_inside: bool,
) -> bool {
    let has_actions = tools && has_visible_actions(turn);
    if live {
        has_actions
    } else {
        (tools && (has_actions || show_settled_plan_inside)) || has_turn_reasoning(turn)
    }
}

// Never bury a failure, an approval in progress, a plan update, or a running operation in a group.
fn completed_action(msg: &Message) -> Option<&str> {
    let info = msg.tool_info.as_ref()?;
    (msg.role == Role::Tool
        && info.name != "update_plan"
        && !info.running
        && !info.is_error
        && msg.error != Some(true))
    .then_some(info.name.as_str())
}

// A silent continuation or plan update doesn't break a run of related operations. Commentary does.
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
        if is_plan_tool(msg) {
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

fn compact_preview(s: &str, max_chars: usize) -> String {
    let cleaned = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = cleaned.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

/// Formats completed work duration cleanly: whole seconds (`30s`, `2m 54s`) for
/// turns >= 10s (matching quiet timeline readouts), subsecond precision below 10s.
pub(super) fn completed_work_duration(elapsed: Duration) -> String {
    if elapsed >= Duration::from_secs(10) {
        thought_time(elapsed, true)
    } else {
        thought_time(elapsed, false)
    }
}

/// Resolves the concise live header label from plan status, active step,
/// running tool action, or fallback `"Working"`.
fn live_status_label(turn: &[Message], text: crate::app_text::Language) -> SharedString {
    if let Some((_, plan)) = latest_turn_plan(turn) {
        if let Some(status) = plan.status.as_deref().filter(|s| !s.trim().is_empty()) {
            return compact_preview(status, 88).into();
        }
        if let Some(active) = plan
            .steps
            .iter()
            .find(|s| s.status == PlanStepStatus::InProgress)
        {
            return compact_preview(&active.step, 88).into();
        }
    }
    match current_action(turn) {
        Some(info) => {
            let preview = compact_preview(action_args(info), 80);
            if info.is_error && !info.running {
                if let Some(code) = info.exit_code.filter(|&c| c != 0) {
                    format!(
                        "{} · {}",
                        text.activity_label(&info.name, &preview, false),
                        text.work_exited_code(code)
                    )
                    .into()
                } else {
                    text.harness_failed().into()
                }
            } else {
                text.activity_label(&info.name, &preview, info.running)
                    .into()
            }
        }
        None => text.work_live().into(),
    }
}

impl UtterApp {
    /// Scrolls the bounded live activity feed to its tail only when the active
    /// turn's live feed is actually expanded and already near the bottom.
    pub(super) fn follow_live_work_tail(&mut self, chat_id: &str, added_rows: usize) {
        if self.active_id.as_deref() != Some(chat_id) || added_rows == 0 {
            return;
        }
        let live_turn_open = self
            .chats
            .iter()
            .find(|c| c.id == chat_id)
            .and_then(|c| {
                let mut i = c.messages.len();
                while i > 0 {
                    let m = &c.messages[i - 1];
                    if m.role == Role::Tool || requests_tools(m) {
                        i -= 1;
                    } else {
                        break;
                    }
                }
                c.messages.get(i).map(|m| m.id.as_str())
            })
            .is_some_and(|turn_id| self.expanded_live_work.contains(turn_id));
        if !live_turn_open {
            return;
        }
        let max_y = f32::from(self.live_work_scroll.max_offset().y).max(0.0);
        let scroll_y = (-f32::from(self.live_work_scroll.offset().y)).max(0.0);
        if scroll_y + 36.0 >= max_y {
            let step = (added_rows as f32 * 40.0).max(120.0);
            self.live_work_scroll
                .set_offset(point(px(0.0), px(-(max_y + step))));
        }
    }

    pub(super) fn toggle_activity_accordion(
        &mut self,
        key: &str,
        open: bool,
        cx: &mut Context<Self>,
    ) {
        if self.decor_live && self.settings.motion.animated() {
            let previous = self.activity_accordions.remove(key);
            let target = if open { 1.0 } else { 0.0 };
            self.activity_accordions.insert(
                key.to_owned(),
                AccordionTrack {
                    track: MotionTrack::retarget(
                        previous.as_ref().map(|p| p.track),
                        1.0 - target,
                        target,
                        Instant::now(),
                        self.settings.motion,
                        MotionCue::ActivityAccordion,
                    ),
                    height: previous.map(|p| p.height).unwrap_or_default(),
                },
            );
        } else {
            self.activity_accordions.remove(key);
        }
        cx.notify();
    }

    pub(super) fn accordion_progress(&self, key: &str, open: bool, now: Instant) -> f32 {
        self.activity_accordions
            .get(key)
            .map_or(if open { 1.0 } else { 0.0 }, |acc| {
                acc.track
                    .sample(now, self.settings.motion, MotionCue::ActivityAccordion)
            })
    }

    pub(super) fn wrap_accordion(
        &self,
        key: &str,
        open: bool,
        now: Instant,
        child: AnyElement,
    ) -> Option<AnyElement> {
        let acc = self.activity_accordions.get(key);
        if !open && acc.is_none() {
            return None;
        }
        let progress = self.accordion_progress(key, open, now);
        if !open && progress <= 0.001 {
            return None;
        }
        let mode = self.settings.motion;
        let animating = acc.is_some();
        let el = div()
            .w_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .when_some(acc.filter(|_| animating && mode.animated()), |el, acc| {
                let height = acc.height.clone();
                let measured = height.get();
                el.when(measured > px(0.0) || acc.track.to_value() == 1.0, |el| {
                    el.h(measured * progress)
                })
                .opacity(progress)
                .on_children_prepainted(move |bounds, _, _| {
                    if let Some(body) = bounds.first() {
                        height.set(body.size.height);
                    }
                })
            })
            .child(div().w_full().flex_shrink_0().child(child));
        Some(el.into_any_element())
    }

    /// Glass Task Plan card rendered directly above the live activity header
    /// (and preserved in completed history) with smooth low-contrast SDF rim.
    fn render_plan_card(
        &self,
        first_plan_id: &str,
        plan: &TurnPlan,
        live: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme();
        let mode = self.settings.motion;
        let animated = self.decor_live && mode.animated();
        let bw = theme.border_width();

        let (enter_alpha, enter_shift) =
            if animated && let Some(&stamp) = self.activity_appeared_at.get(first_plan_id) {
                mode.reveal(MotionCue::PlanCard, self.motion_age(stamp))
            } else {
                (1.0, 0.0)
            };
        let shift_px = enter_shift * mode.travel(5.0, 2.0);
        let card_bg = hover_mix(theme.bg, theme.surface, 0.34);
        let card_border = theme.glass_border_color(0.08);
        let phase = self.pill_phase_s();

        let mut rows = div().flex().flex_col().gap_2().w_full();
        for (idx, step) in plan.steps.iter().enumerate() {
            let icon_el: AnyElement = match step.status {
                PlanStepStatus::Completed => svg()
                    .path("icons/circle-check.svg")
                    .size(px(14.0))
                    .flex_none()
                    .text_color(with_alpha(theme.muted, 0.78))
                    .into_any_element(),
                PlanStepStatus::InProgress => render_plan_spinner(
                    phase,
                    animated && live,
                    hover_mix(theme.muted, theme.fg, 0.74),
                ),
                PlanStepStatus::Pending => svg()
                    .path("icons/circle.svg")
                    .size(px(14.0))
                    .flex_none()
                    .text_color(with_alpha(theme.muted, 0.68))
                    .into_any_element(),
            };
            let (weight, ink): (FontWeight, Hsla) = match step.status {
                PlanStepStatus::Completed => (FontWeight::NORMAL, with_alpha(theme.muted, 0.86)),
                PlanStepStatus::InProgress => (FontWeight::SEMIBOLD, theme.fg.into()),
                PlanStepStatus::Pending => (
                    FontWeight::MEDIUM,
                    hover_mix(theme.muted, theme.fg, 0.82).into(),
                ),
            };
            rows = rows.child(
                div()
                    .id(SharedString::from(format!("plan:{first_plan_id}:{idx}")))
                    .flex()
                    .items_start()
                    .gap_2p5()
                    .min_h(px(20.0))
                    .child(
                        div()
                            .size(px(16.0))
                            .mt_0p5()
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon_el),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(typography::MD)
                            .line_height(typography::LEADING_SNUG)
                            .font_weight(weight)
                            .text_color(ink)
                            .child(step.step.clone()),
                    ),
            );
        }

        let _ = cx;
        div()
            .id(SharedString::from(format!("plan-card:{first_plan_id}")))
            .relative()
            .top(px(shift_px))
            .opacity(enter_alpha)
            .w_full()
            .rounded(radius::XL)
            .border(px(bw))
            .border_color(card_border)
            .bg(card_bg)
            .px_4()
            .py_3()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(radius::XL - px(bw))
                    .shadow(theme.shadow_glass_top_sheen(0.0)),
            )
            .child(rows)
            .into_any_element()
    }

    fn activity_disclosure(
        &self,
        id: &str,
        label: String,
        icon: Option<&'static str>,
        now: Instant,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme();
        let open = self.expanded_groups.contains(id);
        let key = format!("activity:{id}");
        let acc_key = format!("group:{id}");
        let hp = self.hover_p(&key, HOVER_CONTROL, cx);
        let ink = hover_mix(theme.muted, theme.fg, hp);
        let chevron_p = self.accordion_progress(&acc_key, open, now);
        let id = id.to_owned();
        div()
            .id(key.clone())
            .flex()
            .items_center()
            .gap_1p5()
            .min_h(px(26.0))
            .px_1()
            .rounded(radius::SM)
            .cursor_pointer()
            .text_size(typography::MD)
            .font_weight(FontWeight::NORMAL)
            .text_color(ink)
            .role(gpui::Role::Button)
            .aria_expanded(open)
            .when(!self.has_blocking_modal(), |el| el.tab_index(0))
            .focus_visible(|s| {
                if theme.contrast {
                    s.border(px(1.5)).border_color(theme.accent)
                } else {
                    s.bg(theme.accent_soft)
                }
            })
            .on_hover(
                cx.listener(move |this, hovered: &bool, _, cx| this.set_hover(&key, *hovered, cx)),
            )
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(move |this, _, _, cx| {
                let next_open = !this.expanded_groups.remove(&id);
                if next_open {
                    this.expanded_groups.insert(id.clone());
                    this.cancel_tail_glide();
                    this.messages_scroll.set_follow_mode(FollowMode::Normal);
                }
                this.toggle_activity_accordion(&acc_key, next_open, cx);
            }))
            .when_some(icon, |el, path| {
                el.child(svg().path(path).size(px(13.0)).flex_none().text_color(ink))
            })
            .child(label)
            .child(
                svg()
                    .path("icons/chevron-right.svg")
                    .size(px(11.0))
                    .flex_none()
                    .text_color(with_alpha(ink, 0.78))
                    .with_transformation(Transformation::rotate(radians(FRAC_PI_2 * chevron_p))),
            )
            .into_any_element()
    }

    fn activity_body(
        &self,
        turn: &[Message],
        tools: bool,
        live: bool,
        show_settled_plan: bool,
        now: Instant,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme();
        let text = self.settings.language;
        let mut body = div().w_full().flex().flex_col().gap_1().pt_1p5().pl_3();

        if show_settled_plan && let Some((plan_id, plan)) = latest_turn_plan(turn) {
            body = body.child(
                div()
                    .pb_1p5()
                    .child(self.render_plan_card(plan_id, plan, false, cx)),
            );
        }

        let mut remaining = if tools { turn } else { &[] };
        if live {
            // Live feed: chronological ungrouped stream of real operations so the
            // user watches each analyzed file and command execute in real time.
            for msg in remaining {
                if is_plan_tool(msg) {
                    continue;
                }
                if msg.role != Role::Tool {
                    if requests_tools(msg) && !msg.content.trim().is_empty() {
                        body = body.child(
                            div()
                                .id(msg.id.clone())
                                .py_1()
                                .child(self.response_markdown(msg, &msg.content, false, None, cx)),
                        );
                    }
                    continue;
                }
                body = body.child(
                    div()
                        .id(msg.id.clone())
                        .w_full()
                        .child(self.render_tool_action(msg, cx)),
                );
            }
        } else {
            // Completed timeline: clean nested tree grouping consecutive
            // successful operations (e.g. `Ran 2 commands v` -> indented rows).
            while let Some(msg) = remaining.first() {
                if is_plan_tool(msg) {
                    remaining = &remaining[1..];
                    continue;
                }
                if msg.role != Role::Tool {
                    if requests_tools(msg) && !msg.content.trim().is_empty() {
                        body = body.child(
                            div()
                                .id(msg.id.clone())
                                .py_1()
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
                    let group_open = self.expanded_groups.contains(&msg.id);
                    let group_acc_key = format!("group:{}", msg.id);
                    body = body.child(self.activity_disclosure(
                        &msg.id,
                        text.activity_group(name, n),
                        None,
                        now,
                        cx,
                    ));
                    let mut group_children = div().w_full().flex().flex_col().gap_0p5().pl_4();
                    for action in actions
                        .iter()
                        .filter(|m| m.role == Role::Tool && !is_plan_tool(m))
                    {
                        group_children = group_children.child(
                            div()
                                .id(action.id.clone())
                                .w_full()
                                .child(self.render_tool_action(action, cx)),
                        );
                    }
                    if let Some(wrapped) = self.wrap_accordion(
                        &group_acc_key,
                        group_open,
                        now,
                        group_children.into_any_element(),
                    ) {
                        body = body.child(wrapped);
                    }
                    continue;
                }
                for action in actions
                    .iter()
                    .filter(|m| m.role == Role::Tool && !is_plan_tool(m))
                {
                    body = body.child(
                        div()
                            .id(action.id.clone())
                            .w_full()
                            .child(self.render_tool_action(action, cx)),
                    );
                }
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
            let reasoning_acc_key = format!("group:{reasoning_key}");
            if tools {
                body = body.child(self.activity_disclosure(
                    &reasoning_key,
                    text.work_reasoning().into(),
                    Some("icons/brain.svg"),
                    now,
                    cx,
                ));
            }
            let reasoning_open = !tools || self.expanded_groups.contains(&reasoning_key);
            let reasoning_body = div()
                .w_full()
                .flex()
                .flex_col()
                .gap_2()
                .when(tools, |el| el.pl_4().pt_1())
                .children(reasoning().map(|s| {
                    div()
                        .text_size(typography::MD)
                        .line_height(typography::LEADING_NORMAL)
                        .text_color(theme.muted)
                        .child(s.to_owned())
                }));
            if !tools {
                body = body.child(reasoning_body);
            } else if let Some(wrapped) = self.wrap_accordion(
                &reasoning_acc_key,
                reasoning_open,
                now,
                reasoning_body.into_any_element(),
            ) {
                body = body.child(wrapped);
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
        let has_actions = tools && has_visible_actions(turn);
        let turn_plan = latest_turn_plan(turn);
        let plan_incomplete = turn_plan.is_some_and(|(_, p)| {
            p.steps
                .iter()
                .any(|s| s.status != PlanStepStatus::Completed)
        });
        // Show the glass Plan Card pinned above the header while live OR if the
        // turn ended with unfinished steps. Completed plans tuck cleanly inside
        // the `Worked for ...` disclosure to keep settled chats calm.
        let pin_plan_card = turn_plan.is_some() && (live || plan_incomplete);
        let show_settled_plan_inside = turn_plan.is_some() && !live && !plan_incomplete;

        let can_expand = can_expand_turn(turn, tools, live, show_settled_plan_inside);
        let open = if live {
            has_actions && self.expanded_live_work.contains(id)
        } else {
            can_expand && self.expanded_thinking.contains(id)
        };
        let acc_key = format!("turn:{id}");
        let chevron_p = self.accordion_progress(&acc_key, open, now);

        let key = format!("msg:{id}:toggle-think");
        let hp = self.hover_p(&key, HOVER_CONTROL, cx);
        let ink = hover_mix(theme.muted, theme.fg, hp);
        let mut head = div()
            .id(SharedString::from(key.clone()))
            .flex()
            .items_center()
            .max_w_full()
            .pl_1()
            .gap_2()
            .min_h(px(26.0))
            .rounded(radius::SM)
            .text_size(typography::MD)
            .font_weight(FontWeight::MEDIUM)
            .text_color(ink);

        if let Some(run) = run {
            let label = live_status_label(turn, text);
            let status = if animated {
                let peak = hover_mix(ink, theme.fg, mode.travel(0.88, 0.48));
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
                            .text_size(typography::MD)
                            .font_weight(FontWeight::NORMAL)
                            .text_color(with_alpha(theme.muted, 0.85))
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
                Some(ms) => text.worked_for(&completed_work_duration(Duration::from_millis(ms))),
                None if tools => text.work_history().to_owned(),
                None => text.done_thinking().to_owned(),
            };
            head = head.child(label);
        }

        if can_expand {
            let tid = id.to_owned();
            let toggle_acc_key = acc_key.clone();
            head = head
                .hint(
                    if tools {
                        if open {
                            text.work_collapse_activity()
                        } else {
                            text.work_expand_activity()
                        }
                    } else if open {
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
                .focus_visible(|s| {
                    if theme.contrast {
                        s.border(px(1.5)).border_color(theme.accent)
                    } else {
                        s.bg(theme.accent_soft)
                    }
                })
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    this.set_hover(&key, *hovered, cx)
                }))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !live {
                        this.toggle_thinking(&tid, cx);
                    } else {
                        let next_open = !this.expanded_live_work.remove(&tid);
                        if next_open {
                            this.expanded_live_work.insert(tid.clone());
                            this.cancel_tail_glide();
                            this.messages_scroll.set_follow_mode(FollowMode::Normal);
                        }
                        this.toggle_activity_accordion(&toggle_acc_key, next_open, cx);
                    }
                }))
                .child(
                    svg()
                        .path("icons/chevron-right.svg")
                        .flex_none()
                        .size(px(11.0))
                        .text_color(with_alpha(ink, 0.80))
                        .with_transformation(Transformation::rotate(radians(
                            FRAC_PI_2 * chevron_p,
                        ))),
                );
        }

        let mut root = div().flex().flex_col().items_start().w_full().gap_2();
        if pin_plan_card && let Some((plan_id, plan)) = turn_plan {
            root = root.child(self.render_plan_card(plan_id, plan, live, cx));
        }
        root = root.child(head);

        let body_el = if open || self.activity_accordions.contains_key(&acc_key) {
            let body = self.activity_body(turn, tools, live, show_settled_plan_inside, now, cx);
            let content: AnyElement = if live {
                let feed_hp = self.hover_p("live-work-feed:hover", HOVER_CONTROL, cx);
                div()
                    .id("live-work-feed-wrap")
                    .relative()
                    .w_full()
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        this.set_hover("live-work-feed:hover", *hovered, cx);
                    }))
                    .child(
                        div()
                            .id("live-work-feed-scroll")
                            .w_full()
                            .max_h(px(336.0))
                            .overflow_y_scroll()
                            .track_scroll(&self.live_work_scroll)
                            .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
                            .pr_3()
                            .pb_2()
                            .child(body),
                    )
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .right_0()
                            .w(px(10.0))
                            .child(render_live_feed_scrollbar(
                                self.live_work_scroll.clone(),
                                feed_hp,
                                theme,
                            )),
                    )
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_3()
                            .top_0()
                            .h(px(16.0))
                            .child(render_live_feed_edge_fade(
                                self.live_work_scroll.clone(),
                                true,
                                theme,
                            )),
                    )
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_3()
                            .bottom_0()
                            .h(px(32.0))
                            .child(render_live_feed_edge_fade(
                                self.live_work_scroll.clone(),
                                false,
                                theme,
                            )),
                    )
                    .into_any_element()
            } else {
                body.into_any_element()
            };
            self.wrap_accordion(&acc_key, open, now, content)
        } else {
            None
        };

        if let Some(el) = body_el {
            root = root.child(el);
        }
        root.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ActivityRows, Message, action_args, action_group, can_expand_turn, completed_work_duration,
        current_action, diff_line_stats, file_badge_icon, latest_turn_plan, live_status_label,
        strip_bash_display_preface,
    };
    use crate::app_text::Language;
    use crate::models::PlanStepStatus;
    use crate::theme::{ThemeLook, UtterTheme};
    use crate::ui::animations::stage_bg_at;
    use serde_json::json;
    use std::time::Duration;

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

    #[test]
    fn plan_tool_drives_live_header_and_is_excluded_from_current_action() {
        let messages: Vec<Message> = serde_json::from_value(json!([
            {"id":"a1","role":"assistant","content":"","toolCalls":[{"id":"p1","name":"update_plan","arguments":"{}"},{"id":"r1","name":"read_file","arguments":"{}"}]},
            {"id":"t1","role":"tool","content":"Plan updated.","toolCallId":"p1","toolInfo":{
                "name":"update_plan",
                "args":"Inspecting model picker",
                "plan":{
                    "status":"Inspecting model picker, providers, and API key defaults",
                    "steps":[
                        {"step":"Verify current changes","status":"completed"},
                        {"step":"Inspect model picker","status":"in_progress"}
                    ]
                }
            }},
            {"id":"t2","role":"tool","content":"lines","toolCallId":"r1","toolInfo":{
                "name":"read_file",
                "args":"docs/FRONTEND.md",
                "lineRange":[1,122]
            }}
        ]))
        .unwrap();

        let (first_id, plan) = latest_turn_plan(&messages).expect("plan extracted");
        assert_eq!(first_id, "t1");
        assert_eq!(plan.steps.len(), 2);
        assert_eq!(plan.steps[0].status, PlanStepStatus::Completed);
        assert_eq!(plan.steps[1].status, PlanStepStatus::InProgress);
        assert_eq!(
            live_status_label(&messages, Language::English).as_ref(),
            "Inspecting model picker, providers, and API key defaults"
        );
        assert_eq!(current_action(&messages).unwrap().name, "read_file");
    }

    #[test]
    fn bash_description_file_icons_diff_stats_and_duration_format_cleanly() {
        let info: crate::models::ToolInfo = serde_json::from_value(json!({
            "name": "bash",
            "args": "git status --short && git log -n 5",
            "description": "git status and recent commits",
            "exitCode": 1
        }))
        .unwrap();
        assert_eq!(action_args(&info), "git status and recent commits");

        assert_eq!(file_badge_icon("FRONTEND.md"), ("icons/file-md.svg", true));
        assert_eq!(
            file_badge_icon("settings.rs"),
            ("icons/file-code.svg", false)
        );
        assert_eq!(file_badge_icon("notes.txt"), ("icons/file-text.svg", false));

        let diff = "--- a/x.rs\n+++ b/x.rs\n@@ -1,2 +1,3 @@\n keep\n-old\n+new1\n+new2\n";
        assert_eq!(diff_line_stats(diff), Some((2, 1)));

        assert_eq!(
            completed_work_duration(Duration::from_millis(4_220)),
            "4.2s"
        );
        assert_eq!(completed_work_duration(Duration::from_secs(30)), "30s");
        assert_eq!(completed_work_duration(Duration::from_secs(174)), "2m 54s");
    }

    #[test]
    fn interleaved_plan_updates_preserve_grouping_and_backward_compat_deserialization() {
        let messages: Vec<Message> = serde_json::from_value(json!([
            {"id":"r1","role":"tool","content":"one","toolCallId":"c1","toolInfo":{"name":"read_file","args":"a.md"}},
            {"id":"p1","role":"tool","content":"Plan updated.","toolCallId":"c2","toolInfo":{
                "name":"update_plan",
                "args":"2 steps",
                "plan":{"steps":[{"step":"Step 1","status":"in_progress"}]}
            }},
            {"id":"r2","role":"tool","content":"two","toolCallId":"c3","toolInfo":{"name":"read_file","args":"b.md"}},
            {"id":"b1","role":"tool","content":"err","error":true,"toolCallId":"c4","toolInfo":{
                "name":"bash","args":"cargo test","isError":true,"exitCode":1
            }}
        ]))
        .unwrap();
        // `update_plan` between two `read_file` results keeps them in one completed group,
        // while the failed `bash` terminates the group.
        assert_eq!(action_group(&messages), (3, 2));

        // Legacy ToolInfo JSON without new fields deserializes cleanly.
        let legacy: crate::models::ToolInfo =
            serde_json::from_value(json!({"name":"read_file","args":"old.rs"})).unwrap();
        assert!(legacy.description.is_none());
        assert!(legacy.line_range.is_none());
        assert!(legacy.exit_code.is_none());
        assert!(legacy.plan.is_none());

        // Unknown future plan shape degrades to `plan: None` instead of failing load.
        let future: crate::models::ToolInfo = serde_json::from_value(json!({
            "name":"update_plan",
            "args":"future",
            "plan":{"steps":[{"step":"x","status":"unknown_future_variant"}]}
        }))
        .unwrap();
        assert!(future.plan.is_none());
    }

    #[test]
    fn plan_only_disclosure_avoids_empty_chevron_and_tracks_late_reasoning() {
        let plan_only: Vec<Message> = serde_json::from_value(json!([
            {"id":"a1","role":"assistant","content":"","toolCalls":[{"id":"p1","name":"update_plan","arguments":"{}"}]},
            {"id":"t1","role":"tool","content":"Plan updated.","toolCallId":"p1","toolInfo":{
                "name":"update_plan",
                "args":"1 step",
                "plan":{"steps":[{"step":"Inspect","status":"in_progress"}]}
            }}
        ]))
        .unwrap();
        // Interrupted turn with pinned incomplete plan and no other actions or reasoning
        // must not advertise an empty expandable chevron.
        assert!(!can_expand_turn(&plan_only, true, false, false));
        // Live turn with only `update_plan` also has no live feed rows to expand yet.
        assert!(!can_expand_turn(&plan_only, true, true, false));
        // Once all steps complete and the plan tucks inside the settled disclosure, it IS expandable.
        assert!(can_expand_turn(&plan_only, true, false, true));

        // Reasoning on a later assistant message in the turn still makes completed turns expandable.
        let mut with_late_reasoning = plan_only;
        with_late_reasoning.push(
            serde_json::from_value(json!({
                "id":"a2","role":"assistant","content":"Done.","thinking":"Checked details."
            }))
            .unwrap(),
        );
        assert!(can_expand_turn(&with_late_reasoning, true, false, false));
    }

    #[test]
    fn strip_bash_display_preface_handles_standard_multiline_truncated_and_non_bash_cases() {
        let bash_ok: crate::models::ToolInfo = serde_json::from_value(json!({
            "name": "bash",
            "args": "git status --short",
            "exitCode": 0
        }))
        .unwrap();
        assert_eq!(
            strip_bash_display_preface(
                "$ git status --short\nexit code: 0\nM src/main.rs\n",
                &bash_ok
            ),
            "M src/main.rs"
        );
        assert_eq!(
            strip_bash_display_preface(
                "$ git status --short\nexit code: 0\n(no output)\n",
                &bash_ok
            ),
            "(no output)"
        );
        assert_eq!(
            strip_bash_display_preface("$ git status --short\nexit code: 0\n", &bash_ok),
            ""
        );
        // Mismatched exit code is not stripped.
        assert_eq!(
            strip_bash_display_preface("$ git status --short\nexit code: 2\nerr\n", &bash_ok),
            "$ git status --short\nexit code: 2\nerr\n"
        );
        // Non-prefaced timeout / error messages stay intact.
        let timeout_msg = "command `sleep 60` timed out after 30s.\nPartial output:\nhi";
        assert_eq!(
            strip_bash_display_preface(timeout_msg, &bash_ok),
            timeout_msg
        );

        // Multi-line command (untruncated).
        let multi: crate::models::ToolInfo = serde_json::from_value(json!({
            "name": "bash",
            "args": "echo one\necho two",
            "exitCode": 0
        }))
        .unwrap();
        assert_eq!(
            strip_bash_display_preface("$ echo one\necho two\nexit code: 0\none\ntwo\n", &multi),
            "one\ntwo"
        );

        // Truncated single-line command (>120 chars in `summarize_args`).
        let long_cmd = "echo ".to_string() + &"a".repeat(140);
        let trunc_single: crate::models::ToolInfo = serde_json::from_value(json!({
            "name": "bash",
            "args": format!("{}… (25 more chars)", &long_cmd[..120]),
            "exitCode": 0
        }))
        .unwrap();
        let long_content = format!("$ {long_cmd}\nexit code: 0\n{}\n", "a".repeat(140));
        assert_eq!(
            strip_bash_display_preface(&long_content, &trunc_single),
            "a".repeat(140)
        );

        // Truncated multi-line command.
        let long_multi_cmd = format!("echo {}\necho done", "b".repeat(125));
        let trunc_multi: crate::models::ToolInfo = serde_json::from_value(json!({
            "name": "bash",
            "args": format!("{}… (20 more chars)", &long_multi_cmd[..120]),
            "exitCode": 1
        }))
        .unwrap();
        let long_multi_content = format!("$ {long_multi_cmd}\nexit code: 1\n[stderr]\nboom\n");
        assert_eq!(
            strip_bash_display_preface(&long_multi_content, &trunc_multi),
            "[stderr]\nboom"
        );

        // Legacy bash message without `exit_code` field still strips cleanly.
        let legacy: crate::models::ToolInfo = serde_json::from_value(json!({
            "name": "bash",
            "args": "cargo check"
        }))
        .unwrap();
        assert_eq!(
            strip_bash_display_preface("$ cargo check\nexit code: 0\nFinished\n", &legacy),
            "Finished"
        );

        // Non-bash tools are never stripped even if content looks like bash output.
        let read_file: crate::models::ToolInfo = serde_json::from_value(json!({
            "name": "read_file",
            "args": "notes.txt"
        }))
        .unwrap();
        let sample = "$ git status\nexit code: 0\nok\n";
        assert_eq!(strip_bash_display_preface(sample, &read_file), sample);
    }

    #[test]
    fn stage_bg_at_matches_solid_bg_and_interpolates_obsidian_gradient() {
        let cursor = UtterTheme::for_mode(ThemeLook::Cursor);
        assert_eq!(stage_bg_at(cursor, 200.0, 800.0), cursor.bg);
        assert_eq!(stage_bg_at(cursor, 760.0, 800.0), cursor.bg);

        let obsidian = UtterTheme::for_mode(ThemeLook::Obsidian);
        let top = stage_bg_at(obsidian, 38.0, 800.0);
        let bot = stage_bg_at(obsidian, 790.0, 800.0);
        assert_eq!(top, obsidian.stage_top_bg());
        assert_eq!(bot, obsidian.stage_bottom_bg());
        assert_ne!(top, bot);
    }
}
