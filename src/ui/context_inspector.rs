//! Local estimates and session-only source selection. Never retain request text,
//! credentials, image data or reasoning in the last-request report.
use super::{animations::HOVER_CONTROL, app::UtterApp};
use crate::{
    assets::FONT_MONO,
    book::BookCoverage,
    compaction::{ContextFilter, ModelMessage, compaction_split_index, estimate_tokens as tokens},
    models::{AttachmentFile, Conversation, Message, Role as Speaker, SkillId},
    theme::{radius, typography, with_alpha},
};
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::{
    collections::HashMap,
    ops::Range,
    rc::Rc,
    sync::{Arc, Weak},
};

#[derive(Default, Clone, Copy)]
pub(super) struct Baseline {
    system: usize,
    skill: usize,
    schemas: usize,
}

impl Baseline {
    pub fn new(
        system_chars: usize,
        skill: Option<SkillId>,
        tools: Option<&[serde_json::Value]>,
    ) -> Self {
        let skill = match skill {
            Some(SkillId::Book) => crate::skills::BOOK_SKILL_PROMPT,
            Some(SkillId::Goal) => crate::skills::GOAL_SKILL_PROMPT,
            None => "",
        }
        .chars()
        .count();
        // Count the serialized schema without allocating another copy of MCP definitions.
        #[derive(Default)]
        struct Count(usize);
        impl std::io::Write for Count {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0 += bytes.iter().filter(|&&b| b & 0xc0 != 0x80).count();
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut schemas = Count::default();
        if let Some(tools) = tools {
            serde_json::to_writer(&mut schemas, tools)
                .expect("serializing JSON values into a counter");
        }
        Self {
            system: tokens(system_chars.saturating_sub(skill)),
            skill: tokens(skill),
            schemas: tokens(schemas.0),
        }
    }

    pub fn total(self) -> usize {
        self.system + self.skill + self.schemas
    }
}

// Keep character counts until the categories are complete. Images use the same
// 1,024-token estimate as goal budgeting, never the length of a base64 string.
#[derive(Default)]
pub(super) struct Report {
    base: Baseline,
    limit: Option<u64>,
    history: usize,
    tools: usize,
    summary: usize,
    draft: usize,
    pub attachments: usize,
    pub injected: usize,
    pub retrieved: usize,
    pub coverage: Option<BookCoverage>,
    pub pages: Vec<usize>,
}

impl Report {
    pub fn measure(
        &mut self,
        outgoing: &[ModelMessage],
        base: Baseline,
        summary: bool,
        limit: Option<u64>,
    ) {
        self.base = base;
        self.limit = limit;
        for (index, m) in outgoing.iter().enumerate() {
            let n = m.content.chars().count();
            if summary && index < 2 {
                self.summary += n;
            } else if m.role == Speaker::Tool {
                self.tools += n;
            } else {
                self.history += n;
            }
            for call in m.tool_calls.iter().flatten() {
                self.tools +=
                    call.function.name.chars().count() + call.function.arguments.chars().count();
            }
        }
        self.history = self
            .history
            .saturating_sub(self.attachments + self.injected + self.retrieved);
        self.attachments += outgoing
            .iter()
            .map(|m| m.images.len() * 4096)
            .sum::<usize>();
    }

    fn counts(&self) -> [usize; 9] {
        [
            self.base.system,
            self.base.skill + tokens(self.injected),
            self.base.schemas,
            tokens(self.history),
            tokens(self.attachments),
            tokens(self.retrieved),
            tokens(self.tools),
            tokens(self.summary),
            tokens(self.draft),
        ]
    }

    fn total(&self) -> usize {
        self.counts().iter().sum()
    }

