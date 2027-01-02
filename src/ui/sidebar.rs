use crate::assets::FONT_MONO;
use crate::models::{Conversation, SkillId};
use crate::theme::{
    UtterTheme, ease_glide, ease_reveal, hover_mix, mix_shadows, radius, scale_shadows, spacing,
    typography, with_alpha,
};
use crate::ui::animations::{
    HOVER_CARD, HOVER_CONTROL, HOVER_ICON, MotionCue, render_ruled_scrollbar,
};
use crate::ui::app::UtterApp;
use crate::ui::icons::Icon;
use crate::ui::titlebar::TITLEBAR_HEIGHT;
use crate::ui::tooltip::ControlHint;
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Active sidebar organization filter.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SidebarFilter {
    #[default]
    All,
    Folder(String),
    Tag(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SidebarSectionKind {
    Pinned,
    Folder(String),
    Recent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SidebarRow {
    Header {
        kind: SidebarSectionKind,
        count: usize,
        collapsed: bool,
    },
    Chat(usize),
}

/// Open right-click context menu for a sidebar conversation row.
#[derive(Debug, Clone)]
pub struct SidebarChatMenu {
    pub chat_id: String,
    pub anchor: Point<Pixels>,
    pub opened_at: Instant,
}

/// Compact organizer modal for creating or removing a project or editing chat tags.
#[derive(Debug, Clone)]
pub enum SidebarOrgPrompt {
    NewFolder {
        root: String,
        assign_chat_id: Option<String>,
        opened_at: Instant,
    },
    EditTags {
        chat_id: String,
        opened_at: Instant,
    },
    RemoveFolder {
        name: String,
        opened_at: Instant,
    },
}

impl SidebarOrgPrompt {
    pub fn opened_at(&self) -> Instant {
        match self {
            Self::NewFolder { opened_at, .. }
            | Self::EditTags { opened_at, .. }
            | Self::RemoveFolder { opened_at, .. } => *opened_at,
        }
    }
}

/// Parses and normalizes comma-separated tags (strips leading `#`, trims
/// whitespace, caps at 12 unique tags / 32 chars each, deduplicates
/// case-insensitively).
pub fn normalize_tags(raw: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for part in raw.split(',') {
        let cleaned = part.trim().trim_start_matches('#').trim();
        if cleaned.is_empty() {
            continue;
        }
        let truncated: String = cleaned.chars().take(32).collect();
        let key = truncated.to_lowercase();
        if seen.insert(key) {
            out.push(truncated);
            if out.len() >= 12 {
                break;
            }
        }
    }
    out
}

/// Collects all distinct folder names across explicit user folders and
/// conversations, preserving explicit folder ordering first.
pub fn all_sidebar_folders(explicit: &[String], chats: &[Arc<Conversation>]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for f in explicit {
        let trimmed = f.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_lowercase()) {
            out.push(trimmed.to_owned());
        }
    }
    let mut extra: Vec<String> = Vec::new();
    for c in chats {
        if let Some(f) = c.folder.as_deref().map(str::trim).filter(|s| !s.is_empty())
            && seen.insert(f.to_lowercase())
        {
            extra.push(f.to_owned());
        }
    }
    extra.sort_by_key(|a| a.to_lowercase());
    out.extend(extra);
    out
}

/// Collects all distinct tags across conversations, sorted alphabetically.
pub fn all_sidebar_tags(chats: &[Arc<Conversation>]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for c in chats {
        for tag in &c.tags {
            let trimmed = tag.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_lowercase()) {
                out.push(trimmed.to_owned());
            }
        }
    }
    out.sort_by_key(|a| a.to_lowercase());
    out
}

/// Builds the virtualized sidebar row list from matching chat indices, applying
/// pinned grouping, collapsible folders, and active folder/tag filters.
pub(super) fn build_sidebar_rows(
    chats: &[Arc<Conversation>],
    visible_indices: &[usize],
    filter: &SidebarFilter,
    collapsed_folders: &HashSet<String>,
    explicit_folders: &[String],
    is_searching: bool,
) -> Vec<SidebarRow> {
    let filtered: Vec<usize> = visible_indices
        .iter()
        .copied()
        .filter(|&i| {
            let Some(c) = chats.get(i) else {
                return false;
            };
            match filter {
                SidebarFilter::All => true,
                SidebarFilter::Folder(f) => c
                    .folder
                    .as_deref()
                    .is_some_and(|cf| cf.eq_ignore_ascii_case(f)),
                SidebarFilter::Tag(t) => c.tags.iter().any(|ct| ct.eq_ignore_ascii_case(t)),
            }
        })
        .collect();

    let mut pinned = Vec::new();
    let mut unpinned = Vec::new();
    for idx in filtered {
        if chats[idx].pinned {
            pinned.push(idx);
        } else {
            unpinned.push(idx);
        }
    }

    let mut rows = Vec::with_capacity(pinned.len() + unpinned.len() + 8);
    if !pinned.is_empty() {
        rows.push(SidebarRow::Header {
            kind: SidebarSectionKind::Pinned,
            count: pinned.len(),
            collapsed: false,
        });
        for idx in pinned {
            rows.push(SidebarRow::Chat(idx));
        }
    }

    let show_folder_groups = matches!(filter, SidebarFilter::All) && !is_searching;
    if show_folder_groups {
        let folders = all_sidebar_folders(explicit_folders, chats);
        let mut assigned = vec![false; unpinned.len()];
        for folder in folders {
            let mut members = Vec::new();
            for (slot, &chat_idx) in unpinned.iter().enumerate() {
                if !assigned[slot]
                    && chats[chat_idx]
                        .folder
                        .as_deref()
                        .is_some_and(|cf| cf.eq_ignore_ascii_case(&folder))
                {
                    assigned[slot] = true;
                    members.push(chat_idx);
                }
            }
            let is_explicit = explicit_folders
                .iter()
                .any(|f| f.eq_ignore_ascii_case(&folder));
            if members.is_empty() && !is_explicit {
                continue;
            }
            let collapsed = collapsed_folders.contains(&folder.to_lowercase());
            rows.push(SidebarRow::Header {
                kind: SidebarSectionKind::Folder(folder),
                count: members.len(),
                collapsed,
            });
            if !collapsed {
                for idx in members {
                    rows.push(SidebarRow::Chat(idx));
                }
            }
        }
        let loose: Vec<usize> = unpinned
            .into_iter()
            .enumerate()
            .filter_map(|(slot, idx)| (!assigned[slot]).then_some(idx))
            .collect();
        if !loose.is_empty() {
            if !rows.is_empty() {
                rows.push(SidebarRow::Header {
                    kind: SidebarSectionKind::Recent,
                    count: loose.len(),
                    collapsed: false,
                });
            }
            for idx in loose {
                rows.push(SidebarRow::Chat(idx));
            }
        }
    } else if !unpinned.is_empty() {
        if !rows.is_empty() {
            rows.push(SidebarRow::Header {
                kind: SidebarSectionKind::Recent,
                count: unpinned.len(),
                collapsed: false,
            });
        }
        for idx in unpinned {
            rows.push(SidebarRow::Chat(idx));
        }
    }

    rows
}

impl UtterApp {
    pub fn render_sidebar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let text = self.settings.language;
        let theme = self.theme();
        let caret = self.caret_on();
        let motion = self.settings.motion;
        let sb_eased = self.sidebar_anim;
        let sidebar_w = px(280.0 * sb_eased);
        let slide_ml = px(-motion.travel(280.0, 32.0) * (1.0 - sb_eased));
        let sr_eased = ease_glide(self.search_anim);
        let search_fp = ease_glide(self.sidebar_search_focus_anim);
        let has_query = !self.search_query.trim().is_empty();
        let now_ms = chrono::Utc::now().timestamp_millis();
        self.refresh_sidebar_search(cx);
        self.rebuild_sidebar_display_rows();
        self.reveal_renaming_row(cx);
        let row_count = self.sidebar_search.display_rows.len();
        // uniform_list sizes every row like the measured one; measure a normal
        // chat row (never the inline rename row or a section header).
        let measure_row = self
            .sidebar_search
            .display_rows
            .iter()
            .position(|r| match r {
                SidebarRow::Chat(ci) => {
                    self.renaming_chat_id.as_deref() != Some(self.chats[*ci].id.as_str())
                }
                SidebarRow::Header { .. } => false,
            })
            .unwrap_or(0);
        let all_tags = all_sidebar_tags(&self.chats);
        let has_active_filter = !matches!(self.sidebar_filter, SidebarFilter::All);
        let show_filters =
            has_active_filter || !all_tags.is_empty() || self.pending_project.is_some();
        let chat_scroll_handle = self.sidebar_search.base_handle();
        let chat_scroll_y: f32 = chat_scroll_handle.offset().y.into();
        let chat_max_scroll_y: f32 = f32::from(chat_scroll_handle.max_offset().y).max(0.0);
        let show_chat_scrollbar = row_count > 0 && chat_max_scroll_y > 4.0;
        if !show_chat_scrollbar {
            self.sidebar_search.scrollbar_dragging = false;
        }
        let chat_scrollbar_dragging = self.sidebar_search.scrollbar_dragging;
        let chat_scrollbar_hp = self.hover_p("sb:scrollbar", HOVER_CONTROL, cx);

        let status_label = self
            .active_generation()
            .map_or_else(|| text.status_ready(), |run| run.status.label(text));
        let keyboard_enabled = !self.has_blocking_modal() && !self.sidebar_collapsed;
        let clear = gpui::rgba(0x00000000);
        let action_row = |id: &'static str| {
            div()
                .id(id)
                .role(Role::Button)
                .when(keyboard_enabled, |el| el.tab_index(0))
                .cursor_pointer()
                .flex()
                .items_center()
                .h(px(38.0))
                .gap_2p5()
                .px_2p5()
                .rounded(radius::MD)
        };

        div()
            .relative()
            .w(sidebar_w)
            .h_full()
            .flex_shrink_0()
            .overflow_hidden()
            .bg(theme.sidebar)
            .when(theme.has_gradient(), |el| {
                el.child(crate::ui::animations::render_chrome_gradient(theme))
            })
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .w(px(280.0))
                    .ml(slide_ml)
                    .h_full()
                    .when(motion.expressive(), |el| el.opacity(sb_eased))
                    .when(!theme.has_gradient(), |el| el.bg(theme.sidebar))
                    // Top bar: Utter logo + Search + Collapse
                    .child(
                        div()
                            .flex()
                            .h(px(56.0))
                            .flex_shrink_0()
                            .items_center()
                            .justify_between()
                            .px_3()
                            .child(
                                div()
                                    .id("brand-logo")
                                    .hint(text.new_chat_hint(), cx)
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap_2p5()
                                    .pl_0p5()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.new_chat(cx);
                                        }),
                                    )
                                    .child(
                                        div()
                                            .size(px(28.0))
                                            .rounded(radius::LOGO)
                                            .when(theme.contrast, |el| {
                                                el.border(px(1.5)).border_color(theme.violet_60())
                                            })
                                            .bg(theme.accent)
                                            .overflow_hidden()
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                svg()
                                                    .path("utter-swirl.svg")
                                                    .size_full()
                                                    .text_color(theme.on_accent),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_baseline()
                                            .text_size(typography::TITLE)
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(theme.fg)
                                            .child("Utter")
                                            .child(div().text_color(theme.accent).child(".")),
                                    ),
                            )
                            .child({
                                let hp_search_tgl =
                                    self.hover_p("sb:search-toggle", HOVER_ICON, cx);
                                let hp_collapse = self.hover_p("sb:collapse", HOVER_ICON, cx);
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .id("search-toggle")
                                            .hint(
                                                if self.search_open {
                                                    text.close_search()
                                                } else {
                                                    text.search_chats()
                                                },
                                                cx,
                                            )
                                            .cursor_pointer()
                                            .flex()
                                            .size(px(32.0))
                                            .items_center()
                                            .justify_center()
                                            .rounded(radius::SM)
                                            .when(self.search_open, |el| {
                                                el.shadow(theme.shadow_sm())
                                            })
                                            .when(theme.contrast, |el| {
                                                el.border(px(1.5)).border_color(
                                                    if self.search_open {
                                                        theme.line_strong
                                                    } else {
                                                        hover_mix(
                                                            gpui::rgba(0x00000000),
                                                            theme.line,
                                                            hp_search_tgl,
                                                        )
                                                    },
                                                )
                                            })
                                            .bg(hover_mix(
                                                if self.search_open {
                                                    theme.surface
                                                } else {
                                                    gpui::rgba(0x00000000)
                                                },
                                                theme.surface_2,
                                                hp_search_tgl,
                                            ))
                                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                                this.set_hover("sb:search-toggle", *hovered, cx);
                                            }))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _, window, cx| {
                                                    this.search_open = !this.search_open;
                                                    if this.search_open {
                                                        let fh = this
                                                            .search_input
                                                            .read(cx)
                                                            .focus_handle
                                                            .clone();
                                                        fh.focus(window, cx);
                                                    } else {
                                                        this.search_query.clear();
                                                        this.search_input
                                                            .update(cx, |ti, cx| ti.clear(cx));
                                                    }
                                                    cx.notify();
                                                }),
                                            )
                                            .child(Icon::Search.render(
                                                px(16.0),
                                                if self.search_open {
                                                    theme.accent_ink
                                                } else {
                                                    hover_mix(theme.muted, theme.fg, hp_search_tgl)
                                                },
                                                hp_search_tgl.max(sr_eased),
                                            )),
                                    )
                                    .child(
                                        div()
                                            .id("collapse-sidebar")
                                            .hint(text.collapse_sidebar(), cx)
                                            .cursor_pointer()
                                            .flex()
                                            .size(px(32.0))
                                            .items_center()
                                            .justify_center()
                                            .rounded(radius::SM)
                                            .when(theme.contrast, |el| {
                                                el.border(px(1.5)).border_color(hover_mix(
                                                    gpui::rgba(0x00000000),
                                                    theme.line,
                                                    hp_collapse,
                                                ))
                                            })
                                            .bg(hover_mix(
                                                gpui::rgba(0x00000000),
                                                theme.surface_2,
                                                hp_collapse,
                                            ))
                                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                                this.set_hover("sb:collapse", *hovered, cx);
                                            }))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    this.sidebar_collapsed = true;
                                                    this.persist();
                                                    cx.notify();
                                                }),
                                            )
                                            .child(Icon::Sidebar.render(
                                                px(17.0),
                                                hover_mix(theme.muted, theme.fg, hp_collapse),
                                                hp_collapse,
                                            )),
                                    )
                            }),
                    )
                    // Smooth animated Search Drawer (includes optional /book body search toggle)
                    .when(self.search_anim > 0.01, |el| {
                        let has_q = !self.search_query.is_empty();
                        let hp_clear = self.hover_p("sb:search-clear", HOVER_ICON, cx);
                        let hp_books = self.hover_p("sb:search-books", HOVER_ICON, cx);
                        let book_on = self.search_book_bodies;
                        let bw = theme.border_width();
                        let sb_border = theme.composer_card_border(search_fp);
                        let search_view = self.search_input.update(cx, |ti, cx| {
                            ti.render_styled(theme, window, cx, px(28.0), typography::SM, caret)
                                .into_any_element()
                        });
                        el.child(
                            div()
                                .h(px(42.0 * sr_eased))
                                .when(motion.expressive(), |el| el.opacity(sr_eased))
                                .overflow_hidden()
                                .px_3()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .pl_2p5()
                                        .pr_1()
                                        .rounded(radius::LG)
                                        .border(px(bw))
                                        .border_color(sb_border)
                                        .bg(theme.focus_fill(theme.surface, search_fp))
                                        .shadow(theme.shadow_glass_pill(search_fp))
                                        .child(Icon::Search.render(
                                            px(14.0),
                                            hover_mix(theme.muted, theme.accent_ink, search_fp),
                                            sr_eased.max(search_fp),
                                        ))
                                        .child(div().flex_1().min_w_0().child(search_view))
                                        .when(has_q, |b| {
                                            b.child(
                                                div()
                                                    .id("sidebar-search-clear")
                                                    .hint(text.clear_search(), cx)
                                                    .cursor_pointer()
                                                    .flex()
                                                    .size(px(20.0))
                                                    .flex_shrink_0()
                                                    .items_center()
                                                    .justify_center()
                                                    .rounded(radius::SM)
                                                    .bg(hover_mix(
                                                        gpui::rgba(0x00000000),
                                                        theme.surface_2,
                                                        hp_clear,
                                                    ))
                                                    .on_hover(cx.listener(
                                                        |this, h: &bool, _, cx| {
                                                            this.set_hover(
                                                                "sb:search-clear",
                                                                *h,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.search_query.clear();
                                                            this.search_input
                                                                .update(cx, |ti, cx| ti.clear(cx));
                                                            cx.notify();
                                                        }),
                                                    )
                                                    .child(Icon::Close.render(
                                                        px(11.0),
                                                        hover_mix(theme.muted, theme.fg, hp_clear),
                                                        hp_clear,
                                                    )),
                                            )
                                        })
                                        .child(
                                            div()
                                                .id("sidebar-search-books-toggle")
                                                .hint(
                                                    if book_on {
                                                        text.sidebar_search_books_on()
                                                    } else {
                                                        text.sidebar_search_books_off()
                                                    },
                                                    cx,
                                                )
                                                .cursor_pointer()
                                                .flex()
                                                .size(px(22.0))
                                                .flex_shrink_0()
                                                .items_center()
                                                .justify_center()
                                                .rounded(radius::SM)
                                                .border(px(1.0))
                                                .border_color(if book_on {
                                                    theme.accent
                                                } else {
                                                    hover_mix(
                                                        gpui::rgba(0x00000000),
                                                        theme.hairline(),
                                                        hp_books,
                                                    )
                                                })
                                                .bg(if book_on {
                                                    theme.accent_soft
                                                } else {
                                                    hover_mix(
                                                        gpui::rgba(0x00000000),
                                                        theme.surface_2,
                                                        hp_books,
                                                    )
                                                })
                                                .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                                    this.set_hover("sb:search-books", *h, cx);
                                                }))
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(|this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        this.search_book_bodies =
                                                            !this.search_book_bodies;
                                                        this.persist();
                                                        cx.notify();
                                                    }),
                                                )
                                                .child(
                                                    svg()
                                                        .path("icons/book.svg")
                                                        .size(px(12.5))
                                                        .text_color(if book_on {
                                                            theme.accent_ink
                                                        } else {
                                                            hover_mix(
                                                                theme.muted,
                                                                theme.fg,
                                                                hp_books,
                                                            )
                                                        }),
                                                ),
                                        ),
                                ),
                        )
                    })
                    .child({
                        let new_hp = self.hover_p("sb:new-chat", HOVER_CONTROL, cx);
                        let project_hp = self.hover_p("sb:new-folder", HOVER_CONTROL, cx);
                        div()
                            .mx_3()
                            .pb_2()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .flex_shrink_0()
                            .border_b(px(theme.border_width()))
                            .border_color(theme.hairline())
                            .child(
                                action_row("new-chat-btn")
                                    .hint(text.new_chat_hint(), cx)
                                    .text_size(typography::BODY)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.on_accent)
                                    .bg(hover_mix(theme.accent, theme.accent_hover, new_hp))
                                    .when(theme.contrast, |el| {
                                        el.border(px(1.5)).border_color(hover_mix(
                                            theme.violet,
                                            theme.accent,
                                            new_hp,
                                        ))
                                    })
                                    .shadow(mix_shadows(
                                        &theme.shadow_cta(),
                                        &theme.shadow_cta_hover(),
                                        new_hp,
                                    ))
                                    .active(|s| s.shadow(theme.shadow_cta_active()))
                                    .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                        this.set_hover("sb:new-chat", *h, cx);
                                    }))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.new_chat(cx);
                                    }))
                                    .child(Icon::New.render(px(16.0), theme.on_accent, new_hp))
                                    .child(div().flex_1().truncate().child(text.new_chat()))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .flex_shrink_0()
                                            .child(kbd_key(
                                                if cfg!(target_os = "macos") {
                                                    "⌘"
                                                } else {
                                                    "Ctrl"
                                                },
                                                theme,
                                            ))
                                            .when(!cfg!(target_os = "macos"), |el| {
                                                el.child(
                                                    div()
                                                        .font_family(FONT_MONO)
                                                        .text_size(typography::MICRO)
                                                        .font_weight(FontWeight::BOLD)
                                                        .text_color(with_alpha(
                                                            theme.on_accent,
                                                            0.62,
                                                        ))
                                                        .child("+"),
                                                )
                                            })
                                            .child(kbd_key("K", theme)),
                                    ),
                            )
                            .child(
                                action_row("sidebar-new-folder-btn")
                                    .hint(text.sidebar_project_hint(), cx)
                                    .bg(hover_mix(clear, theme.surface_2, project_hp))
                                    .when(theme.contrast, |el| {
                                        el.border(px(1.5))
                                            .border_color(hover_mix(clear, theme.line, project_hp))
                                    })
                                    .text_size(typography::MD)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.fg)
                                    .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                        this.set_hover("sb:new-folder", *h, cx);
                                    }))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.pick_project(None, cx);
                                    }))
                                    .child(
                                        svg()
                                            .path("icons/folder-plus.svg")
                                            .size(px(17.0))
                                            .flex_shrink_0()
                                            .text_color(hover_mix(
                                                theme.muted,
                                                theme.fg,
                                                project_hp,
                                            )),
                                    )
                                    .child(div().truncate().child(text.sidebar_new_folder())),
                            )
                    })
                    // The project names in the list double as filters. Keep All
                    // outside the tag scroller so even a large tag set is escapable.
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .mt_2()
                            .when(show_filters, |el| {
                                let hp = self.hover_p("sb:flt:all", HOVER_CONTROL, cx);
                                let pending = self.pending_project.is_some();
                                let project = self
                                    .pending_project
                                    .as_ref()
                                    .or(match &self.sidebar_filter {
                                        SidebarFilter::Folder(name) => Some(name),
                                        _ => None,
                                    })
                                    .cloned();
                                let active = !has_active_filter && project.is_none();
                                el.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .flex_shrink_0()
                                        .gap_2()
                                        .px_3()
                                        .pb_1()
                                        .child(
                                            div()
                                                .id("sb-filter-all")
                                                .role(Role::Button)
                                                .when(keyboard_enabled, |el| el.tab_index(0))
                                                .cursor_pointer()
                                                .px_2p5()
                                                .py_1()
                                                .rounded(radius::SM)
                                                .bg(if active {
                                                    theme.surface_2
                                                } else {
                                                    hover_mix(clear, theme.surface_2, hp)
                                                })
                                                .text_size(typography::SM)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(if active {
                                                    theme.fg
                                                } else {
                                                    theme.muted
                                                })
                                                .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                                    this.set_hover("sb:flt:all", *h, cx);
                                                }))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.set_sidebar_filter(SidebarFilter::All, cx);
                                                }))
                                                .child(text.sidebar_all_chats()),
                                        )
                                        .when(project.is_none(), |el| {
                                            el.child(
                                                div()
                                                    .text_size(typography::SM)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme.muted)
                                                    .child(text.sidebar_section_chats()),
                                            )
                                        })
                                        .when_some(project, |el, name| {
                                            let hp = self.hover_p("sb:project-new", HOVER_ICON, cx);
                                            let path = self.settings.project_roots.get(&name);
                                            el.child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap_1p5()
                                                    .pl_2()
                                                    .pr_1()
                                                    .rounded(radius::MD)
                                                    .bg(if pending {
                                                        theme.accent_soft
                                                    } else {
                                                        theme.surface_2
                                                    })
                                                    .text_color(if pending {
                                                        theme.accent_ink
                                                    } else {
                                                        theme.fg
                                                    })
                                                    .child(
                                                        svg()
                                                            .path("icons/folder.svg")
                                                            .size(px(15.0))
                                                            .text_color(if pending {
                                                                theme.accent_ink
                                                            } else {
                                                                theme.muted
                                                            })
                                                            .flex_shrink_0(),
                                                    )
                                                    .child(
                                                        div()
                                                            .id("sb-filter-project")
                                                            .hint_text(
                                                                path.unwrap_or(&name).clone(),
                                                                cx,
                                                            )
                                                            .flex_1()
                                                            .min_w_0()
                                                            .truncate()
                                                            .text_size(typography::MD)
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .child(name.clone()),
                                                    )
                                                    .child(
                                                        div()
                                                            .id("sb-project-new")
                                                            .role(Role::Button)
                                                            .when(keyboard_enabled, |el| {
                                                                el.tab_index(0)
                                                            })
                                                            .hint(text.new_chat(), cx)
                                                            .cursor_pointer()
                                                            .size(px(28.0))
                                                            .flex_shrink_0()
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .rounded(radius::SM)
                                                            .bg(hover_mix(clear, theme.surface, hp))
                                                            .on_hover(cx.listener(
                                                                |this, h: &bool, _, cx| {
                                                                    this.set_hover(
                                                                        "sb:project-new",
                                                                        *h,
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.start_project_chat(
                                                                        name.clone(),
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                            .child(Icon::New.render(
                                                                px(16.0),
                                                                theme.accent_ink,
                                                                hp,
                                                            )),
                                                    ),
                                            )
                                        }),
                                )
                            })
                            .when(!all_tags.is_empty(), |el| {
                                let mut tags = div()
                                    .id("sb-tags")
                                    .max_h(px(64.0))
                                    .overflow_y_scroll()
                                    .flex_shrink_0()
                                    .px_3()
                                    .mb_1()
                                    .flex()
                                    .flex_wrap()
                                    .gap_1();
                                for tag in all_tags {
                                    let active = matches!(
                                        &self.sidebar_filter,
                                        SidebarFilter::Tag(t) if t.eq_ignore_ascii_case(&tag)
                                    );
                                    let key = format!("sb:flt:t:{tag}");
                                    let hp = self.hover_p(&key, HOVER_CONTROL, cx);
                                    let label = format!("#{tag}");
                                    tags = tags.child(
                                        div()
                                            .id(SharedString::from(format!("sb-flt-t-{tag}")))
                                            .role(Role::Button)
                                            .when(keyboard_enabled, |el| el.tab_index(0))
                                            .cursor_pointer()
                                            .max_w(px(120.0))
                                            .truncate()
                                            .px_2()
                                            .py_1()
                                            .rounded(radius::SM)
                                            .bg(if active {
                                                theme.accent_soft
                                            } else {
                                                hover_mix(clear, theme.surface_2, hp)
                                            })
                                            .text_size(typography::SM)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if active {
                                                theme.accent_ink
                                            } else {
                                                theme.muted
                                            })
                                            .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                                                this.set_hover(&key, *h, cx);
                                            }))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let filter = if active {
                                                    SidebarFilter::All
                                                } else {
                                                    SidebarFilter::Tag(tag.clone())
                                                };
                                                this.set_sidebar_filter(filter, cx);
                                            }))
                                            .child(label),
                                    );
                                }
                                el.child(tags)
                            })
                            .when(
                                !show_filters
                                    && matches!(
                                        self.sidebar_search.display_rows.first(),
                                        Some(SidebarRow::Chat(_))
                                    ),
                                |el| {
                                    el.child(
                                        div()
                                            .px_5()
                                            .py_2()
                                            .text_size(typography::SM)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.muted)
                                            .child(text.recent()),
                                    )
                                },
                            )
                            .when(row_count == 0, |el| {
                                el.child(
                                    div().px_3().child(
                                        div()
                                            .px_2p5()
                                            .pt_2()
                                            .text_size(typography::SM)
                                            .line_height(typography::LEADING_NORMAL)
                                            .text_color(theme.muted)
                                            .child(if has_query {
                                                text.no_matching_conversations()
                                            } else if matches!(
                                                self.sidebar_filter,
                                                SidebarFilter::Folder(_)
                                            ) {
                                                text.sidebar_empty_project()
                                            } else if has_active_filter {
                                                text.sidebar_empty_filter()
                                            } else {
                                                text.no_conversations()
                                            }),
                                    ),
                                )
                            })
                            .child(
                                div()
                                    .id("chat-list-wrap")
                                    .relative()
                                    .flex_1()
                                    .min_h_0()
                                    .w_full()
                                    .flex()
                                    .flex_col()
                                    .when(chat_scrollbar_dragging, |el| {
                                        let entity = cx.entity().downgrade();
                                        el.child(
                                            canvas(
                                                move |_, _, _| {},
                                                move |_, _, window, _| {
                                                    let move_ent = entity.clone();
                                                    window.on_mouse_event(
                                                        move |ev: &MouseMoveEvent, phase, _, cx| {
                                                            if phase != DispatchPhase::Capture {
                                                                return;
                                                            }
                                                            let _ = move_ent.update(cx, |this, cx| {
                                                                if !this
                                                                    .sidebar_search
                                                                    .scrollbar_dragging
                                                                {
                                                                    return;
                                                                }
                                                                if ev.pressed_button
                                                                    != Some(MouseButton::Left)
                                                                {
                                                                    this.sidebar_search
                                                                        .scrollbar_dragging = false;
                                                                    cx.notify();
                                                                    return;
                                                                }
                                                                this.apply_sidebar_scrollbar_drag(
                                                                    ev.position.y.into(),
                                                                );
                                                                cx.notify();
                                                            });
                                                        },
                                                    );
                                                    let up_ent = entity.clone();
                                                    window.on_mouse_event(
                                                        move |ev: &MouseUpEvent, phase, _, cx| {
                                                            if phase != DispatchPhase::Capture
                                                                || ev.button != MouseButton::Left
                                                            {
                                                                return;
                                                            }
                                                            let _ =
                                                                up_ent.update(cx, |this, cx| {
                                                                    if this
                                                                        .sidebar_search
                                                                        .scrollbar_dragging
                                                                    {
                                                                        this.sidebar_search
                                                                            .scrollbar_dragging =
                                                                            false;
                                                                        cx.notify();
                                                                    }
                                                                });
                                                        },
                                                    );
                                                },
                                            )
                                            .absolute()
                                            .size_0(),
                                        )
                                    })
                                    .child(
                                        uniform_list(
                                            "chat-list-scroll",
                                            row_count,
                                            cx.processor(
                                                move |this, rows: Range<usize>, window, cx| {
                                                    rows.map(|row| {
                                                        this.render_chat_row(
                                                            row, theme, caret, now_ms, window, cx,
                                                        )
                                                    })
                                                    .collect::<Vec<_>>()
                                                },
                                            ),
                                        )
                                        .track_scroll(&self.sidebar_search.scroll)
                                        .with_width_from_item(Some(measure_row))
                                        .flex_1()
                                        .pl_3()
                                        .pr(if show_chat_scrollbar {
                                            spacing::XXL
                                        } else {
                                            spacing::LG
                                        })
                                        .pb_4(),
                                    )
                                    .when(show_chat_scrollbar, |el| {
                                        el.child(
                                            div()
                                                .id("sidebar-chat-scrollbar")
                                                .cursor_pointer()
                                                .absolute()
                                                .top_0()
                                                .bottom_0()
                                                .right(px(2.0))
                                                .w(px(12.0))
                                                .on_hover(cx.listener(
                                                    |this, hovered: &bool, _, cx| {
                                                        this.set_hover(
                                                            "sb:scrollbar",
                                                            *hovered,
                                                            cx,
                                                        );
                                                    },
                                                ))
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(
                                                        |this, ev: &MouseDownEvent, _, cx| {
                                                            cx.stop_propagation();
                                                            this.begin_sidebar_scrollbar_drag(
                                                                ev.position.y.into(),
                                                            );
                                                            cx.notify();
                                                        },
                                                    ),
                                                )
                                                .child(render_ruled_scrollbar(
                                                    theme,
                                                    chat_scroll_y,
                                                    chat_max_scroll_y,
                                                    chat_scrollbar_hp,
                                                    chat_scrollbar_dragging,
                                                )),
                                        )
                                    }),
                            ),
                    )
                    // Sidebar footer: DNA helix, status and theme toggle.
                    .child(
                        div()
                            .mx_3()
                            .flex_shrink_0()
                            .border_t(px(theme.border_width()))
                            .border_color(theme.hairline())
                            .py_3()
                            .px_0p5()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_center()
                                    .gap_2()
                                    .child(self.dna_helix.clone())
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .text_size(typography::CAPTION)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.muted)
                                            .child(status_label),
                                    ),
                            )
                            .child({
                                let hp_settings = self.hover_p("sb:settings", HOVER_ICON, cx);
                                let settings_p = self.settings_ui.modal_progress(
                                    self.settings_open,
                                    std::time::Instant::now(),
                                    motion,
                                );
                                let settings_morph = hp_settings.max(settings_p);
                                let hp_theme = self.hover_p("sb:theme", HOVER_CONTROL, cx);
                                let clear = gpui::rgba(0x00000000);
                                let border_alpha =
                                    0.55 + 0.45 * theme.contrast_factor.clamp(0.0, 1.0);
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .id("sidebar-settings-btn")
                                            .hint(text.settings_hint(), cx)
                                            .cursor_pointer()
                                            .flex()
                                            .size(px(32.0))
                                            .items_center()
                                            .justify_center()
                                            .rounded(radius::SM)
                                            .border(px(theme.border_width()))
                                            .border_color(hover_mix(
                                                hover_mix(
                                                    clear,
                                                    theme.border_strong(),
                                                    hp_settings * border_alpha,
                                                ),
                                                theme.accent,
                                                settings_p,
                                            ))
                                            .bg(hover_mix(
                                                hover_mix(clear, theme.surface_2, hp_settings),
                                                theme.accent_soft,
                                                settings_p,
                                            ))
                                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                                this.set_hover("sb:settings", *hovered, cx);
                                            }))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.toggle_settings(cx);
                                                }),
                                            )
                                            .child(Icon::Settings.render(
                                                px(16.0),
                                                hover_mix(
                                                    hover_mix(theme.muted, theme.fg, hp_settings),
                                                    theme.accent_ink,
                                                    settings_p,
                                                ),
                                                settings_morph,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .id("theme-toggle")
                                            .hint(
                                                if self.theme_mode.quick_toggle(self.system_dark)
                                                    == crate::theme::ThemeMode::Light
                                                {
                                                    text.switch_light()
                                                } else {
                                                    text.switch_dark()
                                                },
                                                cx,
                                            )
                                            .cursor_pointer()
                                            .flex()
                                            .size(px(32.0))
                                            .items_center()
                                            .justify_center()
                                            .rounded(radius::SM)
                                            .border(px(theme.border_width()))
                                            .border_color(hover_mix(
                                                clear,
                                                theme.border_strong(),
                                                hp_theme * border_alpha,
                                            ))
                                            .bg(hover_mix(clear, theme.surface_2, hp_theme))
                                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                                this.set_hover("sb:theme", *hovered, cx);
                                            }))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    this.toggle_theme(cx);
                                                }),
                                            )
                                            .child(Icon::Theme.render_scaled(
                                                px(16.0),
                                                1.0 + 0.125 * hp_theme,
                                                hover_mix(theme.muted, theme.fg, hp_theme),
                                                1.0 - theme.dark_factor,
                                            )),
                                    )
                            }),
                    ),
            )
    }

    /// One virtualized sidebar row (either a section/folder header or a conversation).
    fn render_chat_row(
        &mut self,
        row: usize,
        theme: UtterTheme,
        caret: bool,
        now_ms: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(entry) = self.sidebar_search.display_rows.get(row).cloned() else {
            return Empty.into_any_element();
        };
        let slot = div().flex().flex_col().w_full().h(px(40.0)).pb_1();
        match entry {
            SidebarRow::Header {
                kind,
                count,
                collapsed,
            } => {
                let text = self.settings.language;
                match kind {
                    SidebarSectionKind::Pinned | SidebarSectionKind::Recent => {
                        let pinned = matches!(kind, SidebarSectionKind::Pinned);
                        slot.justify_end()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .px_2p5()
                                    .pb_1()
                                    .text_size(typography::SM)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.muted)
                                    .when(pinned, |el| {
                                        el.child(
                                            svg()
                                                .path("icons/pin.svg")
                                                .size(px(14.0))
                                                .text_color(theme.muted),
                                        )
                                    })
                                    .child(if pinned {
                                        text.sidebar_section_pinned()
                                    } else {
                                        text.recent()
                                    })
                                    .when(pinned, |el| el.child(count.to_string())),
                            )
                            .into_any_element()
                    }
                    SidebarSectionKind::Folder(folder_name) => {
                        let key = format!("sb:fldr:{folder_name}");
                        let add_key = format!("sb:fldr-new:{folder_name}");
                        let del_key = format!("sb:fldr-del:{folder_name}");
                        let hp = self.hover_p(&key, HOVER_CONTROL, cx);
                        let add_hp = self.hover_p(&add_key, HOVER_ICON, cx);
                        let del_hp = self.hover_p(&del_key, HOVER_ICON, cx);
                        let keyboard_enabled =
                            !self.has_blocking_modal() && !self.sidebar_collapsed;
                        let clear = gpui::rgba(0x00000000);
                        let f_toggle = folder_name.clone();
                        let f_filter = folder_name.clone();
                        let f_del = folder_name.clone();
                        let path = self.settings.project_roots.get(&folder_name);
                        let button = |action: &str, hover, fill| {
                            div()
                                .id(SharedString::from(format!(
                                    "sb-folder-{action}-{folder_name}"
                                )))
                                .role(Role::Button)
                                .when(keyboard_enabled, |el| el.tab_index(0))
                                .cursor_pointer()
                                .flex()
                                .size(px(26.0))
                                .flex_shrink_0()
                                .items_center()
                                .justify_center()
                                .rounded(radius::SM)
                                .bg(hover_mix(clear, fill, hover))
                        };
                        let add = button("new", add_hp, theme.surface);
                        slot.child(
                            div()
                                .id(SharedString::from(format!("sb-folder-hdr-{folder_name}")))
                                .flex()
                                .flex_1()
                                .items_center()
                                .px_1()
                                .rounded(radius::MD)
                                .bg(hover_mix(clear, theme.surface_2, hp))
                                .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                                    this.set_hover(&key, *h, cx);
                                }))
                                .child(
                                    button("toggle", hp, clear)
                                        .aria_label(folder_name.clone())
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let lower = f_toggle.to_lowercase();
                                            if !this.collapsed_folders.remove(&lower) {
                                                this.collapsed_folders.insert(lower);
                                            }
                                            cx.notify();
                                        }))
                                        .child(
                                            svg()
                                                .path(if collapsed {
                                                    "icons/chevron-right.svg"
                                                } else {
                                                    "icons/chevron-down.svg"
                                                })
                                                .size(px(14.0))
                                                .text_color(hover_mix(theme.muted, theme.fg, hp)),
                                        ),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!("sb-filter-{folder_name}")))
                                        .role(Role::Button)
                                        .when(keyboard_enabled, |el| el.tab_index(0))
                                        .hint_text(path.unwrap_or(&folder_name).clone(), cx)
                                        .cursor_pointer()
                                        .flex()
                                        .flex_1()
                                        .h_full()
                                        .min_w_0()
                                        .items_center()
                                        .gap_2()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.set_sidebar_filter(
                                                SidebarFilter::Folder(f_filter.clone()),
                                                cx,
                                            );
                                        }))
                                        .child(
                                            svg()
                                                .path("icons/folder.svg")
                                                .size(px(16.0))
                                                .flex_shrink_0()
                                                .text_color(hover_mix(
                                                    theme.muted,
                                                    theme.accent_ink,
                                                    hp,
                                                )),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(typography::MD)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.fg)
                                                .child(folder_name.clone()),
                                        ),
                                )
                                .when(hp <= 0.05, |el| {
                                    el.child(
                                        div()
                                            .px_1p5()
                                            .text_size(typography::SM)
                                            .text_color(theme.muted)
                                            .child(count.to_string()),
                                    )
                                })
                                .when(hp > 0.05, |el| {
                                    el.child(
                                        button("del", del_hp, theme.accent_soft)
                                            .hint(text.sidebar_delete_folder(), cx)
                                            .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                                                this.set_hover(&del_key, *h, cx);
                                            }))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.open_sidebar_org_prompt(
                                                    SidebarOrgPrompt::RemoveFolder {
                                                        name: f_del.clone(),
                                                        opened_at: Instant::now(),
                                                    },
                                                    cx,
                                                );
                                            }))
                                            .child(Icon::Close.render(
                                                px(13.0),
                                                hover_mix(theme.muted, theme.accent_ink, del_hp),
                                                del_hp,
                                            )),
                                    )
                                })
                                .child(
                                    add.hint(text.new_chat(), cx)
                                        .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                                            this.set_hover(&add_key, *h, cx);
                                        }))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.start_project_chat(folder_name.clone(), cx);
                                        }))
                                        .child(Icon::New.render(
                                            px(16.0),
                                            hover_mix(theme.muted, theme.fg, add_hp),
                                            add_hp,
                                        )),
                                ),
                        )
                        .into_any_element()
                    }
                }
            }
            SidebarRow::Chat(chat_idx) => {
                let Some(chat) = self.chats.get(chat_idx) else {
                    return Empty.into_any_element();
                };
                let id = chat.id.clone();
                let title = chat.title.clone();
                let updated_at = chat.updated_at;
                let is_pinned = chat.pinned;
                let grouped = chat.folder.is_some()
                    && !is_pinned
                    && matches!(self.sidebar_filter, SidebarFilter::All)
                    && !self.sidebar_filtered();
                let is_forked = chat.forked_from.is_some();
                let first_tag = chat.tags.first().cloned();
                let extra_tags = chat.tags.len().saturating_sub(1);
                let is_active = self.active_id.as_deref() == Some(id.as_str());
                let is_running = self.generations.contains_key(&id);
                let age_label = (updated_at > 0).then(|| {
                    self.settings
                        .language
                        .sidebar_chat_age((now_ms - updated_at) / 1000)
                });
                if self.renaming_chat_id.as_deref() == Some(id.as_str()) {
                    let rename_view = self.rename_input.update(cx, |ti, cx| {
                        ti.render_styled(theme, window, cx, px(32.0), typography::MD, caret)
                            .into_any_element()
                    });
                    let bw = theme.border_width();
                    return slot
                        .child(
                            div()
                                .id(SharedString::from(format!("chat-row-rename-{id}")))
                                .flex()
                                .flex_col()
                                .justify_center()
                                .flex_1()
                                .rounded(radius::LG)
                                .border(px(bw))
                                .border_color(theme.composer_card_border(1.0))
                                .bg(theme.surface)
                                .shadow(theme.shadow_glass_pill(0.5))
                                .child(rename_view),
                        )
                        .into_any_element();
                }
                let id_select = id.clone();
                let id_menu = id.clone();
                let row_hover_key = format!("sb:chat:{id}");
                let row_hp = self.hover_p(&row_hover_key, HOVER_CARD, cx);
                let row_id = SharedString::from(format!("chat-row-{id}"));
                let show_actions = row_hp > 0.05;
                let title_rename = show_actions.then(|| title.clone());
                let bw = theme.border_width();
                let glass_border = theme.glass_border_color(row_hp * 0.45);
                let row_content = div()
                    .id(row_id)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.set_hover(&row_hover_key, *hovered, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.sidebar_chat_menu = None;
                            this.select_chat(id_select.clone(), cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            if this.has_blocking_modal() {
                                return;
                            }
                            this.tab_context_menu = None;
                            this.details_open = false;
                            this.close_slash_palette();
                            this.sidebar_chat_menu = Some(SidebarChatMenu {
                                chat_id: id_menu.clone(),
                                anchor: ev.position,
                                opened_at: Instant::now(),
                            });
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap_2()
                            .pl(if grouped { spacing::XXL } else { spacing::LG })
                            .pr(if show_actions || is_running {
                                spacing::XS
                            } else {
                                spacing::MD_PLUS
                            })
                            .when(is_forked, |el| {
                                el.child(
                                    svg()
                                        .path("icons/git-branch.svg")
                                        .size(px(14.0))
                                        .flex_shrink_0()
                                        .text_color(if is_active {
                                            theme.accent_ink
                                        } else {
                                            theme.muted
                                        }),
                                )
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(typography::MD)
                                    .font_weight(if is_active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(if is_active {
                                        theme.fg
                                    } else {
                                        hover_mix(theme.muted, theme.fg, 0.16 + 0.84 * row_hp)
                                    })
                                    .child(title),
                            )
                            .when(!show_actions && !is_running, |el| {
                                el.when_some(first_tag, |b, tag| {
                                    let label = if extra_tags > 0 {
                                        format!("#{tag} +{extra_tags}")
                                    } else {
                                        format!("#{tag}")
                                    };
                                    b.child(
                                        div()
                                            .flex_shrink_0()
                                            .max_w(px(58.0))
                                            .truncate()
                                            .text_size(typography::CAPTION)
                                            .text_color(with_alpha(theme.muted, 0.82))
                                            .child(label),
                                    )
                                })
                                .when_some(age_label, |b, age| {
                                    b.child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(typography::CAPTION)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(with_alpha(
                                                theme.muted,
                                                if is_active { 0.92 } else { 0.76 },
                                            ))
                                            .child(age),
                                    )
                                })
                            }),
                    )
                    .when_some(self.generations.get(&id), |el, run| {
                        el.child(
                            div()
                                .flex()
                                .flex_shrink_0()
                                .mr_3()
                                .child(run.sidebar_marker.element(self, theme.fg, cx)),
                        )
                    })
                    .when_some(title_rename, |el, title_rename| {
                        let lang = self.settings.language;
                        let id_pin = id.clone();
                        let id_rename = id.clone();
                        let pin_hover_key = format!("sb:pin:{id}");
                        let pin_hp = self.hover_p(&pin_hover_key, HOVER_ICON, cx);
                        let rename_hover_key = format!("sb:rename:{id}");
                        let rename_hp = self.hover_p(&rename_hover_key, HOVER_ICON, cx);
                        let del_hover_key = format!("sb:del:{id}");
                        let del_hp = self.hover_p(&del_hover_key, HOVER_ICON, cx);
                        let pin_id = SharedString::from(format!("chat-pin-{id}"));
                        let rename_id = SharedString::from(format!("chat-rename-{id}"));
                        let del_id = SharedString::from(format!("chat-del-{id}"));
                        let id_delete = id;
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_0p5()
                                .pr_1()
                                .flex_shrink_0()
                                .opacity(row_hp)
                                .child(
                                    div()
                                        .id(pin_id)
                                        .hint(
                                            if is_pinned {
                                                lang.sidebar_unpin_chat()
                                            } else {
                                                lang.sidebar_pin_chat()
                                            },
                                            cx,
                                        )
                                        .cursor_pointer()
                                        .flex()
                                        .size(px(24.0))
                                        .items_center()
                                        .justify_center()
                                        .rounded(radius::SM)
                                        .bg(hover_mix(
                                            gpui::rgba(0x00000000),
                                            theme.surface_2,
                                            pin_hp,
                                        ))
                                        .on_hover(cx.listener(
                                            move |this, hovered: &bool, _, cx| {
                                                this.set_hover(&pin_hover_key, *hovered, cx);
                                            },
                                        ))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.toggle_pin_chat(&id_pin, cx);
                                            }),
                                        )
                                        .child(
                                            svg()
                                                .path(if is_pinned {
                                                    "icons/pin-off.svg"
                                                } else {
                                                    "icons/pin.svg"
                                                })
                                                .size(px(12.5))
                                                .text_color(if is_pinned {
                                                    hover_mix(theme.accent_ink, theme.fg, pin_hp)
                                                } else {
                                                    hover_mix(theme.muted, theme.fg, pin_hp)
                                                }),
                                        ),
                                )
                                .child(
                                    div()
                                        .id(rename_id)
                                        .hint(lang.rename_chat(), cx)
                                        .cursor_pointer()
                                        .flex()
                                        .size(px(24.0))
                                        .items_center()
                                        .justify_center()
                                        .rounded(radius::SM)
                                        .when(theme.contrast, |el| {
                                            el.border(px(1.5)).border_color(hover_mix(
                                                gpui::rgba(0x00000000),
                                                theme.line,
                                                rename_hp,
                                            ))
                                        })
                                        .bg(hover_mix(
                                            gpui::rgba(0x00000000),
                                            theme.surface_2,
                                            rename_hp,
                                        ))
                                        .on_hover(cx.listener(
                                            move |this, hovered: &bool, _, cx| {
                                                this.set_hover(&rename_hover_key, *hovered, cx);
                                            },
                                        ))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                if this.start_rename(
                                                    id_rename.clone(),
                                                    title_rename.clone(),
                                                    cx,
                                                ) {
                                                    let fh = this
                                                        .rename_input
                                                        .read(cx)
                                                        .focus_handle
                                                        .clone();
                                                    fh.focus(window, cx);
                                                }
                                            }),
                                        )
                                        .child(Icon::Rename.render(
                                            px(13.0),
                                            hover_mix(theme.muted, theme.fg, rename_hp),
                                            rename_hp,
                                        )),
                                )
                                .child(
                                    div()
                                        .id(del_id)
                                        .hint(lang.delete_chat(), cx)
                                        .cursor_pointer()
                                        .flex()
                                        .size(px(24.0))
                                        .items_center()
                                        .justify_center()
                                        .rounded(radius::SM)
                                        .when(theme.contrast, |el| {
                                            el.border(px(1.5)).border_color(hover_mix(
                                                gpui::rgba(0x00000000),
                                                theme.accent,
                                                del_hp,
                                            ))
                                        })
                                        .bg(hover_mix(
                                            gpui::rgba(0x00000000),
                                            theme.accent_soft,
                                            del_hp,
                                        ))
                                        .on_hover(cx.listener(
                                            move |this, hovered: &bool, _, cx| {
                                                this.set_hover(&del_hover_key, *hovered, cx);
                                            },
                                        ))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.delete_chat(&id_delete, cx);
                                            }),
                                        )
                                        .child(Icon::Trash.render(
                                            px(13.0),
                                            hover_mix(theme.muted, theme.accent_ink, del_hp),
                                            del_hp,
                                        )),
                                ),
                        )
                    });

                if is_active {
                    let (opacity, _) = self.chrome_selection_reveal();
                    let active_bg = hover_mix(theme.surface, theme.control_active_bg(), opacity);
                    slot.child(
                        row_content
                            .flex_1()
                            .rounded(radius::LG)
                            .border(px(bw))
                            .border_color(glass_border)
                            .bg(active_bg)
                            .shadow(theme.shadow_glass_pill(row_hp)),
                    )
                    .into_any_element()
                } else {
                    slot.child(
                        row_content
                            .flex_1()
                            .rounded(radius::LG)
                            .border(px(bw))
                            .border_color(with_alpha(glass_border, row_hp * 0.78))
                            .bg(hover_mix(
                                gpui::rgba(0x00000000),
                                theme.surface,
                                row_hp * 0.88,
                            ))
                            .when(row_hp > 0.02, |el| {
                                el.shadow(scale_shadows(
                                    &theme.shadow_glass_pill(0.0),
                                    row_hp * 0.72,
                                ))
                            }),
                    )
                    .into_any_element()
                }
            }
        }
    }

    pub(super) fn project_name(&self, chat_id: Option<&str>) -> Option<&str> {
        match chat_id {
            Some(id) => self.chats.iter().find(|c| c.id == id)?.folder.as_deref(),
            None => self.pending_project.as_deref(),
        }
    }

    pub(super) fn project_root(&self, chat_id: Option<&str>) -> Option<&str> {
        self.settings
            .project_roots
            .get(self.project_name(chat_id)?)
            .map(String::as_str)
    }

    fn set_sidebar_filter(&mut self, filter: SidebarFilter, cx: &mut Context<Self>) {
        self.pending_project = match &filter {
            SidebarFilter::Folder(name) if self.active_id.is_none() => Some(name.clone()),
            _ => None,
        };
        self.sidebar_filter = filter;
        cx.notify();
    }

    fn start_project_chat(&mut self, name: String, cx: &mut Context<Self>) {
        self.collapsed_folders.remove(&name.to_lowercase());
        self.search_query.clear();
        self.search_input.update(cx, |ti, cx| ti.clear(cx));
        self.sidebar_filter = SidebarFilter::Folder(name);
        self.new_chat(cx);
    }

    fn pick_project(&mut self, assign_chat_id: Option<String>, cx: &mut Context<Self>) {
        self.sidebar_chat_menu = None;
        let text = self.settings.language;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Some(handle) = rfd::AsyncFileDialog::new()
                .set_title(text.sidebar_project_hint())
                .pick_folder()
                .await
            else {
                return;
            };
            let root = cx
                .background_executor()
                .spawn(async move {
                    let path = dunce::canonicalize(handle.path()).ok()?;
                    path.is_dir()
                        .then_some(path)?
                        .into_os_string()
                        .into_string()
                        .ok()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.has_blocking_modal() {
                    return;
                }
                let Some(root) = root else {
                    this.show_toast(text.sidebar_project_invalid(), None, cx);
                    return;
                };
                if let Some((name, _)) = this
                    .settings
                    .project_roots
                    .iter()
                    .find(|(_, path)| **path == root)
                {
                    let name = name.clone();
                    if let Some(id) = assign_chat_id {
                        this.set_chat_folder(&id, Some(name), cx);
                    } else {
                        this.start_project_chat(name, cx);
                    }
                    return;
                }
                this.open_sidebar_org_prompt(
                    SidebarOrgPrompt::NewFolder {
                        root,
                        assign_chat_id,
                        opened_at: Instant::now(),
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    /// Removes a sidebar project and returns its chats to Recent without deleting them.
    fn delete_sidebar_folder(&mut self, name: &str, cx: &mut Context<Self>) {
        let belongs = |chat: &Conversation| {
            chat.folder
                .as_deref()
                .is_some_and(|f| f.eq_ignore_ascii_case(name))
        };
        if self
            .chats
            .iter()
            .any(|chat| belongs(chat) && self.is_generating(&chat.id))
        {
            self.show_toast(self.settings.language.sidebar_project_busy(), None, cx);
            return;
        }
        self.sidebar_folders
            .retain(|f| !f.eq_ignore_ascii_case(name));
        self.settings.project_roots.remove(name);
        self.prune_workspace_shortcuts();
        if self.pending_project.as_deref() == Some(name) {
            self.pending_project = None;
        }
        // The ordered writer merges metadata-only edits into unloaded chats.
        for chat in &mut self.chats {
            if belongs(chat) {
                Arc::make_mut(chat).folder = None;
            }
        }
        self.chats_rev += 1;
        if matches!(&self.sidebar_filter, SidebarFilter::Folder(f) if f.eq_ignore_ascii_case(name))
        {
            self.sidebar_filter = SidebarFilter::All;
        }
        self.collapsed_folders.remove(&name.to_lowercase());
        self.persist();
        let msg = self.settings.language.toast_folder_deleted(name);
        self.show_toast(msg, None, cx);
        cx.notify();
    }

    pub fn set_chat_folder(
        &mut self,
        chat_id: &str,
        folder: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.is_generating(chat_id) {
            self.show_toast(self.settings.language.sidebar_project_busy(), None, cx);
            return;
        }
        if let Some(c) = self.chats.iter_mut().find(|c| c.id == chat_id) {
            Arc::make_mut(c).folder = folder;
            self.chats_rev += 1;
        }
        self.persist();
        cx.notify();
    }

    pub fn set_chat_tags(&mut self, chat_id: &str, tags: Vec<String>, cx: &mut Context<Self>) {
        if let Some(c) = self.chat_mut(chat_id) {
            c.tags = tags;
        }
        self.persist();
        cx.notify();
    }

    pub fn open_sidebar_org_prompt(&mut self, prompt: SidebarOrgPrompt, cx: &mut Context<Self>) {
        self.sidebar_chat_menu = None;
        self.tab_context_menu = None;
        let text = self.settings.language;
        let input = match &prompt {
            SidebarOrgPrompt::NewFolder { root, .. } => {
                let name = std::path::Path::new(root)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(root);
                Some((text.sidebar_new_folder_placeholder(), name.to_owned()))
            }
            SidebarOrgPrompt::EditTags { chat_id, .. } => {
                let existing = self
                    .chats
                    .iter()
                    .find(|c| &c.id == chat_id)
                    .map(|c| c.tags.join(", "))
                    .unwrap_or_default();
                Some((text.sidebar_tags_placeholder(), existing))
            }
            SidebarOrgPrompt::RemoveFolder { .. } => None,
        };
        if let Some((placeholder, initial)) = input {
            self.sidebar_org_input.update(cx, |ti, cx| {
                ti.placeholder = placeholder.to_owned();
                ti.set_value(initial, cx);
                ti.select_all();
            });
        }
        self.sidebar_org_prompt = Some(prompt);
        self.pending_sidebar_org_focus = true;
        cx.notify();
    }

    pub fn commit_sidebar_org_prompt(&mut self, value: String, cx: &mut Context<Self>) {
        if let Some(SidebarOrgPrompt::NewFolder { assign_chat_id, .. }) = &self.sidebar_org_prompt {
            let key = value.trim().to_lowercase();
            if key.is_empty()
                || all_sidebar_folders(&self.sidebar_folders, &self.chats)
                    .iter()
                    .any(|name| name.to_lowercase() == key)
            {
                self.show_toast(
                    self.settings.language.sidebar_project_name_taken(),
                    None,
                    cx,
                );
                return;
            }
            if assign_chat_id
                .as_deref()
                .is_some_and(|id| self.is_generating(id))
            {
                self.show_toast(self.settings.language.sidebar_project_busy(), None, cx);
                return;
            }
        }
        let Some(prompt) = self.sidebar_org_prompt.take() else {
            return;
        };
        self.pending_sidebar_org_focus = false;
        self.pending_composer_focus = true;
        match prompt {
            SidebarOrgPrompt::NewFolder {
                root,
                assign_chat_id,
                ..
            } => {
                let name = value.trim().to_owned();
                self.sidebar_folders.push(name.clone());
                self.settings.project_roots.insert(name.clone(), root);
                let msg = self.settings.language.toast_folder_created(&name);
                if let Some(id) = assign_chat_id {
                    self.set_chat_folder(&id, Some(name), cx);
                } else {
                    self.start_project_chat(name, cx);
                }
                self.show_toast(msg, None, cx);
            }
            SidebarOrgPrompt::EditTags { chat_id, .. } => {
                let tags = normalize_tags(&value);
                self.set_chat_tags(&chat_id, tags, cx);
            }
            SidebarOrgPrompt::RemoveFolder { name, .. } => {
                self.delete_sidebar_folder(&name, cx);
            }
        }
    }

    pub fn render_sidebar_chat_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(menu) = self.sidebar_chat_menu.clone() else {
            return Empty.into_any_element();
        };
        let Some(chat) = self.chats.iter().find(|c| c.id == menu.chat_id).cloned() else {
            self.sidebar_chat_menu = None;
            return Empty.into_any_element();
        };
        let theme = self.theme();
        let text = self.settings.language;
        let mode = self.settings.motion;
        let p = ease_reveal(mode.progress(MotionCue::PopoverIn, self.motion_age(menu.opened_at)));
        let rise = 1.0 - ease_glide(p);
        let travel = mode.travel(6.0, 2.0);
        let folders = all_sidebar_folders(&self.sidebar_folders, &self.chats);

        let menu_w = 224.0_f32;
        let est_h = 240.0 + (folders.len().min(6) as f32) * 28.0;
        let vp = window.viewport_size();
        let vp_w: f32 = vp.width.into();
        let vp_h: f32 = vp.height.into();
        let left = f32::from(menu.anchor.x).clamp(8.0, (vp_w - menu_w - 8.0).max(8.0));
        let top = f32::from(menu.anchor.y).clamp(
            TITLEBAR_HEIGHT + 4.0,
            (vp_h - est_h - 8.0).max(TITLEBAR_HEIGHT + 4.0),
        );

        type MenuClick = Box<dyn Fn(&mut UtterApp, &mut Window, &mut Context<UtterApp>)>;
        let divider = || div().w_full().h(px(1.0)).my(px(3.0)).bg(theme.hairline());
        let menu_row = |id: &'static str,
                        hover_key: String,
                        icon: &'static str,
                        label: String,
                        active: bool,
                        danger: bool,
                        hp: f32,
                        on_click: MenuClick,
                        cx: &mut Context<UtterApp>| {
            let hk = hover_key;
            div()
                .id(SharedString::from(id))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_2p5()
                .py(px(5.5))
                .rounded(radius::SM)
                .bg(hover_mix(
                    if active {
                        theme.accent_soft
                    } else {
                        gpui::rgba(0x00000000)
                    },
                    if danger {
                        theme.accent_soft
                    } else {
                        theme.surface_2
                    },
                    hp,
                ))
                .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                    this.set_hover(&hk, *h, cx);
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.sidebar_chat_menu = None;
                        on_click(this, window, cx);
                    }),
                )
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .child(svg().path(icon).size(px(13.0)).flex_shrink_0().text_color(
                            if danger || active {
                                theme.accent_ink
                            } else {
                                hover_mix(theme.muted, theme.fg, hp)
                            },
                        ))
                        .child(
                            div()
                                .truncate()
                                .text_size(typography::MD)
                                .font_weight(if active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(if danger || active {
                                    theme.accent_ink
                                } else {
                                    theme.fg
                                })
                                .child(label),
                        ),
                )
                .when(active, |el| {
                    el.child(
                        svg()
                            .path("icons/check.svg")
                            .size(px(12.0))
                            .flex_shrink_0()
                            .text_color(theme.accent_ink),
                    )
                })
        };

        let hp_pin = self.hover_p("sbm:pin", HOVER_CONTROL, cx);
        let hp_tags = self.hover_p("sbm:tags", HOVER_CONTROL, cx);
        let hp_new_f = self.hover_p("sbm:newf", HOVER_CONTROL, cx);
        let hp_rem_f = self.hover_p("sbm:remf", HOVER_CONTROL, cx);
        let hp_fork = self.hover_p("sbm:fork", HOVER_CONTROL, cx);
        let hp_rename = self.hover_p("sbm:rename", HOVER_CONTROL, cx);
        let hp_del = self.hover_p("sbm:del", HOVER_CONTROL, cx);

        let cid_pin = chat.id.clone();
        let cid_tags = chat.id.clone();
        let cid_new_f = chat.id.clone();
        let cid_rem_f = chat.id.clone();
        let cid_fork = chat.id.clone();
        let cid_rename = chat.id.clone();
        let title_rename = chat.title.clone();
        let cid_del = chat.id.clone();

        let menu_bw = theme.border_width();
        let mut card = div()
            .id("sidebar-chat-menu-card")
            .occlude()
            .absolute()
            .left(px(left))
            .top(px(top - rise * travel))
            .opacity(p)
            .w(px(menu_w))
            .p(px(5.0))
            .rounded(radius::LG)
            .border(px(menu_bw))
            .border_color(theme.glass_border_color(0.25))
            .bg(theme.surface)
            .shadow(scale_shadows(&theme.shadow_lg(), p))
            .flex()
            .flex_col()
            .gap(px(1.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(menu_row(
                "sbm-pin",
                "sbm:pin".into(),
                if chat.pinned {
                    "icons/pin-off.svg"
                } else {
                    "icons/pin.svg"
                },
                if chat.pinned {
                    text.sidebar_unpin_chat().to_owned()
                } else {
                    text.sidebar_pin_chat().to_owned()
                },
                chat.pinned,
                false,
                hp_pin,
                Box::new(move |this, _, cx| this.toggle_pin_chat(&cid_pin, cx)),
                cx,
            ))
            .child(menu_row(
                "sbm-tags",
                "sbm:tags".into(),
                "icons/tag.svg",
                text.sidebar_edit_tags().to_owned(),
                !chat.tags.is_empty(),
                false,
                hp_tags,
                Box::new(move |this, _, cx| {
                    this.open_sidebar_org_prompt(
                        SidebarOrgPrompt::EditTags {
                            chat_id: cid_tags.clone(),
                            opened_at: Instant::now(),
                        },
                        cx,
                    );
                }),
                cx,
            ))
            .child(divider())
            .child(
                div()
                    .px_2p5()
                    .py_0p5()
                    .font_family(FONT_MONO)
                    .text_size(px(9.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.muted)
                    .child(text.sidebar_move_to_folder().to_uppercase()),
            );

        for (fi, folder) in folders.iter().take(6).enumerate() {
            let in_folder = chat
                .folder
                .as_deref()
                .is_some_and(|cf| cf.eq_ignore_ascii_case(folder));
            let hk = format!("sbm:f:{fi}");
            let hp = self.hover_p(&hk, HOVER_CONTROL, cx);
            let cid = chat.id.clone();
            let f_name = folder.clone();
            let row_id = SharedString::from(format!("sbm-folder-{fi}"));
            card = card.child(
                div()
                    .id(row_id)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_2p5()
                    .py(px(5.0))
                    .rounded(radius::SM)
                    .bg(hover_mix(
                        if in_folder {
                            theme.accent_soft
                        } else {
                            gpui::rgba(0x00000000)
                        },
                        theme.surface_2,
                        hp,
                    ))
                    .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                        this.set_hover(&hk, *h, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.sidebar_chat_menu = None;
                            this.set_chat_folder(
                                &cid,
                                if in_folder {
                                    None
                                } else {
                                    Some(f_name.clone())
                                },
                                cx,
                            );
                        }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap_2()
                            .child(
                                svg()
                                    .path("icons/folder.svg")
                                    .size(px(12.5))
                                    .flex_shrink_0()
                                    .text_color(if in_folder {
                                        theme.accent_ink
                                    } else {
                                        theme.muted
                                    }),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.0))
                                    .font_weight(if in_folder {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(if in_folder {
                                        theme.accent_ink
                                    } else {
                                        theme.fg
                                    })
                                    .child(folder.clone()),
                            ),
                    )
                    .when(in_folder, |el| {
                        el.child(
                            svg()
                                .path("icons/check.svg")
                                .size(px(11.5))
                                .flex_shrink_0()
                                .text_color(theme.accent_ink),
                        )
                    }),
            );
        }

        if chat.folder.is_some() {
            card = card.child(menu_row(
                "sbm-rem-folder",
                "sbm:remf".into(),
                "icons/close.svg",
                text.sidebar_remove_from_folder().to_owned(),
                false,
                false,
                hp_rem_f,
                Box::new(move |this, _, cx| this.set_chat_folder(&cid_rem_f, None, cx)),
                cx,
            ));
        }

        card = card
            .child(menu_row(
                "sbm-new-folder",
                "sbm:newf".into(),
                "icons/folder-plus.svg",
                text.sidebar_new_folder().to_owned(),
                false,
                false,
                hp_new_f,
                Box::new(move |this, _, cx| {
                    this.pick_project(Some(cid_new_f.clone()), cx);
                }),
                cx,
            ))
            .child(divider())
            .child(menu_row(
                "sbm-fork",
                "sbm:fork".into(),
                "icons/git-branch.svg",
                text.fork_chat().to_owned(),
                false,
                false,
                hp_fork,
                Box::new(move |this, _, cx| this.fork_chat_latest(&cid_fork, None, cx)),
                cx,
            ))
            .child(menu_row(
                "sbm-rename",
                "sbm:rename".into(),
                "icons/edit.svg",
                text.rename_chat().to_owned(),
                false,
                false,
                hp_rename,
                Box::new(move |this, window, cx| {
                    if this.start_rename(cid_rename.clone(), title_rename.clone(), cx) {
                        let fh = this.rename_input.read(cx).focus_handle.clone();
                        fh.focus(window, cx);
                    }
                }),
                cx,
            ))
            .child(menu_row(
                "sbm-delete",
                "sbm:del".into(),
                "icons/trash.svg",
                text.delete_chat().to_owned(),
                false,
                true,
                hp_del,
                Box::new(move |this, _, cx| this.delete_chat(&cid_del, cx)),
                cx,
            ));

        div()
            .id("sidebar-chat-menu-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.sidebar_chat_menu = None;
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    this.sidebar_chat_menu = None;
                    cx.notify();
                }),
            )
            .child(card)
            .into_any_element()
    }

    pub fn render_sidebar_org_prompt(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(prompt) = self.sidebar_org_prompt.clone() else {
            return Empty.into_any_element();
        };
        let theme = self.theme();
        let text = self.settings.language;
        let mode = self.settings.motion;
        let caret = self.caret_on();
        let p =
            ease_reveal(mode.progress(MotionCue::PopoverIn, self.motion_age(prompt.opened_at())));
        let rise = 1.0 - ease_glide(p);
        let travel = mode.travel(10.0, 4.0);

        let (title, hint, existing_tags, confirm_label) = match &prompt {
            SidebarOrgPrompt::NewFolder { .. } => (
                text.sidebar_new_folder().to_owned(),
                text.sidebar_project_access(),
                Vec::new(),
                text.sidebar_project_trust(),
            ),
            SidebarOrgPrompt::EditTags { chat_id, .. } => {
                let chat_title = self
                    .chats
                    .iter()
                    .find(|c| &c.id == chat_id)
                    .map(|c| c.title.clone())
                    .unwrap_or_default();
                (
                    text.sidebar_tags_title(&chat_title),
                    text.sidebar_tags_hint(),
                    all_sidebar_tags(&self.chats),
                    text.save(),
                )
            }
            SidebarOrgPrompt::RemoveFolder { name, .. } => (
                text.sidebar_remove_project_title(name),
                text.sidebar_remove_project_hint(),
                Vec::new(),
                text.sidebar_remove_project_confirm(),
            ),
        };
        let removing = matches!(prompt, SidebarOrgPrompt::RemoveFolder { .. });
        let current_tags = if existing_tags.is_empty() {
            Vec::new()
        } else {
            normalize_tags(&self.sidebar_org_input.read(cx).value)
        };
        let hp_save = self.hover_p("sborg:save", HOVER_CONTROL, cx);
        let hp_cancel = self.hover_p("sborg:cancel", HOVER_CONTROL, cx);

        div()
            .id("sidebar-org-backdrop")
            .occlude()
            .absolute()
            .top(px(TITLEBAR_HEIGHT))
            .left_0()
            .right_0()
            .bottom_0()
            .bg(with_alpha(theme.overlay, p * 0.5))
            .flex()
            .items_center()
            .justify_center()
            .px_4()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.sidebar_org_prompt = None;
                    this.pending_composer_focus = true;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("sidebar-org-card")
                    .occlude()
                    .relative()
                    .top(px(rise * travel))
                    .opacity(p)
                    .w(px(380.0))
                    .max_w_full()
                    .rounded(radius::XL)
                    .border(px(theme.border_width()))
                    .border_color(theme.border_strong())
                    .bg(theme.surface)
                    .shadow(scale_shadows(&theme.shadow_lg(), p))
                    .p_5()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .text_size(typography::TITLE)
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme.fg)
                            .child(title),
                    )
                    .map(|el| match &prompt {
                        SidebarOrgPrompt::NewFolder { root, .. } => el
                            .child(
                                div()
                                    .id("project-path")
                                    .hint_text(root.clone(), cx)
                                    .truncate()
                                    .text_size(typography::MD)
                                    .text_color(theme.fg)
                                    .child(root.clone()),
                            )
                            .when(!self.settings.harness_enabled, |el| {
                                el.child(
                                    div()
                                        .text_size(typography::SM)
                                        .text_color(theme.accent_ink)
                                        .child(text.sidebar_project_disabled()),
                                )
                            }),
                        _ => el,
                    })
                    .child(
                        div()
                            .text_size(typography::SM)
                            .text_color(theme.muted)
                            .child(hint),
                    )
                    .when(!removing, |el| {
                        let input = self.sidebar_org_input.update(cx, |ti, cx| {
                            ti.render_styled(theme, window, cx, px(32.0), px(13.0), caret)
                                .into_any_element()
                        });
                        el.child(
                            div()
                                .px_2p5()
                                .rounded(radius::MD)
                                .border(px(theme.border_width()))
                                .border_color(theme.accent)
                                .bg(theme.bg)
                                .child(input),
                        )
                    })
                    .when(!existing_tags.is_empty(), |el| {
                        let mut wrap = div().flex().flex_wrap().gap_1p5();
                        for tag in existing_tags {
                            let active =
                                current_tags.iter().any(|ct| ct.eq_ignore_ascii_case(&tag));
                            let hk = format!("sborg:tag:{tag}");
                            let hp = self.hover_p(&hk, HOVER_CONTROL, cx);
                            let tag_click = tag.clone();
                            let chip_id = SharedString::from(format!("sborg-tag-{tag}"));
                            wrap = wrap.child(
                                div()
                                    .id(chip_id)
                                    .cursor_pointer()
                                    .px_2()
                                    .py(px(3.0))
                                    .rounded(radius::SM)
                                    .border(px(1.0))
                                    .border_color(if active {
                                        theme.accent
                                    } else {
                                        theme.hairline()
                                    })
                                    .bg(if active {
                                        theme.accent_soft
                                    } else {
                                        hover_mix(theme.bg, theme.surface_2, hp)
                                    })
                                    .font_family(FONT_MONO)
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if active {
                                        theme.accent_ink
                                    } else {
                                        theme.muted
                                    })
                                    .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                                        this.set_hover(&hk, *h, cx);
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            let raw = this.sidebar_org_input.read(cx).value.clone();
                                            let mut tags = normalize_tags(&raw);
                                            if let Some(pos) = tags
                                                .iter()
                                                .position(|t| t.eq_ignore_ascii_case(&tag_click))
                                            {
                                                tags.remove(pos);
                                            } else {
                                                tags.push(tag_click.clone());
                                            }
                                            let next = tags.join(", ");
                                            this.sidebar_org_input
                                                .update(cx, |ti, cx| ti.set_value(next, cx));
                                            cx.notify();
                                        }),
                                    )
                                    .child(format!("#{tag}")),
                            );
                        }
                        el.child(wrap)
                    })
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .pt_1()
                            .child(
                                div()
                                    .id("sborg-cancel")
                                    .role(Role::Button)
                                    .tab_index(0)
                                    .aria_label(text.cancel())
                                    .cursor_pointer()
                                    .px_3()
                                    .py_1p5()
                                    .rounded(radius::MD)
                                    .border(px(theme.border_width()))
                                    .border_color(theme.hairline())
                                    .bg(hover_mix(theme.bg, theme.surface_2, hp_cancel))
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg)
                                    .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                        this.set_hover("sborg:cancel", *h, cx);
                                    }))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.sidebar_org_prompt = None;
                                        this.pending_composer_focus = true;
                                        cx.notify();
                                    }))
                                    .child(text.cancel()),
                            )
                            .child(
                                div()
                                    .id("sborg-save")
                                    .role(Role::Button)
                                    .tab_index(0)
                                    .aria_label(confirm_label)
                                    .cursor_pointer()
                                    .px_3()
                                    .py_1p5()
                                    .rounded(radius::MD)
                                    .bg(hover_mix(theme.accent, theme.accent_hover, hp_save))
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.on_accent)
                                    .on_hover(cx.listener(|this, h: &bool, _, cx| {
                                        this.set_hover("sborg:save", *h, cx);
                                    }))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let val = if removing {
                                            String::new()
                                        } else {
                                            this.sidebar_org_input.read(cx).value.clone()
                                        };
                                        this.commit_sidebar_org_prompt(val, cx);
                                    }))
                                    .child(confirm_label),
                            ),
                    ),
            )
            .into_any_element()
    }
}

