//! Review the originating chat's local write receipts, not a workspace-wide Git diff.
mod view;

use super::{app::UtterApp, change_diff::ChangeDiff};
use crate::{
    harness::{
        Decision, PermissionEngine,
        fs_write::change_set::{self, State, Write},
        permission::verify_existing_path_within_roots,
    },
    models::{Conversation, Message, Role, ToolInfo},
};
use gpui::{Context, Window};
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Checking,
    LaterWrite,
    LaterTurn,
    Disk(State),
    Legacy,
    Restored,
}

struct Change {
    index: usize,
    id: String,
    path: PathBuf,
    status: Status,
}

fn receipt(m: &Message) -> Option<&ToolInfo> {
    m.tool_info.as_ref().filter(|info| {
        m.role == Role::Tool
            && !m.error.unwrap_or(false)
            && !info.running
            && !info.is_error
            && matches!(info.name.as_str(), "edit" | "write_file")
            && info.target_path.is_some()
    })
}

impl Change {
    fn info<'a>(&self, chat: &'a Conversation) -> Option<&'a ToolInfo> {
        let m = chat.messages.get(self.index)?;
        let info = receipt(m)?;
        (m.id == self.id && Path::new(info.target_path.as_ref()?) == self.path).then_some(info)
    }

    fn write(&self, chat: &Conversation) -> Option<Write> {
        let info = self.info(chat)?;
        if info.restored {
            return None;
        }
        Some(Write {
            id: self.id.clone(),
            target: self.path.clone(),
            backup: info.backup_path.as_ref().map(PathBuf::from),
            before: info.pre_write_hash,
            after: info.post_write_hash?,
            created: info.created_file,
        })
    }
}

struct Turn {
    number: usize,
    prompt: String,
    entries: Vec<Change>,
    // Folder order is for display only. Restore always uses message order.
    folders: BTreeMap<PathBuf, Vec<usize>>,
}

fn turns(chat: &Conversation) -> Vec<Turn> {
    let mut result = Vec::<Turn>::new();
    let mut number = 0;
    let mut prompt = "";
    for (index, msg) in chat.messages.iter().enumerate() {
        if msg.role == Role::User {
            number += 1;
            prompt = msg.content.trim();
        }
        let Some(path) = receipt(msg)
            .and_then(|info| info.target_path.as_deref())
            .map(PathBuf::from)
        else {
            continue;
        };
        if result.last().is_none_or(|t| t.number != number) {
            result.push(Turn {
                number,
                prompt: prompt
                    .chars()
                    .take(120)
                    .collect::<String>()
                    .replace(['\r', '\n'], " "),
                entries: vec![],
                folders: BTreeMap::new(),
            });
        }
        let turn = result.last_mut().unwrap();
        turn.folders
            .entry(path.parent().unwrap_or(Path::new("")).to_owned())
            .or_default()
            .push(turn.entries.len());
        turn.entries.push(Change {
            index,
            id: msg.id.clone(),
            path,
            status: Status::Checking,
        });
    }
    result
}

#[derive(Clone, Copy)]
enum Scope {
    One,
    Turn,
}

impl Turn {
    fn can_restore(&self, chat: &Conversation) -> bool {
        let mut any = false;
        for entry in &self.entries {
            match entry.status {
                Status::Restored => continue,
                Status::Disk(State::Clean) | Status::LaterWrite => (),
                _ => return false,
            }
            if !entry.info(chat).is_some_and(|i| {
                i.post_write_hash.is_some() && (i.created_file || i.backup_path.is_some())
            }) {
                return false;
            }
            any = true;
        }
        any
    }
    fn plan(&self, chat: &Conversation, selected: usize, scope: Scope) -> Option<Vec<Write>> {
        let mut result = Vec::new();
        for (i, entry) in self.entries.iter().enumerate() {
            if matches!(scope, Scope::One) && selected != i {
                continue;
            }
            if entry.info(chat)?.restored {
                continue;
            }
            match entry.status {
                Status::Disk(State::Clean) => (),
                Status::LaterWrite if matches!(scope, Scope::Turn) => (),
                _ => return None,
            }
            result.push(entry.write(chat)?);
        }
        (!result.is_empty()).then_some(result)
    }
}

#[derive(Default)]
enum Review {
    #[default]
    Browse,
    Confirm(Scope, Vec<Write>),
    Restoring,
}

pub(super) struct Dashboard {
    chat_id: String,
    turns: Vec<Turn>,
    current: usize,
    selected: usize,
    collapsed: HashSet<usize>,
    review: Review,
    diff: Option<Arc<ChangeDiff>>,
    // Independent tokens prevent an old check or diff replacing a reopened view.
    scan_token: Arc<()>,
    diff_token: Arc<()>,
}