    fn remaining(&self) -> Option<u64> {
        self.limit
            .filter(|&l| l > 0)
            .map(|l| l.saturating_sub(self.total() as u64))
    }
}

fn file_chars(file: &AttachmentFile, book: bool) -> usize {
    if book {
        0
    } else if file.kind == "IMAGE" {
        4096
    } else {
        file.chars
            .min(crate::attachments::MAX_CHARS_PER_FILE_NORMAL)
    }
}

fn message_chars(m: &Message) -> (usize, usize) {
    if crate::compaction::is_user_terminal_message(m) {
        if m.tool_info.as_ref().is_some_and(|i| i.running) {
            return (0, 0);
        }
        return (
            crate::compaction::format_user_terminal_for_model(m)
                .chars()
                .count(),
            0,
        );
    }
    let n = m.content.trim().chars().count();
    if m.role == Speaker::Tool {
        return (0, n);
    }
    let calls = m
        .tool_calls
        .iter()
        .flatten()
        .map(|c| c.name.chars().count() + c.arguments.chars().count())
        .sum();
    (n, calls)
}

type Injections = HashMap<String, Option<String>>;

fn history(
    chat: &Conversation,
    filter: &ContextFilter,
    skip: Option<&str>,
    replace: Option<&str>,
    contexts: &Injections,
) -> Report {
    let mut report = Report::default();
    let book = chat.skill == Some(SkillId::Book);
    let start =
        compaction_split_index(&chat.messages, chat.compaction.as_ref()).map_or(0, |i| i + 1);
    if !filter.omit_summary
        && let Some(c) = &chat.compaction
    {
        report.summary = c.summary.chars().count() + crate::compaction::COMPACTION_ACK.len();
    }
    for m in &chat.messages[start..] {
        if Some(m.id.as_str()) == skip
            || !filter.includes(m, replace)
            || (m.role == Speaker::Tool
                && m.tool_call_id.is_none()
                && !crate::compaction::is_user_terminal_message(m))
        {
            continue;
        }
        let (body, calls) = message_chars(m);
        report.history += body;
        report.tools += calls;
        if !book {
            report.attachments += filter.files(m).map(|f| file_chars(f, false)).sum::<usize>();
            if m.role == Speaker::User
                && let Some(Some(ctx)) = contexts.get(&m.id)
            {
                report.injected += ctx.chars().count();
            }
        }
    }
    report
}

pub(super) fn history_tokens(
    chat: &Conversation,
    filter: &ContextFilter,
    skip: Option<&str>,
    replace: Option<&str>,
    contexts: &Injections,
) -> usize {
    history(chat, filter, skip, replace, contexts).total()
}

#[derive(Clone, Copy)]
enum Source {
    Summary,
    Exchange(usize, usize),
    File(usize, usize),
}

impl Source {
    fn toggle(self, chat: &Conversation, filter: &mut ContextFilter) {
        match self {
            Self::Summary => filter.omit_summary = !filter.omit_summary,
            Self::Exchange(start, end) => {
                let include = filter.messages.contains(&chat.messages[start].id);
                for m in &chat.messages[start..end] {
                    if include {
                        filter.messages.remove(&m.id);
                    } else {
                        filter.messages.insert(m.id.clone());
                    }
                }
            }
            Self::File(i, j) => {
                let id = &chat.messages[i].attachments[j].id;
                if !filter.files.remove(id) {
                    filter.files.insert(id.clone());
                }
            }
        }
    }
}

struct Preview {
    version: Option<Weak<Conversation>>,
    pending_files: usize,
    report: Report,
    rows: Vec<(Source, usize)>,
}

fn sources(chat: &Conversation) -> Vec<(Source, usize)> {
    let mut rows = Vec::new();
    let start =
        compaction_split_index(&chat.messages, chat.compaction.as_ref()).map_or(0, |i| i + 1);
    if let Some(c) = &chat.compaction {
        rows.push((
            Source::Summary,
            tokens(c.summary.chars().count() + crate::compaction::COMPACTION_ACK.len()),
        ));
    }
    let mut i = 0;
    while i < chat.messages.len() {
        let m = &chat.messages[i];
        let mut end = i + 1;
        if m.role == Speaker::Assistant && m.tool_calls.as_ref().is_some_and(|c| !c.is_empty()) {
            while end < chat.messages.len() && chat.messages[end].role == Speaker::Tool {
                end += 1;
            }
        }
        let is_terminal = crate::compaction::is_user_terminal_message(m)
            && !m.tool_info.as_ref().is_some_and(|info| info.running);
        let active =
            i >= start && (is_terminal || (!m.error.unwrap_or(false) && m.role != Speaker::Tool));
        if active {
            let chars = chat.messages[i..end]
                .iter()
                .map(|m| {
                    let (n, calls) = message_chars(m);
                    n + calls
                })
                .sum();
            rows.push((Source::Exchange(i, end), tokens(chars)));
        }
        for (j, f) in m.attachments.iter().enumerate() {
            if active || (chat.skill == Some(SkillId::Book) && f.kind != "IMAGE") {
                rows.push((
                    Source::File(i, j),
                    tokens(file_chars(f, chat.skill == Some(SkillId::Book))),
                ));
            }
        }
        i = end;
    }
    rows
}

#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum Page {
    #[default]
    Overview,
    Next,
    Last,
    Reset,
}