/// Delay before re-running an unchanged query after the chats changed, so a
/// streaming reply does not restart the search on every token.
const RESEARCH_DELAY: Duration = Duration::from_millis(200);

/// Cached sidebar search results plus the virtual list's scroll position.
/// The filter runs off the UI thread; render only reads `rows`.
#[derive(Default)]
pub struct SidebarSearch {
    pub scroll: UniformListScrollHandle,
    /// Trimmed query the cached hits answer; empty means no results yet.
    query: String,
    /// Whether the cached hits included `/book` document bodies.
    searched_book_bodies: bool,
    /// `chats_rev` the cached hits were computed against.
    searched_rev: u64,
    /// Matching chat ids, in `chats` order.
    hit_ids: Vec<String>,
    /// `hit_ids` resolved to current `chats` indexes as of `rows_rev`.
    rows: Vec<usize>,
    rows_rev: u64,
    /// Virtualized display rows (headers + chats) built for the current render.
    pub(super) display_rows: Vec<SidebarRow>,
    /// `(query, include_book_bodies, generation)` of the running search; results
    /// from any other generation are stale and dropped.
    in_flight: Option<(String, bool, u64)>,
    generation: u64,
    task: Option<Task<()>>,
    /// Rename already scrolled into view, so its input stays mounted.
    rename_shown: Option<String>,
    /// Whether the user is dragging the sidebar chat list scrollbar thumb.
    pub scrollbar_dragging: bool,
    /// Pointer offset from the top edge of the thumb during a drag.
    scrollbar_drag_offset: f32,
}

