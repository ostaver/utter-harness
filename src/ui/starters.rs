use super::animations::HOVER_CONTROL;
use super::app::UtterApp;
use super::tooltip::ControlHint;
use crate::app_text::StarterProject;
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
    pub(super) page: usize,
    pub(super) project: StarterProject,
    probe: Option<Arc<PermissionEngine>>,
    shortcuts: Option<Shortcuts>,
}

// Keep list scans off animation frames. Indices are valid only for this chat revision.
struct Shortcuts {
    revision: u64,
    goal: Option<usize>,
    workspaces: [bool; RECENT_LIMIT],
}

impl Starters {
    pub(super) fn row_start(&self, opened: Instant) -> Instant {
        self.refreshed.map_or(opened, |at| at.max(opened))
    }
}

// Probe only known manifest names in the default workspace. Never read file contents,
// follow a marker to another folder, or ask for extra access to personalize the UI.
fn detect_project(engine: &PermissionEngine) -> StarterProject {
    use StarterProject::*;
    let Some(root) = engine.roots().first() else {
        return General;
    };
    for (name, project) in [
        ("Cargo.toml", Rust),
        ("pyproject.toml", Python),
        ("go.mod", Go),
        ("package.json", JavaScript),
        ("requirements.txt", Python),
        ("setup.py", Python),
        ("pom.xml", Jvm),
        ("build.gradle", Jvm),
        ("build.gradle.kts", Jvm),
        ("global.json", DotNet),
        ("Directory.Build.props", DotNet),
    ] {
        if engine.decide("read_file", &serde_json::json!({"path": name})) == Decision::Allow
            && let PathResolution::Inside(path) = engine.resolve_path(name)
            && path == root.join(name)
            && path.symlink_metadata().is_ok_and(|meta| meta.is_file())
        {
            return project;
        }
    }
    Repository
}

impl UtterApp {
    pub(super) fn prepare_starters(&mut self, cx: &mut Context<Self>) {
        let fresh = self.starters.opened != Some(self.empty_opened_at);
        if fresh && self.starters.opened.is_some() {
            self.starters.page = (self.starters.page + 1) % 3;
        }
        self.starters.opened = Some(self.empty_opened_at);
        if !self.settings.harness_enabled || self.permission_engine.roots().is_empty() {
            self.starters.probe = None;
            self.starters.project = StarterProject::General;
            return;
        }
        if self.starters.probe.as_deref() != Some(&self.permission_engine) {
            self.starters.project = StarterProject::Repository;
        } else if !fresh {
            return;
        }
        let probe = Arc::new(self.permission_engine.clone());
        self.starters.probe = Some(probe.clone());
        let job = self
            .rt
            .spawn_blocking(move || (detect_project(&probe), probe));
        cx.spawn(async move |this, cx| {
            let Ok((project, key)) = job.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this
                    .starters
                    .probe
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(p, &key))
                    && this.settings.harness_enabled
                    && this.permission_engine == *key
                    && this.starters.project != project
                {
                    // A flying row must retain the label of the draft just inserted.
                    if this.starter_flight.is_some() {
                        this.starters.probe = None;
                    } else {
                        this.starters.project = project;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn remember_workspace_chat(&mut self, id: &str, path: &Path) {
        let Some(root) = self
            .permission_engine
            .roots()
            .iter()
            .filter(|root| path.starts_with(root))
            .max_by_key(|root| root.as_os_str().len())
        else {
            return;
        };
        let recent = &mut self.settings.recent_workspace_chats;
        if recent
            .first()
            .is_some_and(|(dir, chat)| dir == root && chat == id)
        {
            return;
        }
        recent.retain(|(dir, _)| dir != root);
        recent.insert(0, (root.clone(), id.to_owned()));
        recent.truncate(RECENT_LIMIT);
        self.starters.shortcuts = None;
    }

    pub(super) fn prune_workspace_shortcuts(&mut self) {
        self.settings
            .recent_workspace_chats
            .retain(|(root, _)| self.permission_engine.roots().contains(root));
        self.starters.shortcuts = None;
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
                    this.starters.page = (this.starters.page + 1) % 3;
                    this.starters.refreshed = Some(Instant::now());
                    cx.notify();
                }
            }));
        let mut bar = div()
            .w_full()
            .flex()
            .items_center()
            .gap_1()
            .px_1()
            .child(more)
            .child(div().flex_1());
        let recent = &self.settings.recent_workspace_chats;
        let chats = &self.chats;
        let revision = self.chats_rev;
        let cache = &mut self.starters.shortcuts;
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
                recent
                    .get(i)
                    .is_some_and(|(_, id)| chats.iter().any(|chat| chat.id == *id))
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
                        && self.permission_engine.roots().contains(path)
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