#[derive(Default)]
pub(super) struct Inspector {
    pub filters: HashMap<String, ContextFilter>,
    pub last: HashMap<String, Report>,
    page: Page,
    preview: Option<Rc<Preview>>,
}

impl Inspector {
    pub fn invalidate_preview(&mut self) {
        self.preview = None;
    }
    pub fn is_open(&self) -> bool {
        self.page != Page::Overview
    }
    pub fn overview(&mut self) {
        self.page = Page::Overview;
        self.preview = None;
    }
    pub fn filtered(&self, id: &str) -> bool {
        self.filters.get(id).is_some_and(|f| !f.is_empty())
    }
    pub fn forget(&mut self, id: &str) {
        self.filters.remove(id);
        self.last.remove(id);
        self.preview = None;
    }
}

impl UtterApp {
    fn change_source(&mut self, source: Option<Source>, cx: &mut Context<Self>) {
        if self.streaming() || self.has_blocking_modal() || self.editing_message_id.is_some() {
            return;
        }
        let Some(id) = self.active_id.as_ref() else {
            return;
        };
        if let Some(source) = source {
            let Some(chat) = self.chats.iter().find(|c| &c.id == id) else {
                return;
            };
            source.toggle(chat, self.inspector.filters.entry(id.clone()).or_default());
        } else {
            // Discard measured usage for the old selection until a new request is prepared.
            self.inspector
                .filters
                .insert(id.clone(), ContextFilter::default());
        }
        self.context_estimate = None;
        self.inspector.preview = None;
        self.cancel_prediction();
        cx.notify();
    }