impl SidebarSearch {
    /// Clones the underlying `ScrollHandle` without holding the `RefCell` borrow.
    pub fn base_handle(&self) -> ScrollHandle {
        self.scroll.0.borrow().base_handle.clone()
    }
}

/// Thumb/track metrics matching `render_ruled_scrollbar` for hit-testing and dragging.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SidebarScrollbarMetrics {
    track_top: f32,
    thumb_h: f32,
    travel: f32,
}

fn sidebar_scrollbar_metrics(oy: f32, h: f32, max_y: f32) -> Option<SidebarScrollbarMetrics> {
    if max_y <= 4.0 || h < 48.0 {
        return None;
    }
    let track_top = oy + 8.0;
    let track_h = (h - 16.0).max(16.0);
    let viewport_ratio = (h / (h + max_y)).clamp(0.08, 0.85);
    let thumb_h = (track_h * viewport_ratio).max(28.0);
    let travel = (track_h - thumb_h).max(1.0);
    Some(SidebarScrollbarMetrics {
        track_top,
        thumb_h,
        travel,
    })
}

impl UtterApp {
    /// Keeps cached results in step with the query, book-body mode, and `chats_rev`.
    /// Cheap on a cache hit; never filters on the UI thread.
    fn refresh_sidebar_search(&mut self, cx: &mut Context<Self>) {
        let query = self.search_query.trim();
        let include_books = self.search_book_bodies;
        let rev = self.chats_rev;
        let s = &mut self.sidebar_search;
        if query.is_empty() {
            if !s.query.is_empty() || s.in_flight.is_some() {
                *s = SidebarSearch {
                    scroll: s.scroll.clone(),
                    generation: s.generation,
                    rename_shown: s.rename_shown.take(),
                    ..Default::default()
                };
            }
            return;
        }
        // Rows from an older query stay visible while a new search runs, so
        // they must track `chats` too.
        if !s.query.is_empty() && s.rows_rev != rev {
            resolve_rows(&self.chats, &s.hit_ids, &mut s.rows);
            s.rows_rev = rev;
        }
        if s.query == query && s.searched_book_bodies == include_books && s.searched_rev == rev {
            // Back to the cached query: a search for another one is obsolete.
            s.in_flight = None;
            s.task = None;
            return;
        }
        if s.in_flight
            .as_ref()
            .is_some_and(|(pending, books, _)| pending == query && *books == include_books)
        {
            // Already searching this query; a chats change is picked up when
            // it lands and the next render finds `searched_rev` behind.
            return;
        }
        let same_query = s.query == query && s.searched_book_bodies == include_books;
        s.generation += 1;
        let generation = s.generation;
        let query = query.to_string();
        s.in_flight = Some((query.clone(), include_books, generation));
        let delay = same_query.then_some(RESEARCH_DELAY);
        s.task = Some(cx.spawn(async move |this, cx| {
            if let Some(delay) = delay {
                cx.background_executor().timer(delay).await;
            }
            // Snapshot after the delay so the search sees the newest chats.
            let Ok((chats, rev)) = this.update(cx, |this, _| (this.chats.clone(), this.chats_rev))
            else {
                return;
            };
            let needle = query.clone();
            let (rows, ids) = cx
                .background_spawn(async move {
                    let rows = filter_chats_with_options(&chats, &needle, include_books);
                    let ids = rows.iter().map(|&i| chats[i].id.clone()).collect();
                    (rows, ids)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let s = &mut this.sidebar_search;
                if s.in_flight.as_ref().map(|(_, _, g)| *g) != Some(generation) {
                    return;
                }
                s.in_flight = None;
                s.task = None;
                s.query = query;
                s.searched_book_bodies = include_books;
                s.searched_rev = rev;
                s.hit_ids = ids;
                s.rows = rows;
                s.rows_rev = rev;
                if this.chats_rev != rev {
                    resolve_rows(&this.chats, &s.hit_ids, &mut s.rows);
                    s.rows_rev = this.chats_rev;
                }
                cx.notify();
            });
        }));
    }