impl Dashboard {
    fn active(&self) -> Option<&Turn> {
        self.turns.get(self.current)
    }
    fn selected(&self) -> Option<&Change> {
        self.active()?.entries.get(self.selected)
    }
}

impl UtterApp {
    fn open_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_blocking_modal() {
            return;
        }
        if self.streaming() {
            self.show_toast(self.settings.language.changes_wait(), None, cx);
            return;
        }
        let Some(chat) = self.active_chat() else {
            return;
        };
        let turns = turns(chat);
        let current = turns.len().saturating_sub(1);
        self.changes = Some(Dashboard {
            chat_id: chat.id.clone(),
            turns,
            current,
            selected: 0,
            collapsed: HashSet::new(),
            review: Review::Browse,
            diff: None,
            scan_token: Arc::default(),
            diff_token: Arc::default(),
        });
        self.details_open = false;
        self.close_slash_palette();
        self.prediction_ui.close();
        self.pending_composer_focus = false;
        window.focus(&self.root_focus, cx);
        self.change_turn(current, cx);
    }

    pub(super) fn dismiss_changes(&mut self, cx: &mut Context<Self>) {
        let Some(d) = &mut self.changes else { return };
        match d.review {
            Review::Restoring => return,
            Review::Confirm(..) => d.review = Review::Browse,
            Review::Browse => {
                self.changes = None;
                self.pending_composer_focus = true;
            }
        }
        cx.notify();
    }

    fn change_turn(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(d) = self.changes.as_mut() else {
            return;
        };
        cx.notify();
        let Some(turn) = d.turns.get(index) else {
            return;
        };
        d.current = index;
        d.collapsed.clear();
        let last = turn.entries.len() - 1;
        self.select_change(last, cx);
        self.check_changes(cx);
    }

    fn select_change(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(d) = self.changes.as_mut() else {
            return;
        };
        let Some(chat) = self.chats.iter().find(|c| c.id == d.chat_id) else {
            return;
        };
        let Some(entry) = d.active().and_then(|t| t.entries.get(index)) else {
            return;
        };
        let msg = entry.index;
        d.selected = index;
        d.diff = None;
        d.diff_token = Arc::new(());
        cx.notify();
        let token = d.diff_token.clone();
        let chat = Arc::clone(chat);
        let text = self.settings.language;
        let task = self.rt.spawn_blocking(move || {
            let info = receipt(&chat.messages[msg])?;
            let diff = info.diff.as_deref()?;
            Some(Arc::new(ChangeDiff::new(
                diff,
                info.target_path.as_deref()?,
                text,
            )))
        });
        cx.spawn(async move |this, cx| {
            let diff = task.await.ok().flatten();
            let _ = this.update(cx, |this, cx| {
                if let Some(d) = &mut this.changes
                    && Arc::ptr_eq(&d.diff_token, &token)
                {
                    d.diff = diff;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn check_changes(&mut self, cx: &mut Context<Self>) {
        let Some(d) = &mut self.changes else { return };
        let Some(chat) = self.chats.iter().find(|c| c.id == d.chat_id) else {
            return;
        };
        let (_, tail) = d.turns.split_at_mut(d.current);
        let Some((turn, later)) = tail.split_first_mut() else {
            return;
        };
        let newer: HashSet<_> = later
            .iter()
            .flat_map(|t| &t.entries)
            .filter(|entry| entry.info(chat).is_some_and(|i| !i.restored))
            .map(|entry| &entry.path)
            .collect();
        let mut seen = HashSet::new();
        let mut jobs = Vec::new();
        for (i, entry) in turn.entries.iter_mut().enumerate().rev() {
            entry.status = if entry.info(chat).is_some_and(|info| info.restored) {
                Status::Restored
            } else if newer.contains(&entry.path) {
                Status::LaterTurn
            } else if !seen.insert(&entry.path) {
                Status::LaterWrite
            } else if let Some(write) = entry.write(chat) {
                jobs.push((i, write));
                Status::Checking
            } else {
                Status::Legacy
            };
        }
        d.scan_token = Arc::new(());
        let token = d.scan_token.clone();
        let id = d.chat_id.clone();
        let engine = self.chat_permissions(Some(&id)).into_owned();
        let task = self.rt.spawn_blocking(move || {
            jobs.into_iter()
                .map(|(i, w)| (i, change_set::state(&engine, &w)))
                .collect::<Vec<_>>()
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let states = task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(d) = this
                    .changes
                    .as_mut()
                    .filter(|d| Arc::ptr_eq(&d.scan_token, &token))
                else {
                    return;
                };
                match states {
                    Ok(states) => {
                        for (i, state) in states {
                            d.turns[d.current].entries[i].status = Status::Disk(state);
                        }
                    }
                    Err(_) => {
                        this.show_toast(this.settings.language.changes_refresh_failed(), None, cx)
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn accept_change(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.changes.as_ref().and_then(Dashboard::selected) else {
            return;
        };
        let Some(chat) = self.active_chat() else {
            return;
        };
        if entry.info(chat).is_none_or(|i| i.restored) {
            return;
        }
        let index = entry.index;
        if let Some(chat) = self.active_chat_mut()
            && let Some(info) = chat.messages[index].tool_info.as_mut()
        {
            info.accepted = !info.accepted;
            chat.updated_at = chrono::Utc::now().timestamp_millis();
            self.persist();
            cx.notify();
        }
    }

    fn review_external_change(&mut self, cx: &mut Context<Self>) {
        let Some(d) = &self.changes else { return };
        let Some(entry) = d.selected() else { return };
        if self.active_id.as_ref() != Some(&d.chat_id) {
            return;
        }
        let id = entry.id.clone();
        self.changes = None;
        self.review_tool_backup(&id, cx);
    }

    fn request_revert(&mut self, scope: Scope, cx: &mut Context<Self>) {
        let Some(d) = self.changes.as_ref() else {
            return;
        };
        let Some(chat) = self.active_chat().filter(|c| c.id == d.chat_id) else {
            return;
        };
        let Some(turn) = d.active() else { return };
        let Some(plan) = turn.plan(chat, d.selected, scope) else {
            self.show_toast(self.settings.language.restore_unavailable(), None, cx);
            return;
        };
        self.changes.as_mut().unwrap().review = Review::Confirm(scope, plan);
        cx.notify();
    }

    fn confirm_changes(&mut self, cx: &mut Context<Self>) {
        let Some(d) = &self.changes else { return };
        let Review::Confirm(scope, consent) = &d.review else {
            return;
        };
        let id = d.chat_id.clone();
        let current = self
            .active_chat()
            .filter(|chat| chat.id == id)
            .and_then(|chat| d.active()?.plan(chat, d.selected, *scope));
        if self.is_generating(&id) || current.as_ref() != Some(consent) {
            self.dismiss_changes(cx);
            self.show_toast(self.settings.language.restore_unavailable(), None, cx);
            return;
        }
        let Ok(guard) = self.tool_lock.clone().try_lock_owned() else {
            self.show_toast(self.settings.language.restore_busy(), None, cx);
            return;
        };
        let engine = self.chat_permissions(Some(&id)).into_owned();
        let plan = current.unwrap();
        self.changes.as_mut().unwrap().review = Review::Restoring;
        let task = self.rt.spawn_blocking(move || {
            let _guard = guard;
            let result = change_set::restore(&engine, &plan);
            (plan, result)
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |this, cx| {
                let t = this.settings.language;
                let mut notice = t.changes_restore_error().to_owned();
                if let Ok((plan, result)) = outcome {
                    if !result.restored.is_empty()
                        && let Some(chat) = this.chat_mut(&id)
                    {
                        // Both sequences preserve transcript order, even on partial failure.
                        let mut restored = result.restored.iter().peekable();
                        let mut writes = plan.iter();
                        for m in &mut chat.messages {
                            if restored.peek().is_none() {
                                break;
                            }
                            if restored.next_if(|id| **id == m.id).is_some()
                                && let Some(w) = writes.find(|w| w.id == m.id)
                                && let Some(info) = &mut m.tool_info
                                && info.target_path.as_deref().map(Path::new)
                                    == Some(w.target.as_path())
                                && info.post_write_hash == Some(w.after)
                            {
                                info.restored = true;
                                info.accepted = false;
                            }
                        }
                        chat.updated_at = chrono::Utc::now().timestamp_millis();
                        this.persist();
                    }
                    notice = match result.error {
                        None => t.changes_done().to_owned(),
                        Some(reason) => t.toast_restore_failed(&reason),
                    };
                }
                if let Some(d) = &mut this.changes
                    && d.chat_id == id
                {
                    d.review = Review::Browse;
                    this.check_changes(cx);
                }
                this.show_toast(notice, None, cx);
            });
        })
        .detach();
    }

    fn open_change_editor(&mut self, choose: bool, cx: &mut Context<Self>) {
        let Some(d) = &self.changes else { return };
        let Some(entry) = d.selected() else { return };
        let path = entry.path.clone();
        let token = d.diff_token.clone();
        let mut editor = self.change_editor.clone().or_else(default_editor);
        let title = self.settings.language.changes_choose_editor();
        cx.spawn(async move |this, cx| {
            if choose || editor.is_none() {
                let Some(file) = rfd::AsyncFileDialog::new()
                    .set_title(title)
                    .pick_file()
                    .await
                else {
                    return;
                };
                editor = Some(file.path().to_owned());
            }
            let editor = editor.unwrap();
            let Ok(Some(task)) = this.update(cx, |this, _| {
                let d = this
                    .changes
                    .as_ref()
                    .filter(|d| Arc::ptr_eq(&d.diff_token, &token))?;
                let engine = this.chat_permissions(Some(&d.chat_id)).into_owned();
                let executable = editor.clone();
                Some(
                    this.rt
                        .spawn_blocking(move || launch_editor(&engine, &path, &executable)),
                )
            }) else {
                return;
            };
            let success = matches!(task.await, Ok(Ok(())));
            let _ = this.update(cx, |this, cx| {
                if success {
                    this.change_editor = Some(editor);
                } else {
                    this.show_toast(this.settings.language.changes_editor_failed(), None, cx);
                }
            });
        })
        .detach();
    }
}

fn default_editor() -> Option<PathBuf> {
    for name in ["VISUAL", "EDITOR"] {
        if let Some(path) = std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            return Some(path);
        }
    }
    #[cfg(windows)]
    return std::env::var_os("SystemRoot").map(|p| PathBuf::from(p).join("System32/notepad.exe"));
    #[cfg(target_os = "macos")]
    return Some(PathBuf::from("/usr/bin/open"));
    #[cfg(not(any(windows, target_os = "macos")))]
    None
}

// Never dispatch a workspace file to its default handler: it may be executable.
fn launch_editor(engine: &PermissionEngine, target: &Path, editor: &Path) -> anyhow::Result<()> {
    use std::process::{Command, Stdio};
    anyhow::ensure!(editor.is_absolute() && editor.is_file(), "invalid editor");
    #[cfg(windows)]
    anyhow::ensure!(
        editor
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")),
        "expected editor executable"
    );
    let path = verify_existing_path_within_roots(target, engine.roots())?;
    anyhow::ensure!(
        path == target
            && path.is_file()
            && engine.decide("read_file", &serde_json::json!({"path":path})) != Decision::Deny,
        "unavailable file"
    );
    let mut command = Command::new(editor);
    #[cfg(target_os = "macos")]
    if editor == Path::new("/usr/bin/open") {
        command.arg("-t");
    }
    crate::theme::scrub_child_env(&mut command);
    let mut child = command
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Conversation, Scope, State, Status, turns};
    use serde_json::json;

    #[test]
    fn mixed_turn_keeps_accepted_writes_in_order_without_imported_or_failed_actions() {
        let hash = [3u8; 32];
        let chat: Conversation = serde_json::from_value(json!({
            "id":"a","title":"review","createdAt":1,"updatedAt":2,"messages":[
                {"id":"1","role":"user","content":"Explain"},
                {"id":"2","role":"tool","content":"","toolInfo":{"name":"edit","args":"imported"}},
                {"id":"3","role":"user","content":"Apply"},
                {"id":"4","role":"tool","content":"","toolInfo":{"name":"write_file","args":"","targetPath":"z/a","createdFile":true,"accepted":true,"postWriteHash":hash}},
                {"id":"5","role":"tool","content":"","toolInfo":{"name":"edit","args":"","targetPath":"a/b","isError":true}},
                {"id":"6","role":"tool","content":"","toolInfo":{"name":"edit","args":"","targetPath":"a/b","backupPath":"saved","postWriteHash":hash}},
                {"id":"7","role":"tool","content":"","toolInfo":{"name":"edit","args":"","targetPath":"z/a","backupPath":"saved2","postWriteHash":hash}},
                {"id":"8","role":"user","content":"Again"},
                {"id":"9","role":"tool","content":"","toolInfo":{"name":"edit","args":"","targetPath":"z/a","backupPath":"saved3","restored":true}}
            ]
        })).unwrap();
        let mut turns = turns(&chat);
        assert_eq!(turns.iter().map(|t| t.number).collect::<Vec<_>>(), [2, 3]);
        let t = &mut turns[0];
        assert_eq!(t.folders[std::path::Path::new("z")], [0, 2]);
        t.entries[0].status = Status::LaterWrite;
        t.entries[1].status = Status::Disk(State::Clean);
        t.entries[2].status = Status::Disk(State::Clean);
        assert!(t.plan(&chat, 0, Scope::One).is_none());
        let writes = t.plan(&chat, 2, Scope::Turn).unwrap();
        assert_eq!(
            writes.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(),
            ["4", "6", "7"]
        );
        assert!(writes[0].created && !writes[1].created);
        t.entries[2].status = Status::LaterTurn;
        assert!(!t.can_restore(&chat));
        assert!(t.plan(&chat, 2, Scope::Turn).is_none());
        assert_eq!(t.plan(&chat, 1, Scope::One).unwrap()[0].id, "6");
    }
}