    fn inspector_action(
        &self,
        key: &'static str,
        label: &'static str,
        action: Page,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = self.theme();
        let selected = self.inspector.page == action;
        let hover = self.hover_p(key, HOVER_CONTROL, cx);
        div()
            .id(key)
            .role(Role::Button)
            .tab_index(0)
            .aria_label(label)
            .cursor_pointer()
            .px_2()
            .py_1p5()
            .rounded(radius::SM)
            .text_size(typography::SM)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.accent_ink)
            .bg(with_alpha(
                theme.accent_soft,
                if selected { 1.0 } else { hover },
            ))
            .on_hover(cx.listener(move |this, h, _, cx| this.set_hover(key, *h, cx)))
            .on_click(cx.listener(move |this, _, _, cx| {
                if action == Page::Reset {
                    this.change_source(None, cx);
                    return;
                }
                this.inspector.preview = None;
                this.inspector.page = action;
                cx.notify();
            }))
            .child(label)
    }

    pub(super) fn inspect_button(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.settings.language;
        let filtered = self
            .active_id
            .as_ref()
            .is_some_and(|id| self.inspector.filtered(id));
        self.inspector_action(
            "inspect-context",
            if filtered {
                t.context_filtered()
            } else {
                t.context_inspect()
            },
            if self.streaming() {
                Page::Last
            } else {
                Page::Next
            },
            cx,
        )
    }

    fn context_preview(&mut self, cx: &App) -> Rc<Preview> {
        let active = self
            .chats
            .iter()
            .find(|c| Some(&c.id) == self.active_id.as_ref());
        if let Some(p) = &self.inspector.preview
            && p.pending_files == self.pending_attachments.len()
            && p.version.as_ref().map(Weak::as_ptr) == active.map(Arc::as_ptr)
            && p.report.limit == self.effective_context_window()
        {
            return p.clone();
        }
        let version = active.map(Arc::downgrade);
        let skill = self
            .active_chat()
            .and_then(|c| {
                c.skill.filter(|s| {
                    *s != SkillId::Goal || c.goal.as_ref().is_some_and(crate::goal::Goal::active)
                })
            })
            .or(self.pending_skill);
        let base = self.estimate_baseline_system_tokens(skill);
        let empty = ContextFilter::default();
        let mut report = self
            .active_chat()
            .map(|c| {
                history(
                    c,
                    self.inspector.filters.get(&c.id).unwrap_or(&empty),
                    None,
                    None,
                    &self.turn_on_demand_contexts,
                )
            })
            .unwrap_or_default();
        report.base = base;
        report.limit = self.effective_context_window();
        report.draft = self.composer_input.read(cx).value.trim().chars().count();
        report.attachments += self
            .pending_attachments
            .iter()
            .map(|f| file_chars(f, skill == Some(SkillId::Book)))
            .sum::<usize>();
        let preview = Rc::new(Preview {
            version,
            pending_files: self.pending_attachments.len(),
            report,
            rows: self.active_chat().map(sources).unwrap_or_default(),
        });
        self.inspector.preview = Some(preview.clone());
        preview
    }

    pub(super) fn render_inspector(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.settings.language;
        let theme = self.theme();
        let next = self.inspector.page == Page::Next;
        let mut card = div()
            .w(px(432.))
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .text_size(typography::SM)
            .line_height(typography::LEADING_SNUG)
            .text_color(theme.fg);
        // This popover grows upward. Keep navigation under the pointer across pages.
        let nav = div()
            .flex()
            .items_center()
            .gap_1()
            .pt_1()
            .border_t_1()
            .border_color(theme.hairline())
            .child(self.inspector_action("ctx-overview", t.context_overview(), Page::Overview, cx))
            .child(self.inspector_action("ctx-next", t.context_next(), Page::Next, cx))
            .child(self.inspector_action("ctx-last", t.context_last(), Page::Last, cx));
        if next && (self.streaming() || self.editing_message_id.is_some()) {
            return card.child(t.context_idle()).child(nav);
        }
        let preview = next.then(|| self.context_preview(cx));
        let report = if let Some(p) = preview.as_ref() {
            &p.report
        } else if let Some(last) = self
            .active_id
            .as_ref()
            .and_then(|id| self.inspector.last.get(id))
        {
            last
        } else {
            return card.child(t.context_wait()).child(nav);
        };
        let book = next && self.is_book_mode();
        let fmt = crate::usage::format_compact_tokens;
        let total = report.total();
        let remaining = report
            .remaining()
            .map(fmt)
            .unwrap_or_else(|| t.unavailable().to_string());
        let title = match report.limit.filter(|&n| n > 0) {
            Some(l) => t.context_of_limit(&fmt(total as u64), &fmt(l)),
            None => format!("{} {}", fmt(total as u64), t.tokens_unit()),
        };
        card = card.child(
            div()
                .flex()
                .justify_between()
                .items_baseline()
                .child(
                    div()
                        .text_size(typography::TITLE)
                        .font_weight(FontWeight::BOLD)
                        .child(title),
                )
                .child(
                    div()
                        .text_color(theme.muted)
                        .child(format!("{}  {remaining}", t.context_remaining())),
                ),
        );
        let labels = [
            t.context_system(),
            t.context_skills(),
            t.context_schemas(),
            t.context_history(),
            t.context_files(),
            t.context_retrieved(),
            t.context_calls(),
            t.context_summary(),
            t.context_draft(),
        ];
        let mut stats = div().flex().flex_col().gap_1();
        for (i, (label, count)) in labels.into_iter().zip(report.counts()).enumerate() {
            if count == 0 && !(i == 5 && book) {
                continue;
            }
            let share = count as f32 / total.max(1) as f32;
            stats = stats.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().truncate().child(label))
                    .child(
                        div()
                            .w(px(92.))
                            .h(px(4.))
                            .rounded_full()
                            .overflow_hidden()
                            .bg(theme.surface_2)
                            .child(div().h_full().w(relative(share)).bg(theme.accent)),
                    )
                    .child(
                        div()
                            .w(px(100.))
                            .text_right()
                            .font_family(FONT_MONO)
                            .text_size(typography::CAPTION)
                            .child(if i == 5 && book {
                                t.context_book().to_owned()
                            } else {
                                count.to_string()
                            }),
                    ),
            );
        }
        card = card.child(stats).child(
            div()
                .text_size(typography::CAPTION)
                .text_color(theme.muted)
                .child(if next {
                    t.context_estimate()
                } else {
                    t.context_prepared()
                }),
        );
        if let Some(mode) = report.coverage {
            let label = match mode {
                BookCoverage::FullVerbatim => t.context_full(),
                BookCoverage::TargetedChapters => t.context_chapters(),
                BookCoverage::IndexedHybrid => t.context_passages(),
            };
            let pages = report
                .pages
                .iter()
                .take(12)
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            card = card.child(
                div()
                    .truncate()
                    .child(label)
                    .when(!pages.is_empty(), |el| el.child(format!(" · {pages}"))),
            );
        }
        if let Some(p) = preview {
            let filtered = self
                .active_id
                .as_ref()
                .is_some_and(|id| self.inspector.filtered(id));
            if !p.rows.is_empty() || filtered {
                let n = p.rows.len();
                card = card
                    .child(
                        div()
                            .border_t_1()
                            .border_color(theme.hairline())
                            .pt_1()
                            .flex()
                            .items_center()
                            .justify_between()
                            .h(px(32.))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(format!("{} · {n}", t.context_sources())),
                            )
                            .when(filtered, |el| {
                                el.child(self.inspector_action(
                                    "ctx-all",
                                    t.context_reset(),
                                    Page::Reset,
                                    cx,
                                ))
                            }),
                    )
                    .child(
                        div()
                            .text_color(theme.muted)
                            .text_size(typography::CAPTION)
                            .child(t.context_scope()),
                    )
                    .when(n > 0, |el| {
                        el.child(
                            uniform_list(
                                "context-sources",
                                n,
                                cx.processor(move |this, range: Range<usize>, _, cx| {
                                    range
                                        .map(|i| this.source_row(&p, i, cx))
                                        .collect::<Vec<_>>()
                                }),
                            )
                            .w_full()
                            .h(px(30. * n.min(4) as f32))
                            .flex_shrink_0(),
                        )
                    });
            }
        }
        card.child(nav)
    }

    fn source_row(&self, preview: &Preview, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(version) = &preview.version else {
            return div().into_any_element();
        };
        let Some(chat) = self
            .active_chat()
            .filter(|chat| std::ptr::eq(*chat, version.as_ptr()))
        else {
            return div().into_any_element();
        };
        let (source, cost) = preview.rows[index];
        let t = self.settings.language;
        let theme = self.theme();
        let filter = self.inspector.filters.get(&chat.id);
        let mut locked = false;
        let (label, included) = match source {
            Source::Summary => (
                t.context_summary().to_owned(),
                !filter.is_some_and(|f| f.omit_summary),
            ),
            Source::Exchange(i, _) => {
                let msg = &chat.messages[i];
                locked = msg.role == Speaker::System
                    || chat.goal.as_ref().is_some_and(|g| i >= g.start_index);
                let is_terminal = crate::compaction::is_user_terminal_message(msg);
                let role = if is_terminal {
                    t.terminal_mode_badge()
                } else if msg.role == Speaker::User {
                    t.context_user()
                } else if msg.tool_calls.is_some() {
                    t.context_calls()
                } else if msg.role == Speaker::System {
                    t.context_system()
                } else {
                    t.context_assistant()
                };
                let snippet = if is_terminal {
                    msg.tool_info
                        .as_ref()
                        .map_or(msg.content.as_str(), |i| i.args.as_str())
                } else {
                    msg.tool_calls
                        .as_ref()
                        .and_then(|c| c.first())
                        .map_or(msg.content.as_str(), |c| c.name.as_str())
                };
                let label = format!(
                    "{} · {}  {}",
                    i + 1,
                    role,
                    snippet
                        .trim()
                        .chars()
                        .take(80)
                        .collect::<String>()
                        .replace(['\r', '\n'], " ")
                );
                (label, !filter.is_some_and(|f| f.messages.contains(&msg.id)))
            }
            Source::File(i, j) => {
                let m = &chat.messages[i];
                let file = &m.attachments[j];
                locked = filter.is_some_and(|f| f.messages.contains(&m.id));
                (
                    format!("{} · {}", file.kind, file.name),
                    !locked && !filter.is_some_and(|f| f.files.contains(&file.id)),
                )
            }
        };
        let key = format!("context-source-{index}");
        let hp = self.hover_p(&key, HOVER_CONTROL, cx);
        let state = if included {
            t.context_included()
        } else {
            t.context_excluded()
        };
        div()
            .id(("context-source", index))
            .w_full()
            .h(px(30.))
            .px_2()
            .rounded(radius::SM)
            .flex()
            .gap_2()
            .items_center()
            .text_color(if included { theme.fg } else { theme.muted })
            .when(!locked, |el| {
                let version = version.clone();
                el.role(Role::Button)
                    .tab_index(0)
                    .aria_label(format!("{label} · {state}"))
                    .cursor_pointer()
                    .bg(with_alpha(theme.surface_2, hp))
                    .on_hover(cx.listener(move |this, h, _, cx| this.set_hover(&key, *h, cx)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this
                            .active_chat()
                            .is_some_and(|c| std::ptr::eq(c, version.as_ptr()))
                        {
                            this.change_source(Some(source), cx);
                        }
                    }))
            })
            .child(
                div()
                    .size(px(14.))
                    .flex_shrink_0()
                    .rounded(radius::XS)
                    .border_1()
                    .border_color(theme.line_strong)
                    .when(included, |el| {
                        el.bg(if locked { theme.muted } else { theme.accent })
                            .child(
                                svg()
                                    .path("icons/check.svg")
                                    .size(px(12.))
                                    .text_color(theme.on_accent),
                            )
                    }),
            )
            .child(div().flex_1().min_w_0().truncate().child(label))
            .child(
                div()
                    .text_color(theme.muted)
                    .text_size(typography::CAPTION)
                    .font_family(FONT_MONO)
                    .child(if !included {
                        state.to_owned()
                    } else if cost == 0 {
                        "—".into()
                    } else {
                        cost.to_string()
                    }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Baseline, ContextFilter, Conversation, Report, Source, history, sources};
    use crate::compaction::build_model_messages_with_reasoning;
    use serde_json::json;

    fn fixture() -> Conversation {
        serde_json::from_value(json!({
            "id":"test","title":"test","createdAt":0,"updatedAt":1,
            "compaction":{"throughMessageId":"old","summary":"summary-marker","createdAt":0,"savedTokens":10},
            "messages":[
                {"id":"old","role":"user","content":"old-marker"},
                {"id":"ask","role":"user","content":"question","attachments":[
                    {"id":"doc","name":"file.txt","kind":"TXT","size":11,"chars":11,"text":"file-marker"},
                    {"id":"pic","name":"image.png","kind":"IMAGE","size":3,"chars":0,"text":"data:image/png;base64,AAAA"}]},
                {"id":"call","role":"assistant","content":"","toolCalls":[{"id":"a","name":"read","arguments":"argument-marker"}]},
                {"id":"reply","role":"tool","content":"result-marker","toolCallId":"a","error":true},
                {"id":"answer","role":"assistant","content":"answer-marker","usage":{"total_tokens":9000}},
                {"id":"next","role":"user","content":"keep"}
            ]
        })).unwrap()
    }

    #[test]
    fn context_exclusions_keep_boundary_and_tool_pairs_without_changing_saved_history() {
        let chat = fixture();
        let build = |f: &ContextFilter| {
            build_model_messages_with_reasoning(
                &chat.messages,
                chat.compaction.as_ref(),
                |m| crate::attachments::message_parts_for_model(m, false, f.files(m)),
                |_| None,
                None,
                f,
            )
        };
        let mut filter = ContextFilter::default();
        let original = build(&filter);
        assert!(original[0].content.contains("summary-marker"));
        assert_eq!(original[2].images.len(), 1);
        assert!(original[2].content.contains("file-marker"));
        assert!(original[3].tool_calls.is_some());
        assert_eq!(original[4].content, "result-marker");
        let rows = sources(&chat);
        for (source, _) in rows.iter().copied() {
            if matches!(
                source,
                Source::Summary
                    | Source::File(1, 0)
                    | Source::Exchange(2, 4)
                    | Source::Exchange(4, 5)
            ) {
                source.toggle(&chat, &mut filter);
            }
        }
        let output = build(&filter);
        assert_eq!(
            output
                .iter()
                .map(|m| m.content.as_str())
                .collect::<Vec<_>>(),
            ["question", "keep"]
        );
        assert_eq!(output[0].images, ["data:image/png;base64,AAAA"]);
        assert!(
            output
                .iter()
                .all(|m| m.tool_calls.is_none() && m.tool_call_id.is_none())
        );
        assert_eq!(
            history(&chat, &filter, None, None, &Default::default()).total(),
            1027
        );
        Source::File(1, 1).toggle(&chat, &mut filter);
        assert!(build(&filter)[0].images.is_empty());
        assert_eq!(build(&ContextFilter::default()), original);
    }

    #[test]
    fn prepared_context_counts_selected_passages_once_and_handles_unknown_or_exhausted_windows() {
        let chat = fixture();
        let mut filter = ContextFilter::default();
        Source::File(1, 0).toggle(&chat, &mut filter);
        let selection = crate::book::BookContextSelection {
            coverage: crate::book::BookCoverage::IndexedHybrid,
            total_book_chars: 80000,
            matched_chapters: vec![],
            matched_pages: vec![4],
            included_chars: 8,
            context_block: "selected".into(),
        };
        let messages = crate::book::build_book_model_messages(
            &chat.messages,
            chat.compaction.as_ref(),
            &selection,
            None,
            &filter,
        );
        let wire = serde_json::to_string(&messages).unwrap();
        assert!(!wire.contains("file.txt") && !wire.contains("AAAA"));
        assert!(wire.contains("selected") && wire.contains("result-marker"));
        let mut report = Report {
            retrieved: selection.included_chars,
            ..Default::default()
        };
        report.measure(&messages, Baseline::new(20, None, None), true, None);
        assert_eq!(report.counts()[5], 2);
        assert_eq!(report.tools, "readargument-markerresult-marker".len());
        assert_eq!(
            report.history,
            messages[2].content.len() + "answer-marker".len() + "keep".len() + 2
        );
        assert_eq!(report.remaining(), None);
        report.limit = Some(0);
        assert_eq!(report.remaining(), None);
        report.limit = Some(10);
        assert_eq!(report.remaining(), Some(0));
        report.limit = Some(report.total() as u64 + 15);
        assert_eq!(report.remaining(), Some(15));
    }
}