    fn rebuild_sidebar_display_rows(&mut self) {
        let is_searching = self.sidebar_filtered();
        let all_indices: Vec<usize>;
        let visible: &[usize] = if is_searching {
            &self.sidebar_search.rows
        } else {
            all_indices = (0..self.chats.len()).collect();
            &all_indices
        };
        self.sidebar_search.display_rows = build_sidebar_rows(
            &self.chats,
            visible,
            &self.sidebar_filter,
            &self.collapsed_folders,
            &self.sidebar_folders,
            is_searching,
        );
    }

    /// Whether the cached hits (possibly from an earlier query, kept visible
    /// until fresh ones land) drive the list instead of all chats.
    fn sidebar_filtered(&self) -> bool {
        !self.search_query.trim().is_empty() && !self.sidebar_search.query.is_empty()
    }

    /// Scrolls a newly started rename (e.g. `/rename` on an off-screen chat)
    /// into view; a virtualized row's input only receives keys while mounted.
    fn reveal_renaming_row(&mut self, cx: &mut Context<Self>) {
        if self.sidebar_search.rename_shown == self.renaming_chat_id {
            return;
        }
        self.sidebar_search.rename_shown = self.renaming_chat_id.clone();
        let Some(id) = self.renaming_chat_id.clone() else {
            return;
        };
        let find_row = |rows: &[SidebarRow], chats: &[Arc<Conversation>]| {
            rows.iter()
                .position(|r| matches!(r, SidebarRow::Chat(ci) if chats[*ci].id == id))
        };
        if let Some(row) = find_row(&self.sidebar_search.display_rows, &self.chats) {
            self.sidebar_search
                .scroll
                .scroll_to_item(row, ScrollStrategy::Nearest);
        } else {
            // Ensure an active filter, collapsed folder, or sidebar search
            // never hides the inline rename editor.
            if self.sidebar_filtered() {
                self.search_query.clear();
                self.search_input.update(cx, |ti, cx| ti.clear(cx));
            }
            self.sidebar_filter = SidebarFilter::All;
            if let Some(folder) = self
                .chats
                .iter()
                .find(|c| c.id == id)
                .and_then(|c| c.folder.as_deref())
            {
                self.collapsed_folders.remove(&folder.to_lowercase());
            }
            self.rebuild_sidebar_display_rows();
            if let Some(row) = find_row(&self.sidebar_search.display_rows, &self.chats) {
                self.sidebar_search
                    .scroll
                    .scroll_to_item(row, ScrollStrategy::Nearest);
            }
        }
    }

