use super::animations::HOVER_CONTROL;
use super::app::UtterApp;
use super::tooltip::ControlHint;
use crate::app_text::Language;
use crate::harness::{Decision, PathResolution, PermissionEngine};
use crate::theme::{hover_mix, radius, typography};
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

const RECENT_LIMIT: usize = 8;

#[derive(Default)]
pub(super) struct Starters {
    opened: Option<Instant>,
    refreshed: Option<Instant>,
    page: usize,
    request: Option<Arc<Request>>,
    pub(super) rows: Vec<VisibleStarter>,
    shortcuts: Option<Shortcuts>,
}

struct Request {
    engine: Option<PermissionEngine>,
    auto_approve: bool,
    project_root: Option<String>,
    language: Language,
    personalized: bool,
}

pub(super) struct VisibleStarter {
    pub icon: SharedString,
    pub label: SharedString,
    pub prompt: SharedString,
}

// Keep list scans off animation frames. Indices are valid only for this chat revision.
struct Shortcuts {
    revision: u64,
    goal: Option<usize>,
    workspaces: [bool; RECENT_LIMIT],
}

impl Starters {
    pub(super) fn in_use(&self) -> bool {
        self.request.is_some() || !self.rows.is_empty()
    }

    pub(super) fn begin_flight(&mut self) {
        self.request = None;
        for row in &mut self.rows {
            row.prompt = SharedString::default();
        }
    }

    pub(super) fn release(&mut self) {
        self.request = None;
        self.rows = Vec::new();
    }

    pub(super) fn row_start(&self, opened: Instant) -> Instant {
        self.refreshed.map_or(opened, |at| at.max(opened))
    }
}

// Probe only known manifest names in the default workspace. Never read file contents,
// follow a marker to another folder, or ask for extra access to personalize the UI.
fn detect_project(engine: &PermissionEngine) -> &'static str {
    let root = &engine.roots()[0];
    for (name, project) in [
        ("Cargo.toml", "rust"),
        ("pyproject.toml", "python"),
        ("go.mod", "go"),
        ("package.json", "javascript"),
        ("requirements.txt", "python"),
        ("setup.py", "python"),
        ("pom.xml", "jvm"),
        ("build.gradle", "jvm"),
        ("build.gradle.kts", "jvm"),
        ("global.json", "dotnet"),
        ("Directory.Build.props", "dotnet"),
    ] {
        if engine.decide("read_file", &serde_json::json!({"path": name})) == Decision::Allow
            && let PathResolution::Inside(path) = engine.resolve_path(name)
            && path == root.join(name)
            && path.symlink_metadata().is_ok_and(|meta| meta.is_file())
        {
            return project;
        }
    }
    "development"
}