    /// Starts dragging or jumps the sidebar chat list scrollbar to `mouse_y`.
    pub(super) fn begin_sidebar_scrollbar_drag(&mut self, mouse_y: f32) {
        let handle = self.sidebar_search.base_handle();
        let bounds = handle.bounds();
        let max_y: f32 = f32::from(handle.max_offset().y).max(0.0);
        let Some(m) =
            sidebar_scrollbar_metrics(bounds.origin.y.into(), bounds.size.height.into(), max_y)
        else {
            return;
        };
        self.sidebar_search.scrollbar_dragging = true;
        let cur_y: f32 = handle.offset().y.into();
        let cur_frac = (-cur_y / max_y).clamp(0.0, 1.0);
        let thumb_top = m.track_top + cur_frac * m.travel;
        if mouse_y >= thumb_top && mouse_y <= thumb_top + m.thumb_h {
            self.sidebar_search.scrollbar_drag_offset = mouse_y - thumb_top;
        } else {
            self.sidebar_search.scrollbar_drag_offset = m.thumb_h * 0.5;
            self.apply_sidebar_scrollbar_drag(mouse_y);
        }
    }

    /// Updates the sidebar chat list scroll offset while dragging the thumb.
    pub(super) fn apply_sidebar_scrollbar_drag(&mut self, mouse_y: f32) {
        let handle = self.sidebar_search.base_handle();
        let bounds = handle.bounds();
        let max_y: f32 = f32::from(handle.max_offset().y).max(0.0);
        let Some(m) =
            sidebar_scrollbar_metrics(bounds.origin.y.into(), bounds.size.height.into(), max_y)
        else {
            return;
        };
        let frac = ((mouse_y - m.track_top - self.sidebar_search.scrollbar_drag_offset) / m.travel)
            .clamp(0.0, 1.0);
        handle.set_offset(point(px(0.0), px(-frac * max_y)));
    }

    /// Chat that Enter in the search box opens: the first cached hit when it
    /// answers the current query, book-search mode, and chats, else a direct scan.
    pub(super) fn sidebar_first_match(&self) -> Option<String> {
        let query = self.search_query.trim();
        let include_books = self.search_book_bodies;
        let s = &self.sidebar_search;
        if !query.is_empty()
            && s.query == query
            && s.searched_book_bodies == include_books
            && s.searched_rev == self.chats_rev
        {
            return s.rows.first().map(|&i| self.chats[i].id.clone());
        }
        first_match_with_options(&self.chats, query, include_books).map(|c| c.id.clone())
    }
}

/// Maps `ids` to their current `chats` indexes (ascending), dropping deleted
/// chats. Reuses `rows` when every index still holds the same id.
fn resolve_rows(chats: &[Arc<Conversation>], ids: &[String], rows: &mut Vec<usize>) {
    if rows.len() == ids.len()
        && rows
            .iter()
            .zip(ids)
            .all(|(&i, id)| chats.get(i).is_some_and(|c| &c.id == id))
    {
        return;
    }
    let index: HashMap<&str, usize> = chats
        .iter()
        .enumerate()
        .map(|(i, c)| (c.id.as_str(), i))
        .collect();
    rows.clear();
    rows.extend(ids.iter().filter_map(|id| index.get(id.as_str()).copied()));
    rows.sort_unstable();
}