impl UtterApp {
    pub(super) fn prepare_starters(&mut self, cx: &mut Context<Self>) {
        if !self.settings.chat_start_suggestions {
            self.chat_start_suggestions.release();
            return;
        }
        let project_root = self.project_root(self.active_id.as_deref());
        let engine = (self.settings.harness_enabled
            && (project_root.is_some() || !self.permission_engine.roots().is_empty()))
        .then_some(&self.permission_engine);
        let language = self.settings.language;
        let auto_approve = self.chat_auto_approve(self.active_id.as_deref());
        let fresh = self.chat_start_suggestions.opened != Some(self.empty_opened_at);
        let personalized = self.settings.personalized_starters;
        if !fresh
            && self
                .chat_start_suggestions
                .request
                .as_ref()
                .is_some_and(|req| {
                    req.engine.as_ref() == engine
                        && req.auto_approve == auto_approve
                        && req.project_root.as_deref() == project_root
                        && req.language == language
                        && req.personalized == personalized
                })
        {
            return;
        }
        let project_root = project_root.map(str::to_owned);
        if fresh && self.chat_start_suggestions.opened.is_some() {
            self.chat_start_suggestions.page = self.chat_start_suggestions.page.wrapping_add(1);
        }
        self.chat_start_suggestions.opened = Some(self.empty_opened_at);
        self.chat_start_suggestions.release();
        let key = Arc::new(Request {
            engine: engine.cloned(),
            auto_approve,
            project_root,
            language,
            personalized,
        });
        self.chat_start_suggestions.request = Some(key.clone());
        let page = self.chat_start_suggestions.page;
        let opened = self.empty_opened_at;
        let topics = if personalized {
            self.settings.starter_topics.clone()
        } else {
            Vec::new()
        };
        let job = self.rt.spawn_blocking(move || {
            let project = key.engine.as_ref().and_then(|engine| {
                let engine = engine.for_chat(key.project_root.as_deref(), key.auto_approve);
                (!engine.roots().is_empty()).then(|| detect_project(&engine))
            });
            (
                key,
                crate::harness::suggestions::select(project, page, &topics),
            )
        });
        cx.spawn(async move |this, cx| {
            let Ok((key, result)) = job.await else { return };
            let _ = this.update(cx, |this, cx| {
                if this.empty_opened_at != opened
                    || !this
                        .chat_start_suggestions
                        .request
                        .as_ref()
                        .is_some_and(|req| Arc::ptr_eq(req, &key))
                {
                    return;
                }
                let rows = result.unwrap_or_else(|_| {
                    this.show_toast(language.starter_failed(), None, cx);
                    Vec::new()
                });
                let library = rows.into_iter().map(|row| VisibleStarter {
                    icon: format!("icons/{}.svg", row.icon).into(),
                    label: language.starter_label(row.pack, &row.id, row.title).into(),
                    prompt: row.prompt.into(),
                });
                this.chat_start_suggestions.rows = library.collect();
                this.chat_start_suggestions.refreshed = Some(Instant::now());
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn remember_workspace_chat(&mut self, id: &str, path: &Path) {
        let Some(root) = self
            .project_root(Some(id))
            .map(Path::new)
            .or_else(|| {
                self.permission_engine
                    .roots()
                    .iter()
                    .filter(|root| path.starts_with(root))
                    .max_by_key(|root| root.as_os_str().len())
                    .map(|root| root.as_path())
            })
            .filter(|root| path.starts_with(root))
        else {
            return;
        };
        let recent = &self.settings.recent_workspace_chats;
        if recent
            .first()
            .is_some_and(|(dir, chat)| dir == root && chat == id)
        {
            return;
        }
        let root = root.to_path_buf();
        let recent = &mut self.settings.recent_workspace_chats;
        recent.retain(|(dir, _)| *dir != root);
        recent.insert(0, (root, id.to_owned()));
        recent.truncate(RECENT_LIMIT);
        self.chat_start_suggestions.shortcuts = None;
    }

    pub(super) fn prune_workspace_shortcuts(&mut self) {
        self.settings.recent_workspace_chats.retain(|(root, _)| {
            self.permission_engine.roots().contains(root)
                || self
                    .settings
                    .project_roots
                    .values()
                    .any(|path| Path::new(path) == root)
        });
        self.chat_start_suggestions.shortcuts = None;
    }

    fn starter_button(
        &self,
        id: &'static str,
        icon: &'static str,
        hint: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = self.theme();
        let hp = self.hover_p(id, HOVER_CONTROL, cx);
        let ink = hover_mix(theme.muted, theme.fg, hp);
        div()
            .id(id)
            .relative()
            .role(gpui::Role::Button)
            .hint_text(hint, cx)
            .when(!self.has_blocking_modal(), |el| el.tab_index(0))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap_1p5()
            .min_w_0()
            .h(px(28.0))
            .px_2()
            .rounded(radius::SM)
            .text_size(typography::SM)
            .text_color(ink)
            .bg(hover_mix(theme.bg, theme.surface_2, hp))
            .focus_visible(|st| st.bg(theme.accent_soft))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                this.set_hover(id, *hovered, cx);
            }))
            .child(
                svg()
                    .path(icon)
                    .size(px(14.0))
                    .flex_shrink_0()
                    .text_color(ink),
            )
    }

    fn starter_chat_link(
        &self,
        id: &'static str,
        icon: &'static str,
        label: String,
        hint: String,
        chat: &str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chat = chat.to_owned();
        self.starter_button(id, icon, hint, cx)
            .child(div().truncate().child(label))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.has_blocking_modal() && this.ensure_chat_loaded(&chat, cx) {
                    this.select_chat(chat.clone(), cx);
                }
            }))
    }

    pub(super) fn starter_toolbar(&mut self, cx: &mut Context<Self>) -> Div {
        let text = self.settings.language;
        let more = self
            .starter_button(
                "starter-refresh",
                "icons/regenerate.svg",
                text.starter_refresh(),
                cx,
            )
            .flex_shrink_0()
            .child(text.starter_more())
            .on_click(cx.listener(|this, _, _, cx| {
                if !this.has_blocking_modal() {
                    this.chat_start_suggestions.page =
                        this.chat_start_suggestions.page.wrapping_add(1);
                    this.chat_start_suggestions.release();
                    cx.notify();
                }
            }));
        let mut bar = div()
            .w_full()
            .flex()
            .items_center()
            .gap_1()
            .px_1()
            .when(self.settings.chat_start_suggestions, |bar| bar.child(more))
            .child(div().flex_1());
        let recent = &self.settings.recent_workspace_chats;
        let chats = &self.chats;
        let revision = self.chats_rev;
        let cache = &mut self.chat_start_suggestions.shortcuts;
        if cache.as_ref().is_some_and(|s| s.revision != revision) {
            *cache = None;
        }
        let shortcuts = cache.get_or_insert_with(|| {
            let goal = chats
                .iter()
                .enumerate()
                .filter(|(_, chat)| {
                    chat.unloaded_meta.as_ref().map_or_else(
                        || {
                            chat.goal
                                .as_ref()
                                .is_some_and(|g| g.status == crate::goal::Status::Paused)
                        },
                        |meta| meta.paused_goal,
                    )
                })
                .max_by_key(|(_, chat)| chat.updated_at)
                .map(|(idx, _)| idx);
            let workspaces = std::array::from_fn(|i| {
                recent.get(i).is_some_and(|(path, id)| {
                    chats.iter().any(|chat| {
                        chat.id == *id
                            && match chat
                                .folder
                                .as_ref()
                                .and_then(|name| self.settings.project_roots.get(name))
                            {
                                Some(root) => Path::new(root) == path,
                                None => self.permission_engine.roots().contains(path),
                            }
                    })
                })
            });
            Shortcuts {
                revision,
                goal,
                workspaces,
            }
        });
        let paused = shortcuts.goal.and_then(|idx| chats.get(idx));
        let available = shortcuts.workspaces;
        if let Some(chat) = paused {
            let label = format!("{} · {}", text.starter_goal(), chat.title);
            bar = bar.child(self.starter_chat_link(
                "starter-goal",
                "icons/bolt.svg",
                label.clone(),
                label,
                &chat.id,
                cx,
            ));
        }
        if self.settings.harness_enabled {
            let folders = recent
                .iter()
                .zip(available)
                .filter_map(|((path, id), exists)| {
                    (exists
                        && paused.is_none_or(|chat| chat.id != *id)
                        && self.active_id.as_ref() != Some(id))
                    .then_some((path, id))
                });
            for (key, (path, id)) in ["starter-root-0", "starter-root-1"]
                .into_iter()
                .zip(folders)
            {
                let name = path
                    .file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy();
                bar = bar.child(self.starter_chat_link(
                    key,
                    "icons/folder.svg",
                    name.into_owned(),
                    format!("{} · {}", text.starter_recent(), path.display()),
                    id,
                    cx,
                ));
            }
        }
        bar
    }
}