/// Indexes of chats whose title or message content contains `query`
/// (Unicode case-insensitive); a blank query matches every chat.
#[allow(dead_code)]
pub fn filter_chats(chats: &[Arc<Conversation>], query: &str) -> Vec<usize> {
    filter_chats_with_options(chats, query, false)
}

/// Same as [`filter_chats`], optionally scanning indexed `/book` document bodies
/// and book metadata (title, author, TOC) when `include_book_bodies` is true.
pub fn filter_chats_with_options(
    chats: &[Arc<Conversation>],
    query: &str,
    include_book_bodies: bool,
) -> Vec<usize> {
    let Some(q) = ChatQuery::new(query) else {
        return (0..chats.len()).collect();
    };
    chats
        .iter()
        .enumerate()
        .filter(|(_, c)| q.matches_with_options(c, include_book_bodies))
        .map(|(i, _)| i)
        .collect()
}

/// First chat [`filter_chats`] would list.
#[allow(dead_code)]
pub fn first_match<'a>(chats: &'a [Arc<Conversation>], query: &str) -> Option<&'a Conversation> {
    first_match_with_options(chats, query, false)
}

pub fn first_match_with_options<'a>(
    chats: &'a [Arc<Conversation>],
    query: &str,
    include_book_bodies: bool,
) -> Option<&'a Conversation> {
    match ChatQuery::new(query) {
        None => chats.first(),
        Some(q) => chats
            .iter()
            .find(|c| q.matches_with_options(c, include_book_bodies)),
    }
    .map(Arc::as_ref)
}

/// Unicode case-insensitive substring matcher, built once per query. The regex
/// path matches without allocating; the oversized-query fallback lowercases text.
pub enum ChatQuery {
    Regex(regex::Regex),
    /// Query too large for the regex size limit: lowercase and scan.
    Lower(String),
}

impl ChatQuery {
    /// `None` for a blank query, which matches every conversation.
    pub fn new(query: &str) -> Option<Self> {
        let q = query.trim();
        if q.is_empty() {
            return None;
        }
        Some(
            match regex::RegexBuilder::new(&regex::escape(q))
                .case_insensitive(true)
                .build()
            {
                Ok(re) => Self::Regex(re),
                Err(_) => Self::Lower(q.to_lowercase()),
            },
        )
    }

    pub fn matches_text(&self, text: &str) -> bool {
        self.is_match(text)
    }

    fn is_match(&self, text: &str) -> bool {
        match self {
            Self::Regex(re) => re.is_match(text),
            Self::Lower(q) => text.to_lowercase().contains(q.as_str()),
        }
    }

    #[allow(dead_code)]
    pub fn matches(&self, chat: &Conversation) -> bool {
        self.matches_with_options(chat, false)
    }

    pub fn matches_with_options(&self, chat: &Conversation, include_book_bodies: bool) -> bool {
        if self.is_match(&chat.title)
            || chat.folder.as_deref().is_some_and(|f| self.is_match(f))
            || chat.tags.iter().any(|t| self.is_match(t))
        {
            return true;
        }
        if chat.is_unloaded() {
            return crate::storage::conversation_text_matches_on_disk_with_books(
                &chat.id,
                include_book_bodies,
                |t| self.is_match(t),
            );
        }
        let is_book_chat = chat.skill == Some(SkillId::Book);
        chat.messages.iter().any(|m| {
            self.is_match(&m.content)
                || m.thinking.as_deref().is_some_and(|t| self.is_match(t))
                || m.attachments.iter().any(|f| {
                    self.is_match(&f.name)
                        || (include_book_bodies
                            && f.kind != "IMAGE"
                            && (is_book_chat || f.book_meta.is_some())
                            && (f.book_meta.as_ref().is_some_and(|meta| {
                                meta.title.as_deref().is_some_and(|t| self.is_match(t))
                                    || meta.author.as_deref().is_some_and(|a| self.is_match(a))
                                    || meta.toc.iter().any(|e| self.is_match(&e.title))
                            }) || self.is_match(&f.text)))
                })
                || m.tool_info.as_ref().is_some_and(|i| {
                    self.is_match(&i.name)
                        || self.is_match(&i.args)
                        || i.summary.as_deref().is_some_and(|s| self.is_match(s))
                })
        })
    }
}

fn kbd_key(label: &'static str, theme: UtterTheme) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .min_w(px(20.0))
        .h(px(20.0))
        .px_1p5()
        .rounded(radius::XS)
        .when(theme.contrast, |el| {
            el.border_1()
                .border_color(with_alpha(theme.on_accent, 0.34))
        })
        .bg(with_alpha(theme.on_accent, 0.14))
        .shadow(theme.shadow_kbd_key())
        .font_family(FONT_MONO)
        .text_size(typography::MICRO)
        .font_weight(FontWeight::BOLD)
        .text_color(theme.on_accent)
        .child(label)
}

#[cfg(test)]
mod tests {
    use crate::models::{Conversation, Message, Role};
    use std::sync::Arc;
    use std::time::Instant;

    const LATIN: &[&str] = &[
        "the", "model", "streams", "tokens", "through", "a", "bounded", "channel", "while",
        "harness", "tools", "read", "files", "and", "Rust", "renders", "frames", "quietly",
    ];
    const CYRILLIC: &[&str] = &[
        "Здраво",
        "разговор",
        "порака",
        "пребарување",
        "модел",
        "одговор",
        "Скопје",
        "книга",
        "јазик",
        "ѓавол",
        "љубов",
        "њива",
        "ќерка",
        "џамија",
        "Ѕвезда",
        "и",
    ];

    fn message(role: Role, content: String) -> Message {
        serde_json::from_value(serde_json::json!({
            "id": uuid::Uuid::new_v4().to_string(),
            "role": role,
            "content": content,
        }))
        .unwrap()
    }

    fn chat(title: &str, messages: Vec<Message>) -> Conversation {
        Conversation {
            id: uuid::Uuid::new_v4().to_string(),
            title: title.into(),
            messages,
            created_at: 0,
            updated_at: 0,
            skill: None,
            compaction: None,
            goal: None,
            prediction_usage: Vec::new(),
            pinned: false,
            folder: None,
            tags: Vec::new(),
            forked_from: None,
            model_pick: None,
            auto_approve: None,
            unloaded_meta: None,
        }
    }

    /// `chats` conversations x `per_chat` ~400-byte messages of mixed Latin/Cyrillic words.
    fn fixture(chats: usize, per_chat: usize) -> Vec<Arc<Conversation>> {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        (0..chats)
            .map(|c| {
                let messages = (0..per_chat)
                    .map(|m| {
                        let mut text = String::with_capacity(448);
                        while text.len() < 400 {
                            let words = if next(2) == 0 { LATIN } else { CYRILLIC };
                            text.push_str(words[next(words.len())]);
                            text.push(' ');
                        }
                        let role = if m % 2 == 0 {
                            Role::User
                        } else {
                            Role::Assistant
                        };
                        message(role, text)
                    })
                    .collect();
                Arc::new(chat(&format!("Chat {c} разговор"), messages))
            })
            .collect()
    }

    fn old_filter(chats: &[Arc<Conversation>], query: &str) -> Vec<usize> {
        let q = query.trim().to_lowercase();
        chats
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                c.title.to_lowercase().contains(&q)
                    || c.messages
                        .iter()
                        .any(|m| m.content.to_lowercase().contains(&q))
            })
            .map(|(i, _)| i)
            .collect()
    }

    fn small() -> Vec<Arc<Conversation>> {
        vec![
            Arc::new(chat(
                "Rust lifetimes",
                vec![message(Role::User, "borrow checker".into())],
            )),
            Arc::new(chat(
                "Патување",
                vec![
                    message(Role::User, "Каде да одам во ОХРИД?".into()),
                    message(Role::Assistant, "Ѓавато и Ѕвездата на Џамијата".into()),
                ],
            )),
            Arc::new(chat(
                "Groceries",
                vec![message(Role::User, "milk, BREAD".into())],
            )),
        ]
    }

    #[test]
    fn sidebar_search_ignores_latin_case_and_surrounding_space() {
        let chats = small();
        assert_eq!(super::filter_chats(&chats, "  RUST  "), vec![0]);
        assert_eq!(super::filter_chats(&chats, "bread"), vec![2]);
        assert_eq!(super::filter_chats(&chats, "Borrow Checker"), vec![0]);
    }

    #[test]
    fn sidebar_search_folds_macedonian_cyrillic_case() {
        let chats = small();
        assert_eq!(super::filter_chats(&chats, "охрид"), vec![1]);
        assert_eq!(super::filter_chats(&chats, "ПАТУВАЊЕ"), vec![1]);
        // Macedonian-specific letters Ѓ Ѕ Џ fold both ways.
        assert_eq!(super::filter_chats(&chats, "ѓавато"), vec![1]);
        assert_eq!(super::filter_chats(&chats, "ЅВЕЗДАТА НА ЏАМИЈАТА"), vec![1]);
        assert!(super::filter_chats(&chats, "охридско").is_empty());
    }

    #[test]
    fn sidebar_search_matches_title_or_content_and_blank_lists_all() {
        let chats = small();
        // Title-only and content-only hits, in `chats` order.
        assert_eq!(super::filter_chats(&chats, "groceries"), vec![2]);
        assert_eq!(super::filter_chats(&chats, "milk"), vec![2]);
        assert_eq!(super::filter_chats(&chats, "r"), vec![0, 2]);
        assert_eq!(super::filter_chats(&chats, "   "), vec![0, 1, 2]);
        // Regex metacharacters are literal.
        assert!(super::filter_chats(&chats, "mil.").is_empty());
        assert_eq!(super::filter_chats(&chats, "milk, "), vec![2]);
        assert_eq!(
            super::first_match(&chats, "ОХРИД").map(|c| c.title.as_str()),
            Some("Патување")
        );
        assert_eq!(
            super::first_match(&chats, "").map(|c| c.title.as_str()),
            Some("Rust lifetimes")
        );
        assert!(super::first_match(&chats, "nothing").is_none());
    }

    #[test]
    fn sidebar_search_rows_follow_chats_after_insert_and_delete() {
        let mut chats = small();
        let ids: Vec<String> = [0, 2].iter().map(|&i| chats[i].id.clone()).collect();
        let mut rows = vec![0, 2];
        chats.insert(0, Arc::new(chat("New", Vec::new())));
        super::resolve_rows(&chats, &ids, &mut rows);
        assert_eq!(rows, vec![1, 3]);
        chats.remove(1);
        super::resolve_rows(&chats, &ids, &mut rows);
        assert_eq!(rows, vec![2]);
    }

    #[test]
    fn sidebar_scrollbar_metrics_hide_when_not_needed() {
        assert!(super::sidebar_scrollbar_metrics(100.0, 400.0, 0.0).is_none());
        assert!(super::sidebar_scrollbar_metrics(100.0, 400.0, 4.0).is_none());
        assert!(super::sidebar_scrollbar_metrics(100.0, 47.0, 120.0).is_none());
        let m = super::sidebar_scrollbar_metrics(100.0, 400.0, 400.0).unwrap();
        assert_eq!(m.track_top, 108.0);
        assert!((m.thumb_h - 192.0).abs() < 0.01);
        assert!((m.travel - 192.0).abs() < 0.01);
        // Very tall list clamps thumb height to its minimum.
        let tiny = super::sidebar_scrollbar_metrics(0.0, 200.0, 10_000.0).unwrap();
        assert!((tiny.thumb_h - 28.0).abs() < 0.01);
    }

    #[test]
    fn sidebar_organization_pins_folders_tags_and_collapsing() {
        use super::{
            SidebarFilter, SidebarRow, SidebarSectionKind, build_sidebar_rows, normalize_tags,
        };
        use std::collections::HashSet;

        assert_eq!(
            normalize_tags("  #Rust, design, RUST, , #Async "),
            vec!["Rust", "design", "Async"]
        );

        let mut c0 = chat("Pinned note", Vec::new());
        c0.pinned = true;
        c0.tags = vec!["rust".into()];

        let mut c1 = chat("API spec", Vec::new());
        c1.folder = Some("Work".into());
        c1.tags = vec!["rust".into(), "api".into()];

        let c2 = chat("Loose chat", Vec::new());

        let chats = vec![Arc::new(c0), Arc::new(c1), Arc::new(c2)];
        let all = vec![0, 1, 2];
        let explicit = vec!["Work".to_owned(), "EmptyFolder".to_owned()];

        let rows = build_sidebar_rows(
            &chats,
            &all,
            &SidebarFilter::All,
            &HashSet::new(),
            &explicit,
            false,
        );
        assert_eq!(
            rows,
            vec![
                SidebarRow::Header {
                    kind: SidebarSectionKind::Pinned,
                    count: 1,
                    collapsed: false,
                },
                SidebarRow::Chat(0),
                SidebarRow::Header {
                    kind: SidebarSectionKind::Folder("Work".into()),
                    count: 1,
                    collapsed: false,
                },
                SidebarRow::Chat(1),
                SidebarRow::Header {
                    kind: SidebarSectionKind::Folder("EmptyFolder".into()),
                    count: 0,
                    collapsed: false,
                },
                SidebarRow::Header {
                    kind: SidebarSectionKind::Recent,
                    count: 1,
                    collapsed: false,
                },
                SidebarRow::Chat(2),
            ]
        );

        // Collapsing "Work" hides its child row while keeping the header.
        let mut collapsed = HashSet::new();
        collapsed.insert("work".to_owned());
        let rows_collapsed = build_sidebar_rows(
            &chats,
            &all,
            &SidebarFilter::All,
            &collapsed,
            &explicit,
            false,
        );
        assert!(!rows_collapsed.contains(&SidebarRow::Chat(1)));

        // Tag filter keeps only chats tagged `rust` (pinned first, then remaining).
        let tag_rows = build_sidebar_rows(
            &chats,
            &all,
            &SidebarFilter::Tag("RUST".into()),
            &HashSet::new(),
            &explicit,
            false,
        );
        assert!(tag_rows.contains(&SidebarRow::Chat(0)));
        assert!(tag_rows.contains(&SidebarRow::Chat(1)));
        assert!(!tag_rows.contains(&SidebarRow::Chat(2)));
    }

    #[test]
    fn sidebar_search_optionally_scans_book_bodies_and_skips_images() {
        use crate::models::{AttachmentFile, BookMeta, BookTocEntry, SkillId};

        let mut book_msg = message(Role::User, "Summarize chapter 2".into());
        book_msg.attachments.push(AttachmentFile {
            id: "att-book".into(),
            name: "distributed.pdf".into(),
            kind: "PDF".into(),
            size: 512,
            chars: 64,
            text: "[Page 12]\nLamport timestamps establish causal partial order.".into(),
            truncated: None,
            book_meta: Some(BookMeta {
                title: Some("Distributed Systems".into()),
                author: Some("Leslie".into()),
                page_count: Some(120),
                toc: vec![BookTocEntry {
                    title: "Logical Clocks".into(),
                    page: 12,
                    level: 0,
                }],
            }),
            error: None,
        });
        book_msg.attachments.push(AttachmentFile {
            id: "att-img".into(),
            name: "diagram.png".into(),
            kind: "IMAGE".into(),
            size: 64,
            chars: 0,
            text: "data:image/png;base64,UNIQUE_IMAGE_PAYLOAD_TOKEN".into(),
            truncated: None,
            book_meta: None,
            error: None,
        });
        let mut book_chat = chat("Reading notes", vec![book_msg]);
        book_chat.skill = Some(SkillId::Book);
        book_chat.folder = Some("Research".into());
        book_chat.tags = vec!["systems".into()];

        let chats = vec![Arc::new(book_chat)];

        // Folder and tags always match standard sidebar search.
        assert_eq!(super::filter_chats(&chats, "research"), vec![0]);
        assert_eq!(super::filter_chats(&chats, "systems"), vec![0]);

        // Book body text is skipped by default and matched when enabled.
        assert!(super::filter_chats_with_options(&chats, "Lamport timestamps", false).is_empty());
        assert_eq!(
            super::filter_chats_with_options(&chats, "Lamport timestamps", true),
            vec![0]
        );
        assert_eq!(
            super::filter_chats_with_options(&chats, "Logical Clocks", true),
            vec![0]
        );
        assert_eq!(
            super::filter_chats_with_options(&chats, "Leslie", true),
            vec![0]
        );

        // Base64 IMAGE payloads must never match even with book body search enabled.
        assert!(
            super::filter_chats_with_options(&chats, "UNIQUE_IMAGE_PAYLOAD_TOKEN", true).is_empty()
        );
    }

    #[test]
    #[ignore]
    fn perf_sidebar_search() {
        let chats = fixture(2_000, 50);
        for query in ["zzqx", "ЏАМИЈА ЅВЕЗДА", "chat 1999"] {
            let start = Instant::now();
            let hits = old_filter(&chats, query).len();
            println!(
                "perf_sidebar_search: old filter {query:?} hits={hits} {:?}",
                start.elapsed()
            );
            let start = Instant::now();
            let mut rows = super::filter_chats(&chats, query);
            let new_hits = rows.len();
            println!(
                "perf_sidebar_search: new filter {query:?} hits={new_hits} {:?}",
                start.elapsed()
            );
            // Per-frame cost while a reply streams: re-validate cached rows.
            let ids: Vec<String> = rows.iter().map(|&i| chats[i].id.clone()).collect();
            let start = Instant::now();
            super::resolve_rows(&chats, &ids, &mut rows);
            println!(
                "perf_sidebar_search: cached rows check {query:?} {:?}",
                start.elapsed()
            );
        }
    }
}
