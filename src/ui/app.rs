use crate::api::{build_http_client, build_local_http_client, fetch_models};
use crate::app_text::Language;
use crate::assets::FONT_SANS;
use crate::attachments::{
    AttachmentBudget, create_pasted_image_attachment, extract_attachment, fit_attachments_to_budget,
};
use crate::book::DEFAULT_BOOK_STUDY_PROMPT;
use crate::commands::{SlashCommandId, parse_slash_command};
use crate::compaction::estimate_tokens;
use crate::models::MotionMode;
use crate::models::{
    AgentPhase, AttachmentFile, CompactionState, Conversation, EnvConfig, Message, PersistedState,
    ProviderModel, Role, Settings, SkillId,
};
use crate::provider::{Connection, ModelPick, Route, Selection};
use crate::storage::{
    ImportConflictPolicy, backup_conversations_before_import, export_all_json,
    export_conversation_markdown, load_state_with_warning,
    merge_imported_conversations_with_policy, read_import_json,
};
use crate::theme::{
    ThemeLook, ThemeMode, UtterTheme, apply_window_icons, blend_themes, ease_crossfade, ease_glide,
    reveal, sync_native_titlebar_theme,
};
use crate::title::title_from;
use crate::ui::animations::{
    BALANCED_DECOR_INTERVAL, DecorClock, DecorPacer, DnaHelixView, HoverSet, MotionCue,
    StarBorderState, render_chrome_gradient, render_stage_gradient,
};
use crate::ui::intro::IntroState;
use crate::ui::settings::{
    SettingsDismissStep, SettingsTab, SettingsUiState, dismiss_step_with_search, search_settings,
};
use crate::ui::text_input::{TextInput, TextInputEvent, normalize_shortcut_key};
use crate::ui::thread_find::ThreadFind;
use crate::ui::toast_clock::ToastClock;
use chrono::Utc;
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::runtime::{Handle, Runtime};
use uuid::Uuid;

const COPIED_FEEDBACK_TTL: Duration = Duration::from_millis(1200);
const MAX_TOKIO_WORKERS: usize = 2;
const MARKDOWN_RECENT_CHAT_WINDOW: usize = 3;

fn tokio_worker_threads_for(available: usize) -> usize {
    available.clamp(1, MAX_TOKIO_WORKERS)
}

fn tokio_worker_threads() -> usize {
    let available = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(MAX_TOKIO_WORKERS);
    tokio_worker_threads_for(available)
}

/// Which header popover is currently playing its close animation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopoverExit {
    Details,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ModalKind {
    Usage,
    BookIndex,
    Import,
}

struct TailGlide {
    distance: f32,
    started_at: Instant,
}

struct PromptGlide {
    row_index: usize,
    prompt_index: Option<usize>,
    from_y: f32,
    target_y: f32,
    started_at: Instant,
}

#[derive(Clone, Debug)]
pub enum ToastAction {
    UndoDelete(Arc<Conversation>, usize),
    OpenFolder(PathBuf),
}

pub(super) struct ToastState {
    pub message: String,
    pub action: Option<ToastAction>,
    pub clock: ToastClock,
}

impl ToastState {
    fn new(message: String, action: Option<ToastAction>, now: Instant, duration_ms: u64) -> Self {
        Self {
            message,
            action,
            clock: ToastClock::new(now, Duration::from_millis(duration_ms)),
        }
    }

    pub fn take_action(&mut self, now: Instant) -> Option<ToastAction> {
        if self.clock.remaining(now).is_zero() {
            return None;
        }
        self.action.take()
    }
}

/// Outcome of a permission approval prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalOutcome {
    /// Approve this call only; no grant is remembered.
    AllowOnce,
    /// Approve and remember for the rest of the app session.
    AllowSession,
    /// Approve and persist the rule.
    AllowAlways,
    Deny,
}

/// A tool call waiting on the approval modal.
pub struct PendingApproval {
    #[allow(dead_code)]
    pub chat_id: String,
    pub call: crate::models::ToolCallData,
    pub args_summary: SharedString,
    pub has_styled_diff: bool,
    pub show_all_diff: bool,
    pub can_allow_session: bool,
    pub can_allow_always: bool,
    pub responder: flume::Sender<ApprovalOutcome>,
}

pub struct PendingImport {
    pub conversations: Vec<Conversation>,
    pub conflicts: usize,
}

#[derive(Debug, Clone, Default)]
pub enum UpdateState {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available {
        release: crate::updater::ReleaseInfo,
        install_support: crate::updater::InstallSupport,
    },
    Downloading {
        release: crate::updater::ReleaseInfo,
        install_support: crate::updater::InstallSupport,
        downloaded: u64,
        total: Option<u64>,
    },
    Verifying,
    Installing,
    Installed(crate::updater::RestartRequest),
    Error {
        message: String,
        release: Option<(crate::updater::ReleaseInfo, crate::updater::InstallSupport)>,
    },
}

impl UpdateState {
    fn schedule_restart_if_idle(
        &self,
        busy: bool,
        reporter: &crate::shutdown::ShutdownReporter,
    ) -> bool {
        if !busy && let Self::Installed(request) = self {
            reporter.request_restart(request.clone());
            return true;
        }
        false
    }
}

#[derive(Clone, Default)]
pub struct CompletionOverrides {
    pub start_goal: bool,
    pub route: Option<Route>,
    pub disable_tools: bool,
    pub target_chat_id: Option<String>,
    pub replace_id: Option<String>,
    pub forced_skills: Vec<crate::harness::skills_discovery::DiscoveredSkill>,
}

struct StashedDraft {
    input: super::text_input::TextBuffer,
    files: Vec<AttachmentFile>,
}

/// Identifies which tab owns a saved composer draft.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum TabDraftKey {
    Chat(String),
    Pending,
}

/// Unsent composer text, cursor/selection, staged attachments, and pending skill
/// preserved while switching between tabs.
pub(super) struct TabDraft {
    pub(super) input: super::text_input::TextBuffer,
    pub(super) files: Vec<AttachmentFile>,
    pub(super) skill: Option<SkillId>,
    pub(super) local_skills: Vec<crate::harness::skills_discovery::DiscoveredSkill>,
}

impl TabDraft {
    fn is_empty(&self) -> bool {
        self.input.value.is_empty()
            && self.files.is_empty()
            && self.skill.is_none()
            && self.local_skills.is_empty()
    }
}

#[derive(Default)]
pub(super) struct TabDraftStore {
    drafts: HashMap<TabDraftKey, TabDraft>,
}

impl TabDraftStore {
    pub(super) fn save(
        &mut self,
        key: TabDraftKey,
        input: super::text_input::TextBuffer,
        files: Vec<AttachmentFile>,
        skill: Option<SkillId>,
        local_skills: Vec<crate::harness::skills_discovery::DiscoveredSkill>,
    ) {
        let draft = TabDraft {
            input,
            files,
            skill,
            local_skills,
        };
        if draft.is_empty() {
            self.drafts.remove(&key);
        } else {
            self.drafts.insert(key, draft);
        }
    }

    pub(super) fn take(&mut self, key: &TabDraftKey) -> Option<TabDraft> {
        self.drafts.remove(key)
    }

    pub(super) fn remove(&mut self, key: &TabDraftKey) {
        self.drafts.remove(key);
    }

    pub(super) fn has_draft(&self, key: &TabDraftKey) -> bool {
        self.drafts.contains_key(key)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct AttachmentBatchId {
    generation: u64,
    operation: u64,
}

struct AttachmentBatch {
    id: AttachmentBatchId,
    cancel: Arc<AtomicBool>,
    total: Option<usize>,
    budget: AttachmentBudget,
    files: Vec<AttachmentFile>,
    failed: Vec<String>,
    capacity_exceeded: bool,
}

impl Drop for AttachmentBatch {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

enum AttachmentSource {
    Paths(Vec<PathBuf>),
    Image {
        bytes: Vec<u8>,
        ext: String,
        name: String,
    },
}

// Only one event is queued; keeping the file inline avoids a heap allocation for every load.
#[allow(clippy::large_enum_variant)]
enum AttachmentEvent {
    Selected(usize),
    File(Result<AttachmentFile, String>),
    Settled { interrupted: bool },
}

enum AttachmentUpdate {
    Progress,
    Settled {
        failed: Vec<String>,
        interrupted: bool,
        capacity_exceeded: bool,
    },
}

impl AttachmentSource {
    fn read(self, book_mode: bool, cancel: &AtomicBool, tx: &flume::Sender<AttachmentEvent>) {
        let send = |event| !cancel.load(Ordering::Relaxed) && tx.send(event).is_ok();
        let paths = match self {
            Self::Paths(paths) => paths,
            Self::Image { bytes, ext, name } => {
                if !cancel.load(Ordering::Relaxed)
                    && send(AttachmentEvent::File(
                        create_pasted_image_attachment(&bytes, &ext).map_err(|_| name),
                    ))
                {
                    send(AttachmentEvent::Settled { interrupted: false });
                }
                return;
            }
        };
        for path in paths {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let result = extract_attachment(&path, book_mode).map_err(|error| {
                let name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let reason = error.to_string();
                if reason.trim().is_empty() {
                    name
                } else {
                    format!("{name} ({reason})")
                }
            });
            if !send(AttachmentEvent::File(result)) {
                return;
            }
        }
        send(AttachmentEvent::Settled { interrupted: false });
    }
}

#[derive(Default)]
struct ComposerSession {
    original: Option<StashedDraft>,
    // Original edit files are immutable; don't recount millions of characters per frame.
    edit_chars: usize,
    // A message id alone cannot distinguish cancelling and reopening the same edit.
    generation: u64,
    next_operation: u64,
    batch: Option<AttachmentBatch>,
}

impl ComposerSession {
    fn can_submit(&self, streaming: bool) -> bool {
        !streaming && self.batch.is_none()
    }

    fn take_submission_files(
        &self,
        streaming: bool,
        staged: &mut Vec<AttachmentFile>,
    ) -> Option<Vec<AttachmentFile>> {
        self.can_submit(streaming).then(|| std::mem::take(staged))
    }

    fn cancel_batch(&mut self) -> bool {
        self.batch.take().is_some()
    }

    fn invalidate_loads(&mut self) {
        self.cancel_batch();
        self.generation = self.generation.wrapping_add(1);
    }

    fn start_batch(
        &mut self,
        total: Option<usize>,
        budget: AttachmentBudget,
    ) -> Option<(AttachmentBatchId, Arc<AtomicBool>)> {
        if self.batch.is_some() {
            return None;
        }
        let id = AttachmentBatchId {
            generation: self.generation,
            operation: self.next_operation,
        };
        self.next_operation = self.next_operation.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        self.batch = Some(AttachmentBatch {
            id,
            cancel: cancel.clone(),
            total,
            budget,
            files: Vec::new(),
            failed: Vec::new(),
            capacity_exceeded: false,
        });
        Some((id, cancel))
    }

    fn accept_attachment_event(
        &mut self,
        id: AttachmentBatchId,
        event: AttachmentEvent,
        staged: &mut Vec<AttachmentFile>,
    ) -> Option<AttachmentUpdate> {
        let batch = self.batch.as_mut().filter(|batch| batch.id == id)?;
        match event {
            AttachmentEvent::Selected(total) => batch.total = Some(total),
            AttachmentEvent::File(Ok(mut file)) => {
                // Never show a successful chip for text the provider won't receive.
                if file.kind == "IMAGE" {
                    if batch.budget.fit_image(&file) {
                        batch.files.push(file);
                    } else {
                        batch.capacity_exceeded = true;
                        batch.failed.push(file.name);
                    }
                } else if file.text.trim().is_empty() {
                    batch.failed.push(file.name);
                } else if batch.budget.remaining() == 0 {
                    batch.capacity_exceeded = true;
                    batch.failed.push(file.name);
                } else if batch.budget.fit_staged(&mut file) && file.text.trim().is_empty() {
                    batch.budget.remove_staged(&file);
                    batch.capacity_exceeded = true;
                    batch.failed.push(file.name);
                } else {
                    batch.files.push(file);
                }
            }
            AttachmentEvent::File(Err(name)) => batch.failed.push(name),
            AttachmentEvent::Settled { interrupted } => {
                let mut batch = self.batch.take().unwrap();
                if staged.is_empty() {
                    *staged = std::mem::take(&mut batch.files);
                } else {
                    staged.append(&mut batch.files);
                }
                return Some(AttachmentUpdate::Settled {
                    failed: std::mem::take(&mut batch.failed),
                    interrupted,
                    capacity_exceeded: batch.capacity_exceeded,
                });
            }
        }
        Some(AttachmentUpdate::Progress)
    }

    fn begin(
        &mut self,
        input: &mut super::text_input::TextBuffer,
        pending: &mut Vec<AttachmentFile>,
    ) {
        self.invalidate_loads();
        if self.original.is_some() {
            // Moving directly to another message abandons only this edit's additions.
            pending.clear();
        } else {
            self.original = Some(StashedDraft {
                input: std::mem::replace(input, super::text_input::TextBuffer::new(true)),
                files: std::mem::take(pending),
            });
        }
    }

    fn finish(&mut self, pending: &mut Vec<AttachmentFile>) -> Option<StashedDraft> {
        self.invalidate_loads();
        self.edit_chars = 0;
        let mut draft = self.original.take()?;
        *pending = std::mem::take(&mut draft.files);
        Some(draft)
    }
}

fn apply_message_edit(
    chat: &mut Conversation,
    pos: usize,
    prompt: String,
    mut additions: Vec<AttachmentFile>,
) -> bool {
    let mut rejected_images = false;
    let compaction_pos = chat.compaction.as_ref().and_then(|comp| {
        chat.messages
            .iter()
            .position(|m| m.id == comp.through_message_id)
    });
    if chat.compaction.is_some() && compaction_pos.is_none_or(|comp_pos| pos <= comp_pos) {
        // Editing summarized history invalidates the summary. A missing
        // boundary is invalid too; never leave a dangling reference behind.
        chat.compaction = None;
    }
    let message = &mut chat.messages[pos];
    message.content = prompt;
    if !additions.is_empty() {
        // Recheck the current limits: the skill can change after staging.
        let images_before = additions
            .iter()
            .filter(|attachment| attachment.kind == "IMAGE")
            .count();
        crate::attachments::fit_additions_to_budget(
            &message.attachments,
            &mut additions,
            chat.skill == Some(SkillId::Book),
        );
        rejected_images = images_before
            > additions
                .iter()
                .filter(|attachment| attachment.kind == "IMAGE")
                .count();
        if message.attachments.is_empty() {
            message.attachments = additions;
        } else {
            message.attachments.extend(additions);
        }
    }
    chat.invalidate_prediction();
    if pos + 1 < chat.messages.len() {
        super::markdown::evict_markdown_messages(
            chat.messages[pos + 1..].iter().map(|m| m.id.as_str()),
        );
    }
    chat.messages.truncate(pos + 1);
    // A rewritten transcript is no longer evidence for a saved goal.
    chat.goal = None;
    if chat.skill == Some(SkillId::Goal) {
        chat.skill = None;
    }
    chat.updated_at = Utc::now().timestamp_millis();
    rejected_images
}

/// Start at the most recent measured turn and estimate only the unreported
/// suffix. Returns `(tokens, has_measured_usage)`: when `has_measured_usage` is
/// false, callers add the current baseline system prompt + tool schema estimate
/// so fresh chats do not display a misleading `0%`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextBreakdown {
    pub total: usize,
    pub instructions_and_tools: usize,
    pub conversation: usize,
    pub limit: Option<u64>,
}

fn split_context_tokens(total: usize, baseline: usize) -> (usize, usize) {
    let instructions_and_tools = baseline.min(total);
    let conversation = total.saturating_sub(instructions_and_tools);
    (instructions_and_tools, conversation)
}

fn context_tokens(chat: &Conversation, skip: Option<&str>, replace: Option<&str>) -> (usize, bool) {
    let mut chars = 0usize;
    for msg in chat.messages.iter().rev() {
        if let Some(summary) = &chat.compaction
            && summary.through_message_id == msg.id
        {
            chars += summary.summary.chars().count() + crate::compaction::COMPACTION_ACK.len();
            break;
        }
        if skip == Some(&msg.id) || replace == Some(&msg.id) || msg.error.unwrap_or(false) {
            continue;
        }
        if let Some(usage) = &msg.usage {
            let reasoning = usage
                .completion_tokens_details
                .as_ref()
                .and_then(|d| d.reasoning_tokens)
                .unwrap_or(0);
            if let Some(total) = usage.total_tokens.or_else(|| {
                Some(
                    usage
                        .prompt_tokens?
                        .saturating_add(usage.completion_tokens?),
                )
            }) {
                // Provider reasoning tokens are not re-sent in subsequent prompts.
                let effective = total.saturating_sub(reasoning);
                return (
                    (effective as usize).saturating_add(estimate_tokens(chars)),
                    true,
                );
            }
            if let Some(input) = usage.prompt_tokens {
                return (
                    (input as usize)
                        .saturating_add(estimate_tokens(chars + msg.content.chars().count())),
                    true,
                );
            }
        }
        chars += msg.content.chars().count();
        for file in &msg.attachments {
            if file.kind != "IMAGE" {
                chars += file.chars;
            }
        }
    }
    (estimate_tokens(chars), false)
}

#[derive(Clone)]
pub(super) struct CachedReasoning {
    pub endpoint: String,
    pub model: String,
    pub items: crate::compaction::ReasoningItems,
}

#[derive(Clone)]
pub(super) struct PinnedSessionPrefix {
    pub date: String,
    pub session_context: String,
    pub last_reported_date: String,
    pub last_reported_context: String,
}

pub struct UtterApp {
    /// Cloneable task handle; the owned runtime is shut down explicitly in Drop.
    pub rt: Handle,
    runtime: Option<Runtime>,
    pub(crate) shutdown_reporter: crate::shutdown::ShutdownReporter,
    pub http: reqwest::Client,
    pub(super) local_http: reqwest::Client,
    pub env: EnvConfig,

    // Persisted state
    pub chats: Vec<Arc<Conversation>>,
    /// Bumped on every change to `chats`; keys the sidebar search cache.
    pub chats_rev: u64,
    pub(super) context_estimate: Option<(u64, usize, usize, usize)>,
    baseline_context_estimate: Option<(u64, super::context_inspector::Baseline)>,
    pub sidebar_search: crate::ui::sidebar::SidebarSearch,
    pub active_id: Option<String>,
    pub settings: Settings,
    pub theme_mode: ThemeMode,
    /// Most recently chosen explicit dark theme (`Dark`, `Midnight`, or `Cursor`)
    /// so the Appearance Light/Dark switch and sidebar toggle restore it.
    pub last_dark_theme: ThemeMode,
    pub synced_titlebar_theme: Option<ThemeLook>,
    /// Cached OS light/dark appearance; drives `ThemeMode::Auto` resolution.
    pub system_dark: bool,
    pub sidebar_collapsed: bool,
    pub intro_seen: bool,
    /// Chats currently open as tabs (ordered); `active_id` is the active tab.
    pub open_tabs: Vec<String>,
    /// Subset of `open_tabs` pinned to the left of the tab strip.
    pub pinned_tabs: Vec<String>,
    /// User-created sidebar folders (persisted even when empty).
    pub sidebar_folders: Vec<String>,
    pub(super) pending_project: Option<String>,
    /// Optional sidebar search mode: also scan indexed `/book` document bodies.
    pub search_book_bodies: bool,
    /// Active sidebar organization filter (`All`, `Folder`, `Tag`).
    pub sidebar_filter: super::sidebar::SidebarFilter,
    /// Lowercased folder names currently collapsed in the sidebar.
    pub collapsed_folders: HashSet<String>,
    /// Open right-click context menu on a sidebar chat row.
    pub(super) sidebar_chat_menu: Option<super::sidebar::SidebarChatMenu>,
    /// Compact organizer modal for creating a folder or editing tags.
    pub(super) sidebar_org_prompt: Option<super::sidebar::SidebarOrgPrompt>,
    pub sidebar_org_input: Entity<TextInput>,
    pub pending_sidebar_org_focus: bool,
    /// Active right-click tab context menu, if open.
    pub(super) tab_context_menu: Option<super::tabs::TabContextMenu>,
    /// Most-recently-selected chat IDs used to bound cached Markdown across tabs.
    pub(super) recent_chats: Vec<String>,
    /// The composer holds an unsent new chat that has no id yet — rendered as
    /// a transient "New chat" tab until the first message creates the chat.
    pub new_tab_pending: bool,

    // Animation & timing state, stepped per display frame in `advance_frame`
    pub last_tick_at: Instant,
    /// Whether the previous frame asked for another animation frame. When it didn't, the
    /// gap since `last_tick_at` is idle time, not animation time.
    pub frame_was_animating: bool,
    /// Time base of decorative loops; stops while decoration is paused.
    pub decor_clock: DecorClock,
    /// Motion is enabled and the window is visible, regardless of focus.
    pub decor_live: bool,
    /// Paces decoration-only frames to the motion mode's rate.
    pub decor_pacer: Rc<DecorPacer>,
    /// Observe visibility for animation and activation for toast hover.
    pub decor_observers: Vec<Subscription>,
    pub sidebar_anim: f32, // eased 1.0 = open, 0.0 = collapsed
    sidebar_track: Option<crate::ui::animations::MotionTrack>,
    pub search_anim: f32, // 1.0 = open, 0.0 = closed
    pub scroll_btn_anim: f32,
    pub(super) approvals: super::chat_permissions::ChatApprovals,
    pub(super) composer_focus_anim: f32,
    pub(super) sidebar_search_focus_anim: f32,
    pub(super) book_search_focus_anim: f32,
    pub(super) model_modal_search_focus_anim: f32,
    pub(super) composer_motion: super::composer::ComposerMotion,
    pub(super) slash_palette: super::composer::SlashPalette,
    pub(super) predictive_typing_suggestions: super::predictive_typing_suggestions::Controller,
    pub(super) prediction_ui: super::composer::PredictionUi,
    pub(super) chrome_selection: super::tabs::ChromeSelection,
    pub(super) tab_motion: super::tabs::TabMotion,
    pub dna_helix: Entity<DnaHelixView>,
    pub dna_pulse_seq: u64,
    pub(super) slash_tab_consumed: bool,
    pub star_border: StarBorderState,
    /// Animated phase age, independent of the status pill's real elapsed counter.
    pill_phase: Option<(Instant, f32)>,
    pub empty_opened_at: Instant,
    pub(super) starter_flight: Option<(usize, Instant)>,
    pub(super) chat_start_suggestions: super::chat_start_suggestions::Starters,
    pub popover_opened_at: Instant,
    header_popover_opened_at: Instant,
    /// `(which, started_at)` while a header popover is animating closed.
    pub(super) popover_exit: Option<(PopoverExit, Instant)>,
    /// Entrance-only effects at or before this event have already been settled.
    motion_settled_at: Option<Instant>,
    pub copied_feedback: Option<(String, Instant)>,
    pub scrollbar_dragging: bool,
    pub scrollbar_drag_offset: f32,
    tail_glide: Option<TailGlide>,
    prompt_glide: Option<PromptGlide>,
    pub caret_reset_at: Instant,
    pub input_focused_last_render: bool,
    pub message_appeared_at: HashMap<String, Instant>,
    pub(super) reply_reveal: Option<super::animations::ReplyReveal>,
    pub(super) activity_accordions: HashMap<String, super::animations::AccordionTrack>,
    pub(super) activity_appeared_at: HashMap<String, Instant>,
    pub(super) live_work_scroll: ScrollHandle,
    pub(super) activity_rows: super::thought_line::ActivityRows,
    pub(super) expanded_groups: HashSet<String>,
    pub collapsed_messages: HashSet<String>,
    pub(super) expanded_live_work: HashSet<String>,
    pub(super) timeline_hovered: Option<usize>,
    pub(super) timeline_last_hovered: Option<usize>,
    pub(super) timeline_hover_anim: f32,
    pub(super) timeline_pressed: Option<usize>,
    pub(super) timeline_click_ripple: Option<(usize, Instant)>,
    pub(super) timeline_active_track: Option<crate::ui::animations::MotionTrack>,
    pub(super) timeline_active_target: Option<usize>,
    pub(super) timeline_card_y: Option<crate::ui::animations::MotionTrack>,
    pub(super) timeline_card_y_target: Option<f32>,
    pub(super) timeline_card_swap: Option<Instant>,
    pub(super) sticky_prompt_anim: f32,
    pub(super) sticky_prompt_last: Option<super::timeline::PromptMarker>,
    pub(super) prompt_jump_highlight: Option<(String, Instant)>,
    pub(super) regen_settled: Option<(String, Instant)>,
    pub(super) regen_restored: Option<(String, Instant)>,
    /// Eased per-element hover transitions (replaces instant `.hover()` flips).
    pub hovers: Entity<HoverSet>,
    /// The actual painted palette when the latest theme change occurred.
    theme_from: UtterTheme,
    theme_anim: f32,
    theme_blend: Option<UtterTheme>,

    // Runtime state
    pub models: Vec<ProviderModel>,
    pub(super) inactive_catalogs: HashMap<Connection, Vec<ProviderModel>>,
    pub(super) local_loading: bool,
    pub(super) local_offline: bool,
    model_refresh: u64,
    pub(super) chatgpt_sign_in_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    pub(super) chatgpt_sign_in_url: Option<String>,
    pub(super) chatgpt_sign_in_error: Option<String>,
    pub(super) generations: HashMap<String, super::generation::Generation>,
    /// Ephemeral OpenAI Responses encrypted reasoning items keyed by assistant
    /// message ID, bound to the originating endpoint/model. Never written to disk.
    pub(super) responses_reasoning: HashMap<String, CachedReasoning>,
    /// Cached per-user-message `<on_demand_context>` blocks keyed by user message ID
    /// (`None` means evaluated with no on-demand context) so system prompts remain
    /// byte-identical for provider prompt caching across tool rounds and turns.
    pub(super) turn_on_demand_contexts: HashMap<String, Option<String>>,
    /// Per-chat pinned date and baseline `<session_context>` so midnight UTC rollovers,
    /// permission toggles, and MCP status transitions emit `<session_context_update>` on
    /// the triggering user turn instead of mutating `instructions` / system prompt.
    pub(super) pinned_session_prefixes: HashMap<String, PinnedSessionPrefix>,
    pub(super) tool_lock: Arc<tokio::sync::Mutex<()>>,
    pub(super) pending_restore: Option<super::harness::PendingRestore>,
    pub(super) changes: Option<super::changes::Dashboard>,
    pub(super) change_editor: Option<std::path::PathBuf>,
    pub persist_dirty_at: Option<Instant>,
    pub(super) books_cache: Option<super::book_cache::BookCache>,

    // Composer & editing state
    pub composer_input: Entity<TextInput>,
    pub pending_attachments: Vec<AttachmentFile>,
    composer_session: ComposerSession,
    pub(super) tab_drafts: TabDraftStore,
    pub pending_skill: Option<SkillId>,
    pub(super) pending_local_skills: Vec<crate::harness::skills_discovery::DiscoveredSkill>,
    pub(super) discovered_skills: Vec<crate::harness::skills_discovery::DiscoveredSkill>,
    discovered_skills_gen: u64,
    pub(super) editing_chat_model: bool,
    pub(super) catalog_requests: HashMap<Connection, Arc<()>>,
    pub editing_message_id: Option<String>,

    // Sidebar search & rename
    pub search_open: bool,
    pub search_input: Entity<TextInput>,
    pub search_query: String,
    pub thread_find_open: bool,
    pub thread_find_input: Entity<TextInput>,
    pub thread_find_query: String,
    pub renaming_chat_id: Option<String>,
    pub rename_input: Entity<TextInput>,

    // Popovers & Modals
    pub command_palette: super::command_palette::CommandPaletteState,
    pub command_palette_input: Entity<TextInput>,
    pub(super) model_modal: super::model_modal::ModelModalState,
    pub model_modal_input: Entity<TextInput>,
    pub settings_open: bool,
    pub settings_ui: SettingsUiState,
    pub model_dropdown_open: bool,
    pub theme_dropdown_open: bool,
    pub details_open: bool,
    pub(super) inspector: super::context_inspector::Inspector,
    pub(super) context_popover_opened: Option<Instant>,
    pub(super) context_popover_anchor: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
    pub book_index_open: bool,
    pub usage_open: bool,
    pub(super) usage_cache: crate::usage::QuotaCache,
    usage_writer: Option<tokio::task::JoinHandle<()>>,
    pub usage_hovered_day: Option<usize>,
    pub usage_activity_cache: Option<(u64, chrono::NaiveDate, Arc<crate::usage::ActivitySummary>)>,
    pub update_state: UpdateState,
    pub update_gen: u64,
    pub(super) update_cancel: Option<Arc<AtomicBool>>,
    pub book_search_input: Entity<TextInput>,
    pub book_search_query: String,
    pub pending_import: Option<PendingImport>,

    // Settings inputs
    pub settings_search_input: Entity<TextInput>,
    pub settings_search_query: String,
    pub(super) greeting_input: Entity<TextInput>,
    pub system_prompt_input: Entity<TextInput>,
    pub api_key_input: Entity<TextInput>,
    pub api_base_url_input: Entity<TextInput>,
    pub searxng_endpoint_input: Entity<TextInput>,

    // Expandable message sections
    pub expanded_thinking: HashSet<String>,
    pub expanded_compaction: HashSet<String>,
    pub expanded_tools: HashSet<String>,

    // Harness (agent tools) state
    pub permission_engine: crate::harness::PermissionEngine,
    pub mcp_manager: Arc<crate::harness::McpManager>,
    pub pending_approval: Option<PendingApproval>,
    pub last_focused_approval_id: Option<String>,
    /// Lightweight per-chat working directory for `!!` inline terminal commands (0 idle processes).
    pub(super) terminal_cwds: HashMap<String, PathBuf>,

    // Scroll & toast
    pub messages_scroll: ListState,
    pub message_list_width: Pixels,
    pub(super) message_list_chat: Option<String>,
    pub(super) thread_find: ThreadFind,
    pub(super) thread_find_anim: f32,
    pub(super) usage_anim: Option<(crate::ui::animations::MotionTrack, MotionCue)>,
    pub(super) book_index_anim: Option<(crate::ui::animations::MotionTrack, MotionCue)>,
    pub(super) import_anim: Option<(crate::ui::animations::MotionTrack, MotionCue)>,
    pub(super) import_exit_conflicts: Option<usize>,
    pub(super) usage_bars_opened_at: Option<Instant>,
    pub(super) approval_opened_at: Instant,
    pub(super) restore_opened_at: Instant,
    pub(super) toast: Option<ToastState>,
    pub temp_slider_dragging: bool,
    pub temp_slider_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub pending_composer_focus: bool,
    pub pending_settings_focus: bool,
    pub pending_settings_search_focus: bool,
    pub pending_command_palette_focus: bool,
    pub pending_model_modal_focus: bool,
    pub pending_sidebar_search_focus: bool,
    pub pending_thread_find_focus: bool,
    pub root_focus: FocusHandle,
    pub(super) settings_focus: FocusHandle,

    // Native tray / background hiding & Quick Composer overlay shortcut
    pub(super) tray: crate::tray::TrayHandle,
    pub(super) tray_events_tx: flume::Sender<crate::tray::TrayEvent>,
    // Occlusion/minimization pauses painting, but only an explicit hide
    // requires recovery if the system tray goes away.
    window_hidden: bool,
    pub(super) hidden_to_tray: bool,
    housekeeping_wake: flume::Sender<()>,

    // First-launch intro overlay (`None` once dismissed)
    pub intro: Option<IntroState>,
}

fn repair_chat_selection(
    chats: &[Arc<Conversation>],
    active_id: Option<String>,
    persisted_tabs: &[String],
    persisted_pinned: &[String],
) -> (Option<String>, Vec<String>, Vec<String>) {
    let mut seen = HashSet::new();
    let mut tabs: Vec<String> = persisted_tabs
        .iter()
        .filter(|id| !id.trim().is_empty() && chats.iter().any(|c| c.id == id.as_str()))
        .filter(|id| seen.insert((*id).clone()))
        .cloned()
        .collect();
    let mut pinned: Vec<String> = persisted_pinned.to_vec();
    super::conversations::normalize_tab_order(&mut tabs, &mut pinned);
    let active = match active_id {
        Some(id) if chats.iter().any(|c| c.id == id) => Some(id),
        Some(_) => tabs
            .first()
            .cloned()
            .or_else(|| chats.first().map(|c| c.id.clone())),
        None => None,
    };
    if let Some(id) = &active
        && !tabs.iter().any(|tab| tab == id)
    {
        tabs.push(id.clone());
    }
    (active, tabs, pinned)
}

#[derive(Debug, PartialEq, Eq)]
enum GlobalShortcut {
    CycleTab(bool),
    JumpPrompt(isize),
    CommandPalette,
    Command(String),
    None,
}

fn classify_global_shortcut(key: &str, modifiers: Modifiers) -> GlobalShortcut {
    let command = modifiers.control || modifiers.platform;
    // Ctrl+Shift+P / Cmd+Shift+P opens the unified command palette.
    if command && modifiers.shift && !modifiers.alt && normalize_shortcut_key(key).as_ref() == "p" {
        return GlobalShortcut::CommandPalette;
    }
    // Tab is routed before the generic unshifted Command branch so both
    // Ctrl+Tab and Ctrl+Shift+Tab reach the tab cycler.
    if command && !modifiers.alt && key == "tab" {
        return GlobalShortcut::CycleTab(modifiers.shift);
    }
    // Native macOS tab-cycling chords: Cmd+Shift+[ / Cmd+Shift+] (GPUI may report
    // either the base bracket or shifted brace depending on layout).
    if modifiers.platform && modifiers.shift && !modifiers.control && !modifiers.alt {
        if matches!(key, "[" | "{") {
            return GlobalShortcut::CycleTab(true);
        }
        if matches!(key, "]" | "}") {
            return GlobalShortcut::CycleTab(false);
        }
    }
    // Prompt navigation: Alt+Up / Alt+Down everywhere (AltGr-safe: excludes Ctrl),
    // plus Ctrl+Up / Ctrl+Down on non-macOS.
    if modifiers.alt && !modifiers.control && !modifiers.platform && !modifiers.shift {
        if key == "up" {
            return GlobalShortcut::JumpPrompt(-1);
        }
        if key == "down" {
            return GlobalShortcut::JumpPrompt(1);
        }
    }
    if !cfg!(target_os = "macos")
        && modifiers.control
        && !modifiers.alt
        && !modifiers.platform
        && !modifiers.shift
    {
        if key == "up" {
            return GlobalShortcut::JumpPrompt(-1);
        }
        if key == "down" {
            return GlobalShortcut::JumpPrompt(1);
        }
    }
    if command && !modifiers.alt && !modifiers.shift {
        return GlobalShortcut::Command(normalize_shortcut_key(key).into_owned());
    }
    GlobalShortcut::None
}

impl UtterApp {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        shutdown_reporter: crate::shutdown::ShutdownReporter,
        tray: crate::tray::TrayHandle,
        tray_events_tx: flume::Sender<crate::tray::TrayEvent>,
    ) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(tokio_worker_threads())
            .thread_name("utter-tokio")
            .enable_all()
            .build()
            .expect("tokio runtime");
        let rt = runtime.handle().clone();
        let http = build_http_client();
        let local_http = build_local_http_client();
        let env = EnvConfig::load();
        let (persisted, load_warnings) = load_state_with_warning();
        let language = persisted.settings.language;
        let mut load_warning = load_warnings.map(|warnings| warnings.message(language));
        let now = Instant::now();
        let system_dark = !matches!(
            window.appearance(),
            gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight
        );
        let mut chats = persisted.conversations;
        // Repair persisted selection defensively: invalid active IDs and
        // non-consecutive duplicate tabs must not survive a restart.
        let (active_id, open_tabs, pinned_tabs) = repair_chat_selection(
            &chats,
            persisted.active_id.clone(),
            &persisted.open_tabs,
            &persisted.pinned_tabs,
        );
        if let Some(id) = active_id.as_deref()
            && let Some(pos) = chats.iter().position(|c| c.id == id && c.is_unloaded())
        {
            match crate::storage::load_conversation(id) {
                Ok(full) => chats[pos] = full,
                Err(_) => {
                    let msg = language.unreadable_chat().to_owned();
                    load_warning = Some(match load_warning {
                        Some(existing) => format!("{existing}; {msg}"),
                        None => msg,
                    });
                }
            }
        }
        let recent_chats: Vec<String> = active_id.clone().into_iter().collect();

        sync_native_titlebar_theme(window, persisted.theme.resolve(system_dark));
        apply_window_icons(window);
        window
            .observe_window_appearance({
                let entity = cx.entity().downgrade();
                move |window, cx| {
                    let _ = entity.update(cx, |this, cx| {
                        let sys_dark = !matches!(
                            window.appearance(),
                            gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight
                        );
                        if sys_dark != this.system_dark {
                            // In Auto mode the resolved look just flipped:
                            // crossfade from the previous look like a toggle.
                            if this.theme_mode == ThemeMode::Auto {
                                this.retarget_theme();
                            }
                            this.system_dark = sys_dark;
                        }
                        // Force the titlebar re-sync with the resolved look.
                        this.synced_titlebar_theme = None;
                        cx.notify();
                    });
                }
            })
            .detach();

        let send_on_enter = persisted.settings.send_on_enter;
        let composer_input = cx.new(|cx| {
            let mut input = TextInput::new(language.message_placeholder(), true, cx)
                .with_media_paste(true)
                .with_submit_on_enter(send_on_enter);
            input.focus_handle = input.focus_handle.clone().tab_index(0).tab_stop(true);
            input
        });
        let search_input =
            cx.new(|cx| TextInput::new(language.search_chats_placeholder(), false, cx));
        let thread_find_input = cx.new(|cx| TextInput::new(language.find_placeholder(), false, cx));
        let rename_input = cx.new(|cx| TextInput::new(language.rename_placeholder(), false, cx));
        let book_search_input =
            cx.new(|cx| TextInput::new(language.book_index_search_placeholder(), false, cx));
        let settings_search_input =
            cx.new(|cx| TextInput::new(language.settings_search_placeholder(), false, cx));
        let command_palette_input =
            cx.new(|cx| TextInput::new(language.palette_placeholder(), false, cx));
        let model_modal_input =
            cx.new(|cx| TextInput::new(language.model_modal_search_placeholder(), false, cx));
        let sidebar_org_input =
            cx.new(|cx| TextInput::new(language.sidebar_new_folder_placeholder(), false, cx));

        let greeting_input = cx.new(|cx| {
            TextInput::new(language.greeting_placeholder(), false, cx)
                .with_max_len(32)
                .with_value(persisted.settings.greeting_name.clone())
        });
        let system_prompt_input = cx.new(|cx| {
            TextInput::new(language.system_prompt_placeholder(), true, cx)
                .with_submit_on_enter(false)
                .with_max_len(8000)
                .with_value(persisted.settings.system_prompt.clone())
        });
        let api_key_input = cx.new(|cx| {
            TextInput::new(language.api_key_placeholder(), false, cx)
                .with_masked(true)
                .with_value(persisted.settings.api_key.clone())
        });
        let api_base_url_input = cx.new(|cx| {
            TextInput::new(&env.api_base_url, false, cx)
                .with_value(persisted.settings.api_base_url.clone())
        });
        let searxng_endpoint_input = cx.new(|cx| {
            let ph = if env.web_search.searxng_endpoint.is_empty() {
                language.searxng_placeholder()
            } else {
                env.web_search.searxng_endpoint.as_str()
            };
            TextInput::new(ph, false, cx).with_value(persisted.settings.searxng_endpoint.clone())
        });

        let hovers = cx.new(|_| HoverSet::default());

        // Observe every inline-rendered TextInput + HoverSet so cursor moves,
        // selections, rename typing, and code-block hovers repaint immediately
        // without depending on an idle polling loop.
        for ti in [
            &composer_input,
            &search_input,
            &thread_find_input,
            &rename_input,
            &book_search_input,
            &settings_search_input,
            &command_palette_input,
            &model_modal_input,
            &sidebar_org_input,
            &greeting_input,
            &system_prompt_input,
            &api_key_input,
            &api_base_url_input,
            &searxng_endpoint_input,
        ] {
            cx.observe(ti, |this, _, cx| {
                this.caret_reset_at = Instant::now();
                cx.notify();
            })
            .detach();
        }
        cx.observe(&hovers, |_, _, cx| cx.notify()).detach();

        cx.subscribe(&composer_input, |this, _, event: &TextInputEvent, cx| {
            if matches!(event, TextInputEvent::Change(_) | TextInputEvent::Submit(_)) {
                this.starter_flight = None;
                this.inspector.invalidate_preview();
            }
            if this.prediction_input_event(event, cx) {
                return;
            }
            match event {
                TextInputEvent::Change(val) => {
                    if val.trim_start().starts_with('/') && !this.slash_palette.is_open() {
                        this.refresh_discovered_skills(cx);
                    }
                    this.slash_palette.update_query(
                        val,
                        &this.discovered_skills,
                        this.settings.motion,
                    );
                    cx.notify();
                }
                TextInputEvent::ArrowUp if this.slash_palette.is_open() => {
                    this.slash_palette.move_selection(true);
                    cx.notify();
                }
                TextInputEvent::ArrowDown if this.slash_palette.is_open() => {
                    this.slash_palette.move_selection(false);
                    cx.notify();
                }
                TextInputEvent::Tab if this.slash_palette.is_open() => {
                    if let Some(sel) = this.slash_palette.selected_item() {
                        let trig = match sel {
                            super::composer::SlashSelection::Command(cmd) => {
                                format!("{} ", cmd.trigger)
                            }
                            super::composer::SlashSelection::LocalSkill(skill) => {
                                format!("/skill:{} ", skill.name)
                            }
                        };
                        this.composer_input
                            .update(cx, |ti, cx| ti.set_value(trig, cx));
                        this.close_slash_palette();
                        this.slash_tab_consumed = true;
                    }
                    cx.notify();
                }
                TextInputEvent::Submit(_) => {
                    if let Some(sel) = this.slash_palette.selected_item() {
                        match sel {
                            super::composer::SlashSelection::Command(cmd) => {
                                this.submit_slash_command(cmd.id, "", cx);
                            }
                            super::composer::SlashSelection::LocalSkill(skill) => {
                                this.stage_local_skill(skill, cx);
                            }
                        }
                        return;
                    }
                    this.send_current_input(cx);
                }
                TextInputEvent::Escape => {
                    this.close_top_overlay(cx);
                }
                TextInputEvent::PastePaths(paths) => {
                    this.attach_paths(paths, cx);
                }
                TextInputEvent::PasteImage { bytes, ext } => {
                    let name = Language::English.attachment_clipboard_image().to_string();
                    this.load_attachments(
                        Some(1),
                        || AttachmentSource::Image {
                            bytes: bytes.clone(),
                            ext: ext.clone(),
                            name,
                        },
                        cx,
                    );
                }
                _ => {}
            }
        })
        .detach();

        cx.subscribe(&thread_find_input, |this, _, event: &TextInputEvent, cx| {
            if let TextInputEvent::Change(val) = event {
                this.thread_find_query = val.clone();
                cx.notify();
            } else if matches!(event, TextInputEvent::Escape) {
                this.close_top_overlay(cx);
            }
        })
        .detach();

        cx.subscribe(
            &search_input,
            |this, _, event: &TextInputEvent, cx| match event {
                TextInputEvent::Change(val) => {
                    this.search_query = val.clone();
                    cx.notify();
                }
                TextInputEvent::Submit(_) => {
                    if let Some(target_id) = this.sidebar_first_match() {
                        this.select_chat(target_id, cx);
                    }
                }
                TextInputEvent::Escape => {
                    this.close_top_overlay(cx);
                }
                _ => {}
            },
        )
        .detach();

        cx.subscribe(
            &rename_input,
            |this, _, event: &TextInputEvent, cx| match event {
                TextInputEvent::Submit(val) => {
                    this.commit_rename(val.clone(), cx);
                }
                TextInputEvent::Escape => {
                    this.close_top_overlay(cx);
                }
                _ => {}
            },
        )
        .detach();

        cx.subscribe(&book_search_input, |this, _, event: &TextInputEvent, cx| {
            if let TextInputEvent::Change(val) = event {
                this.book_search_query = val.clone();
                cx.notify();
            } else if matches!(event, TextInputEvent::Escape) {
                this.close_top_overlay(cx);
            }
        })
        .detach();

        cx.subscribe(
            &sidebar_org_input,
            |this, _, event: &TextInputEvent, cx| match event {
                TextInputEvent::Submit(val) if this.sidebar_org_prompt.is_some() => {
                    this.commit_sidebar_org_prompt(val.clone(), cx);
                }
                TextInputEvent::Escape => {
                    this.close_top_overlay(cx);
                }
                _ => {}
            },
        )
        .detach();

        cx.subscribe(
            &command_palette_input,
            |this, _, event: &TextInputEvent, cx| match event {
                TextInputEvent::Change(val) => {
                    this.command_palette.query = val.clone();
                    this.command_palette.selected = 0;
                    this.command_palette.reveal_selection = true;
                    cx.notify();
                }
                TextInputEvent::ArrowUp if this.command_palette.open => {
                    let count = this.filtered_command_palette_items().len();
                    this.command_palette.move_selection(true, count);
                    cx.notify();
                }
                TextInputEvent::ArrowDown if this.command_palette.open => {
                    let count = this.filtered_command_palette_items().len();
                    this.command_palette.move_selection(false, count);
                    cx.notify();
                }
                TextInputEvent::Submit(_) if this.command_palette.open => {
                    let items = this.filtered_command_palette_items();
                    if let Some(item) = items
                        .get(this.command_palette.selected)
                        .or_else(|| items.first())
                    {
                        this.execute_palette_action(item.action.clone(), cx);
                    }
                }
                TextInputEvent::Escape => {
                    this.close_top_overlay(cx);
                }
                _ => {}
            },
        )
        .detach();

        cx.subscribe(
            &model_modal_input,
            |this, _, event: &TextInputEvent, cx| match event {
                TextInputEvent::Change(val) => {
                    this.model_modal.query = val.clone();
                    this.model_modal.selected = 0;
                    this.model_modal.reveal_selection = true;
                    cx.notify();
                }
                TextInputEvent::ArrowUp if this.model_modal.open => {
                    let providers = this.connected_providers_for_modal();
                    let entries = this.filtered_model_modal_entries(&providers);
                    this.model_modal.move_selection(true, entries.len());
                    this.sync_model_modal_effort_target(&entries);
                    cx.notify();
                }
                TextInputEvent::ArrowDown if this.model_modal.open => {
                    let providers = this.connected_providers_for_modal();
                    let entries = this.filtered_model_modal_entries(&providers);
                    this.model_modal.move_selection(false, entries.len());
                    this.sync_model_modal_effort_target(&entries);
                    cx.notify();
                }
                TextInputEvent::Submit(_) if this.model_modal.open => {
                    let providers = this.connected_providers_for_modal();
                    let entries = this.filtered_model_modal_entries(&providers);
                    if let Some(entry) = entries
                        .get(this.model_modal.selected)
                        .or_else(|| entries.first())
                    {
                        this.select_model_from_modal(
                            entry.connection.clone(),
                            entry.model_id.clone(),
                            cx,
                        );
                    }
                }
                TextInputEvent::Escape => {
                    this.close_top_overlay(cx);
                }
                _ => {}
            },
        )
        .detach();

        cx.subscribe(
            &settings_search_input,
            |this, _, event: &TextInputEvent, cx| match event {
                TextInputEvent::Change(val) => {
                    this.settings_search_query = val.clone();
                    if !val.trim().is_empty() {
                        this.model_dropdown_open = false;
                        this.theme_dropdown_open = false;
                        this.settings_ui.cancel_reset();
                    }
                    this.sync_settings_performance(cx);
                    cx.notify();
                }
                TextInputEvent::Submit(_) => {
                    let hits = search_settings(this.settings.language, &this.settings_search_query);
                    if let Some(first) = hits.first() {
                        this.select_settings_tab(first.tab, cx);
                    }
                }
                TextInputEvent::Escape => {
                    this.close_top_overlay(cx);
                }
                _ => {}
            },
        )
        .detach();

        // Settings input subscriptions (debounced async persistence + Escape dismiss)
        cx.subscribe(
            &greeting_input,
            |this, _, event: &TextInputEvent, cx| match event {
                TextInputEvent::Change(value) => {
                    this.settings.greeting_name = value.trim().to_owned();
                    this.schedule_persist();
                    cx.notify();
                }
                TextInputEvent::Submit(_) if this.intro.is_some() => this.intro_next(cx),
                TextInputEvent::Escape if this.intro.is_some() => {
                    this.handle_intro_key("escape", cx);
                }
                TextInputEvent::Escape => this.close_top_overlay(cx),
                _ => {}
            },
        )
        .detach();
        cx.subscribe(
            &system_prompt_input,
            |this, _, event: &TextInputEvent, cx| match event {
                TextInputEvent::Change(v) => {
                    this.settings.system_prompt = v.clone();
                    this.schedule_persist();
                    cx.notify();
                }
                TextInputEvent::Escape => this.close_top_overlay(cx),
                _ => {}
            },
        )
        .detach();
        cx.subscribe(
            &api_key_input,
            |this, _, event: &TextInputEvent, cx| match event {
                TextInputEvent::Submit(_) if this.intro.is_some() => {
                    this.intro_next(cx);
                }
                TextInputEvent::Change(v) => {
                    let previous_mode = this.effective_provider_mode();
                    this.settings.api_origin = crate::models::provider_origin(
                        this.env.effective_api_base_url(&this.settings),
                    );
                    this.cancel_prediction();
                    this.settings.api_key = v.clone();
                    if previous_mode != this.effective_provider_mode() {
                        this.reset_model_selection();
                    } else if previous_mode == crate::models::ProviderMode::ApiKey {
                        this.models.clear();
                    }
                    this.model_refresh = this.model_refresh.wrapping_add(1);
                    this.on_usage_scope_changed();
                    this.schedule_persist();
                    cx.notify();
                }
                TextInputEvent::Escape => {
                    if this.intro.is_some() {
                        this.refresh_models(cx);
                        this.finish_intro();
                        cx.notify();
                    } else {
                        this.close_top_overlay(cx);
                    }
                }
                _ => {}
            },
        )
        .detach();
        cx.subscribe(
            &api_base_url_input,
            |this, _, event: &TextInputEvent, cx| match event {
                TextInputEvent::Submit(_) if this.intro.is_some() => {
                    this.intro_next(cx);
                }
                TextInputEvent::Change(v) => {
                    this.cancel_prediction();
                    let previous_mode = this.effective_provider_mode();
                    let next = if v.trim().is_empty() {
                        this.env.api_base_url.trim()
                    } else {
                        v.trim()
                    };
                    let changed = this
                        .env
                        .effective_api_base_url(&this.settings)
                        .trim_end_matches('/')
                        != next.trim_end_matches('/');
                    this.settings.api_base_url = v.clone();
                    if previous_mode != this.effective_provider_mode()
                        || (previous_mode == crate::models::ProviderMode::ApiKey && changed)
                    {
                        this.reset_model_selection();
                    }
                    this.model_refresh = this.model_refresh.wrapping_add(1);
                    this.on_usage_scope_changed();
                    this.schedule_persist();
                    cx.notify();
                }
                TextInputEvent::Escape => {
                    if this.intro.is_some() {
                        this.refresh_models(cx);
                        this.finish_intro();
                        cx.notify();
                    } else {
                        this.close_top_overlay(cx);
                    }
                }
                _ => {}
            },
        )
        .detach();
        cx.subscribe(
            &searxng_endpoint_input,
            |this, _, event: &TextInputEvent, cx| match event {
                TextInputEvent::Change(v) => {
                    this.settings.searxng_endpoint = v.clone();
                    this.schedule_persist();
                    cx.notify();
                }
                TextInputEvent::Escape => this.close_top_overlay(cx),
                _ => {}
            },
        )
        .detach();

        // Housekeeping and real deadlines are independent of animation frames.
        // Wakes immediately on restore/persist while sleeping deeply when hidden in the tray.
        let (housekeeping_wake, wake_rx) = flume::bounded::<()>(1);
        cx.spawn(async move |this, cx| {
            const INTERVAL: Duration = Duration::from_millis(250);
            const HIDDEN_IDLE_INTERVAL: Duration = Duration::from_secs(60);
            let mut wait = INTERVAL;
            let mut last_caret = false;
            let mut last_status_second = None;
            loop {
                smol::future::race(
                    async {
                        smol::Timer::after(wait).await;
                    },
                    async {
                        let _ = wake_rx.recv_async().await;
                    },
                )
                .await;
                let Ok(next_wait) = this.update(cx, |this, cx| {
                    let now = Instant::now();
                    this.enforce_goal_deadlines(cx);
                    if let Some(dirty_at) = this.persist_dirty_at {
                        let elapsed = now.saturating_duration_since(dirty_at);
                        if elapsed >= Duration::from_millis(300) {
                            this.persist();
                        }
                    }
                    if this.persist_dirty_at.is_none() {
                        this.unload_inactive_chats();
                    }

                    if this.window_hidden {
                        let has_active_goal = this
                            .chats
                            .iter()
                            .any(|c| c.goal.as_ref().is_some_and(crate::goal::Goal::active));
                        let next_wait = if let Some(dirty_at) = this.persist_dirty_at {
                            Duration::from_millis(300)
                                .saturating_sub(now.saturating_duration_since(dirty_at))
                                .max(Duration::from_millis(25))
                        } else if !this.generations.is_empty() || has_active_goal {
                            Duration::from_secs(1)
                        } else {
                            HIDDEN_IDLE_INTERVAL
                        };
                        return next_wait;
                    }

                    let mut next_wait = INTERVAL;
                    if crate::storage::take_save_failure() {
                        this.show_toast(this.settings.language.save_failed().to_owned(), None, cx);
                    }

                    let mode = this.settings.motion;
                    let caret = this.caret_on();
                    let status_second = this.active_generation().map(|run| {
                        (
                            run.started,
                            now.saturating_duration_since(run.started).as_secs(),
                        )
                    });
                    let mut should_notify =
                        (mode.animated() && this.input_focused_last_render && caret != last_caret)
                            || (!mode.animated()
                                && status_second.is_some()
                                && status_second != last_status_second);
                    last_caret = caret;
                    last_status_second = status_second;

                    // Wake at the semantic expiry, not repeatedly during the hold.
                    if let Some((_, started)) = &this.copied_feedback {
                        let remaining =
                            (*started + COPIED_FEEDBACK_TTL).saturating_duration_since(now);
                        should_notify |= remaining.is_zero();
                        if !remaining.is_zero() {
                            next_wait = next_wait.min(remaining);
                        }
                    }
                    if let Some(toast) = &this.toast
                        && !toast.clock.paused()
                    {
                        let remaining = toast.clock.remaining(now);
                        let fade = Duration::from_secs_f32(mode.duration(MotionCue::ToastOut));
                        if remaining <= fade {
                            should_notify = true;
                            if !remaining.is_zero() {
                                next_wait = next_wait.min(remaining);
                            }
                        } else {
                            next_wait = next_wait.min(remaining - fade);
                        }
                    }
                    if should_notify {
                        cx.notify();
                    }
                    next_wait
                }) else {
                    break;
                };
                wait = next_wait;
            }
        })
        .detach();

        let permission_engine = persisted.settings.permission_engine();
        let mcp_manager = Arc::new(crate::harness::McpManager::new(
            crate::storage::mcp_config_path(),
        ));
        mcp_manager.load_config_only(if persisted.settings.harness_enabled {
            "starting…"
        } else {
            "Agent Harness is off"
        });
        let sidebar_anim = if persisted.sidebar_collapsed {
            0.0
        } else {
            1.0
        };

        let motion = persisted.settings.motion;
        let tab_motion =
            super::tabs::TabMotion::new(&open_tabs, &pinned_tabs, false, active_id.as_deref());
        let initial_theme = UtterTheme::for_mode(persisted.theme.resolve(system_dark))
            .with_contrast(persisted.settings.contrast);
        let last_dark_theme = persisted
            .last_dark_theme
            .filter(|m| m.is_dark_preset())
            .unwrap_or(if persisted.theme.is_dark_preset() {
                persisted.theme
            } else {
                ThemeMode::Dark
            });
        let dna_helix = cx.new(|_| DnaHelixView::new(initial_theme, motion));
        let mut app = Self {
            rt,
            runtime: Some(runtime),
            shutdown_reporter,
            http,
            local_http,
            env,
            chats,
            chats_rev: 0,
            context_estimate: None,
            baseline_context_estimate: None,
            sidebar_search: Default::default(),
            active_id,
            settings: persisted.settings,
            theme_mode: persisted.theme,
            last_dark_theme,
            synced_titlebar_theme: Some(persisted.theme.resolve(system_dark)),
            system_dark,
            sidebar_collapsed: persisted.sidebar_collapsed,
            intro_seen: persisted.intro_seen,
            open_tabs,
            pinned_tabs,
            sidebar_folders: persisted.sidebar_folders,
            pending_project: None,
            search_book_bodies: persisted.search_book_bodies,
            sidebar_filter: super::sidebar::SidebarFilter::All,
            collapsed_folders: HashSet::new(),
            sidebar_chat_menu: None,
            sidebar_org_prompt: None,
            sidebar_org_input,
            pending_sidebar_org_focus: false,
            tab_context_menu: None,
            recent_chats,
            new_tab_pending: false,
            last_tick_at: now,
            frame_was_animating: false,
            decor_clock: DecorClock::new(now),
            decor_live: false,
            decor_pacer: Rc::default(),
            decor_observers: Vec::new(),
            sidebar_anim,
            sidebar_track: None,
            search_anim: 0.0,
            scroll_btn_anim: 0.0,
            approvals: Default::default(),
            composer_focus_anim: 0.0,
            composer_motion: Default::default(),
            slash_palette: Default::default(),
            predictive_typing_suggestions: Default::default(),
            prediction_ui: Default::default(),
            chrome_selection: Default::default(),
            tab_motion,
            dna_helix,
            dna_pulse_seq: 0,
            slash_tab_consumed: false,
            star_border: StarBorderState::new(),
            pill_phase: None,
            empty_opened_at: now,
            starter_flight: None,
            chat_start_suggestions: Default::default(),
            popover_opened_at: now,
            header_popover_opened_at: now,
            popover_exit: None,
            motion_settled_at: (!motion.animated()).then_some(now),
            copied_feedback: None,
            scrollbar_dragging: false,
            scrollbar_drag_offset: 0.0,
            tail_glide: None,
            prompt_glide: None,
            caret_reset_at: now,
            input_focused_last_render: false,
            message_appeared_at: HashMap::new(),
            reply_reveal: None,
            activity_accordions: HashMap::new(),
            activity_appeared_at: HashMap::new(),
            live_work_scroll: ScrollHandle::new(),
            activity_rows: Default::default(),
            expanded_groups: HashSet::new(),
            collapsed_messages: HashSet::new(),
            expanded_live_work: HashSet::new(),
            timeline_hovered: None,
            timeline_last_hovered: None,
            timeline_hover_anim: 0.0,
            timeline_pressed: None,
            timeline_click_ripple: None,
            timeline_active_track: None,
            timeline_active_target: None,
            timeline_card_y: None,
            timeline_card_y_target: None,
            timeline_card_swap: None,
            sticky_prompt_anim: 0.0,
            sticky_prompt_last: None,
            prompt_jump_highlight: None,
            regen_settled: None,
            regen_restored: None,
            hovers,
            theme_from: initial_theme,
            theme_anim: 1.0,
            theme_blend: None,
            models: Vec::new(),
            inactive_catalogs: HashMap::new(),
            local_loading: false,
            local_offline: false,
            model_refresh: 0,
            chatgpt_sign_in_cancel: None,
            chatgpt_sign_in_url: None,
            chatgpt_sign_in_error: None,
            generations: HashMap::new(),
            responses_reasoning: HashMap::new(),
            turn_on_demand_contexts: HashMap::new(),
            pinned_session_prefixes: HashMap::new(),
            tool_lock: Arc::new(tokio::sync::Mutex::new(())),
            pending_restore: None,
            changes: None,
            change_editor: None,
            persist_dirty_at: None,
            books_cache: None,
            composer_input,
            pending_attachments: Vec::new(),
            composer_session: ComposerSession::default(),
            tab_drafts: TabDraftStore::default(),
            pending_skill: None,
            pending_local_skills: Vec::new(),
            discovered_skills: Vec::new(),
            discovered_skills_gen: 0,
            editing_chat_model: true,
            catalog_requests: HashMap::new(),
            editing_message_id: None,
            search_open: false,
            search_input,
            search_query: String::new(),
            thread_find_open: false,
            thread_find_input,
            thread_find_query: String::new(),
            renaming_chat_id: None,
            rename_input,
            command_palette: Default::default(),
            command_palette_input,
            model_modal: Default::default(),
            model_modal_input,
            settings_open: false,
            settings_ui: SettingsUiState::default(),
            model_dropdown_open: false,
            theme_dropdown_open: false,
            details_open: false,
            inspector: Default::default(),
            context_popover_opened: None,
            context_popover_anchor: std::rc::Rc::new(std::cell::Cell::new(Bounds::default())),
            book_index_open: false,
            usage_open: false,
            usage_cache: crate::usage::QuotaCache::load(&crate::storage::data_dir()),
            usage_writer: None,
            usage_hovered_day: None,
            usage_activity_cache: None,
            update_state: UpdateState::Idle,
            update_gen: 0,
            update_cancel: None,
            book_search_input,
            book_search_query: String::new(),
            pending_import: None,
            settings_search_input,
            settings_search_query: String::new(),
            greeting_input,
            system_prompt_input,
            api_key_input,
            api_base_url_input,
            searxng_endpoint_input,
            expanded_thinking: HashSet::new(),
            expanded_compaction: HashSet::new(),
            expanded_tools: HashSet::new(),
            permission_engine,
            mcp_manager,
            pending_approval: None,
            last_focused_approval_id: None,
            terminal_cwds: HashMap::new(),
            messages_scroll: ListState::new(0, ListAlignment::Top, px(400.0)),
            message_list_width: Pixels::ZERO,
            message_list_chat: None,
            thread_find: ThreadFind::default(),
            thread_find_anim: 0.0,
            sidebar_search_focus_anim: 0.0,
            book_search_focus_anim: 0.0,
            model_modal_search_focus_anim: 0.0,
            usage_anim: None,
            book_index_anim: None,
            import_anim: None,
            import_exit_conflicts: None,
            usage_bars_opened_at: None,
            approval_opened_at: now,
            restore_opened_at: now,
            toast: load_warning.map(|message| ToastState::new(message, None, now, 6_000)),
            temp_slider_dragging: false,
            temp_slider_bounds: Rc::new(Cell::new(None)),
            pending_composer_focus: false,
            pending_settings_focus: false,
            pending_settings_search_focus: false,
            pending_command_palette_focus: false,
            pending_model_modal_focus: false,
            pending_sidebar_search_focus: false,
            pending_thread_find_focus: false,
            root_focus: cx.focus_handle(),
            settings_focus: cx.focus_handle(),
            tray,
            tray_events_tx,
            window_hidden: false,
            hidden_to_tray: false,
            housekeeping_wake,
            intro: (!persisted.intro_seen).then(|| IntroState::new(now, motion)),
        };

        app.composer_motion.settle(false);
        if app.intro.is_some() {
            // Intro navigation (Enter / arrows / Esc) is handled by the root key listener
            window.focus(&app.root_focus, cx);
        } else {
            // Focus the composer on cold start so typing and global shortcuts (e.g. Ctrl+,) work immediately.
            let fh = app.composer_input.read(cx).focus_handle.clone();
            window.focus(&fh, cx);
        }
        if app.active_id.is_some() {
            app.messages_scroll.set_follow_mode(FollowMode::Tail);
        }
        app.restore_prediction();
        app.sync_quick_overlay_hotkey();
        app.refresh_models(cx);
        app.ensure_chat_catalog(cx);
        app.refresh_discovered_skills(cx);
        if crate::updater::IS_OFFICIAL_BUILD
            && std::env::var_os("UTTER_DISABLE_CATALOG_UPDATES").is_none()
        {
            app.rt.spawn(crate::providers::updates::maintain());
        }
        if app.settings.harness_enabled {
            app.reload_mcp_servers(cx);
        }
        app
    }

    /// Resolves presentation from model targets before rendering. Only unfinished
    /// visual work can request another animation frame; input and data notify separately.
    fn advance_frame(&mut self, window: &mut Window, cx: &mut Context<Self>, can_send: bool) {
        use MotionCue::*;

        let now = Instant::now();
        let motion = self.settings.motion;
        let decor_live = self.sync_decor(window, now);
        let dt = if self.frame_was_animating {
            now.saturating_duration_since(self.last_tick_at)
                .as_secs_f32()
                .min(0.08)
        } else {
            // A new interaction gets a real starting sample after an idle gap.
            0.0
        };
        self.last_tick_at = now;

        let body_visible = !self.intro.as_ref().is_some_and(IntroState::is_opaque);
        let phase_started = self.active_generation().map(|run| run.phase_started);
        let streaming = phase_started.is_some();
        self.pill_phase = phase_started.map(|at| {
            let age = self
                .pill_phase
                .filter(|(previous, _)| *previous == at)
                .map_or(0.0, |(_, age)| {
                    if decor_live && body_visible {
                        age + dt * motion.travel(1.0, 0.58)
                    } else {
                        age
                    }
                });
            (at, age)
        });
        let helix_visible = self.sidebar_anim > 0.01;
        let star_live = motion.expressive()
            && (can_send || self.star_border.flash > 0.01 || !self.star_border.pulses.is_empty());
        if decor_live && body_visible && star_live {
            self.star_border.tick(dt);
        }
        self.hovers.update(cx, |h, _| h.tick(dt, motion));
        let mut transitioning = motion.approach(Theme, &mut self.theme_anim, true, dt);
        self.theme_blend = transitioning.then(|| {
            blend_themes(
                self.theme_from,
                UtterTheme::for_mode(self.theme_look()).with_contrast(self.settings.contrast),
                ease_crossfade(self.theme_anim),
            )
        });
        let current_theme = self.theme();
        let pulse_seq = self.dna_pulse_seq;
        self.dna_helix.update(cx, |helix, cx| {
            if helix.sync(
                current_theme,
                motion,
                streaming,
                helix_visible && body_visible,
                decor_live,
                pulse_seq,
            ) {
                cx.notify();
            }
        });
        transitioning |= self.advance_tail_glide(now);
        transitioning |= self.advance_prompt_glide(now);
        let scrolled_up = self.is_scrolled_up();
        let composer_focused = self.composer_input.read(cx).focus_handle.is_focused(window);
        let sidebar_search_focused =
            self.search_open && self.search_input.read(cx).focus_handle.is_focused(window);
        let book_search_focused = self.book_index_open
            && self
                .book_search_input
                .read(cx)
                .focus_handle
                .is_focused(window);
        let model_modal_search_focused = self.model_modal.open
            && self
                .model_modal_input
                .read(cx)
                .focus_handle
                .is_focused(window);
        let sticky_target = self.has_sticky_prompt_now();
        let timeline_tip_target = self.timeline_hovered.is_some() && !self.has_blocking_modal();
        let sidebar_target = if self.sidebar_collapsed { 0.0 } else { 1.0 };
        match self.sidebar_track {
            Some(track) if track.to_value() == sidebar_target => {
                self.sidebar_anim = track.sample(now, motion, Sidebar);
                if track.running(now, motion, Sidebar) {
                    transitioning = true;
                } else {
                    self.sidebar_anim = sidebar_target;
                    self.sidebar_track = None;
                }
            }
            _ if self.sidebar_anim != sidebar_target => {
                if motion.animated() {
                    let track = crate::ui::animations::MotionTrack::retarget(
                        self.sidebar_track,
                        self.sidebar_anim,
                        sidebar_target,
                        now,
                        motion,
                        Sidebar,
                    );
                    self.sidebar_anim = track.sample(now, motion, Sidebar);
                    self.sidebar_track = Some(track);
                    transitioning = true;
                } else {
                    self.sidebar_anim = sidebar_target;
                    self.sidebar_track = None;
                }
            }
            _ => {
                self.sidebar_track = None;
            }
        }
        for (value, target, cue) in [
            (&mut self.search_anim, self.search_open, Search),
            (&mut self.thread_find_anim, self.thread_find_open, Search),
            (&mut self.scroll_btn_anim, scrolled_up, ScrollButton),
            (&mut self.sticky_prompt_anim, sticky_target, StickyPrompt),
            (
                &mut self.timeline_hover_anim,
                timeline_tip_target,
                TimelineCard,
            ),
            (
                &mut self.composer_focus_anim,
                composer_focused,
                ComposerFocus,
            ),
            (
                &mut self.sidebar_search_focus_anim,
                sidebar_search_focused,
                ComposerFocus,
            ),
            (
                &mut self.book_search_focus_anim,
                book_search_focused,
                ComposerFocus,
            ),
            (
                &mut self.model_modal_search_focus_anim,
                model_modal_search_focused,
                ComposerFocus,
            ),
        ] {
            transitioning |= motion.approach(cue, value, target, dt);
        }
        if self.timeline_hover_anim == 0.0 && !timeline_tip_target {
            self.timeline_last_hovered = None;
            self.timeline_card_y = None;
            self.timeline_card_y_target = None;
            self.timeline_card_swap = None;
        }
        if self.timeline_click_ripple.as_ref().is_some_and(|(_, at)| {
            now.saturating_duration_since(*at).as_secs_f32() >= motion.duration(TimelineRipple)
        }) {
            self.timeline_click_ripple = None;
        }
        if self.timeline_card_swap.is_some_and(|at| {
            now.saturating_duration_since(at).as_secs_f32() >= motion.duration(TimelineContent)
        }) {
            self.timeline_card_swap = None;
        }
        if let Some(track) = self.timeline_active_track
            && !track.running(now, motion, TimelineActive)
        {
            self.timeline_active_track = None;
        }
        if let Some(track) = self.timeline_card_y
            && !track.running(now, motion, TimelineGlide)
        {
            self.timeline_card_y = None;
        }
        if self.sticky_prompt_anim == 0.0 && !sticky_target {
            self.sticky_prompt_last = None;
        }
        if self.prompt_jump_highlight.as_ref().is_some_and(|(_, at)| {
            now.saturating_duration_since(*at).as_secs_f32() >= motion.duration(PromptJumpPulse)
        }) {
            self.prompt_jump_highlight = None;
        }
        if self.regen_settled.as_ref().is_some_and(|(_, at)| {
            now.saturating_duration_since(*at).as_secs_f32() >= motion.duration(RegenSettle)
        }) {
            self.regen_settled = None;
        }
        if self.regen_restored.as_ref().is_some_and(|(_, at)| {
            now.saturating_duration_since(*at).as_secs_f32() >= motion.duration(RegenFade)
        }) {
            self.regen_restored = None;
        }

        if self
            .copied_feedback
            .as_ref()
            .is_some_and(|(_, at)| now >= *at + COPIED_FEEDBACK_TTL)
        {
            self.copied_feedback = None;
        }
        if self
            .toast
            .as_ref()
            .is_some_and(|toast| toast.clock.remaining(now).is_zero())
        {
            self.toast = None;
        }
        self.message_appeared_at.retain(|_, at| {
            now.saturating_duration_since(*at).as_secs_f32() < motion.duration(Message)
        });
        if self.popover_exit.is_some_and(|(_, at)| {
            motion.progress(PopoverOut, now.saturating_duration_since(at).as_secs_f32()) >= 1.0
        }) {
            self.popover_exit = None;
        }

        let settings_animating = self.advance_settings_motion(window, dt, now, cx);
        let slash_animating = self.slash_palette.advance(now, motion);
        if let Some((_, started)) = self.starter_flight
            && (!decor_live
                || self.empty_opened_at > started
                || self
                    .active_chat()
                    .is_some_and(|chat| !chat.messages.is_empty())
                || self.composer_input.read(cx).value.is_empty()
                || now.saturating_duration_since(started).as_secs_f32()
                    >= motion.duration(StarterFlight))
        {
            self.starter_flight = None;
        }
        let composer_animating =
            self.composer_motion
                .advance(motion, now, dt, self.slash_palette.is_open())
                || slash_animating
                || self.starter_flight.is_some();
        let chrome_animating = self.advance_chrome_selection(now);
        let tabs_animating = self.advance_tab_motion(now);
        let header_animating = self.popover_exit.is_some()
            || (self.details_open && self.header_popover_progress(now) < 1.0);
        // Prune settled workspace modal tracks & exit ghosts.
        for (anim, is_import) in [
            (&mut self.usage_anim, false),
            (&mut self.book_index_anim, false),
            (&mut self.import_anim, true),
        ] {
            if let Some((track, cue)) = *anim
                && !track.running(now, motion, cue)
            {
                *anim = None;
                if is_import && self.pending_import.is_none() {
                    self.import_exit_conflicts = None;
                }
            }
        }
        let bar_span = motion.duration(MotionCue::SettingsBar) + motion.travel(0.06, 0.0) * 4.0;
        if let Some(at) = self.usage_bars_opened_at
            && now.saturating_duration_since(at).as_secs_f32() >= bar_span
        {
            self.usage_bars_opened_at = None;
        }
        let palette_animating = self.command_palette.advance(now, motion);
        let model_modal_animating = self.model_modal.advance(now, motion);
        let popover_animating =
            palette_animating
                || model_modal_animating
                || self.usage_anim.is_some()
                || self.book_index_anim.is_some()
                || self.import_anim.is_some()
                || self.usage_bars_opened_at.is_some()
                || self
                    .approvals
                    .opened
                    .is_some_and(|at| motion.progress(PopoverIn, self.motion_age(at)) < 1.0)
                || self
                    .context_popover_opened
                    .is_some_and(|at| motion.progress(PopoverIn, self.motion_age(at)) < 1.0)
                || self.tab_context_menu.as_ref().is_some_and(|m| {
                    motion.progress(PopoverIn, self.motion_age(m.opened_at)) < 1.0
                })
                || self.sidebar_chat_menu.as_ref().is_some_and(|m| {
                    motion.progress(PopoverIn, self.motion_age(m.opened_at)) < 1.0
                })
                || self.sidebar_org_prompt.as_ref().is_some_and(|m| {
                    motion.progress(PopoverIn, self.motion_age(m.opened_at())) < 1.0
                })
                || (self.pending_approval.is_some()
                    && motion.progress(PopoverIn, self.motion_age(self.approval_opened_at)) < 1.0)
                || (self.pending_restore.is_some()
                    && motion.progress(PopoverIn, self.motion_age(self.restore_opened_at)) < 1.0)
                || ((self.book_index_open || self.usage_open || self.pending_import.is_some())
                    && motion.progress(PopoverIn, self.motion_age(self.popover_opened_at)) < 1.0);
        let empty_span = motion
            .duration(EmptyHero)
            .max(motion.stagger(2, 2) + motion.duration(StarterRow));
        let empty_animating = self
            .active_chat()
            .is_none_or(|chat| chat.messages.is_empty())
            && self.motion_age(self.chat_start_suggestions.row_start(self.empty_opened_at))
                < empty_span;
        let toast_animating = self
            .toast
            .as_ref()
            .is_some_and(|toast| toast.clock.animating(now, motion));

        let revealing = self.advance_reply(now);
        if !decor_live {
            self.activity_accordions.clear();
            self.activity_appeared_at.clear();
        } else {
            self.activity_accordions
                .retain(|_, acc| acc.track.running(now, motion, ActivityAccordion));
            let row_span = motion.duration(PlanCard).max(motion.duration(ActivityRow));
            self.activity_appeared_at
                .retain(|_, at| now.saturating_duration_since(*at).as_secs_f32() < row_span);
        }
        let regen_fading = self.active_generation().is_some_and(|run| {
            run.replace_id.is_some()
                && now.saturating_duration_since(run.started).as_secs_f32()
                    < motion.duration(RegenFade)
        });
        let nav_animating = self.prompt_jump_highlight.is_some()
            || self.timeline_click_ripple.is_some()
            || self.timeline_active_track.is_some()
            || self.timeline_card_y.is_some()
            || self.timeline_card_swap.is_some()
            || self.regen_settled.is_some()
            || self.regen_restored.is_some()
            || regen_fading;
        let functional = decor_live
            && (self.intro_animating()
                || transitioning
                || self.hovers.read(cx).is_animating()
                || (body_visible
                    && (chrome_animating
                        || tabs_animating
                        || composer_animating
                        || settings_animating
                        || revealing
                        || !self.activity_accordions.is_empty()
                        || !self.activity_appeared_at.is_empty()
                        || !self.message_appeared_at.is_empty()
                        || nav_animating
                        || empty_animating
                        || header_animating
                        || popover_animating
                        || toast_animating)));
        // Sidebar helix animates inside its own `DnaHelixView` child entity so
        // idle frames do not rebuild the full root `UtterApp` tree.
        let decor = decor_live && body_visible && (streaming || star_live);
        // GPUI already paces inactive windows at 30 Hz. Don't stack the Balanced
        // pacer on top of it or a slightly early platform tick can cost a frame.
        if functional || (decor && (motion.expressive() || !window.is_window_active())) {
            self.decor_pacer.cancel();
            window.request_animation_frame();
        } else if decor {
            self.decor_pacer
                .schedule(window, cx.entity_id(), now, BALANCED_DECOR_INTERVAL);
        } else {
            self.decor_pacer.cancel();
        }
        self.frame_was_animating = functional || decor;
    }

    /// Focus changes affect frame pacing, not the animation timeline.
    fn sync_decor(&mut self, window: &Window, now: Instant) -> bool {
        let live = self.settings.motion.animated() && !self.hidden_to_tray && window.is_visible();
        if live && !self.decor_live {
            self.last_tick_at = now;
            self.frame_was_animating = false;
        }
        self.decor_clock.set_running(live, now);
        if !live {
            self.decor_pacer.cancel();
        }
        self.decor_live = live;
        live
    }

    /// Hidden windows may not get another frame until they are restored.
    fn observe_decor_pause(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on_change = |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            let was_live = this.decor_live;
            let was_hidden = this.window_hidden;
            let now = Instant::now();
            let now_hidden = this.hidden_to_tray || !window.is_visible();
            this.window_hidden = now_hidden;
            let inactive_or_hidden = !window.is_window_active() || now_hidden;
            if inactive_or_hidden {
                this.cancel_hotkey_recording();
            }
            let resumed_toast = inactive_or_hidden
                && this
                    .toast
                    .as_mut()
                    .is_some_and(|toast| toast.clock.set_hovered(false, now));
            let cleared_timeline = inactive_or_hidden
                && (this.timeline_hovered.take().is_some()
                    || this.timeline_pressed.take().is_some());
            let cleared_tab_menu = inactive_or_hidden
                && (this.tab_context_menu.take().is_some()
                    || this.sidebar_chat_menu.take().is_some());
            let live = this.sync_decor(window, now);
            if !live {
                this.dna_helix.update(cx, |helix, _| helix.pause());
            }
            if was_hidden != now_hidden {
                this.sync_settings_performance(cx);
                let _ = this.housekeeping_wake.try_send(());
                this.sync_tray_menu();
            }
            if !now_hidden
                && (was_hidden
                    || live != was_live
                    || resumed_toast
                    || cleared_timeline
                    || cleared_tab_menu)
            {
                cx.notify();
            }
        };
        self.decor_observers = vec![
            cx.observe_window_activation(window, on_change),
            cx.observe_window_visibility(window, move |this, _, window, cx| {
                if window.is_visible() {
                    this.hidden_to_tray = false;
                }
                on_change(this, window, cx)
            }),
        ];
    }

    pub fn should_minimize_to_tray(&self) -> bool {
        self.settings.minimize_to_tray && self.tray.can_hide_to_tray()
    }

    pub(super) fn registered_quick_hotkey(&self) -> Option<crate::tray::GlobalHotkey> {
        if self.settings.quick_overlay_enabled
            && !self.settings_ui.recording_quick_hotkey
            && self.tray.hotkey_status() == crate::tray::HotkeyStatus::Registered
        {
            crate::tray::GlobalHotkey::parse(&self.settings.quick_overlay_hotkey)
        } else {
            None
        }
    }

    fn sync_tray_menu(&self) {
        self.tray.update_menu(crate::tray::TrayMenuLabels::new(
            self.settings.language,
            !self.window_hidden,
            self.registered_quick_hotkey(),
        ));
    }

    pub(super) fn sync_quick_overlay_hotkey(&self) {
        let hotkey =
            if self.settings.quick_overlay_enabled && !self.settings_ui.recording_quick_hotkey {
                crate::tray::GlobalHotkey::parse(&self.settings.quick_overlay_hotkey)
            } else {
                None
            };
        self.tray.sync_hotkey(hotkey);
        self.sync_tray_menu();
    }

    fn cancel_hotkey_recording(&mut self) {
        if self.settings_ui.recording_quick_hotkey {
            self.settings_ui.recording_quick_hotkey = false;
            self.settings_ui.quick_hotkey_record_hint = None;
            self.sync_quick_overlay_hotkey();
        }
    }

    #[cfg(windows)]
    pub fn on_tray_state_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.hidden_to_tray && !self.tray.can_hide_to_tray() {
            self.on_restored_from_tray(window, cx);
        } else {
            self.sync_tray_menu();
            if self.settings_open && !self.window_hidden {
                cx.notify();
            }
        }
    }

    #[cfg(windows)]
    pub fn hide_from_tray_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tray.can_hide_to_tray() && crate::tray::hide_window_to_tray(window, cx) {
            self.on_hidden_to_tray(cx);
        }
    }

    pub fn on_hidden_to_tray(&mut self, cx: &mut Context<Self>) {
        self.hidden_to_tray = true;
        self.window_hidden = true;
        self.sync_settings_performance(cx);
        self.cancel_hotkey_recording();
        let _ = self.housekeeping_wake.try_send(());
        if self.persist_dirty_at.is_some() {
            self.persist();
        }
        let now = Instant::now();
        self.decor_clock.set_running(false, now);
        self.decor_pacer.cancel();
        self.decor_live = false;
        self.frame_was_animating = false;
        self.dna_helix.update(cx, |helix, _| helix.pause());
        self.hovers.update(cx, |h, _| *h = HoverSet::default());
        self.approvals.opened = None;
        self.context_popover_opened = None;
        self.timeline_hovered = None;
        self.timeline_pressed = None;
        self.tab_context_menu = None;
        self.tail_glide = None;
        self.prompt_glide = None;
        self.starter_flight = None;
        self.copied_feedback = None;
        self.usage_activity_cache = None;
        self.cancel_prediction();
        self.chat_start_suggestions.release();
        self.unload_inactive_chats();
        // Release settled Markdown block caches while keeping active streams warm.
        let streaming_ids = self
            .chats
            .iter()
            .filter(|chat| self.generations.contains_key(&chat.id))
            .flat_map(|chat| chat.messages.iter().map(|m| m.id.as_str()))
            .collect();
        super::markdown::retain_markdown_messages(&streaming_ids);
        self.sync_tray_menu();
        if self.generations.is_empty() {
            crate::tray::trim_working_set();
        }
    }

    pub fn on_restored_from_tray(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        crate::tray::show_window_from_tray(window, cx);
        self.hidden_to_tray = false;
        self.window_hidden = false;
        self.sync_settings_performance(cx);
        let _ = self.housekeeping_wake.try_send(());
        self.sync_tray_menu();
        self.sync_decor(window, Instant::now());
        if !self.has_blocking_modal() && !self.any_text_input_focused(window, cx) {
            let fh = self.composer_input.read(cx).focus_handle.clone();
            window.focus(&fh, cx);
        }
        cx.notify();
    }

    // The overlay has its own draft. Never edit a past message, attach staged
    // files to a slash command, or redirect a prompt after switching tabs.
    pub(super) fn quick_overlay_blocker(
        &self,
        target: Option<&str>,
        prompt: &str,
        cx: &App,
    ) -> Option<&'static str> {
        let text = self.settings.language;
        if self.has_blocking_modal_except_settings()
            || self.editing_message_id.is_some()
            || self.composer_session.batch.is_some()
        {
            return Some(text.quick_overlay_blocked());
        }
        if let Some(id) = target {
            if self.active_id.as_deref() != Some(id) {
                return Some(text.quick_overlay_target_changed());
            }
            if self.streaming() {
                return Some(text.quick_overlay_busy());
            }
        }
        if prompt.starts_with('/')
            && (!self.pending_attachments.is_empty()
                || !self.composer_input.read(cx).value.is_empty())
            && parse_slash_command(prompt).is_some()
        {
            return Some(text.quick_overlay_draft());
        }
        if let Some(cmd) = crate::harness::shell::parse_terminal_bang(prompt) {
            if cmd.is_empty() {
                return Some(text.terminal_empty_command());
            }
            return None;
        }
        if parse_slash_command(prompt)
            .is_none_or(|p| slash_command_requires_inference(p.id, &p.args))
            && let Some(status) = self.inference_blocker(target)
        {
            return Some(status);
        }
        None
    }

    pub(super) fn submit_from_quick_overlay(
        &mut self,
        prompt: String,
        target: Option<&str>,
        cx: &mut Context<Self>,
    ) -> bool {
        if prompt.is_empty() || self.quick_overlay_blocker(target, &prompt, cx).is_some() {
            return false;
        }
        if target.is_none() && self.active_id.is_some() {
            self.new_chat(cx);
        } else if self.settings_open {
            self.close_settings_silent(cx);
        }
        self.details_open = false;
        self.tab_context_menu = None;
        if let Some(parsed) = parse_slash_command(&prompt) {
            self.submit_slash_command(parsed.id, &parsed.args, cx);
        } else if let Some(cmd) = crate::harness::shell::parse_terminal_bang(&prompt) {
            if !self.run_terminal_bang_command(cmd.to_string(), cx) {
                return false;
            }
            self.messages_scroll.set_follow_mode(FollowMode::Tail);
        } else {
            if self.settings.chat_start_suggestions && self.settings.personalized_starters {
                crate::harness::suggestions::observe(&mut self.settings.starter_topics, &prompt);
            }
            self.append_prompt(prompt, Vec::new(), CompletionOverrides::default(), cx);
            self.messages_scroll.set_follow_mode(FollowMode::Tail);
        }
        cx.notify();
        true
    }

    /// A steady streaming caret in Balanced and None; Full blinks while visible.
    pub fn stream_caret_on(&self) -> bool {
        !self.decor_live
            || !self.settings.motion.expressive()
            || ((self.decor_clock.now_s(Instant::now()) / 0.45) as u64).is_multiple_of(2)
    }

    /// Balanced dot patterns advance at a calmer tempo; None uses a fixed pose.
    pub(super) fn pill_phase_s(&self) -> f32 {
        self.pill_phase.map_or(0.0, |(_, age)| age)
    }

    pub(super) fn motion_age(&self, at: Instant) -> f32 {
        if self.motion_settled_at.is_some_and(|settled| at <= settled) {
            f32::INFINITY
        } else {
            at.elapsed().as_secs_f32()
        }
    }

    pub fn set_motion(&mut self, mode: MotionMode, cx: &mut Context<Self>) {
        if self.apply_motion(mode, cx) {
            self.persist();
            cx.notify();
        }
    }

    fn apply_motion(&mut self, mode: MotionMode, cx: &mut Context<Self>) -> bool {
        let old = self.settings.motion;
        if old == mode {
            return false;
        }
        let now = Instant::now();
        let header_progress = self.header_popover_progress(now);
        self.settings_ui.motion_changed(old, mode, now);
        self.settings.motion = mode;
        if let Some(glide) = &mut self.tail_glide {
            let p = old.progress(
                MotionCue::TailGlide,
                now.saturating_duration_since(glide.started_at)
                    .as_secs_f32(),
            );
            glide.started_at = motion_start_at(now, p, mode.duration(MotionCue::TailGlide));
        }
        if let Some(glide) = self.prompt_glide.as_mut() {
            if mode.animated() {
                let p = old.progress(
                    MotionCue::PromptGlide,
                    now.saturating_duration_since(glide.started_at)
                        .as_secs_f32(),
                );
                glide.started_at = motion_start_at(now, p, mode.duration(MotionCue::PromptGlide));
            } else {
                let row = glide.row_index;
                self.prompt_glide = None;
                self.messages_scroll.scroll_to(ListOffset {
                    item_ix: row,
                    offset_in_item: px(0.0),
                });
            }
        }
        self.motion_settled_at = Some(now);
        self.starter_flight = None;
        self.slash_palette.settle();
        self.tab_motion.settle(
            &self.open_tabs,
            &self.pinned_tabs,
            self.new_tab_pending,
            self.active_id.as_deref(),
        );
        self.composer_motion.settle(self.slash_palette.is_open());
        self.snap_intro_motion();
        self.message_appeared_at.clear();
        self.reply_reveal = None;
        self.activity_accordions.clear();
        self.activity_appeared_at.clear();
        self.prompt_jump_highlight = None;
        self.timeline_pressed = None;
        self.timeline_click_ripple = None;
        self.timeline_active_track = None;
        self.timeline_card_y = None;
        self.timeline_card_swap = None;
        self.regen_settled = None;
        self.regen_restored = None;
        self.decor_pacer.cancel();
        if let Some(toast) = self.toast.as_mut() {
            toast.clock.settle_entrance();
        }
        if mode.animated() {
            if let Some((which, _)) = self.popover_exit {
                self.popover_exit = Some((
                    which,
                    motion_start_at(
                        now,
                        1.0 - header_progress,
                        mode.duration(MotionCue::PopoverOut),
                    ),
                ));
            } else {
                self.header_popover_opened_at =
                    motion_start_at(now, header_progress, mode.duration(MotionCue::PopoverIn));
            }
        } else {
            self.popover_exit = None;
            self.command_palette.anim = None;
            self.usage_anim = None;
            self.book_index_anim = None;
            self.import_anim = None;
            self.import_exit_conflicts = None;
            self.usage_bars_opened_at = None;
            self.theme_anim = 1.0;
            self.theme_blend = None;
            self.pill_phase = None;
            self.decor_clock.set_running(false, now);
            self.decor_live = false;
            self.hovers.update(cx, |hover, _| hover.tick(0.0, mode));
        }
        if !mode.expressive() {
            self.star_border.settle();
        }
        self.caret_reset_at = now;
        self.frame_was_animating = false;
        true
    }

    /// Eased hover progress `0..=1` for `key`; marks the element rendered this frame.
    pub fn hover_p(&self, key: &str, dur: f32, cx: &mut Context<Self>) -> f32 {
        self.hovers.update(cx, |h, _| h.progress(key, dur))
    }

    /// Sets a hover target from a pointer event and repaints so the fade starts this frame.
    pub fn set_hover(&self, key: &str, hovered: bool, cx: &mut Context<Self>) {
        self.hovers.update(cx, |h, _| h.set(key, hovered));
        cx.notify();
    }

    pub fn caret_on(&self) -> bool {
        !self.decor_live
            || ((self.caret_reset_at.elapsed().as_secs_f32() / 0.53) as u64).is_multiple_of(2)
    }

    pub fn any_text_input_focused(&self, window: &Window, cx: &App) -> bool {
        [
            &self.composer_input,
            &self.search_input,
            &self.thread_find_input,
            &self.rename_input,
            &self.book_search_input,
            &self.settings_search_input,
            &self.command_palette_input,
            &self.model_modal_input,
            &self.sidebar_org_input,
            &self.greeting_input,
            &self.system_prompt_input,
            &self.api_key_input,
            &self.api_base_url_input,
            &self.searxng_endpoint_input,
        ]
        .iter()
        .any(|ti| ti.read(cx).focus_handle.is_focused(window))
    }

    pub fn active_copied_key(&self) -> Option<&str> {
        self.copied_feedback
            .as_ref()
            .filter(|(_, t)| t.elapsed() < COPIED_FEEDBACK_TTL)
            .map(|(k, _)| k.as_str())
    }

    pub fn mark_copied(&mut self, key: impl Into<String>, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied_feedback = Some((key.into(), Instant::now()));
        cx.notify();
    }

    pub(super) fn start_header_popover(&mut self, which: PopoverExit) {
        let now = Instant::now();
        let progress = if self
            .popover_exit
            .is_some_and(|(closing, _)| closing == which)
        {
            self.header_popover_progress(now)
        } else {
            0.0
        };
        self.popover_exit = None;
        self.header_popover_opened_at = motion_start_at(
            now,
            progress,
            self.settings.motion.duration(MotionCue::PopoverIn),
        );
    }

    pub(super) fn popover_exit_is(&self, which: PopoverExit) -> bool {
        self.popover_exit
            .is_some_and(|(closing, _)| closing == which)
            && self.header_popover_progress(Instant::now()) > 0.0
    }

    pub(super) fn header_popover_progress(&self, now: Instant) -> f32 {
        let motion = self.settings.motion;
        if let Some((_, at)) = self.popover_exit {
            return 1.0
                - motion.progress(
                    MotionCue::PopoverOut,
                    now.saturating_duration_since(at).as_secs_f32(),
                );
        }
        motion.progress(
            MotionCue::PopoverIn,
            now.saturating_duration_since(self.header_popover_opened_at)
                .as_secs_f32(),
        )
    }

    /// Close from the current reveal sample, including reversal during entrance.
    pub fn begin_popover_exit(&mut self, which: PopoverExit) {
        let now = Instant::now();
        let progress = self.header_popover_progress(now);
        let duration = self.settings.motion.duration(MotionCue::PopoverOut);
        self.popover_exit = (duration > 0.0 && progress > 0.0)
            .then(|| (which, motion_start_at(now, 1.0 - progress, duration)));
    }

    pub fn popover_reveal_exit(&self, which: PopoverExit) -> (f32, f32) {
        let now = Instant::now();
        if self
            .popover_exit
            .is_some_and(|(closing, _)| closing != which)
        {
            return reveal(
                self.settings.motion.progress(
                    MotionCue::PopoverIn,
                    now.saturating_duration_since(self.header_popover_opened_at)
                        .as_secs_f32(),
                ),
            );
        }
        reveal(self.header_popover_progress(now))
    }

    pub fn apply_temperature_drag(&mut self, mouse_x: f32) {
        if let Some(bounds) = self.temp_slider_bounds.get() {
            let w: f32 = bounds.size.width.into();
            let ox: f32 = bounds.origin.x.into();
            if w > 4.0 {
                let frac = ((mouse_x - ox) / w).clamp(0.0, 1.0);
                let val = ((frac * 20.0).round() as f64) * 0.1;
                let rounded = (val * 10.0).round() / 10.0;
                if (self.settings.temperature - rounded).abs() > 1e-4 {
                    self.settings.temperature = rounded;
                    self.schedule_persist();
                }
            }
        }
    }

    /// Explicit navigation glides over at most one viewport so a distant jump
    /// never lays out every intervening conversation row.
    pub(super) fn jump_to_tail(&mut self, cx: &mut Context<Self>) {
        self.cancel_prompt_glide();
        let mode = self.settings.motion;
        let max = f32::from(self.messages_scroll.max_offset_for_scrollbar().y).abs();
        let current = f32::from(self.messages_scroll.scroll_px_offset_for_scrollbar().y).abs();
        let viewport = f32::from(self.messages_scroll.viewport_bounds().size.height);
        let distance = (max - current).max(0.0).min(viewport);
        if mode.animated() && distance > 1.0 {
            self.tail_glide = Some(TailGlide {
                distance,
                started_at: Instant::now(),
            });
        } else {
            self.tail_glide = None;
            self.messages_scroll.set_follow_mode(FollowMode::Tail);
        }
        cx.notify();
    }

    pub(super) fn cancel_tail_glide(&mut self) {
        self.tail_glide = None;
    }

    pub(super) fn cancel_prompt_glide(&mut self) {
        self.prompt_glide = None;
    }

    pub(super) fn prompt_glide_target_index(&self) -> Option<usize> {
        self.prompt_glide.as_ref().and_then(|g| g.prompt_index)
    }

    pub(super) fn is_prompt_gliding(&self) -> bool {
        self.prompt_glide.is_some()
    }

    fn advance_prompt_glide(&mut self, now: Instant) -> bool {
        let Some(glide) = &self.prompt_glide else {
            return false;
        };
        if self.active_id != self.message_list_chat {
            self.cancel_prompt_glide();
            return false;
        }
        let p = self.settings.motion.progress(
            MotionCue::PromptGlide,
            now.saturating_duration_since(glide.started_at)
                .as_secs_f32(),
        );
        let max_y = f32::from(self.messages_scroll.max_offset_for_scrollbar().y).abs();
        if p >= 1.0 {
            let row_index = glide.row_index;
            let at_bottom = glide.target_y >= max_y - 1.0;
            self.prompt_glide = None;
            if at_bottom {
                self.messages_scroll
                    .set_offset_from_scrollbar(point(px(0.0), px(-max_y)));
            } else {
                self.messages_scroll.scroll_to(ListOffset {
                    item_ix: row_index,
                    offset_in_item: px(0.0),
                });
            }
            return false;
        }
        let eased = ease_glide(p);
        let y = (glide.from_y + (glide.target_y - glide.from_y) * eased).clamp(0.0, max_y);
        self.messages_scroll
            .set_offset_from_scrollbar(point(px(0.0), px(-y)));
        true
    }

    fn advance_tail_glide(&mut self, now: Instant) -> bool {
        let Some(glide) = &self.tail_glide else {
            return false;
        };
        if self.active_id != self.message_list_chat {
            self.cancel_tail_glide();
            return false;
        }
        let p = self.settings.motion.progress(
            MotionCue::TailGlide,
            now.saturating_duration_since(glide.started_at)
                .as_secs_f32(),
        );
        if p >= 1.0 {
            self.tail_glide = None;
            self.messages_scroll.set_follow_mode(FollowMode::Tail);
            return false;
        }
        let max = f32::from(self.messages_scroll.max_offset_for_scrollbar().y).abs();
        let y = (max - glide.distance * (1.0 - ease_glide(p))).max(0.0);
        self.messages_scroll
            .set_offset_from_scrollbar(point(px(0.0), px(-y)));
        true
    }

    pub fn apply_scrollbar_drag(&mut self, mouse_y: f32) {
        let bounds = self.messages_scroll.viewport_bounds();
        let h: f32 = bounds.size.height.into();
        let oy: f32 = bounds.origin.y.into();
        let max_y: f32 = f32::from(self.messages_scroll.max_offset_for_scrollbar().y).abs();
        if max_y > 4.0 && h >= 48.0 {
            let track_top = oy + 8.0;
            let track_h = (h - 16.0).max(16.0);
            let viewport_ratio = (h / (h + max_y)).clamp(0.08, 0.85);
            let thumb_h = (track_h * viewport_ratio).max(28.0);
            let travel = (track_h - thumb_h).max(1.0);
            let frac =
                ((mouse_y - track_top - self.scrollbar_drag_offset) / travel).clamp(0.0, 1.0);
            self.messages_scroll
                .set_offset_from_scrollbar(point(px(0.0), px(-frac * max_y)));
        }
    }

    pub fn is_scrolled_up(&self) -> bool {
        let has_messages = self.active_chat().is_some_and(|c| !c.messages.is_empty());
        if !has_messages {
            return false;
        }
        let max_y = f32::from(self.messages_scroll.max_offset_for_scrollbar().y).abs();
        if max_y <= 32.0 {
            return false;
        }
        let scrolled = f32::from(self.messages_scroll.scroll_px_offset_for_scrollbar().y).abs();
        let dist_from_bottom = (max_y - scrolled).max(0.0);
        dist_from_bottom > 72.0
    }

    /// Cheap check used by `step_frame` to drive the sticky user prompt reveal.
    pub(super) fn has_sticky_prompt_now(&self) -> bool {
        if self.thread_find_open
            || self.prompt_glide.is_some()
            || self.activity_rows.len() == 0
            || !self.is_scrolled_up()
        {
            return false;
        }
        let Some(chat) = self.active_chat() else {
            return false;
        };
        if chat.messages.is_empty() {
            return false;
        }
        let top = self.messages_scroll.logical_scroll_top();
        let top_row = top.item_ix.min(self.activity_rows.len().saturating_sub(1));
        let mut owner_row: Option<usize> = None;
        for row in (0..=top_row).rev() {
            if let Some(range) = self.activity_rows.range(row)
                && chat
                    .messages
                    .get(range.start)
                    .is_some_and(|m| m.role == Role::User)
            {
                owner_row = Some(row);
                break;
            }
        }
        let Some(owner_row) = owner_row else {
            return false;
        };
        let offset_px: f32 = top.offset_in_item.into();
        top_row > owner_row || (top_row == owner_row && offset_px > 58.0)
    }

    /// Smoothly glides the conversation list to a prompt row and briefly pulses
    /// the prompt bubble so the eye locks onto the destination.
    pub(super) fn jump_to_prompt_row(
        &mut self,
        row_index: usize,
        prompt_index: Option<usize>,
        message_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let mode = self.settings.motion;
        self.cancel_tail_glide();
        self.cancel_prompt_glide();
        self.messages_scroll.set_follow_mode(FollowMode::Normal);

        let from_y = f32::from(self.messages_scroll.scroll_px_offset_for_scrollbar().y).abs();
        let max_y = f32::from(self.messages_scroll.max_offset_for_scrollbar().y).abs();
        let viewport = f32::from(self.messages_scroll.viewport_bounds().size.height).max(320.0);

        self.messages_scroll.scroll_to(ListOffset {
            item_ix: row_index,
            offset_in_item: px(0.0),
        });
        let target_y = f32::from(self.messages_scroll.scroll_px_offset_for_scrollbar().y)
            .abs()
            .min(max_y);

        if mode.animated() && (target_y - from_y).abs() > 2.0 {
            let max_travel = viewport * 1.25;
            let delta = target_y - from_y;
            let start_y = if delta.abs() > max_travel {
                (target_y - delta.signum() * max_travel).clamp(0.0, max_y)
            } else {
                from_y
            };
            self.messages_scroll
                .set_offset_from_scrollbar(point(px(0.0), px(-start_y)));
            self.prompt_glide = Some(PromptGlide {
                row_index,
                prompt_index,
                from_y: start_y,
                target_y,
                started_at: Instant::now(),
            });
        }
        if mode.animated() {
            if let Some(pidx) = prompt_index {
                self.retarget_timeline_active(pidx);
            }
            if let Some(id) = message_id {
                self.prompt_jump_highlight = Some((id, Instant::now()));
            }
        }
        cx.notify();
    }

    pub(super) fn retarget_timeline_active(&mut self, next_idx: usize) {
        let mode = self.settings.motion;
        let prev = self.timeline_active_target;
        self.timeline_active_target = Some(next_idx);
        if !mode.animated() {
            self.timeline_active_track = None;
            return;
        }
        if let Some(prev_idx) = prev
            && prev_idx != next_idx
        {
            self.timeline_active_track = Some(crate::ui::animations::MotionTrack::retarget(
                self.timeline_active_track,
                prev_idx as f32,
                next_idx as f32,
                Instant::now(),
                mode,
                MotionCue::TimelineActive,
            ));
        }
    }

    /// Jumps to the previous (`direction < 0`) or next (`direction > 0`) user
    /// prompt in the active conversation.
    pub(super) fn jump_adjacent_prompt(&mut self, direction: isize, cx: &mut Context<Self>) {
        if self.thread_find_open {
            return;
        }
        let Some(chat) = self.active_chat() else {
            return;
        };
        if chat.messages.is_empty() || self.activity_rows.len() == 0 {
            return;
        }
        let timeline =
            super::timeline::ConversationTimeline::build(&chat.messages, &self.activity_rows);
        let top = self.messages_scroll.logical_scroll_top();
        let offset_px: f32 = top.offset_in_item.into();
        if let Some((row, id)) = timeline.adjacent_prompt(top.item_ix, offset_px, direction) {
            let pidx = timeline.active_prompt_index(row);
            self.jump_to_prompt_row(row, pidx, Some(id), cx);
        }
    }

    /// Toggles collapsed/expanded presentation for an individual conversation message.
    pub(super) fn toggle_collapse_message(&mut self, id: &str, cx: &mut Context<Self>) {
        let collapsed = !self.collapsed_messages.remove(id);
        if collapsed {
            self.collapsed_messages.insert(id.to_owned());
        }
        self.cancel_tail_glide();
        self.cancel_prompt_glide();
        self.messages_scroll.set_follow_mode(FollowMode::Normal);
        cx.notify();
    }

    /// The concrete palette look for the current mode (Auto resolves via the
    /// cached OS appearance).
    pub fn theme_look(&self) -> ThemeLook {
        self.theme_mode.resolve(self.system_dark)
    }

    pub fn theme(&self) -> UtterTheme {
        self.theme_blend.unwrap_or_else(|| {
            UtterTheme::for_mode(self.theme_look()).with_contrast(self.settings.contrast)
        })
    }

    fn retarget_theme(&mut self) {
        self.theme_from = self.theme();
        self.theme_anim = if self.settings.motion.animated() {
            0.0
        } else {
            1.0
        };
    }

    /// Marks state dirty for debounced background save (used during continuous typing).
    pub fn schedule_persist(&mut self) {
        self.persist_dirty_at = Some(Instant::now());
        if self.window_hidden {
            let _ = self.housekeeping_wake.try_send(());
        }
    }

    /// Spawns a thread-safe serialized disk write off the UI thread.
    pub fn persist(&mut self) {
        self.persist_dirty_at = None;
        let state = PersistedState {
            conversations: self.chats.clone(),
            active_id: self.active_id.clone(),
            settings: self.settings.clone(),
            theme: self.theme_mode,
            sidebar_collapsed: self.sidebar_collapsed,
            intro_seen: self.intro_seen,
            open_tabs: self.open_tabs.clone(),
            pinned_tabs: self.pinned_tabs.clone(),
            last_dark_theme: Some(self.last_dark_theme),
            sidebar_folders: self.sidebar_folders.clone(),
            search_book_bodies: self.search_book_bodies,
        };
        crate::storage::save_state_ordered(state);
    }

    pub fn active_chat(&self) -> Option<&Conversation> {
        let id = self.active_id.as_deref()?;
        self.chats.iter().find(|c| c.id == id).map(Arc::as_ref)
    }

    pub(super) fn ensure_chat_loaded_sync(&mut self, id: &str) -> bool {
        let Some(pos) = self.chats.iter().position(|c| c.id == id) else {
            return false;
        };
        if !self.chats[pos].is_unloaded() {
            return true;
        }
        match crate::storage::load_conversation(id) {
            Ok(mut full) => {
                // The sidebar can move a closed chat before the ordered writer
                // commits its metadata. Never restore the old workspace from disk.
                if full.folder != self.chats[pos].folder {
                    Arc::make_mut(&mut full)
                        .folder
                        .clone_from(&self.chats[pos].folder);
                }
                self.chats[pos] = full;
                true
            }
            Err(error) => {
                eprintln!("[utter] failed to load chat {id}: {error:#}");
                false
            }
        }
    }

    pub(super) fn ensure_chat_loaded(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        if self.ensure_chat_loaded_sync(id) {
            true
        } else {
            let msg = self.settings.language.unreadable_chat().to_owned();
            self.show_toast(msg, None, cx);
            false
        }
    }

    pub(super) fn record_recent_chat(&mut self, id: &str) {
        self.recent_chats.retain(|cid| cid != id);
        self.recent_chats.insert(0, id.to_owned());
        self.recent_chats.truncate(16);
    }

    pub(super) fn trim_markdown_cache(&self) {
        let mut keep_chats: HashSet<&str> = HashSet::new();
        if let Some(active) = self.active_id.as_deref() {
            keep_chats.insert(active);
        }
        for id in self.generations.keys() {
            keep_chats.insert(id.as_str());
        }
        let mut recent_kept = 0usize;
        for id in &self.recent_chats {
            if recent_kept >= MARKDOWN_RECENT_CHAT_WINDOW {
                break;
            }
            if self.open_tabs.iter().any(|t| t == id)
                && self.chats.iter().any(|c| &c.id == id && !c.is_unloaded())
            {
                keep_chats.insert(id.as_str());
                recent_kept += 1;
            }
        }
        let mut keep_msgs: HashSet<&str> = HashSet::new();
        for chat in &self.chats {
            if keep_chats.contains(chat.id.as_str()) {
                for m in &chat.messages {
                    keep_msgs.insert(m.id.as_str());
                }
            }
        }
        super::markdown::retain_markdown_messages(&keep_msgs);
    }

    pub(super) fn unload_inactive_chats(&mut self) {
        if self.persist_dirty_at.is_some() {
            return;
        }
        let active_id = self.active_id.as_deref();
        let approval_chat = self.pending_approval.as_ref().map(|a| a.chat_id.as_str());
        let restore_chat = self.pending_restore.as_ref().map(|r| r.chat_id());
        let rename_chat = self.renaming_chat_id.as_deref();
        let mut evicted_ids: Vec<String> = Vec::new();
        for chat in &mut self.chats {
            if chat.is_unloaded() {
                continue;
            }
            let id = chat.id.as_str();
            if active_id == Some(id)
                || self.open_tabs.iter().any(|t| t == id)
                || self.generations.contains_key(id)
                || approval_chat == Some(id)
                || restore_chat == Some(id)
                || rename_chat == Some(id)
            {
                continue;
            }
            if let Some(stub) = crate::storage::unload_if_saved(chat) {
                evicted_ids.extend(chat.messages.iter().map(|m| m.id.clone()));
                *chat = stub;
            }
        }
        if !evicted_ids.is_empty() {
            super::markdown::evict_markdown_messages(evicted_ids.iter().map(String::as_str));
        }
    }

    pub(super) fn chat_mut(&mut self, id: &str) -> Option<&mut Conversation> {
        let pos = self.chats.iter().position(|c| c.id == id)?;
        if self.chats[pos].is_unloaded() && !self.ensure_chat_loaded_sync(id) {
            return None;
        }
        self.chats_rev += 1;
        self.chats.get_mut(pos).map(Arc::make_mut)
    }

    pub fn active_chat_mut(&mut self) -> Option<&mut Conversation> {
        let id = self.active_id.clone()?;
        self.chat_mut(&id)
    }

    pub fn is_book_mode(&self) -> bool {
        self.active_chat()
            .and_then(|c| c.skill)
            .or(self.pending_skill)
            == Some(SkillId::Book)
    }

    pub(super) fn pick_for(&self, id: Option<&str>) -> Option<&ModelPick> {
        let id = id?;
        self.chats
            .iter()
            .find(|chat| chat.id == id)?
            .model_pick
            .as_ref()
    }

    pub(super) fn chat_pick(&self) -> Option<&ModelPick> {
        self.pick_for(self.active_id.as_deref())
    }

    pub(super) fn chat_provider(&self) -> Connection {
        self.chat_pick()
            .map_or_else(|| self.current_provider(), |p| p.connection.clone())
    }

    pub(super) fn models_for(&self, pick: Option<&ModelPick>) -> &[ProviderModel] {
        let Some(pick) = pick else {
            return &self.models;
        };
        if pick.connection == Connection::Local && pick.local_runtime != self.settings.local_runtime
        {
            return &[];
        }
        if pick.connection.is_current(&self.settings, &self.env) {
            &self.models
        } else {
            self.inactive_catalogs
                .get(&pick.connection)
                .map_or(&[], Vec::as_slice)
        }
    }

    pub(super) fn chat_models(&self) -> &[ProviderModel] {
        self.models_for(self.chat_pick())
    }

    pub(super) fn global_selection(&self) -> Selection<'_> {
        Selection::new(&self.env, &self.settings, &self.models, None)
    }

    pub(super) fn selection_for(&self, id: Option<&str>) -> Selection<'_> {
        let pick = self.pick_for(id);
        Selection::new(&self.env, &self.settings, self.models_for(pick), pick)
    }

    pub(super) fn model_selection(&self) -> Selection<'_> {
        self.selection_for(self.active_id.as_deref())
    }

    pub(super) fn chat_api_key(&self) -> &str {
        self.model_selection().api_key(&self.env, &self.settings)
    }

    pub(super) fn route_for_chat(&self, id: &str) -> Route {
        let pick = self.pick_for(Some(id));
        Route::resolve(&self.env, &self.settings, self.models_for(pick), pick)
    }

    pub fn resolve_route(&self) -> Route {
        let pick = self.chat_pick();
        Route::resolve(&self.env, &self.settings, self.models_for(pick), pick)
    }

    fn pin_chat_model(&mut self) {
        if self.chat_pick().is_some_and(|p| !p.model.is_empty()) {
            return;
        }
        let mut pick = self.current_pick();
        if pick.model.is_empty() {
            pick.model = self.effective_model().to_owned();
        }
        if let Some(chat) = self.active_chat_mut() {
            chat.model_pick = Some(pick);
        }
    }

    fn current_pick(&self) -> ModelPick {
        self.chat_pick()
            .cloned()
            .unwrap_or_else(|| ModelPick::global(&self.settings, &self.env, &self.models))
    }

    pub(super) fn set_chat_pick(&mut self, pick: Option<ModelPick>, cx: &mut Context<Self>) {
        if pick
            .as_ref()
            .is_some_and(|p| p.connection == Connection::Local)
        {
            self.settings.local_enabled = true;
        }
        // A selection gives even an unsent draft its own stable tab and storage ID.
        if pick.is_some() {
            self.ensure_composer_chat(Utc::now().timestamp_millis());
        }
        let Some(chat) = self.active_chat_mut() else {
            return;
        };
        chat.model_pick = pick;
        chat.invalidate_prediction();
        self.persist();
        self.cancel_prediction();
        self.on_usage_scope_changed();
        self.ensure_chat_catalog(cx);
        cx.notify();
    }

    pub(super) fn choose_chat_model(
        &mut self,
        connection: Connection,
        model: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let mut pick = self.current_pick();
        if pick.connection != connection
            || (connection == Connection::Local
                && pick.local_runtime != self.settings.local_runtime)
        {
            pick.model = connection.saved_model(&self.settings, &self.env).to_owned();
            pick.connection = connection;
            pick.local_runtime = self.settings.local_runtime;
        }
        if let Some(model) = model {
            pick.model = model;
        }
        self.set_chat_pick(Some(pick), cx);
    }

    pub(super) fn set_chat_effort(&mut self, value: &str, cx: &mut Context<Self>) {
        let mut pick = self.current_pick();
        value.clone_into(&mut pick.effort);
        self.set_chat_pick(Some(pick), cx);
    }

    pub(super) fn open_chat_models(&mut self, cx: &mut Context<Self>) {
        self.open_model_modal(cx);
    }

    pub fn workspace_reported_tokens(&self) -> Option<u64> {
        let mut total = 0u64;
        let mut any = false;
        for chat in &self.chats {
            if let Some(t) = chat.session_usage().reported_tokens {
                total = total.saturating_add(t);
                any = true;
            }
        }
        any.then_some(total)
    }

    pub fn active_provider_summary(&self) -> String {
        let selection = self.model_selection();
        let model = selection.model;
        let mode_label = match selection.mode {
            _ if selection.subq => "SubQ".to_string(),
            crate::models::ProviderMode::Local => selection.local_runtime.label().to_string(),
            crate::models::ProviderMode::ChatGpt => {
                let label = self.settings.language.chatgpt_mode();
                if let Some(email) = self
                    .settings
                    .chatgpt_auth
                    .email
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                {
                    format!("{label} ({email})")
                } else {
                    label.to_string()
                }
            }
            crate::models::ProviderMode::ApiKey => self.api_label(selection.base_url),
        };
        format!("{mode_label} · {model}")
    }

    pub fn effective_provider_mode(&self) -> crate::models::ProviderMode {
        self.settings.effective_provider_mode(&self.env)
    }

    pub fn effective_default_model(&self) -> &str {
        crate::provider::default_model(&self.env, &self.settings, &self.models)
    }

    pub fn effective_model(&self) -> &str {
        self.model_selection().model
    }

    pub fn effective_reasoning_effort(&self) -> String {
        self.model_selection().effort.to_owned()
    }

    pub fn effective_context_window(&self) -> Option<u64> {
        self.model_selection()
            .metadata(self.chat_models())
            .and_then(|m| m.context_window)
            .filter(|&window| window > 0)
    }

    /// Estimates the baseline system prompt + `<session_context>` + exposed wire
    /// tool schema tokens that will be sent on turn 1. Cached by a lightweight
    /// fingerprint so normal GPUI frames do zero formatting or JSON serialization.
    pub(super) fn estimate_baseline_system_tokens(
        &mut self,
        skill: Option<SkillId>,
    ) -> super::context_inspector::Baseline {
        use std::hash::{Hash, Hasher};

        let protocol = self.model_selection().protocol;
        let mcp_snapshot = self.mcp_manager.status_snapshot();
        let project = self.project_root(self.active_id.as_deref());

        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.settings.system_prompt.hash(&mut hasher);
        self.env.default_system_prompt.hash(&mut hasher);
        std::mem::discriminant(&skill).hash(&mut hasher);
        if let Some(s) = skill {
            std::mem::discriminant(&s).hash(&mut hasher);
        }
        self.settings.harness_enabled.hash(&mut hasher);
        let auto_approve = self.chat_auto_approve(self.active_id.as_deref());
        auto_approve.hash(&mut hasher);
        project.hash(&mut hasher);
        if project.is_none() {
            self.permission_engine.roots().hash(&mut hasher);
        }
        std::mem::discriminant(&protocol).hash(&mut hasher);
        mcp_snapshot.config_exists.hash(&mut hasher);
        mcp_snapshot.config_error.is_some().hash(&mut hasher);
        for srv in &mcp_snapshot.servers {
            srv.name.hash(&mut hasher);
            srv.enabled.hash(&mut hasher);
            std::mem::discriminant(&srv.lifecycle).hash(&mut hasher);
            if let crate::harness::McpServerLifecycle::ToolsVerified { tools } = &srv.lifecycle {
                tools.len().hash(&mut hasher);
                for t in tools {
                    t.wire_name.hash(&mut hasher);
                }
            }
            srv.instructions.as_deref().map(str::len).hash(&mut hasher);
        }
        let fingerprint = hasher.finish();

        if let Some((cached_fp, tokens)) = self.baseline_context_estimate
            && cached_fp == fingerprint
        {
            return tokens;
        }

        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let mut system_chars = crate::skills::compose_system_prompt(
            &self.settings.system_prompt,
            &self.env.default_system_prompt,
            skill,
            &today,
        )
        .chars()
        .count();

        let permissions = self.chat_permissions(self.active_id.as_deref());
        let roots = permissions.roots();
        let harness_tools = self.tool_schemas_for_protocol(protocol);
        let manifest = crate::harness::SessionCapabilityManifest::from_runtime(
            harness_tools.as_deref(),
            self.settings.harness_enabled,
            auto_approve,
            roots,
            mcp_snapshot,
        );
        system_chars += manifest.render_prompt_block().chars().count();
        if harness_tools.is_some() {
            system_chars += super::completion::TOOL_GUIDANCE.chars().count();
        }
        let tokens =
            super::context_inspector::Baseline::new(system_chars, skill, harness_tools.as_deref());
        self.baseline_context_estimate = Some((fingerprint, tokens));
        tokens
    }

    pub fn estimate_chat_tokens(&mut self) -> usize {
        let active_skill = self
            .active_id
            .as_deref()
            .and_then(|id| self.chats.iter().find(|c| c.id == id))
            .and_then(|c| c.skill)
            .or(self.pending_skill);
        let baseline = self.estimate_baseline_system_tokens(active_skill).total();

        let Some(id) = self.active_id.as_ref() else {
            return baseline;
        };
        let Some(slot) = self.chats.iter().position(|chat| &chat.id == id) else {
            return baseline;
        };
        let chat = &self.chats[slot];
        let estimate = |skip: Option<&str>, replace: Option<&str>| {
            if let Some(filter) = self.inspector.filters.get(id) {
                return baseline
                    + super::context_inspector::history_tokens(
                        chat,
                        filter,
                        skip,
                        replace,
                        &self.turn_on_demand_contexts,
                    );
            }
            let (tokens, measured) = context_tokens(chat, skip, replace);
            if measured {
                tokens
            } else {
                tokens.saturating_add(baseline)
            }
        };
        // Stream deltas change the revision every batch but not the request prefix.
        if let Some(run) = self.active_generation()
            && !run.in_tools
            && let Some(assistant) = run.assistant_id.as_deref()
        {
            let base = run
                .context_base
                .get_or_init(|| estimate(Some(assistant), run.replace_id.as_deref()));
            return base.saturating_add(estimate_tokens(run.chars));
        }
        if let Some((rev, index, cached_baseline, tokens)) = self.context_estimate
            && rev == self.chats_rev
            && index == slot
            && cached_baseline == baseline
        {
            return tokens;
        }
        let tokens = estimate(None, None);
        self.context_estimate = Some((self.chats_rev, slot, baseline, tokens));
        tokens
    }

    pub fn context_breakdown(&mut self) -> ContextBreakdown {
        let active_skill = self
            .active_id
            .as_deref()
            .and_then(|id| self.chats.iter().find(|c| c.id == id))
            .and_then(|c| c.skill)
            .or(self.pending_skill);
        let baseline = self.estimate_baseline_system_tokens(active_skill).total();
        let total = self.estimate_chat_tokens();
        let limit = self.effective_context_window();
        let (instructions_and_tools, conversation) = split_context_tokens(total, baseline);
        ContextBreakdown {
            total,
            instructions_and_tools,
            conversation,
            limit,
        }
    }

    pub fn show_toast(
        &mut self,
        message: impl Into<String>,
        action: Option<ToastAction>,
        cx: &mut Context<Self>,
    ) {
        let duration_ms = if action.is_some() { 6_000 } else { 4_200 };
        self.toast = Some(ToastState::new(
            message.into(),
            action,
            Instant::now(),
            duration_ms,
        ));
        cx.notify();
    }

    fn reset_model_selection(&mut self) {
        self.models.clear();
        self.settings.model.clear();
    }

    pub(super) fn api_label(&self, base: &str) -> String {
        let base = if base.trim().is_empty() {
            self.env.api_base_url.trim()
        } else {
            base.trim()
        };
        if let Some(provider) = crate::providers::registry::resolve(base) {
            return provider.label.to_owned();
        }
        reqwest::Url::parse(base)
            .ok()
            .and_then(|url| {
                let host = url.host_str()?;
                Some(match url.port() {
                    Some(port) => format!("{host}:{port}"),
                    None => host.to_owned(),
                })
            })
            .unwrap_or_else(|| self.settings.language.api_key_mode().to_owned())
    }

    pub(super) fn current_provider(&self) -> Connection {
        Connection::current(&self.settings, &self.env)
    }

    pub(super) fn provider_choices(&self) -> Vec<(Connection, String)> {
        use crate::models::ProviderMode;
        let settings = &self.settings;
        let mode = self.effective_provider_mode();
        let mut choices = Vec::with_capacity(settings.api_profiles.len() + 3);
        if mode == ProviderMode::ChatGpt || settings.chatgpt_auth.is_signed_in() {
            choices.push((
                Connection::ChatGpt,
                settings.language.chatgpt_mode().to_owned(),
            ));
        }
        if mode == ProviderMode::ApiKey
            || !settings.api_base_url.trim().is_empty()
            || !settings.api_key.trim().is_empty()
            || !self.env.api_key.trim().is_empty()
            || crate::models::is_loopback_provider(&self.env.api_base_url)
        {
            choices.push((
                Connection::Api(settings.api_profile_id.clone()),
                self.api_label(&settings.api_base_url),
            ));
        }
        for profile in &settings.api_profiles {
            choices.push((
                Connection::Api(profile.id.clone()),
                self.api_label(&profile.base_url),
            ));
        }
        // Distinguish multiple accounts at the same service without exposing keys.
        for i in 0..choices.len() {
            if choices
                .iter()
                .enumerate()
                .any(|(j, (_, name))| i != j && *name == choices[i].1)
            {
                let name = choices[i].1.clone();
                for (connection, label) in &mut choices {
                    if *label == name
                        && let Connection::Api(id) = connection
                    {
                        label.push_str(" · ");
                        label.extend(id.chars().take(6));
                    }
                }
            }
        }
        choices.push((Connection::Local, settings.local_runtime.label().to_owned()));
        choices
    }

    pub fn set_provider_mode(&mut self, mode: crate::models::ProviderMode, cx: &mut Context<Self>) {
        use crate::models::ProviderMode;
        let connection = match mode {
            ProviderMode::ApiKey => Connection::Api(self.settings.api_profile_id.clone()),
            ProviderMode::Local => Connection::Local,
            ProviderMode::ChatGpt => Connection::ChatGpt,
        };
        self.choose_provider(&connection, cx);
    }

    pub(super) fn choose_provider(&mut self, connection: &Connection, cx: &mut Context<Self>) {
        let previous = self.current_provider();
        if &previous == connection && self.settings.provider_mode.is_some() {
            return;
        }
        if !connection.activate(&mut self.settings, &self.env) {
            return;
        }
        self.catalog_requests.remove(connection);
        self.catalog_requests.remove(&previous);
        if previous == Connection::Local {
            self.local_loading = false;
        }
        if self.chatgpt_signing_in() && connection != &Connection::ChatGpt {
            self.cancel_chatgpt_sign_in(cx);
        }
        if matches!(connection, Connection::Api(_)) {
            self.api_base_url_input
                .update(cx, |ti, cx| ti.set_value(&self.settings.api_base_url, cx));
            self.api_key_input
                .update(cx, |ti, cx| ti.set_value(&self.settings.api_key, cx));
        }
        let retained = match &previous {
            Connection::Api(id) => {
                id == &self.settings.api_profile_id
                    || self.settings.api_profiles.iter().any(|p| &p.id == id)
            }
            Connection::ChatGpt => self.settings.chatgpt_auth.is_signed_in(),
            Connection::Local => true,
        };
        if retained && !self.models.is_empty() {
            self.inactive_catalogs
                .insert(previous, std::mem::take(&mut self.models));
        }
        self.models = self
            .inactive_catalogs
            .remove(connection)
            .unwrap_or_default();
        self.model_dropdown_open = false;
        self.settings_ui.cancel_reset();
        self.settings_ui
            .trigger_provider_body(Instant::now(), self.settings.motion);
        self.chatgpt_sign_in_error = None;
        self.on_usage_scope_changed();
        self.cancel_prediction();
        self.persist();
        self.refresh_models(cx);
        self.ensure_chat_catalog(cx);
        cx.notify();
    }

    pub fn apply_provider_preset(&mut self, base_url: &str, cx: &mut Context<Self>) {
        let connection = Connection::preset(&mut self.settings, &self.env, base_url);
        self.choose_provider(&connection, cx);
    }

    pub(super) fn add_api_profile(&mut self, cx: &mut Context<Self>) {
        self.apply_provider_preset("", cx);
    }

    pub(super) fn activate_api_profile(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(profile) = self.settings.api_profiles.get(index) {
            self.choose_provider(&Connection::Api(profile.id.clone()), cx);
        }
    }

    pub(super) fn remove_api_profile(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.settings.api_profiles.len() {
            let profile = self.settings.api_profiles.remove(index);
            let connection = Connection::Api(profile.id);
            self.catalog_requests.remove(&connection);
            self.inactive_catalogs.remove(&connection);
            self.on_usage_scope_changed();
            self.settings_ui.cancel_reset();
            self.persist();
            cx.notify();
        }
    }

    pub fn chatgpt_signing_in(&self) -> bool {
        self.chatgpt_sign_in_cancel.is_some()
    }

    pub fn cancel_chatgpt_sign_in(&mut self, cx: &mut Context<Self>) {
        if let Some(flag) = self.chatgpt_sign_in_cancel.take() {
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.chatgpt_sign_in_url = None;
        cx.notify();
    }

    pub fn reopen_chatgpt_sign_in_browser(&self, cx: &mut Context<Self>) {
        if let Some(url) = self.chatgpt_sign_in_url.as_deref() {
            crate::theme::open_external_url(url, cx);
        }
    }

    pub fn start_chatgpt_sign_in(&mut self, cx: &mut Context<Self>) {
        if self.settings.secrets_unavailable {
            let msg = self.settings.language.credentials_unavailable();
            self.show_toast(msg, None, cx);
            return;
        }
        if let Some(flag) = self.chatgpt_sign_in_cancel.take() {
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.chatgpt_sign_in_url = None;
        self.chatgpt_sign_in_error = None;
        self.persist();

        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.chatgpt_sign_in_cancel = Some(cancel.clone());
        let client = self.http.clone();
        let rt = self.rt.clone();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let (url_tx, url_rx) = flume::bounded::<
                Result<String, crate::providers::auth::chatgpt::ChatGptAuthError>,
            >(1);
            let (done_tx, done_rx) = flume::bounded::<
                Result<
                    crate::providers::auth::chatgpt::ChatGptAuth,
                    crate::providers::auth::chatgpt::ChatGptAuthError,
                >,
            >(1);
            let cancel_worker = cancel.clone();
            rt.spawn(async move {
                let pending = match crate::providers::auth::chatgpt::PendingSignIn::start(
                    crate::providers::auth::chatgpt::OAuthEndpoints::default(),
                )
                .await
                {
                    Ok(p) => p,
                    Err(e) => {
                        let _ = url_tx.send(Err(e));
                        return;
                    }
                };
                let _ = url_tx.send(Ok(pending.authorize_url.clone()));
                let res = pending.wait_and_exchange(&client, cancel_worker).await;
                let _ = done_tx.send(res);
            });

            match url_rx.recv_async().await {
                Ok(Ok(url)) => {
                    let still_active = this
                        .update(cx, |this, cx| {
                            if !this
                                .chatgpt_sign_in_cancel
                                .as_ref()
                                .is_some_and(|c| Arc::ptr_eq(c, &cancel))
                            {
                                return false;
                            }
                            this.chatgpt_sign_in_url = Some(url.clone());
                            crate::theme::open_external_url(&url, cx);
                            cx.notify();
                            true
                        })
                        .unwrap_or(false);
                    if !still_active {
                        return;
                    }
                }
                Ok(Err(err)) => {
                    let _ = this.update(cx, |this, cx| {
                        if this
                            .chatgpt_sign_in_cancel
                            .as_ref()
                            .is_some_and(|c| Arc::ptr_eq(c, &cancel))
                        {
                            this.chatgpt_sign_in_cancel = None;
                            this.chatgpt_sign_in_url = None;
                            this.chatgpt_sign_in_error = Some(err.to_string());
                            cx.notify();
                        }
                    });
                    return;
                }
                Err(_) => return,
            }

            if let Ok(result) = done_rx.recv_async().await {
                let _ = this.update(cx, |this, cx| {
                    if !this
                        .chatgpt_sign_in_cancel
                        .as_ref()
                        .is_some_and(|c| Arc::ptr_eq(c, &cancel))
                    {
                        return;
                    }
                    this.chatgpt_sign_in_cancel = None;
                    this.chatgpt_sign_in_url = None;
                    match result {
                        Ok(auth) => {
                            Connection::ChatGpt.activate(&mut this.settings, &this.env);
                            this.models.clear();
                            this.inactive_catalogs.remove(&Connection::ChatGpt);
                            crate::provider::sign_in_chatgpt(&mut this.settings, auth);
                            this.on_usage_scope_changed();
                            this.chatgpt_sign_in_error = None;
                            this.cancel_prediction();
                            this.persist();
                            let msg = this.settings.language.chatgpt_toast_signed_in();
                            this.show_toast(msg, None, cx);
                            this.refresh_models(cx);
                        }
                        Err(crate::providers::auth::chatgpt::ChatGptAuthError::Cancelled) => {}
                        Err(err) => {
                            this.chatgpt_sign_in_error = Some(err.to_string());
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn sign_out_chatgpt(&mut self, cx: &mut Context<Self>) {
        if let Some(flag) = self.chatgpt_sign_in_cancel.take() {
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.chatgpt_sign_in_url = None;
        self.chatgpt_sign_in_error = None;
        let previous_mode = self.effective_provider_mode();
        let old_scope = crate::usage::Scope::for_selection(
            crate::models::ProviderMode::ChatGpt,
            "",
            "",
            Some(&self.settings.chatgpt_auth),
        );
        self.settings.chatgpt_auth.clear();
        self.catalog_requests.remove(&Connection::ChatGpt);
        self.inactive_catalogs.remove(&Connection::ChatGpt);
        if let Some(scope) = old_scope {
            self.usage_cache.remove(&scope);
            self.persist_usage_cache();
        }
        self.on_usage_scope_changed();
        if previous_mode == crate::models::ProviderMode::ChatGpt {
            self.reset_model_selection();
            self.fallback_default_provider_mode(cx);
        } else if previous_mode != self.effective_provider_mode() {
            self.reset_model_selection();
        }
        self.cancel_prediction();
        self.persist();
        let msg = self.settings.language.chatgpt_toast_signed_out();
        self.show_toast(msg, None, cx);
        if self.effective_provider_mode() != crate::models::ProviderMode::ChatGpt {
            self.refresh_models(cx);
        }
        cx.notify();
    }

    pub(super) fn apply_refreshed_chatgpt_auth(
        &mut self,
        auth: crate::providers::auth::chatgpt::ChatGptAuth,
    ) {
        if self.settings.chatgpt_auth.is_signed_in() && !self.settings.secrets_unavailable {
            self.settings.chatgpt_auth = auth;
            self.persist();
        }
    }

    pub(super) fn http_for_url(&self, base_url: &str) -> reqwest::Client {
        if crate::models::is_loopback_provider(base_url) {
            self.local_http.clone()
        } else {
            self.http.clone()
        }
    }

    pub(super) fn local_status(&self) -> Option<&'static str> {
        use crate::local::Runtime;
        let text = self.settings.language;
        let global = self.effective_provider_mode() == crate::models::ProviderMode::Local;
        if !global && self.model_selection().mode != crate::models::ProviderMode::Local {
            return None;
        }
        if self.local_loading {
            return Some(text.local_checking());
        }
        if self.local_offline {
            return Some(match self.settings.local_runtime {
                Runtime::Ollama => text.local_ollama_offline(),
                Runtime::LlamaCpp => text.local_llama_offline(),
            });
        }
        let empty = if global {
            self.models.is_empty()
        } else {
            self.chat_models().is_empty()
        };
        empty.then(|| text.local_empty())
    }

    // Ollama reports the allocated window only after a cold model has loaded.
    pub(super) fn refresh_local_context(&mut self, route: &Route, cx: &mut Context<Self>) {
        let runtime = self.settings.local_runtime;
        if route.base_url != runtime.base_url() || !route.api_key.is_empty() || self.local_loading {
            return;
        }
        let global = Connection::Local.is_current(&self.settings, &self.env);
        let models = if global {
            Some(&self.models)
        } else {
            self.inactive_catalogs.get(&Connection::Local)
        };
        let Some(mut models) = models.filter(|m| !m.is_empty()).cloned() else {
            return;
        };
        let revision = self.model_refresh;
        let client = self.local_http.clone();
        let rt = self.rt.clone();
        cx.spawn(async move |this, cx| {
            let (tx, rx) = flume::bounded(1);
            rt.spawn(async move {
                runtime.update_context(&client, &mut models).await;
                let _ = tx.send(models);
            });
            if let Ok(models) = rx.recv_async().await {
                let _ = this.update(cx, |this, cx| {
                    if this.model_refresh == revision && !this.local_loading {
                        if global {
                            this.models = models;
                        } else {
                            this.inactive_catalogs.insert(Connection::Local, models);
                        }
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn ensure_chat_catalog(&mut self, cx: &mut Context<Self>) {
        if let Some(pick) = self.chat_pick()
            && !pick.connection.is_current(&self.settings, &self.env)
            && !self.inactive_catalogs.contains_key(&pick.connection)
            && !self.catalog_requests.contains_key(&pick.connection)
        {
            self.refresh_catalog(pick.connection.clone(), cx);
        }
    }

    pub fn refresh_models(&mut self, cx: &mut Context<Self>) {
        self.refresh_catalog(self.current_provider(), cx);
    }

    fn accept_catalog(
        &mut self,
        connection: &Connection,
        token: &Arc<()>,
        revision: Option<u64>,
    ) -> bool {
        if !self
            .catalog_requests
            .get(connection)
            .is_some_and(|request| Arc::ptr_eq(request, token))
        {
            return false;
        }
        self.catalog_requests.remove(connection);
        revision.is_none_or(|rev| rev == self.model_refresh)
    }

    pub(super) fn refresh_catalog(&mut self, connection: Connection, cx: &mut Context<Self>) {
        let global = connection.is_current(&self.settings, &self.env);
        let refresh = global.then(|| {
            self.model_refresh = self.model_refresh.wrapping_add(1);
            self.model_refresh
        });
        let pick = ModelPick {
            connection: connection.clone(),
            model: String::new(),
            effort: String::new(),
            local_runtime: self.settings.local_runtime,
        };
        let selection = Selection::new(&self.env, &self.settings, &[], Some(&pick));
        if selection.base_url.is_empty() {
            return;
        }
        let token = Arc::new(());
        self.catalog_requests
            .insert(connection.clone(), token.clone());
        let (base_url, api_key, default_model, protocol, chatgpt_auth) = match selection.mode {
            crate::models::ProviderMode::Local => {
                let runtime = self.settings.local_runtime;
                let client = self.local_http.clone();
                self.local_loading = true;
                self.local_offline = false;
                if global {
                    self.models.clear();
                }
                let rt = self.rt.clone();
                cx.spawn(async move |this, cx| {
                    let (tx, rx) = flume::bounded(1);
                    rt.spawn(async move {
                        let _ = tx.send(runtime.discover(&client).await);
                    });
                    if let Ok(result) = rx.recv_async().await {
                        let _ = this.update(cx, |this, cx| {
                            if !this.accept_catalog(&connection, &token, refresh) {
                                return;
                            }
                            this.local_loading = false;
                            this.local_offline = result.is_err();
                            if !global {
                                this.inactive_catalogs
                                    .insert(connection, result.unwrap_or_default());
                                cx.notify();
                                return;
                            }
                            this.models = result.unwrap_or_default();
                            if let Some(first) = this.models.first()
                                && !this.models.iter().any(|m| m.id == this.settings.model)
                            {
                                this.settings.model = first.id.clone();
                                this.settings.local_model = first.id.clone();
                                this.persist();
                            }
                            cx.notify();
                        });
                    }
                })
                .detach();
                return;
            }
            crate::models::ProviderMode::ChatGpt => (
                crate::providers::auth::chatgpt::CHATGPT_API_BASE_URL.to_string(),
                self.settings.chatgpt_auth.access_token.trim().to_string(),
                crate::providers::auth::chatgpt::DEFAULT_CHATGPT_MODEL.to_string(),
                crate::provider::ApiProtocol::OpenAiResponses,
                self.settings
                    .chatgpt_auth
                    .is_signed_in()
                    .then(|| self.settings.chatgpt_auth.clone()),
            ),
            crate::models::ProviderMode::ApiKey => (
                selection.base_url.to_owned(),
                selection.api_key(&self.env, &self.settings).to_owned(),
                selection.model.to_owned(),
                selection.protocol,
                None,
            ),
        };
        let client = self.http_for_url(&base_url);
        let rt = self.rt.clone();

        cx.spawn(async move |this, cx| {
            let (tx, rx) = flume::bounded(1);
            rt.spawn(async move {
                let mut token = api_key;
                let mut refreshed_auth = None;
                if protocol == crate::provider::ApiProtocol::OpenAiResponses
                    && let Some(auth) = chatgpt_auth.as_ref()
                    && let Ok(Some(updated)) = crate::providers::auth::chatgpt::ensure_fresh_auth(
                        &client,
                        &crate::providers::auth::chatgpt::OAuthEndpoints::default(),
                        auth,
                    )
                    .await
                {
                    token = updated.access_token.clone();
                    refreshed_auth = Some(updated);
                }
                let list = fetch_models(&client, &base_url, &token, &default_model, protocol).await;
                let _ = tx.send((list, refreshed_auth));
            });
            if let Ok((models, refreshed_auth)) = rx.recv_async().await {
                let _ = this.update(cx, |this, cx| {
                    if !this.accept_catalog(&connection, &token, refresh) {
                        return;
                    }
                    if let Some(auth) = refreshed_auth {
                        this.apply_refreshed_chatgpt_auth(auth);
                    }
                    // Surface the configured SubQ Savant provider as a picker
                    // option alongside the primary provider's catalog, so it is
                    // selectable in Settings ("all models" list). Selecting it
                    // routes requests through api.subq.ai.
                    let mut models = models;
                    let subq_model = this.env.effective_subq_model();
                    if this.env.subq_enabled() && !subq_model.is_empty() {
                        models.retain(|m| m.id != subq_model);
                        models.push(crate::catalog::model(
                            this.env.effective_subq_base_url(),
                            crate::provider::ApiProtocol::ChatCompletions,
                            subq_model,
                            &serde_json::Value::Null,
                        ));
                    }
                    if global {
                        this.models = models;
                    } else {
                        this.inactive_catalogs.insert(connection, models);
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        self.retarget_theme();
        let next = self.theme_mode.quick_toggle(self.system_dark);
        self.theme_mode = if next == ThemeMode::Dark && self.last_dark_theme.is_dark_preset() {
            self.last_dark_theme
        } else {
            next
        };
        self.persist();
        cx.notify();
    }

    /// Explicit theme selection (settings control, intro wizard). Crossfades
    /// from the currently resolved look.
    pub fn set_theme_mode(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        let dark_changed = mode.is_dark_preset() && self.last_dark_theme != mode;
        if mode.is_dark_preset() {
            self.last_dark_theme = mode;
        }
        if self.theme_mode == mode {
            if dark_changed {
                self.persist();
            }
            return;
        }
        if self.theme_look() != mode.resolve(self.system_dark) {
            self.retarget_theme();
        }
        self.theme_mode = mode;
        self.persist();
        cx.notify();
    }

    /// "Send on Enter" setting: when off, bare Enter inserts a newline and
    /// only Ctrl+Enter sends.
    pub fn set_send_on_enter(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.send_on_enter = on;
        self.composer_input
            .update(cx, |ti, _| ti.set_submit_on_enter(on));
        self.schedule_persist();
        cx.notify();
    }

    pub(super) fn set_contrast(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.settings.contrast == on {
            return;
        }
        self.retarget_theme();
        self.settings.contrast = on;
        self.persist();
        cx.notify();
    }

    pub(super) fn set_language(&mut self, language: Language, cx: &mut Context<Self>) {
        if self.settings.language == language {
            return;
        }
        self.settings.language = language;
        self.settings_ui.invalidate_layout_caches();
        self.update_language_placeholders(cx);
        self.sync_tray_menu();
        self.persist();
        cx.notify();
    }

    fn update_language_placeholders(&self, cx: &mut Context<Self>) {
        let language = self.settings.language;
        for (input, placeholder) in [
            (&self.composer_input, language.message_placeholder()),
            (&self.greeting_input, language.greeting_placeholder()),
            (&self.search_input, language.search_chats_placeholder()),
            (&self.thread_find_input, language.find_placeholder()),
            (&self.rename_input, language.rename_placeholder()),
            (
                &self.book_search_input,
                language.book_index_search_placeholder(),
            ),
            (
                &self.settings_search_input,
                language.settings_search_placeholder(),
            ),
            (&self.command_palette_input, language.palette_placeholder()),
            (
                &self.model_modal_input,
                language.model_modal_search_placeholder(),
            ),
            (
                &self.system_prompt_input,
                language.system_prompt_placeholder(),
            ),
            (&self.api_key_input, language.api_key_placeholder()),
        ] {
            input.update(cx, |input, _| input.placeholder = placeholder.to_owned());
        }
        if self.env.web_search.searxng_endpoint.is_empty() {
            self.searxng_endpoint_input.update(cx, |input, _| {
                input.placeholder = language.searxng_placeholder().to_owned();
            });
        }
    }

    pub fn reset_settings(&mut self, cx: &mut Context<Self>) {
        let previous_language = self.settings.language;
        let previous_harness_enabled = self.settings.harness_enabled;
        let previous_temp = self.settings.temperature as f32;
        if self.settings.contrast != Settings::default().contrast {
            self.retarget_theme();
        }
        let api_key = self.settings.api_key.clone();
        let api_base = self.settings.api_base_url.clone();
        let provider_mode = self.settings.provider_mode;
        let local_runtime = self.settings.local_runtime;
        let local_model = self.settings.local_model.clone();
        let local_active = self.effective_provider_mode() == crate::models::ProviderMode::Local;
        let restored_model = if local_active {
            if !local_model.trim().is_empty() {
                local_model.clone()
            } else {
                self.models
                    .first()
                    .map(|m| m.id.clone())
                    .unwrap_or_default()
            }
        } else {
            String::new()
        };
        let chatgpt_host_id = self.settings.chatgpt_host_id.clone();
        let chatgpt_auth = self.settings.chatgpt_auth.clone();
        self.settings = Settings {
            project_roots: std::mem::take(&mut self.settings.project_roots),
            model: restored_model,
            provider_mode,
            local_enabled: self.settings.local_enabled,
            local_runtime,
            local_model,
            chatgpt_host_id,
            chatgpt_auth,
            api_profile_id: std::mem::take(&mut self.settings.api_profile_id),
            api_profiles: std::mem::take(&mut self.settings.api_profiles),
            api_model: std::mem::take(&mut self.settings.api_model),
            chatgpt_model: std::mem::take(&mut self.settings.chatgpt_model),
            api_origin: self.settings.api_origin.clone(),
            secrets_unavailable: self.settings.secrets_unavailable,
            api_key,
            api_base_url: api_base,
            motion: self.settings.motion,
            ..Settings::default()
        };
        self.composer_input.update(cx, |ti, _| {
            ti.set_submit_on_enter(self.settings.send_on_enter)
        });
        self.sync_predictions();
        self.settings_ui.recording_quick_hotkey = false;
        self.settings_ui.quick_hotkey_record_hint = None;
        self.sync_quick_overlay_hotkey();
        let now = Instant::now();
        let prev_motion = self.settings.motion;
        self.apply_motion(MotionMode::default(), cx);
        if previous_language != self.settings.language {
            self.settings_ui.invalidate_layout_caches();
            self.update_language_placeholders(cx);
        }
        self.greeting_input.update(cx, |ti, cx| ti.clear(cx));
        self.system_prompt_input.update(cx, |ti, cx| ti.clear(cx));
        self.searxng_endpoint_input
            .update(cx, |ti, cx| ti.clear(cx));
        self.permission_engine.clear_session_rules();
        self.approvals = Default::default();
        self.sync_engine_from_settings();
        if previous_harness_enabled != self.settings.harness_enabled {
            self.reload_mcp_servers(cx);
        }
        if prev_motion.animated() {
            self.settings_ui.start_temp_glide(
                previous_temp,
                self.settings.temperature as f32,
                now,
                self.settings.motion,
            );
            self.settings_ui
                .trigger_value_pulse("model:temp", now, self.settings.motion);
        }
        self.settings_ui.cancel_reset();
        self.persist();
        let msg = self.settings.language.toast_settings_reset();
        self.show_toast(msg, None, cx);
    }

    pub fn export_active_markdown(&mut self, cx: &mut Context<Self>) {
        let Some(chat) = self
            .active_id
            .as_ref()
            .and_then(|id| self.chats.iter().find(|chat| &chat.id == id))
            .cloned()
        else {
            self.show_toast(self.settings.language.toast_no_export(), None, cx);
            return;
        };
        let name =
            crate::code_file::sanitize_filename(&chat.title).unwrap_or_else(|| "utter-chat".into());
        self.save_export(
            format!("{name}.md"),
            ("Markdown", "md"),
            move |path| {
                crate::storage::atomic_write(path, export_conversation_markdown(&chat).as_bytes())
            },
            Language::toast_exported_markdown,
            cx,
        );
    }

    pub fn export_all_chats(&mut self, cx: &mut Context<Self>) {
        if self.chats.is_empty() {
            self.show_toast(self.settings.language.toast_no_export(), None, cx);
            return;
        }
        let chats = self.chats.clone();
        self.save_export(
            "utter-chats.json".into(),
            ("JSON", "json"),
            move |path| export_all_json(path, &chats),
            Language::toast_exported_all,
            cx,
        );
    }

    fn save_export(
        &self,
        filename: String,
        (format, extension): (&'static str, &'static str),
        write: impl FnOnce(&std::path::Path) -> anyhow::Result<()> + Send + 'static,
        success: fn(Language) -> &'static str,
        cx: &mut Context<Self>,
    ) {
        let rt = self.rt.clone();
        cx.spawn(async move |this, cx| {
            let Some(handle) = rfd::AsyncFileDialog::new()
                .set_file_name(filename)
                .add_filter(format, &[extension])
                .save_file()
                .await
            else {
                return;
            };
            let mut path = handle.path().to_path_buf();
            let result = rt
                .spawn_blocking(move || -> anyhow::Result<PathBuf> {
                    write(&path)?;
                    path.pop();
                    Ok(path)
                })
                .await
                .map_err(anyhow::Error::from)
                .and_then(|r| r);
            let _ = this.update(cx, |this, cx| match result {
                Ok(folder) => this.show_toast(
                    success(this.settings.language),
                    Some(ToastAction::OpenFolder(folder)),
                    cx,
                ),
                Err(error) => this.show_toast(
                    this.settings
                        .language
                        .toast_export_failed(&error.root_cause().to_string()),
                    None,
                    cx,
                ),
            });
        })
        .detach();
    }

    pub(super) fn save_code_block(
        &mut self,
        filename: String,
        content: Arc<str>,
        cx: &mut Context<Self>,
    ) {
        let rt = self.rt.clone();
        cx.spawn(async move |this, cx| {
            let Some(handle) = rfd::AsyncFileDialog::new()
                .set_file_name(filename)
                .save_file()
                .await
            else {
                return;
            };
            let path = handle.path().to_path_buf();
            let result = rt
                .spawn_blocking(move || -> anyhow::Result<(String, PathBuf)> {
                    crate::storage::atomic_write(&path, content.as_bytes())?;
                    let name = path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "file".into());
                    let folder = path.parent().unwrap_or(&path).to_path_buf();
                    Ok((name, folder))
                })
                .await
                .map_err(anyhow::Error::from)
                .and_then(|r| r);
            let _ = this.update(cx, |this, cx| match result {
                Ok((name, folder)) => {
                    let message = this.settings.language.toast_code_saved(&name);
                    this.show_toast(message, Some(ToastAction::OpenFolder(folder)), cx);
                }
                Err(error) => {
                    let message = this
                        .settings
                        .language
                        .toast_code_save_failed(&error.root_cause().to_string());
                    this.show_toast(message, None, cx);
                }
            });
        })
        .detach();
    }

    fn apply_import_list(
        &mut self,
        list: Vec<Conversation>,
        policy: ImportConflictPolicy,
        cx: &mut Context<Self>,
    ) {
        // A large backup must not block GPUI. Never replace a newer chat with
        // a version that wasn't covered by the completed backup.
        let revision = self.chats_rev;
        let snapshot = self.chats.clone();
        let backup = self
            .rt
            .spawn_blocking(move || backup_conversations_before_import(&snapshot));
        cx.spawn(async move |this, cx| {
            let result = backup.await.map_err(anyhow::Error::from).and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                if let Err(error) = result {
                    let msg = this
                        .settings
                        .language
                        .toast_import_backup_failed(&error.root_cause().to_string());
                    this.show_toast(msg, None, cx);
                } else if revision != this.chats_rev {
                    this.show_toast(this.settings.language.import_chats_changed(), None, cx);
                } else {
                    this.merge_backed_up_chats(list, policy, cx);
                }
            });
        })
        .detach();
    }

    fn merge_backed_up_chats(
        &mut self,
        list: Vec<Conversation>,
        policy: ImportConflictPolicy,
        cx: &mut Context<Self>,
    ) {
        self.cancel_prediction();
        self.stop_all_generations(cx);
        // Imported chats arrive with `auto_approve: None`, so a replacement never
        // inherits a prior permission override from its old ID.
        for chat in &list {
            if policy != ImportConflictPolicy::KeepNewer
                || !self
                    .chats
                    .iter()
                    .any(|c| c.id == chat.id && c.updated_at >= chat.updated_at)
            {
                self.inspector.forget(&chat.id);
            }
        }
        let outcome = merge_imported_conversations_with_policy(&mut self.chats, list, policy);
        if outcome.duplicate_ids > 0 {
            let msg = self.settings.language.toast_import_failed().to_string();
            self.show_toast(msg, None, cx);
            return;
        }
        self.chats_rev += 1;
        self.books_cache = None;
        self.message_list_chat = None;
        if self.active_id.is_none()
            && let Some(first_id) = self.chats.first().map(|c| c.id.clone())
        {
            self.save_current_tab_draft(cx);
            self.active_id = Some(first_id.clone());
            self.load_tab_draft(&TabDraftKey::Chat(first_id.clone()), cx);
            if !self.open_tabs.contains(&first_id) {
                self.open_tabs.push(first_id);
            }
            self.new_tab_pending = false;
        }
        if let Some(active) = self.active_id.clone() {
            self.ensure_chat_loaded(&active, cx);
            self.record_recent_chat(&active);
        }
        self.trim_markdown_cache();
        self.persist();
        let msg = self.settings.language.toast_imported_outcome(
            outcome.added,
            outcome.replaced,
            outcome.kept_local,
        );
        self.show_toast(msg, None, cx);
    }

    pub fn apply_pending_import(&mut self, replace: bool, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_import.take() else {
            return;
        };
        self.import_exit_conflicts = Some(pending.conflicts);
        self.begin_modal_close(ModalKind::Import);
        self.apply_import_list(
            pending.conversations,
            if replace {
                ImportConflictPolicy::Replace
            } else {
                ImportConflictPolicy::KeepNewer
            },
            cx,
        );
        cx.notify();
    }

    pub fn import_chats(&mut self, cx: &mut Context<Self>) {
        let rt = self.rt.clone();
        cx.spawn(async move |this, cx| {
            let Some(handle) = rfd::AsyncFileDialog::new()
                .add_filter("JSON", &["json"])
                .pick_file()
                .await
            else {
                return;
            };
            let path = handle.path().to_path_buf();
            let result = rt.spawn_blocking(move || read_import_json(&path)).await;
            let _ = this.update(cx, |this, cx| {
                let list = match result {
                    Ok(Ok(list)) => list,
                    Ok(Err(error)) => {
                        this.show_toast(
                            this.settings.language.toast_import_error(&error),
                            None,
                            cx,
                        );
                        return;
                    }
                    Err(_) => {
                        this.show_toast(this.settings.language.toast_import_failed(), None, cx);
                        return;
                    }
                };
                let conflicts = list
                    .iter()
                    .filter(|incoming| this.chats.iter().any(|existing| existing.id == incoming.id))
                    .count();
                if conflicts > 0 {
                    this.close_settings_silent(cx);
                    this.close_usage_modal_silent();
                    this.close_book_index_modal_silent(cx);
                    this.details_open = false;
                    this.pending_import = Some(PendingImport {
                        conversations: list,
                        conflicts,
                    });
                    this.import_exit_conflicts = Some(conflicts);
                    this.begin_modal_open(ModalKind::Import);
                    this.popover_opened_at = Instant::now();
                    cx.notify();
                } else {
                    this.apply_import_list(list, ImportConflictPolicy::KeepNewer, cx);
                }
            });
        })
        .detach();
    }

    pub fn pick_attachments(&mut self, cx: &mut Context<Self>) {
        if self.composer_session.batch.is_some() {
            self.show_toast(self.settings.language.attachment_busy(), None, cx);
            return;
        }
        if self.streaming() {
            self.show_toast(self.settings.language.attachment_stop_first(), None, cx);
            return;
        }
        let book_mode = self.is_book_mode();
        let (budget, _) = self.draft_budget(book_mode);
        let Some((id, cancel)) = self.composer_session.start_batch(None, budget) else {
            return;
        };
        self.star_border.set_hovered(false);
        let filter = self.settings.language.attachment_picker_filter();
        cx.spawn(async move |this, cx| {
            let picked = rfd::AsyncFileDialog::new()
                .add_filter(filter, crate::attachments::SUPPORTED_EXTENSIONS)
                .pick_files()
                .await
                .map(|handles| {
                    handles
                        .into_iter()
                        .map(|h| h.path().to_path_buf())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            if picked.is_empty() {
                let _ = this.update(cx, |this, cx| {
                    this.composer_session.accept_attachment_event(
                        id,
                        AttachmentEvent::Selected(0),
                        &mut this.pending_attachments,
                    );
                    this.composer_session.accept_attachment_event(
                        id,
                        AttachmentEvent::Settled { interrupted: false },
                        &mut this.pending_attachments,
                    );
                    cx.notify();
                });
                return;
            }
            let count = picked.len();
            let accepted = this
                .update(cx, |this, cx| {
                    let ok = matches!(
                        this.composer_session.accept_attachment_event(
                            id,
                            AttachmentEvent::Selected(count),
                            &mut this.pending_attachments,
                        ),
                        Some(AttachmentUpdate::Progress)
                    );
                    cx.notify();
                    ok
                })
                .unwrap_or(false);
            if !accepted {
                return;
            }
            Self::run_attachment_worker(
                this,
                id,
                book_mode,
                cancel,
                AttachmentSource::Paths(picked),
                cx,
            )
            .await;
        })
        .detach();
        cx.notify();
    }

    pub fn attach_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        if !paths.is_empty() {
            self.load_attachments(
                Some(paths.len()),
                || AttachmentSource::Paths(paths.to_vec()),
                cx,
            );
        }
    }

    fn load_attachments(
        &mut self,
        total: Option<usize>,
        source: impl FnOnce() -> AttachmentSource,
        cx: &mut Context<Self>,
    ) {
        if self.composer_session.batch.is_some() {
            self.show_toast(self.settings.language.attachment_busy(), None, cx);
            return;
        }
        if self.streaming() {
            self.show_toast(self.settings.language.attachment_stop_first(), None, cx);
            return;
        }
        let book_mode = self.is_book_mode();
        let (budget, _) = self.draft_budget(book_mode);
        let Some((id, cancel)) = self.composer_session.start_batch(total, budget) else {
            return;
        };
        self.star_border.set_hovered(false);
        let source = source();
        cx.spawn(async move |this, cx| {
            Self::run_attachment_worker(this, id, book_mode, cancel, source, cx).await;
        })
        .detach();
        cx.notify();
    }

    async fn run_attachment_worker(
        this: WeakEntity<Self>,
        id: AttachmentBatchId,
        book_mode: bool,
        cancel: Arc<AtomicBool>,
        source: AttachmentSource,
        cx: &mut AsyncApp,
    ) {
        let (tx, rx) = flume::bounded(1);
        // If the thread cannot start, its sender is dropped and the receiver
        // reports an interrupted batch just as it would on worker loss.
        let _worker = std::thread::Builder::new()
            .name("attachment-staging".into())
            .spawn(move || source.read(book_mode, &cancel, &tx));
        loop {
            let event = rx
                .recv_async()
                .await
                .unwrap_or(AttachmentEvent::Settled { interrupted: true });
            let loading = this.update(cx, |this, cx| {
                match this.composer_session.accept_attachment_event(
                    id,
                    event,
                    &mut this.pending_attachments,
                ) {
                    Some(AttachmentUpdate::Progress) => {
                        cx.notify();
                        true
                    }
                    Some(AttachmentUpdate::Settled {
                        failed,
                        interrupted,
                        capacity_exceeded,
                    }) => {
                        if interrupted || !failed.is_empty() {
                            let msg = this.settings.language.attachment_batch_error(
                                &failed,
                                interrupted,
                                capacity_exceeded,
                            );
                            this.show_toast(msg, None, cx);
                        }
                        cx.notify();
                        false
                    }
                    None => false,
                }
            });
            if !matches!(loading, Ok(true)) {
                break;
            }
        }
    }

    fn draft_budget(&self, book_mode: bool) -> (AttachmentBudget, bool) {
        let mut budget = AttachmentBudget::from_used(book_mode, self.composer_session.edit_chars);
        let fits = budget.account_draft(&self.pending_attachments);
        (budget, fits)
    }

    pub(super) fn attachment_capacity(&self, book_mode: bool) -> Option<String> {
        if self.pending_attachments.is_empty() && self.composer_session.batch.is_none() {
            return None;
        }
        let (mut budget, fits) = self.draft_budget(book_mode);
        let fits = fits
            && self
                .composer_session
                .batch
                .as_ref()
                .is_none_or(|batch| budget.account_draft(&batch.files));
        Some(if fits {
            self.settings.language.attachment_remaining(
                budget.remaining(),
                self.pending_attachments
                    .iter()
                    .any(|file| file.truncated == Some(true)),
            )
        } else {
            self.settings.language.attachment_mode_limit().into()
        })
    }

    fn draft_fits(&mut self, book_mode: bool, cx: &mut Context<Self>) -> bool {
        if self.pending_attachments.is_empty() || self.draft_budget(book_mode).1 {
            return true;
        }
        self.show_toast(self.settings.language.attachment_mode_limit(), None, cx);
        false
    }

    pub(super) fn has_attachment_escape(&self) -> bool {
        !self.has_blocking_modal()
            && !self.slash_palette.is_open()
            && !self.prediction_ui.is_open()
            && !self.model_dropdown_open
            && !self.theme_dropdown_open
            && !self.details_open
            && !self.thread_find_open
            && self.renaming_chat_id.is_none()
    }

    pub(super) fn attachment_progress(&self) -> Option<String> {
        let batch = self.composer_session.batch.as_ref()?;
        Some(
            self.settings
                .language
                .attachment_progress(batch.total, batch.files.len() + batch.failed.len()),
        )
    }

    pub(super) fn cancel_attachment_batch(&mut self, cx: &mut Context<Self>) {
        if self.composer_session.cancel_batch() {
            cx.notify();
        }
    }

    pub(super) fn remove_pending_attachment(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(file) = self.pending_attachments.get(index) else {
            return;
        };
        if let Some(batch) = &mut self.composer_session.batch {
            batch.budget.remove_staged(file);
        }
        self.pending_attachments.remove(index);
        cx.notify();
    }

    fn edit_target(&self) -> Option<(usize, &Message)> {
        let id = self.editing_message_id.as_deref()?;
        self.active_chat()?
            .messages
            .iter()
            .enumerate()
            .find(|(_, m)| m.role == Role::User && m.id == id)
    }

    fn execute_slash_command(&mut self, id: SlashCommandId, args: &str, cx: &mut Context<Self>) {
        match id {
            SlashCommandId::Book => {
                if args.trim().eq_ignore_ascii_case("off") && self.is_book_mode() {
                    self.exit_book_mode(cx);
                    return;
                }
                if let Some(chat) = self.active_chat_mut() {
                    chat.skill = Some(SkillId::Book);
                } else {
                    self.pending_skill = Some(SkillId::Book);
                }
                self.persist();
                let msg = self.settings.language.toast_book_activated();
                self.show_toast(msg, None, cx);
                if !args.trim().is_empty() {
                    self.submit_prompt(args.trim().to_string(), CompletionOverrides::default(), cx);
                }
            }
            SlashCommandId::Goal => self.goal_command(args, cx),
            SlashCommandId::Switch => {
                let query = args.trim();
                let lang = self.settings.language;
                if query.is_empty() {
                    self.open_chat_models(cx);
                    return;
                }
                let lower = query.to_ascii_lowercase();
                if matches!(lower.as_str(), "reset" | "off" | "default") {
                    self.set_chat_pick(None, cx);
                    let restored = self.effective_model().to_string();
                    let msg = lang.toast_switch_reset(&restored);
                    self.show_toast(msg, None, cx);
                    cx.notify();
                    return;
                }
                let models = self.chat_models();
                let matched = models
                    .iter()
                    .find(|m| m.id.eq_ignore_ascii_case(query))
                    .or_else(|| {
                        models
                            .iter()
                            .find(|m| m.id.to_ascii_lowercase().starts_with(&lower))
                    })
                    .or_else(|| {
                        models
                            .iter()
                            .find(|m| m.id.to_ascii_lowercase().contains(&lower))
                    })
                    .map(|m| m.id.clone())
                    .unwrap_or_else(|| query.to_string());
                self.choose_chat_model(self.chat_provider(), Some(matched.clone()), cx);
                let msg = lang.toast_switch_model(&matched);
                self.show_toast(msg, None, cx);
                cx.notify();
            }
            SlashCommandId::Effort => {
                let lang = self.settings.language;
                let arg = args.trim().to_ascii_lowercase();
                let next = match arg.as_str() {
                    "" => match self
                        .chat_pick()
                        .map_or(&self.settings.reasoning_effort, |p| &p.effort)
                        .trim()
                    {
                        "" => "low",
                        "low" => "medium",
                        "medium" => "high",
                        "high" => "max",
                        _ => "",
                    },
                    "auto" | "default" => "",
                    "low" | "minimal" => "low",
                    "medium" | "med" => "medium",
                    "high" => "high",
                    "max" | "xhigh" => "max",
                    _ => {
                        let msg = lang.command_effort_desc().to_string();
                        self.show_toast(msg, None, cx);
                        return;
                    }
                };
                self.set_chat_effort(next, cx);
                let label = lang.reasoning_effort_label(&self.effective_reasoning_effort());
                let msg = lang.toast_effort(label);
                self.show_toast(msg, None, cx);
                cx.notify();
            }
            SlashCommandId::Usage => {
                let arg = args.trim().to_ascii_lowercase();
                if matches!(
                    arg.as_str(),
                    "account" | "accounts" | "provider" | "providers"
                ) {
                    self.close_usage_modal_silent();
                    self.open_settings(Some(SettingsTab::Providers), cx);
                    return;
                }
                self.open_usage_modal(cx);
            }
            SlashCommandId::Compact => {
                let focus = if args.trim().is_empty() {
                    None
                } else {
                    Some(args.trim().to_string())
                };
                self.run_compact(focus, cx);
            }
            SlashCommandId::New => {
                self.new_chat(cx);
            }
            SlashCommandId::Export => {
                self.export_active_markdown(cx);
            }
            SlashCommandId::Theme => {
                let arg = args.trim().to_ascii_lowercase();
                let next = match arg.as_str() {
                    "" => {
                        // No argument: cycle through all theme modes.
                        match self.theme_mode {
                            ThemeMode::Light => ThemeMode::Paper,
                            ThemeMode::Paper => ThemeMode::Stone,
                            ThemeMode::Stone => ThemeMode::Dark,
                            ThemeMode::Dark => ThemeMode::Midnight,
                            ThemeMode::Midnight => ThemeMode::Cursor,
                            ThemeMode::Cursor => ThemeMode::Graphite,
                            ThemeMode::Graphite => ThemeMode::Espresso,
                            ThemeMode::Espresso => ThemeMode::Pine,
                            ThemeMode::Pine => ThemeMode::Arctic,
                            ThemeMode::Arctic => ThemeMode::Obsidian,
                            ThemeMode::Obsidian => ThemeMode::Auto,
                            ThemeMode::Auto => ThemeMode::Light,
                        }
                    }
                    "light" => ThemeMode::Light,
                    "paper" => ThemeMode::Paper,
                    "stone" => ThemeMode::Stone,
                    "dark" => ThemeMode::Dark,
                    "midnight" => ThemeMode::Midnight,
                    "cursor" => ThemeMode::Cursor,
                    "graphite" => ThemeMode::Graphite,
                    "espresso" => ThemeMode::Espresso,
                    "pine" => ThemeMode::Pine,
                    "arctic" => ThemeMode::Arctic,
                    "obsidian" => ThemeMode::Obsidian,
                    "auto" => ThemeMode::Auto,
                    _ => {
                        let msg = self.settings.language.command_theme_desc().to_string();
                        self.show_toast(msg, None, cx);
                        return;
                    }
                };
                let lang = self.settings.language;
                let label = match next {
                    ThemeMode::Light => lang.theme_light(),
                    ThemeMode::Paper => lang.theme_paper(),
                    ThemeMode::Stone => lang.theme_stone(),
                    ThemeMode::Dark => lang.theme_dark(),
                    ThemeMode::Midnight => lang.theme_midnight(),
                    ThemeMode::Cursor => lang.theme_cursor(),
                    ThemeMode::Graphite => lang.theme_graphite(),
                    ThemeMode::Espresso => lang.theme_espresso(),
                    ThemeMode::Pine => lang.theme_pine(),
                    ThemeMode::Arctic => lang.theme_arctic(),
                    ThemeMode::Obsidian => lang.theme_obsidian(),
                    ThemeMode::Auto => lang.theme_auto(),
                };
                self.set_theme_mode(next, cx);
                let msg = lang.toast_theme(label);
                self.show_toast(msg, None, cx);
            }
            SlashCommandId::Stats => {
                self.close_settings(cx);
                self.details_open = true;
                self.start_header_popover(PopoverExit::Details);
            }
            SlashCommandId::Settings => {
                let trimmed = args.trim();
                if trimmed.is_empty() {
                    self.open_settings(None, cx);
                } else if let Some(target) = SettingsTab::from_arg(trimmed) {
                    self.open_settings(Some(target), cx);
                } else {
                    self.settings_search_query = trimmed.to_string();
                    self.settings_search_input
                        .update(cx, |ti, cx| ti.set_value(trimmed.to_string(), cx));
                    self.open_settings(None, cx);
                    self.pending_settings_focus = false;
                    self.pending_settings_search_focus = true;
                    cx.notify();
                }
            }
            SlashCommandId::Fork => {
                let Some(id) = self.active_id.clone() else {
                    self.show_toast(self.settings.language.toast_fork_empty(), None, cx);
                    return;
                };
                let custom = (!args.trim().is_empty()).then_some(args.trim());
                self.fork_chat_latest(&id, custom, cx);
            }
            SlashCommandId::Rename => {
                let title = args.trim();
                let Some(id) = self.active_id.clone() else {
                    return;
                };
                if title.is_empty() {
                    // No title given: open the inline rename on the active chat.
                    let current = self
                        .chats
                        .iter()
                        .find(|c| c.id == id)
                        .map(|c| c.title.clone())
                        .unwrap_or_default();
                    self.start_rename(id, current, cx);
                } else {
                    if let Some(c) = self.chat_mut(&id) {
                        c.title = title.to_string();
                        c.updated_at = Utc::now().timestamp_millis();
                    }
                    self.renaming_chat_id = None;
                    self.persist();
                    cx.notify();
                }
            }
        }
    }

    pub fn exit_book_mode(&mut self, cx: &mut Context<Self>) {
        if let Some(chat) = self.active_chat_mut() {
            chat.skill = None;
        }
        self.pending_skill = None;
        self.persist();
        let msg = self.settings.language.toast_book_deactivated();
        self.show_toast(msg, None, cx);
    }

    pub fn run_compact(&mut self, focus: Option<String>, cx: &mut Context<Self>) {
        if self.streaming() {
            return;
        }
        let Some(chat_id) = self.active_id.clone() else {
            let msg = self.settings.language.toast_compact_empty();
            self.show_toast(msg, None, cx);
            return;
        };
        self.run_compact_for_chat(chat_id, focus, false, None, cx);
    }

    pub(super) fn run_auto_compact(
        &mut self,
        chat_id: String,
        route: Route,
        cx: &mut Context<Self>,
    ) {
        if self.generations.contains_key(&chat_id) {
            return;
        }
        self.run_compact_for_chat(chat_id, None, true, Some(route), cx);
    }

    fn run_compact_for_chat(
        &mut self,
        chat_id: String,
        focus: Option<String>,
        auto: bool,
        route_override: Option<Route>,
        cx: &mut Context<Self>,
    ) {
        if self.inspector.filtered(&chat_id) {
            if !auto {
                self.show_toast(self.settings.language.context_compact_blocked(), None, cx);
            }
            return;
        }
        let Some(chat) = self.chats.iter().find(|chat| chat.id == chat_id).cloned() else {
            if !auto {
                let msg = self.settings.language.toast_compact_empty();
                self.show_toast(msg, None, cx);
            }
            return;
        };
        if chat.messages.len() < 2 {
            if !auto {
                let msg = self.settings.language.toast_compact_empty();
                self.show_toast(msg, None, cx);
            }
            return;
        }
        let last_id = chat
            .messages
            .last()
            .map(|m| m.id.clone())
            .unwrap_or_default();
        if chat
            .compaction
            .as_ref()
            .is_some_and(|c| c.through_message_id == last_id)
        {
            if !auto {
                let msg = self.settings.language.toast_compact_already();
                self.show_toast(msg, None, cx);
            }
            return;
        }
        if !auto && !self.guard_local_inference(cx) {
            return;
        }

        let Route {
            model,
            api_key,
            base_url,
            protocol,
            chatgpt_auth,
            ..
        } = route_override.unwrap_or_else(|| self.route_for_chat(&chat.id));
        let client = self.http_for_url(&base_url);
        let rt = self.rt.clone();
        let chat_id = chat.id.clone();

        let stream_gen = self.begin_generation(
            &chat_id,
            AgentPhase::Thinking,
            super::generation::GenerationStatus::Compacting,
            None,
        );
        let cancel = stream_gen.clone();
        // The send button just unmounted for the stop button: unmounted
        // elements never fire `on_hover(false)`, so release the star-border
        // hover flag here or `advance_frame` keeps animating at display rate
        // forever (see docs/FRONTEND.md, "Add a control").
        if self.active_id.as_deref() == Some(&chat_id) {
            self.star_border.set_hovered(false);
            if self.settings.motion.expressive() {
                self.dna_pulse_seq = self.dna_pulse_seq.wrapping_add(1);
            }
            self.details_open = false;
        }
        cx.notify();

        let cache_key_for_compact = chat_id.clone();
        cx.spawn(async move |this, cx| {
            let (tx, rx) = flume::bounded(1);
            let focus_clone = focus.clone();
            rt.spawn(async move {
                // Build compaction messages off the GPUI UI thread without
                // embedding multi-MB book attachments or base64 image blobs.
                let outgoing = crate::compaction::build_model_messages_with_parts(
                    &chat.messages,
                    chat.compaction.as_ref(),
                    |m| crate::attachments::message_parts_for_model(m, false, m.attachments.iter()),
                    None,
                );
                if outgoing.is_empty() {
                    let _ = tx.send(Err(anyhow::anyhow!("nothing to compact")));
                    return;
                }
                let before_chars: usize = outgoing.iter().map(|m| m.content.chars().count()).sum();
                let before_tokens = estimate_tokens(before_chars);
                drop(chat);
                let wait_cancel = async {
                    while !cancel.load(Ordering::Relaxed) {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                };
                let mut effective_key = api_key;
                if protocol == crate::provider::ApiProtocol::OpenAiResponses
                    && let Some(auth) = chatgpt_auth.as_ref()
                    && let Ok(Some(updated)) = crate::providers::auth::chatgpt::ensure_fresh_auth(
                        &client,
                        &crate::providers::auth::chatgpt::OAuthEndpoints::default(),
                        auth,
                    )
                    .await
                {
                    effective_key = updated.access_token;
                }
                let res = tokio::select! {
                    r = crate::api::run_compaction_with_cache(
                        &client,
                        &base_url,
                        &effective_key,
                        &model,
                        &outgoing,
                        focus_clone.as_deref(),
                        protocol,
                        Some(&cache_key_for_compact),
                    ) => Some(r.map(|(s, u)| (s, u, before_tokens))),
                    _ = wait_cancel => None,
                };
                if let Some(r) = res {
                    let _ = tx.send(r);
                }
            });

            let received = rx.recv_async().await;
            let _ = this.update(cx, |this, cx| {
                if !this.is_current(&chat_id, &stream_gen) {
                    return;
                }
                this.generations.remove(&chat_id);
                match received {
                    Ok(Ok((summary, _usage, before_tokens))) => {
                        let Some(saved) =
                            crate::compaction::compaction_savings(before_tokens, &summary)
                        else {
                            if !auto {
                                this.show_toast(
                                    this.settings.language.toast_compact_no_savings(),
                                    None,
                                    cx,
                                );
                            }
                            return;
                        };
                        if let Some(c) = this.chat_mut(&chat_id) {
                            c.invalidate_prediction();
                            c.compaction = Some(CompactionState {
                                summary,
                                through_message_id: last_id,
                                created_at: Utc::now().timestamp_millis(),
                                saved_tokens: saved,
                                focus,
                            });
                            c.updated_at = Utc::now().timestamp_millis();
                            this.pinned_session_prefixes.remove(&chat_id);
                            crate::api::invalidate_responses_ws_session(&chat_id);
                            this.persist();
                            let msg = this.settings.language.toast_compacted(saved);
                            this.show_toast(msg, None, cx);
                        }
                    }
                    Ok(Err(e)) => {
                        if !auto {
                            let msg = this.settings.language.toast_compact_failed(&e.to_string());
                            this.show_toast(msg, None, cx);
                        }
                    }
                    Err(_) => {
                        if !auto {
                            let msg = this.settings.language.toast_compact_failed("cancelled");
                            this.show_toast(msg, None, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn can_submit(&self) -> bool {
        !self.has_blocking_modal() && self.composer_session.can_submit(self.streaming())
    }

    fn inference_blocker(&self, target: Option<&str>) -> Option<&'static str> {
        let selection = self.selection_for(target);
        if selection.base_url.is_empty() {
            return Some(self.settings.language.chat_provider_missing());
        }
        if selection.mode == crate::models::ProviderMode::Local
            && selection.local_runtime == self.settings.local_runtime
            && let Some(status) = self.local_status()
        {
            return Some(status);
        }
        selection
            .model
            .is_empty()
            .then(|| self.settings.language.provider_model_missing())
    }

    pub(super) fn guard_local_inference(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(status) = self.inference_blocker(self.active_id.as_deref()) {
            self.show_toast(status, None, cx);
            return false;
        }
        true
    }

    fn guard_submit(&mut self, cx: &mut Context<Self>) -> bool {
        if self.can_submit() {
            return true;
        }
        if self.composer_session.batch.is_some() {
            self.show_toast(self.settings.language.attachment_submit_blocked(), None, cx);
        }
        false
    }

    fn take_submission_files(&mut self, cx: &mut Context<Self>) -> Option<Vec<AttachmentFile>> {
        if !self.draft_fits(self.is_book_mode(), cx) {
            return None;
        }
        let streaming = self.streaming();
        let files = self
            .composer_session
            .take_submission_files(streaming, &mut self.pending_attachments);
        if files.is_none() {
            self.guard_submit(cx);
        }
        files
    }

    pub(super) fn submit_slash_command(
        &mut self,
        id: SlashCommandId,
        args: &str,
        cx: &mut Context<Self>,
    ) {
        if !(id == SlashCommandId::Goal && self.can_submit_goal_control(cx)
            || self.guard_submit(cx))
            || (slash_command_requires_inference(id, args) && !self.guard_local_inference(cx))
            || (id == SlashCommandId::Book && !args.trim().is_empty() && !self.draft_fits(true, cx))
            || (id == SlashCommandId::Goal
                && super::goals::starts_goal(args)
                && !self.draft_fits(false, cx))
        {
            return;
        }
        self.close_slash_palette();
        if self.editing_message_id.is_none() {
            self.composer_input.update(cx, |ti, cx| ti.clear(cx));
        }
        // /book with arguments can send files; never expose the stashed draft
        // until the command has run. /new can itself finish the edit.
        self.execute_slash_command(id, args, cx);
        if self.editing_message_id.is_some() {
            self.restore_edit_draft(cx);
        }
    }

    pub(super) fn refresh_discovered_skills(&mut self, cx: &mut Context<Self>) {
        self.discovered_skills_gen = self.discovered_skills_gen.wrapping_add(1);
        let skills_gen = self.discovered_skills_gen;
        let roots = self
            .chat_permissions(self.active_id.as_deref())
            .roots()
            .to_vec();
        let task = self
            .rt
            .spawn_blocking(move || crate::harness::skills_discovery::discover_skills(&roots));
        cx.spawn(async move |this, cx| {
            let Ok(skills) = task.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.discovered_skills_gen != skills_gen {
                    return;
                }
                this.discovered_skills = skills;
                let val = this.composer_input.read(cx).value.clone();
                if val.trim_start().starts_with('/') {
                    this.slash_palette.update_query(
                        &val,
                        &this.discovered_skills,
                        this.settings.motion,
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn stage_local_skill(
        &mut self,
        skill: crate::harness::skills_discovery::DiscoveredSkill,
        cx: &mut Context<Self>,
    ) {
        self.close_slash_palette();
        if self.editing_message_id.is_none() {
            self.composer_input.update(cx, |ti, cx| ti.clear(cx));
        }
        let name = skill.name.clone();
        if !self
            .pending_local_skills
            .iter()
            .any(|s| s.name.eq_ignore_ascii_case(&name))
        {
            if self.pending_local_skills.len() >= 4 {
                self.pending_local_skills.remove(0);
            }
            self.pending_local_skills.push(skill);
        }
        let msg = self.settings.language.toast_skill_staged(&name);
        self.show_toast(msg, None, cx);
        self.pending_composer_focus = true;
        cx.notify();
    }

    pub fn send_current_input(&mut self, cx: &mut Context<Self>) {
        if !self.can_submit_goal_control(cx) && !self.guard_submit(cx) {
            return;
        }
        let trimmed = self.composer_input.read(cx).value.trim().to_string();
        if self.editing_message_id.is_none()
            && let Some(cmd) = crate::harness::shell::parse_terminal_bang(&trimmed)
        {
            let cmd = cmd.to_string();
            self.close_slash_palette();
            if self.run_terminal_bang_command(cmd, cx) {
                self.composer_input.update(cx, |ti, cx| ti.clear(cx));
            }
            return;
        }
        if let Some(parsed) = parse_slash_command(&trimmed) {
            self.submit_slash_command(parsed.id, &parsed.args, cx);
            return;
        }
        if let Some((skill, args)) = crate::harness::skills_discovery::parse_slash_skill_invocation(
            &trimmed,
            &self.discovered_skills,
        ) {
            let skill = skill.clone();
            if args.is_empty() {
                self.stage_local_skill(skill, cx);
                return;
            }
            if !self.guard_local_inference(cx) {
                return;
            }
            let mut forced_skills = std::mem::take(&mut self.pending_local_skills);
            if !forced_skills
                .iter()
                .any(|s| s.name.eq_ignore_ascii_case(&skill.name))
            {
                forced_skills.push(skill);
            }
            self.close_slash_palette();
            let overrides = CompletionOverrides {
                forced_skills,
                ..CompletionOverrides::default()
            };
            if self.submit_prompt(args, overrides, cx) {
                self.composer_input.update(cx, |ti, cx| ti.clear(cx));
            }
            return;
        }

        let target = self.edit_target();
        if self.editing_message_id.is_some() && target.is_none() {
            self.restore_edit_draft(cx);
            return;
        }
        let has_files = !self.pending_attachments.is_empty()
            || target.is_some_and(|(_, m)| !m.attachments.is_empty());
        if trimmed.is_empty() && !has_files {
            return;
        }
        let edit_pos = target.map(|(pos, _)| pos);
        let prompt = if trimmed.is_empty() && self.is_book_mode() {
            DEFAULT_BOOK_STUDY_PROMPT.to_string()
        } else {
            trimmed.to_string()
        };
        if !self.guard_local_inference(cx) {
            return;
        }

        if self.settings.motion.expressive() {
            self.star_border.trigger_pulse();
        }
        self.close_slash_palette();
        if let Some(pos) = edit_pos {
            let Some(additions) = self.take_submission_files(cx) else {
                return;
            };
            let evicted_ids: Vec<String> = self
                .active_chat()
                .map(|chat| chat.messages[pos..].iter().map(|m| m.id.clone()).collect())
                .unwrap_or_default();
            if let Some(chat) = self.active_id.as_ref()
                && let Some(filter) = self.inspector.filters.get_mut(chat)
            {
                for id in &evicted_ids {
                    filter.messages.remove(id);
                }
                self.context_estimate = None;
            }
            for id in &evicted_ids {
                self.turn_on_demand_contexts.remove(id);
                self.responses_reasoning.remove(id);
            }
            let rejected_images = if let Some(chat) = self.active_chat_mut() {
                apply_message_edit(chat, pos, prompt, additions)
            } else {
                false
            };
            if rejected_images {
                let msg = self.settings.language.attachment_image_limit();
                self.show_toast(msg, None, cx);
            }
            self.restore_edit_draft(cx);
            self.persist();
            self.run_completion(CompletionOverrides::default(), cx);
            return;
        }

        let forced_skills = std::mem::take(&mut self.pending_local_skills);
        let overrides = CompletionOverrides {
            forced_skills,
            ..CompletionOverrides::default()
        };
        if self.submit_prompt(prompt, overrides, cx) {
            self.composer_input.update(cx, |ti, cx| ti.clear(cx));
        }
    }

    /// For actions that supply their own prompt. A rejected action must leave its
    /// modal and draft alone; on success only the staged files are consumed here.
    pub(super) fn submit_prompt(
        &mut self,
        prompt: String,
        overrides: CompletionOverrides,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.guard_local_inference(cx) {
            return false;
        }
        let Some(mut attachments) = self.take_submission_files(cx) else {
            return false;
        };
        let images_before = attachments
            .iter()
            .filter(|attachment| attachment.kind == "IMAGE")
            .count();
        if !attachments.is_empty() {
            let book_mode = self.is_book_mode();
            if let Some((_, target)) = self.edit_target() {
                crate::attachments::fit_additions_to_budget(
                    &target.attachments,
                    &mut attachments,
                    book_mode,
                );
            } else {
                fit_attachments_to_budget(&mut attachments, book_mode);
            }
        }
        let rejected_images = images_before
            > attachments
                .iter()
                .filter(|attachment| attachment.kind == "IMAGE")
                .count();
        if rejected_images {
            let msg = self.settings.language.attachment_image_limit();
            self.show_toast(msg, None, cx);
        }
        if self.settings.chat_start_suggestions && self.settings.personalized_starters {
            crate::harness::suggestions::observe(&mut self.settings.starter_topics, &prompt);
        }
        self.append_prompt(prompt, attachments, overrides, cx);
        true
    }

    /// Resolves the working directory for `!!` inline terminal commands:
    /// per-chat `cd` state → active project/trusted folder → home dir → current dir.
    pub(super) fn resolve_terminal_cwd(&self, chat_id: Option<&str>) -> PathBuf {
        if let Some(id) = chat_id
            && let Some(dir) = self.terminal_cwds.get(id)
            && dir.is_dir()
        {
            return dir.clone();
        }
        if let Some(root) = self
            .chat_permissions(chat_id)
            .roots()
            .iter()
            .find(|p| p.is_dir())
        {
            return root.clone();
        }
        dirs::home_dir()
            .filter(|p| p.is_dir())
            .or_else(|| std::env::current_dir().ok().filter(|p| p.is_dir()))
            .unwrap_or_else(crate::storage::data_dir)
    }

    /// Executes a user-initiated `!! <command>` locally using the OS's
    /// lightweight built-in shell (`PowerShell` on Windows, `/bin/sh` on Unix)
    /// with 0 idle memory, env scrubbing, timeout, and Stop cancellation.
    pub(super) fn run_terminal_bang_command(
        &mut self,
        command: String,
        cx: &mut Context<Self>,
    ) -> bool {
        let command = command.trim().to_string();
        if command.is_empty() {
            let msg = self.settings.language.terminal_empty_command();
            self.show_toast(msg, None, cx);
            return false;
        }
        if !self.guard_submit(cx) {
            return false;
        }
        let now = Utc::now().timestamp_millis();
        self.ensure_composer_chat(now);
        let Some(chat_id) = self.active_id.clone() else {
            return false;
        };
        let cwd = self.resolve_terminal_cwd(Some(&chat_id));
        let new_chat = self.settings.language.new_chat();
        let msg_id = Uuid::new_v4().to_string();

        // Fast path: standalone `cd` updates this chat's lightweight working
        // directory in memory without spawning a persistent shell process.
        if let Some(target_arg) = crate::harness::shell::parse_pure_cd(&command) {
            let (is_err, content, summary, recorded_cwd) =
                match crate::harness::shell::resolve_cd_target(&cwd, target_arg) {
                    Ok(next_dir) => {
                        let shown = next_dir.to_string_lossy().into_owned();
                        self.terminal_cwds.insert(chat_id.clone(), next_dir);
                        (false, shown.clone(), "exit 0".to_string(), shown)
                    }
                    Err(err_msg) => (
                        true,
                        err_msg,
                        "exit 1".to_string(),
                        cwd.to_string_lossy().into_owned(),
                    ),
                };
            let msg = Message {
                id: msg_id.clone(),
                role: Role::Tool,
                content,
                created_at: Some(now),
                error: is_err.then_some(true),
                interruption: None,
                notice: None,
                thinking: None,
                thought_ms: None,
                work_ms: None,
                model: None,
                reasoning_effort: None,
                usage: None,
                tokens_per_second: None,
                attachments: Vec::new(),
                tool_calls: None,
                tool_call_id: None,
                tool_info: Some(crate::models::ToolInfo {
                    name: "terminal".to_string(),
                    args: command.clone(),
                    running: false,
                    is_error: is_err,
                    summary: Some(summary),
                    duration_ms: Some(0),
                    target_path: Some(recorded_cwd),
                    ..Default::default()
                }),
            };
            if let Some(chat) = self.chat_mut(&chat_id) {
                if chat.messages.is_empty() && chat.title == new_chat {
                    chat.title = title_from(&format!("!! {command}"));
                }
                chat.messages.push(msg);
                chat.updated_at = now;
            }
            self.expanded_tools.insert(msg_id);
            self.cancel_tail_glide();
            self.messages_scroll.set_follow_mode(FollowMode::Tail);
            self.persist();
            cx.notify();
            return true;
        }

        let msg = Message {
            id: msg_id.clone(),
            role: Role::Tool,
            content: String::new(),
            created_at: Some(now),
            error: None,
            interruption: None,
            notice: None,
            thinking: None,
            thought_ms: None,
            work_ms: None,
            model: None,
            reasoning_effort: None,
            usage: None,
            tokens_per_second: None,
            attachments: Vec::new(),
            tool_calls: None,
            tool_call_id: None,
            tool_info: Some(crate::models::ToolInfo {
                name: "terminal".to_string(),
                args: command.clone(),
                running: true,
                is_error: false,
                summary: None,
                diff: None,
                duration_ms: None,
                target_path: Some(cwd.to_string_lossy().into_owned()),
                ..Default::default()
            }),
        };
        if let Some(chat) = self.chat_mut(&chat_id) {
            if chat.messages.is_empty() && chat.title == new_chat {
                chat.title = title_from(&format!("!! {command}"));
            }
            chat.messages.push(msg);
            chat.updated_at = now;
        }
        self.expanded_tools.insert(msg_id.clone());
        if self.settings.motion.expressive() {
            self.star_border.trigger_pulse();
        }
        let token = self.begin_generation(
            &chat_id,
            AgentPhase::Writing,
            super::generation::GenerationStatus::Terminal,
            Some(msg_id.clone()),
        );
        if self.active_id.as_deref() == Some(&chat_id) {
            self.cancel_tail_glide();
            self.messages_scroll.set_follow_mode(FollowMode::Tail);
        }
        self.persist();
        cx.notify();

        let cancel = token.clone();
        let timeout_s = self.settings.shell_timeout_s.clamp(5, 300);
        let rt = self.rt.clone();
        let (tx, rx) = flume::bounded(1);
        rt.spawn_blocking(move || {
            let started = Instant::now();
            let result =
                crate::harness::shell::run_terminal_command(&command, &cwd, timeout_s, &cancel);
            let elapsed_ms = started.elapsed().as_millis() as u64;
            let _ = tx.send((result, elapsed_ms));
        });

        let finish_chat_id = chat_id;
        let finish_msg_id = msg_id;
        cx.spawn(async move |this, cx| {
            let Ok((result, elapsed_ms)) = rx.recv_async().await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if !this.is_current(&finish_chat_id, &token) {
                    return;
                }
                this.generations.remove(&finish_chat_id);
                let finished_at = Utc::now().timestamp_millis();
                if let Some(chat) = this.chat_mut(&finish_chat_id)
                    && let Some(msg) = chat
                        .messages
                        .iter_mut()
                        .rev()
                        .find(|m| m.id == finish_msg_id)
                {
                    msg.content = result.content;
                    msg.error = result.is_error.then_some(true);
                    if let Some(info) = msg.tool_info.as_mut() {
                        info.running = false;
                        info.is_error = result.is_error;
                        info.summary = result.summary;
                        info.duration_ms = Some(elapsed_ms);
                    }
                    chat.updated_at = finished_at;
                }
                this.persist();
                cx.notify();
            });
        })
        .detach();
        true
    }

    fn ensure_composer_chat(&mut self, now: i64) {
        if self.active_id.is_none() {
            let new_id = Uuid::new_v4().to_string();
            let conv = Conversation {
                id: new_id.clone(),
                title: self.settings.language.new_chat().to_owned(),
                messages: Vec::new(),
                created_at: now,
                updated_at: now,
                skill: self.pending_skill.take(),
                goal: None,
                compaction: None,
                prediction_usage: Vec::new(),
                pinned: false,
                folder: self.pending_project.take(),
                tags: Vec::new(),
                forked_from: None,
                model_pick: None,
                auto_approve: self.approvals.pending.take(),
                unloaded_meta: None,
            };
            self.chats.insert(0, Arc::new(conv));
            self.chats_rev += 1;
            self.active_id = Some(new_id.clone());
            self.record_recent_chat(&new_id);
            // The freshly created chat replaces the transient "New chat" tab.
            if !self.open_tabs.iter().any(|t| t == &new_id) {
                self.open_tabs.push(new_id);
            }
            self.new_tab_pending = false;
        }
    }

    fn append_prompt(
        &mut self,
        prompt: String,
        attachments: Vec<AttachmentFile>,
        overrides: CompletionOverrides,
        cx: &mut Context<Self>,
    ) {
        let now = Utc::now().timestamp_millis();
        self.ensure_composer_chat(now);
        let user_msg = Message {
            id: Uuid::new_v4().to_string(),
            role: Role::User,
            content: prompt,
            created_at: Some(Utc::now().timestamp_millis()),
            error: None,
            interruption: None,
            notice: None,
            thinking: None,
            thought_ms: None,
            work_ms: None,
            model: None,
            usage: None,
            reasoning_effort: None,
            tokens_per_second: None,
            attachments,
            tool_calls: None,
            tool_call_id: None,
            tool_info: None,
        };
        if self.settings.motion.animated() {
            self.message_appeared_at
                .insert(user_msg.id.clone(), Instant::now());
        }

        self.pin_chat_model();
        let new_chat = self.settings.language.new_chat();
        if let Some(chat) = self.active_chat_mut() {
            if chat.messages.is_empty() && chat.title == new_chat {
                if !user_msg.content.is_empty() {
                    chat.title = title_from(&user_msg.content);
                } else if let Some(first) = user_msg.attachments.first() {
                    chat.title = title_from(&first.name);
                }
            }
            if overrides.start_goal {
                let mut goal =
                    crate::goal::Goal::new(user_msg.content.clone(), chat.messages.len());
                if let Some(old) = chat.goal.take() {
                    goal.token_limit = old.token_limit;
                    goal.cost_limit = old.cost_limit;
                    goal.time_limit_ms = old.time_limit_ms;
                    goal.verifier = old.verifier;
                }
                chat.goal = Some(goal);
                chat.skill = Some(SkillId::Goal);
            } else if chat.skill == Some(SkillId::Goal) {
                chat.skill = None;
            }
            chat.messages.push(user_msg);
            chat.updated_at = now;
        }
        self.persist();
        if overrides.start_goal {
            if let Some(id) = self.active_id.clone() {
                self.plan_goal(id, self.resolve_route(), cx);
            }
        } else {
            self.run_completion(overrides, cx);
        }
    }

    pub fn regenerate_last(&mut self, mut overrides: CompletionOverrides, cx: &mut Context<Self>) {
        if self.streaming() {
            return;
        }
        if !self.guard_local_inference(cx) {
            return;
        }
        let Some(chat) = self.active_chat() else {
            return;
        };
        overrides.replace_id = chat
            .messages
            .last()
            .filter(|m| m.role == Role::Assistant)
            .map(|m| m.id.clone());
        self.run_completion(overrides, cx);
    }

    pub(super) fn continue_answer(&mut self, cx: &mut Context<Self>) {
        if self.streaming() {
            return;
        }
        if !self.guard_local_inference(cx) {
            return;
        }
        // Continue adds a turn but does not submit or invalidate the next draft.
        self.append_prompt(
            Language::English.continue_prompt().into(),
            Vec::new(),
            CompletionOverrides::default(),
            cx,
        );
    }

    pub(super) fn current_draft_key(&self) -> TabDraftKey {
        match self.active_id.as_ref() {
            Some(id) => TabDraftKey::Chat(id.clone()),
            None => TabDraftKey::Pending,
        }
    }

    pub(super) fn has_saved_tab_draft(&self, chat_id: Option<&str>) -> bool {
        let key = match chat_id {
            Some(id) => TabDraftKey::Chat(id.to_owned()),
            None => TabDraftKey::Pending,
        };
        self.tab_drafts.has_draft(&key)
    }

    /// Saves the active tab's composer text, cursor/selection, staged attachments,
    /// and pending skill before switching to another tab. Any active message edit
    /// or in-flight attachment load is cleanly unwound first.
    pub(super) fn save_current_tab_draft(&mut self, cx: &mut Context<Self>) {
        self.restore_edit_draft(cx);
        let key = self.current_draft_key();
        let input = self.composer_input.update(cx, |ti, cx| {
            let multiline = ti.multiline;
            let saved = std::mem::replace(
                &mut ti.buffer,
                super::text_input::TextBuffer::new(multiline),
            );
            cx.notify();
            saved
        });
        let files = std::mem::take(&mut self.pending_attachments);
        let skill = self.pending_skill.take();
        let local_skills = std::mem::take(&mut self.pending_local_skills);
        self.tab_drafts.save(key, input, files, skill, local_skills);
        self.close_slash_palette();
    }

    /// Restores the saved composer draft for `key`, or clears the composer if none.
    pub(super) fn load_tab_draft(&mut self, key: &TabDraftKey, cx: &mut Context<Self>) {
        self.ensure_chat_catalog(cx);
        self.close_slash_palette();
        if let Some(draft) = self.tab_drafts.take(key) {
            self.composer_input.update(cx, |ti, cx| {
                ti.buffer = draft.input;
                cx.notify();
            });
            self.pending_attachments = draft.files;
            self.pending_skill = draft.skill;
            self.pending_local_skills = draft.local_skills;
        } else {
            self.composer_input.update(cx, |ti, cx| ti.clear(cx));
            self.pending_attachments.clear();
            self.pending_skill = None;
            self.pending_local_skills.clear();
        }
    }

    /// Discards the currently mounted composer draft (e.g. when deleting the active
    /// chat or explicitly closing the transient "New chat" tab).
    pub(super) fn clear_current_composer_draft(&mut self, cx: &mut Context<Self>) {
        self.restore_edit_draft(cx);
        self.composer_input.update(cx, |ti, cx| ti.clear(cx));
        self.pending_attachments.clear();
        self.pending_skill = None;
        self.pending_local_skills.clear();
        self.close_slash_palette();
    }

    /// Also invalidates in-flight file loads when switching chats without an edit.
    pub fn restore_edit_draft(&mut self, cx: &mut Context<Self>) {
        self.editing_message_id = None;
        if let Some(draft) = self.composer_session.finish(&mut self.pending_attachments) {
            self.close_slash_palette();
            self.composer_input.update(cx, |ti, cx| {
                ti.buffer = draft.input;
                cx.notify();
            });
        }
        cx.notify();
    }

    pub fn begin_edit_message(&mut self, msg_id: String, cx: &mut Context<Self>) {
        if self.streaming() {
            let msg = self.settings.language.toast_stop_before_edit();
            self.show_toast(msg, None, cx);
            return;
        }
        if self.editing_message_id.as_ref() == Some(&msg_id) {
            return;
        }
        let Some(target) = self.active_chat().and_then(|c| {
            c.messages
                .iter()
                .find(|m| m.id == msg_id && m.role == Role::User)
        }) else {
            return;
        };
        let content = target.content.clone();
        let edit_chars = crate::attachments::MAX_CHARS_TOTAL_BOOK
            - AttachmentBudget::new(true, &target.attachments).remaining();
        self.composer_input.update(cx, |ti, cx| {
            self.composer_session
                .begin(&mut ti.buffer, &mut self.pending_attachments);
            self.composer_session.edit_chars = edit_chars;
            ti.set_value(content, cx);
        });
        self.close_slash_palette();
        self.cancel_prediction();
        self.editing_message_id = Some(msg_id);
        cx.notify();
    }

    pub fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        self.restore_edit_draft(cx);
    }

    fn sync_settings_performance(&mut self, cx: &mut Context<Self>) {
        let style = (self.settings_open
            && self.settings_ui.active_tab == SettingsTab::Performance
            && !self.window_hidden
            && self.settings_search_query.trim().is_empty())
        .then(|| (self.theme(), self.settings.language));
        self.settings_ui.sync_performance(style, cx);
    }

    /// Clears the live Settings search filter and input box.
    pub fn clear_settings_search(&mut self, cx: &mut Context<Self>) {
        self.settings_search_query.clear();
        self.settings_search_input.update(cx, |ti, cx| ti.clear(cx));
        self.sync_settings_performance(cx);
        cx.notify();
    }

    /// Switches to a Settings section, clearing any active search filter and model dropdown.
    pub fn select_settings_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        if !self.settings_search_query.is_empty() {
            self.settings_search_query.clear();
            self.settings_search_input.update(cx, |ti, cx| ti.clear(cx));
        }
        self.settings_ui
            .select_tab_animated(tab, Instant::now(), self.settings.motion);
        self.model_dropdown_open = false;
        self.theme_dropdown_open = false;
        self.pending_settings_search_focus = false;
        self.pending_settings_focus = true;
        self.cancel_hotkey_recording();
        self.sync_settings_performance(cx);
        if tab == SettingsTab::Usage {
            self.refresh_settings_usage(None, cx);
        }
        cx.notify();
    }

    /// Opens the centered Settings modal, optionally jumping to a specific section.
    pub fn open_settings(&mut self, tab: Option<SettingsTab>, cx: &mut Context<Self>) {
        self.close_model_modal_silent(cx);
        self.editing_chat_model = true;
        self.tab_context_menu = None;
        if let Some(target) = tab {
            if !self.settings_search_query.is_empty() {
                self.settings_search_query.clear();
                self.settings_search_input.update(cx, |ti, cx| ti.clear(cx));
            }
            self.settings_ui
                .select_tab_animated(target, Instant::now(), self.settings.motion);
        }
        if !self.settings_open {
            self.settings_ui
                .begin_open(Instant::now(), self.settings.motion);
            self.settings_open = true;
        }
        self.hovers.update(cx, |h, _| {
            h.set("sb:settings", false);
            h.set("hdr:settings", false);
        });
        self.details_open = false;
        self.model_dropdown_open = false;
        self.theme_dropdown_open = false;
        self.prediction_ui.close();
        self.close_slash_palette();
        self.pending_settings_search_focus = false;
        self.pending_settings_focus = true;
        self.sync_settings_performance(cx);
        if self.settings_ui.active_tab == SettingsTab::Usage {
            self.refresh_settings_usage(None, cx);
        }
        cx.notify();
    }

    /// Closes the Settings modal with its exit animation and resets transient UI state.
    pub fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.cancel_hotkey_recording();
        let was_open = self.settings_open;
        self.settings_open = false;
        self.model_dropdown_open = false;
        self.theme_dropdown_open = false;
        self.temp_slider_dragging = false;
        self.pending_settings_focus = false;
        self.pending_settings_search_focus = false;
        if !self.settings_search_query.is_empty() {
            self.settings_search_query.clear();
            self.settings_search_input.update(cx, |ti, cx| ti.clear(cx));
        }
        if was_open {
            self.settings_ui
                .begin_close(Instant::now(), self.settings.motion);
        } else {
            self.settings_ui.on_close();
        }
        cx.notify();
    }

    /// Immediately closes Settings without playing an exit transition (used on chat switches).
    pub fn close_settings_silent(&mut self, cx: &mut Context<Self>) {
        self.settings_open = false;
        self.model_dropdown_open = false;
        self.theme_dropdown_open = false;
        self.temp_slider_dragging = false;
        self.pending_settings_focus = false;
        self.pending_settings_search_focus = false;
        if !self.settings_search_query.is_empty() {
            self.settings_search_query.clear();
            self.settings_search_input.update(cx, |ti, cx| ti.clear(cx));
        }
        self.cancel_hotkey_recording();
        self.settings_ui.on_close();
    }

    /// Toggles the centered Settings modal open or closed.
    pub fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings_open {
            self.close_settings(cx);
            self.pending_composer_focus = true;
            cx.notify();
        } else {
            self.open_settings(None, cx);
        }
    }

    pub fn activity_summary(&mut self) -> Arc<crate::usage::ActivitySummary> {
        let today = chrono::Local::now().date_naive();
        if let Some((rev, cached_day, summary)) = &self.usage_activity_cache
            && *rev == self.chats_rev
            && *cached_day == today
        {
            return Arc::clone(summary);
        }
        let summary = Arc::new(crate::usage::build_activity_summary(&self.chats, today));
        self.usage_activity_cache = Some((self.chats_rev, today, Arc::clone(&summary)));
        summary
    }

    pub fn open_usage_modal(&mut self, cx: &mut Context<Self>) {
        self.tab_context_menu = None;
        self.close_settings_silent(cx);
        self.details_open = false;
        self.model_dropdown_open = false;
        self.theme_dropdown_open = false;
        self.usage_open = true;
        self.usage_hovered_day = None;
        let now = Instant::now();
        self.popover_opened_at = now;
        self.usage_bars_opened_at = self.settings.motion.animated().then_some(now);
        self.begin_modal_open(ModalKind::Usage);
        self.maybe_refresh_usage_quota(cx);
        cx.notify();
    }

    pub(super) fn begin_modal_open(&mut self, kind: ModalKind) {
        let now = Instant::now();
        let mode = self.settings.motion;
        let slot = match kind {
            ModalKind::Usage => &mut self.usage_anim,
            ModalKind::BookIndex => &mut self.book_index_anim,
            ModalKind::Import => &mut self.import_anim,
        };
        let from = slot.map_or(0.0, |(t, c)| t.sample(now, mode, c));
        *slot = mode.animated().then(|| {
            (
                crate::ui::animations::MotionTrack::retarget(
                    None,
                    from,
                    1.0,
                    now,
                    mode,
                    MotionCue::PopoverIn,
                ),
                MotionCue::PopoverIn,
            )
        });
    }

    fn begin_modal_close(&mut self, kind: ModalKind) {
        let now = Instant::now();
        let mode = self.settings.motion;
        let slot = match kind {
            ModalKind::Usage => &mut self.usage_anim,
            ModalKind::BookIndex => &mut self.book_index_anim,
            ModalKind::Import => &mut self.import_anim,
        };
        let from = slot.map_or(1.0, |(t, c)| t.sample(now, mode, c));
        *slot = (mode.animated() && from > 0.0).then(|| {
            (
                crate::ui::animations::MotionTrack::retarget(
                    None,
                    from,
                    0.0,
                    now,
                    mode,
                    MotionCue::PopoverOut,
                ),
                MotionCue::PopoverOut,
            )
        });
    }

    pub(super) fn modal_anim_progress(&self, kind: ModalKind) -> f32 {
        let (slot, open) = match kind {
            ModalKind::Usage => (&self.usage_anim, self.usage_open),
            ModalKind::BookIndex => (&self.book_index_anim, self.book_index_open),
            ModalKind::Import => (&self.import_anim, self.pending_import.is_some()),
        };
        if let Some((track, cue)) = *slot {
            track.sample(Instant::now(), self.settings.motion, cue)
        } else if open {
            1.0
        } else {
            0.0
        }
    }

    pub(super) fn is_modal_anim_visible(&self, kind: ModalKind) -> bool {
        let open = match kind {
            ModalKind::Usage => self.usage_open,
            ModalKind::BookIndex => self.book_index_open,
            ModalKind::Import => self.pending_import.is_some(),
        };
        open || self.modal_anim_progress(kind) > 0.001
    }

    pub(super) fn close_usage_modal(&mut self, cx: &mut Context<Self>) {
        if self.usage_open {
            self.usage_open = false;
            self.usage_hovered_day = None;
            self.begin_modal_close(ModalKind::Usage);
            cx.notify();
        }
    }

    pub(super) fn close_usage_modal_silent(&mut self) {
        self.usage_open = false;
        self.usage_hovered_day = None;
        self.usage_anim = None;
        self.usage_bars_opened_at = None;
    }

    pub(super) fn close_book_index_modal(&mut self, cx: &mut Context<Self>) {
        if self.book_index_open {
            self.book_index_open = false;
            self.book_search_query.clear();
            self.book_search_input.update(cx, |ti, cx| ti.clear(cx));
            self.begin_modal_close(ModalKind::BookIndex);
            cx.notify();
        }
    }

    pub(super) fn close_book_index_modal_silent(&mut self, cx: &mut Context<Self>) {
        self.book_index_open = false;
        self.book_search_query.clear();
        self.book_search_input.update(cx, |ti, cx| ti.clear(cx));
        self.book_index_anim = None;
    }

    pub(super) fn close_import_modal(&mut self, cx: &mut Context<Self>) {
        if let Some(pending) = self.pending_import.take() {
            self.import_exit_conflicts = Some(pending.conflicts);
            self.begin_modal_close(ModalKind::Import);
            cx.notify();
        }
    }

    pub(super) fn on_usage_scope_changed(&mut self) {
        if self.usage_cache.checking_any() {
            let connected: Vec<_> = crate::usage::connected(&self.settings, &self.env)
                .filter_map(|(_, target)| target.scope())
                .collect();
            self.usage_cache.retain_checks(&connected);
        }
    }

    pub(super) fn persist_usage_cache(&mut self) {
        let dir = crate::storage::data_dir();
        let entries = self.usage_cache.save_snapshot_map();
        // Parallel probes can finish together. Never let an older snapshot win on disk.
        let previous = self.usage_writer.take();
        self.usage_writer = Some(self.rt.spawn(async move {
            if let Some(previous) = previous {
                let _ = previous.await;
            }
            let _ = tokio::task::spawn_blocking(move || {
                crate::usage::QuotaCache::write_to_dir(&dir, entries)
            })
            .await;
        }));
    }

    fn usage_target(&self) -> crate::usage::Target<'_> {
        use crate::models::ProviderMode;
        let selection = self.model_selection();
        let mode = if selection.subq {
            ProviderMode::ApiKey
        } else {
            selection.mode
        };
        crate::usage::Target {
            mode,
            base: selection.base_url,
            key: match mode {
                ProviderMode::ApiKey if selection.subq => self.env.effective_subq_key(),
                ProviderMode::ApiKey => self.chat_api_key(),
                _ => "",
            },
            auth: (mode == ProviderMode::ChatGpt).then_some(&self.settings.chatgpt_auth),
        }
    }

    pub(super) fn usage_is_chatgpt(&self) -> bool {
        self.usage_target().mode == crate::models::ProviderMode::ChatGpt
    }

    pub(super) fn usage_can_refresh(&self) -> bool {
        self.usage_target().can_probe()
    }

    pub(super) fn usage_checking_active(&self) -> bool {
        self.usage_cache.checking_any()
            && self
                .usage_target()
                .scope()
                .is_some_and(|s| self.usage_cache.checking(&s))
    }

    pub(super) fn usage_checking_any(&self) -> bool {
        self.usage_cache.checking_any()
    }

    pub(super) fn active_usage_report(&self) -> crate::usage::Report<'_> {
        self.usage_target().report(&self.usage_cache)
    }

    pub(super) fn settings_usage_reports(&self) -> Vec<(String, crate::usage::Report<'_>)> {
        use crate::models::ProviderMode;
        // Reuse the picker's disambiguated labels, not an account's cached service name.
        let mut labels = self.provider_choices();
        crate::usage::connected(&self.settings, &self.env)
            .map(|(profile, target)| {
                let label = match target.mode {
                    ProviderMode::Local => self.settings.local_runtime.label().to_owned(),
                    ProviderMode::ChatGpt => "ChatGPT".to_owned(),
                    ProviderMode::ApiKey => match profile {
                        None => "SubQ".to_owned(),
                        Some(id) => labels
                            .iter()
                            .position(|(conn, _)| matches!(conn, Connection::Api(key) if key == id))
                            .map(|i| labels.swap_remove(i).1)
                            .unwrap_or_else(|| self.api_label(target.base)),
                    },
                };
                (label, target.report(&self.usage_cache))
            })
            .collect()
    }

    pub(super) fn record_quota_headers(
        &mut self,
        route: &crate::provider::Route,
        quota: crate::usage::ProviderQuotaSnapshot,
    ) {
        use crate::usage::QuotaSource;

        if route.chatgpt_auth.is_some()
            && (quota.source != QuotaSource::CodexHeaders
                || !self.settings.chatgpt_auth.is_signed_in())
        {
            return;
        }
        let Some(scope) = crate::usage::Scope::for_route(route) else {
            return;
        };
        if route.chatgpt_auth.is_some()
            && crate::usage::Scope::for_selection(
                crate::models::ProviderMode::ChatGpt,
                "",
                "",
                Some(&self.settings.chatgpt_auth),
            )
            .as_ref()
                != Some(&scope)
        {
            return;
        }
        self.usage_cache.record_headers(scope, quota);
        self.persist_usage_cache();
    }

    pub fn maybe_refresh_usage_quota(&mut self, cx: &mut Context<Self>) {
        self.refresh_usage_quota_inner(false, cx);
    }

    pub fn refresh_usage_quota(&mut self, cx: &mut Context<Self>) {
        self.refresh_usage_quota_inner(true, cx);
    }

    fn refresh_usage_quota_inner(&mut self, force: bool, cx: &mut Context<Self>) {
        let now = Utc::now().timestamp_millis();
        if let Some(request) = self.usage_target().request(&self.usage_cache, force, now) {
            self.start_usage_probe(request, cx);
        }
    }

    pub(super) fn refresh_settings_usage(
        &mut self,
        requested: Option<&crate::usage::Scope>,
        cx: &mut Context<Self>,
    ) {
        let now = Utc::now().timestamp_millis();
        let requests: Vec<_> = crate::usage::connected(&self.settings, &self.env)
            .filter(|(_, target)| requested.is_none_or(|s| target.scope().as_ref() == Some(s)))
            .filter_map(|(_, target)| target.request(&self.usage_cache, requested.is_some(), now))
            .collect();
        for request in requests {
            self.start_usage_probe(request, cx);
        }
    }

    fn start_usage_probe(&mut self, request: crate::usage::Request, cx: &mut Context<Self>) {
        let crate::usage::Request {
            scope,
            mode,
            base,
            key,
            auth,
        } = request;
        let Some(generation) = self.usage_cache.begin(&scope) else {
            return;
        };
        let client = self.http_for_url(&base);
        let task = self.rt.spawn(async move {
            let result = crate::usage::probe(&client, mode, &base, &key, auth.as_ref()).await;
            (result, auth)
        });
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |this, cx| {
                if !this.usage_cache.finish(&scope, generation) {
                    return;
                }
                let completed_ms = Utc::now().timestamp_millis();
                match outcome {
                    Ok((_, Some(auth))) if auth != this.settings.chatgpt_auth => {}
                    Ok((Ok(result), _)) => {
                        if let Some(refreshed) = result.refreshed_auth {
                            this.apply_refreshed_chatgpt_auth(refreshed);
                        }
                        this.usage_cache
                            .record_probe_success(scope, result.snapshot);
                        this.persist_usage_cache();
                    }
                    Ok((Err(failure), _)) => {
                        this.usage_cache.record_error(
                            scope,
                            failure.error,
                            failure.retry_after_secs,
                            completed_ms,
                        );
                    }
                    Err(_) => {
                        this.usage_cache.record_error(
                            scope,
                            crate::usage::QuotaError::Unavailable,
                            None,
                            completed_ms,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn check_for_app_updates(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.update_state,
            UpdateState::Checking
                | UpdateState::Downloading { .. }
                | UpdateState::Verifying
                | UpdateState::Installing
                | UpdateState::Installed(_)
        ) {
            return;
        }
        self.update_gen = self.update_gen.wrapping_add(1);
        let update_gen = self.update_gen;
        self.update_state = UpdateState::Checking;
        let task = self
            .rt
            .spawn(async move { crate::updater::check_for_updates().await });
        cx.spawn(async move |this, cx| {
            let outcome = task
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("update check interrupted: {e}")));
            let _ = this.update(cx, |this, cx| {
                if this.update_gen != update_gen {
                    return;
                }
                match outcome {
                    Ok(crate::updater::UpdateCheckOutcome::UpToDate { .. }) => {
                        this.update_state = UpdateState::UpToDate;
                    }
                    Ok(crate::updater::UpdateCheckOutcome::Available {
                        release,
                        install_support,
                    }) => {
                        this.update_state = UpdateState::Available {
                            release,
                            install_support,
                        };
                    }
                    Err(err) => {
                        let reason = format!("{err:#}");
                        let message = this.settings.language.update_check_failed_detail(&reason);
                        this.update_state = UpdateState::Error {
                            message,
                            release: None,
                        };
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn update_busy(&self) -> bool {
        !self.generations.is_empty()
            || self.pending_approval.is_some()
            || self.pending_restore.is_some()
            || self.changes.is_some()
            || self.pending_import.is_some()
    }

    // Called at quit dispatch, not at download completion: a chat may have
    // started while the update or its queued restart was in flight.
    pub fn prepare_update_restart(&mut self, cx: &mut Context<Self>) -> bool {
        if self
            .update_state
            .schedule_restart_if_idle(self.update_busy(), &self.shutdown_reporter)
        {
            self.update_state = UpdateState::Installing;
            return true;
        }
        if matches!(self.update_state, UpdateState::Installed(_)) {
            self.show_toast(self.settings.language.update_deferred(), None, cx);
        }
        false
    }

    pub fn start_app_update_install(&mut self, cx: &mut Context<Self>) {
        let (release, install_support) = match &self.update_state {
            UpdateState::Available {
                release,
                install_support,
            } => (release.clone(), install_support.clone()),
            UpdateState::Error {
                release: Some((release, install_support)),
                ..
            } => (release.clone(), install_support.clone()),
            _ => return,
        };
        let (Some(assets), crate::updater::InstallSupport::Supported(target)) =
            (release.assets.clone(), install_support.clone())
        else {
            crate::theme::open_external_url(&release.html_url, cx);
            return;
        };
        if self.update_busy() {
            let msg = self.settings.language.update_busy().to_string();
            self.show_toast(msg, None, cx);
            return;
        }

        if let Some(prev) = self.update_cancel.take() {
            prev.store(true, Ordering::Relaxed);
        }
        self.update_gen = self.update_gen.wrapping_add(1);
        let update_gen = self.update_gen;
        let cancel = Arc::new(AtomicBool::new(false));
        self.update_cancel = Some(cancel.clone());
        let (tx, rx) = flume::bounded::<crate::updater::UpdateProgress>(32);

        self.update_state = UpdateState::Downloading {
            release: release.clone(),
            install_support: install_support.clone(),
            downloaded: 0,
            total: (assets.archive_size > 0).then_some(assets.archive_size),
        };

        self.rt.spawn(async move {
            crate::updater::download_and_install(assets, target, cancel, tx).await;
        });

        cx.spawn(async move |this, cx| {
            while let Ok(progress) = rx.recv_async().await {
                let mut should_stop = false;
                let updated = this.update(cx, |this, cx| {
                    if this.update_gen != update_gen {
                        should_stop = true;
                        return;
                    }
                    match progress {
                        crate::updater::UpdateProgress::Downloading { downloaded, total } => {
                            this.update_state = UpdateState::Downloading {
                                release: release.clone(),
                                install_support: install_support.clone(),
                                downloaded,
                                total,
                            };
                        }
                        crate::updater::UpdateProgress::Verifying => {
                            this.update_state = UpdateState::Verifying;
                        }
                        crate::updater::UpdateProgress::Installing => {
                            this.update_state = UpdateState::Installing;
                        }
                        crate::updater::UpdateProgress::ReadyToRestart(restart) => {
                            this.update_cancel = None;
                            this.update_state = UpdateState::Installed(restart);
                            should_stop = true;
                            let _ = this
                                .tray_events_tx
                                .send(crate::tray::TrayEvent::RestartIfIdle);
                        }
                        crate::updater::UpdateProgress::Cancelled => {
                            this.update_cancel = None;
                            this.update_state = UpdateState::Available {
                                release: release.clone(),
                                install_support: install_support.clone(),
                            };
                            should_stop = true;
                        }
                        crate::updater::UpdateProgress::Failed(reason) => {
                            this.update_cancel = None;
                            let message = this.settings.language.update_failed_detail(&reason);
                            this.update_state = UpdateState::Error {
                                message,
                                release: Some((release.clone(), install_support.clone())),
                            };
                            should_stop = true;
                        }
                    }
                    cx.notify();
                });
                if updated.is_err() || should_stop {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    pub fn cancel_app_update(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = self.update_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        if let UpdateState::Downloading {
            release,
            install_support,
            ..
        } = &self.update_state
        {
            self.update_state = UpdateState::Available {
                release: release.clone(),
                install_support: install_support.clone(),
            };
            cx.notify();
        }
    }

    pub fn close_top_overlay(&mut self, cx: &mut Context<Self>) {
        if self.pending_restore.is_some() {
            self.cancel_restore(cx);
            return;
        }
        if self.pending_approval.is_some() {
            self.resolve_approval(ApprovalOutcome::Deny, cx);
        } else if self.pending_import.is_some() {
            self.close_import_modal(cx);
        } else if self.changes.is_some() {
            self.dismiss_changes(cx);
            return;
        } else if self.command_palette.open {
            self.close_command_palette(true, cx);
            return;
        } else if self.model_modal.open {
            if self.model_modal.confirm_disconnect.take().is_some() {
                cx.notify();
                return;
            }
            if !self.model_modal.query.trim().is_empty() {
                self.model_modal.query.clear();
                self.model_modal.selected = 0;
                self.model_modal_input.update(cx, |ti, cx| ti.clear(cx));
                cx.notify();
                return;
            }
            self.close_model_modal(true, cx);
            return;
        } else if self.sidebar_org_prompt.take().is_some() {
            self.pending_sidebar_org_focus = false;
            self.pending_composer_focus = true;
        } else if self.usage_open {
            self.close_usage_modal(cx);
        } else if self.book_index_open {
            self.close_book_index_modal(cx);
        } else if self.tab_context_menu.take().is_some() || self.sidebar_chat_menu.take().is_some()
        {
        } else if self.approvals.opened.take().is_some()
            || self.context_popover_opened.take().is_some()
        {
            self.pending_composer_focus = true;
        } else if self.prediction_ui.is_open() {
            self.prediction_ui.close();
        } else if self.slash_palette.is_open() {
            self.close_slash_palette();
        } else {
            match dismiss_step_with_search(
                self.model_dropdown_open || self.theme_dropdown_open,
                self.settings_ui.confirm_reset
                    || self.settings_ui.confirm_profile_removal.is_some()
                    || self.settings_ui.confirm_active_api_disconnect,
                !self.settings_search_query.trim().is_empty(),
                self.settings_open,
            ) {
                SettingsDismissStep::CloseModelDropdown => {
                    self.model_dropdown_open = false;
                    self.theme_dropdown_open = false;
                }
                SettingsDismissStep::CancelResetConfirm => {
                    self.settings_ui.cancel_reset();
                }
                SettingsDismissStep::ClearSearch => {
                    self.clear_settings_search(cx);
                    self.pending_settings_focus = true;
                }
                SettingsDismissStep::CloseSettings => {
                    self.close_settings(cx);
                    self.pending_composer_focus = true;
                }
                SettingsDismissStep::None => {
                    if self.details_open {
                        self.begin_popover_exit(PopoverExit::Details);
                        self.details_open = false;
                    } else if self.thread_find_open {
                        self.thread_find_open = false;
                        self.thread_find_query.clear();
                        self.thread_find_input.update(cx, |ti, cx| ti.clear(cx));
                        self.pending_composer_focus = true;
                    } else if self.search_open {
                        self.search_open = false;
                        self.search_query.clear();
                        self.search_input.update(cx, |ti, cx| ti.clear(cx));
                        self.pending_composer_focus = true;
                    } else if self.renaming_chat_id.is_some() {
                        self.renaming_chat_id = None;
                    } else if self.composer_session.batch.is_some() {
                        self.cancel_attachment_batch(cx);
                        return;
                    } else if self.editing_message_id.is_some() {
                        self.cancel_edit(cx);
                        return;
                    } else if self.streaming() {
                        self.stop_generation(cx);
                        return;
                    }
                }
            }
        }
        cx.notify();
    }

    pub(super) fn has_blocking_modal(&self) -> bool {
        self.settings_open || self.has_blocking_modal_except_settings()
    }

    fn has_blocking_modal_except_settings(&self) -> bool {
        self.pending_restore.is_some()
            || self.changes.is_some()
            || self.pending_approval.is_some()
            || self.pending_import.is_some()
            || self.command_palette.open
            || self.model_modal.open
            || self.sidebar_org_prompt.is_some()
            || self.usage_open
            || self.book_index_open
            || self.intro.is_some()
    }

    fn handle_global_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // TextInput handles editing repeats in its own listener before they
        // bubble here. Global actions and intro navigation must run only on
        // the initial press, otherwise holding Ctrl+W or Enter repeats them.
        if event.is_held {
            return;
        }
        let ks = &event.keystroke;
        if self.settings_open && self.settings_ui.recording_quick_hotkey {
            if crate::tray::is_modifier_key_name(ks.key.as_str()) {
                return;
            }
            let bare_esc = ks.key.as_str() == "escape"
                && !ks.modifiers.control
                && !ks.modifiers.alt
                && !ks.modifiers.shift
                && !ks.modifiers.platform;
            if bare_esc {
                self.cancel_hotkey_recording();
                cx.notify();
                return;
            }
            match crate::tray::GlobalHotkey::from_gpui_keystroke(ks) {
                Some(hk) => {
                    self.settings.quick_overlay_hotkey = hk.canonical();
                    self.settings_ui.recording_quick_hotkey = false;
                    self.settings_ui.quick_hotkey_record_hint = None;
                    self.sync_quick_overlay_hotkey();
                    self.settings_ui.trigger_value_pulse(
                        "gen:quick_hotkey",
                        Instant::now(),
                        self.settings.motion,
                    );
                    self.persist();
                    cx.notify();
                }
                None => {
                    self.settings_ui.quick_hotkey_record_hint =
                        Some(self.settings.language.settings_quick_overlay_need_mod());
                    cx.notify();
                }
            }
            return;
        }
        if self.handle_intro_key(ks.key.as_str(), cx) {
            return;
        }
        if self.approvals.opened.is_some()
            && !self.has_blocking_modal()
            && !ks.modifiers.control
            && !ks.modifiers.alt
            && !ks.modifiers.platform
            && self.approval_key(ks.key.as_str(), cx)
        {
            cx.stop_propagation();
            return;
        }
        let ctrl = (ks.modifiers.control || ks.modifiers.platform)
            && !ks.modifiers.alt
            && !ks.modifiers.shift;
        if ks.key.as_str() == "escape" {
            // Do not let Escape in another tab silently deny a background chat's approval.
            if self
                .pending_approval
                .as_ref()
                .is_some_and(|pa| self.active_id.as_deref() != Some(pa.chat_id.as_str()))
                && self.pending_restore.is_none()
            {
                return;
            }
            self.close_top_overlay(cx);
            return;
        }
        if self.pending_restore.is_some() {
            if !ks.modifiers.control
                && !ks.modifiers.alt
                && !ks.modifiers.platform
                && normalize_shortcut_key(ks.key.as_str()).as_ref() == "enter"
            {
                self.confirm_pending_restore(cx);
            }
            return;
        }
        if let Some(pa) = &self.pending_approval {
            // Never treat typing in an unrelated chat as approval for a background tool.
            if self.active_id.as_deref() != Some(pa.chat_id.as_str()) {
                return;
            }
            if !ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform {
                let can_session = pa.can_allow_session;
                let can_always = pa.can_allow_always;
                let norm = normalize_shortcut_key(ks.key.as_str());
                match norm.as_ref() {
                    "enter" | "y" => self.resolve_approval(ApprovalOutcome::AllowOnce, cx),
                    "s" if can_session => self.resolve_approval(ApprovalOutcome::AllowSession, cx),
                    "a" if can_always => self.resolve_approval(ApprovalOutcome::AllowAlways, cx),
                    "d" | "n" => self.resolve_approval(ApprovalOutcome::Deny, cx),
                    _ => {}
                }
            }
            return;
        }
        if self.changes.is_some() {
            return;
        }
        if matches!(
            classify_global_shortcut(ks.key.as_str(), ks.modifiers),
            GlobalShortcut::CommandPalette
        ) && self.intro.is_none()
            && self.pending_restore.is_none()
            && self.pending_approval.is_none()
            && self.pending_import.is_none()
        {
            self.toggle_command_palette(cx);
            cx.stop_propagation();
            return;
        }
        if ctrl
            && self.intro.is_none()
            && self.pending_restore.is_none()
            && self.pending_approval.is_none()
            && self.pending_import.is_none()
            && !self.command_palette.open
            && !self.model_modal.open
            && !self.usage_open
            && !self.book_index_open
        {
            let norm_key = normalize_shortcut_key(ks.key.as_str());
            if norm_key.as_ref() == "," {
                self.toggle_settings(cx);
                return;
            }
            if self.settings_open && norm_key.as_ref() == "f" {
                self.model_dropdown_open = false;
                self.theme_dropdown_open = false;
                self.settings_ui.cancel_reset();
                self.settings_search_input
                    .update(cx, |ti, _| ti.buffer.select_all());
                let handle = self.settings_search_input.read(cx).focus_handle.clone();
                window.focus(&handle, cx);
                cx.notify();
                return;
            }
        }
        if self.settings_open
            && !ks.modifiers.control
            && !ks.modifiers.platform
            && !ks.modifiers.alt
            && !ks.modifiers.shift
            && !self.model_dropdown_open
            && !self.theme_dropdown_open
            && self.settings_search_query.trim().is_empty()
            && !self.any_text_input_focused(window, cx)
        {
            match ks.key.as_str() {
                "up" => {
                    let next = self.settings_ui.active_tab.step(-1);
                    self.select_settings_tab(next, cx);
                    return;
                }
                "down" => {
                    let next = self.settings_ui.active_tab.step(1);
                    self.select_settings_tab(next, cx);
                    return;
                }
                _ => {}
            }
        }
        if self.model_modal.open
            && !ks.modifiers.control
            && !ks.modifiers.platform
            && !ks.modifiers.alt
            && !self.any_text_input_focused(window, cx)
        {
            match ks.key.as_str() {
                "up" => {
                    let providers = self.connected_providers_for_modal();
                    let entries = self.filtered_model_modal_entries(&providers);
                    self.model_modal.move_selection(true, entries.len());
                    self.sync_model_modal_effort_target(&entries);
                    cx.notify();
                    return;
                }
                "down" => {
                    let providers = self.connected_providers_for_modal();
                    let entries = self.filtered_model_modal_entries(&providers);
                    self.model_modal.move_selection(false, entries.len());
                    self.sync_model_modal_effort_target(&entries);
                    cx.notify();
                    return;
                }
                "enter" => {
                    let providers = self.connected_providers_for_modal();
                    let entries = self.filtered_model_modal_entries(&providers);
                    if let Some(entry) = entries
                        .get(self.model_modal.selected)
                        .or_else(|| entries.first())
                    {
                        self.select_model_from_modal(
                            entry.connection.clone(),
                            entry.model_id.clone(),
                            cx,
                        );
                    }
                    return;
                }
                _ => {}
            }
        }
        if self.has_blocking_modal_except_settings() {
            return;
        }
        if self.settings_open {
            if ks.key == "tab"
                && !ks.modifiers.control
                && !ks.modifiers.platform
                && !ks.modifiers.alt
            {
                if ks.modifiers.shift {
                    window.focus_prev(cx);
                } else {
                    window.focus_next(cx);
                }
                if !self.settings_focus.contains_focused(window, cx) {
                    let search = self.settings_search_input.read(cx).focus_handle.clone();
                    window.focus(&search, cx);
                }
                cx.stop_propagation();
            }
            return;
        }
        if self.tab_context_menu.is_some() || self.sidebar_chat_menu.is_some() {
            self.tab_context_menu = None;
            self.sidebar_chat_menu = None;
            cx.notify();
        }
        if ks.key == "tab" && !ks.modifiers.control && !ks.modifiers.platform && !ks.modifiers.alt {
            if std::mem::take(&mut self.slash_tab_consumed) || self.slash_palette.is_open() {
                cx.stop_propagation();
                return;
            }
            if ks.modifiers.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            cx.stop_propagation();
            return;
        }
        // Ctrl+1..9 jumps directly to the Nth open tab (9 jumps to last tab).
        if ctrl && ks.key.len() == 1 {
            let b = ks.key.as_bytes()[0];
            if (b'1'..=b'9').contains(&b) && !self.open_tabs.is_empty() {
                let idx = if b == b'9' {
                    self.open_tabs.len() - 1
                } else {
                    ((b - b'1') as usize).min(self.open_tabs.len() - 1)
                };
                let id = self.open_tabs[idx].clone();
                self.select_chat(id, cx);
                cx.stop_propagation();
                return;
            }
        }
        match classify_global_shortcut(ks.key.as_str(), ks.modifiers) {
            GlobalShortcut::CycleTab(backwards) => {
                self.cycle_tab(backwards, cx);
            }
            GlobalShortcut::JumpPrompt(direction) => {
                self.jump_adjacent_prompt(direction, cx);
                cx.stop_propagation();
            }
            GlobalShortcut::CommandPalette => {}
            GlobalShortcut::Command(norm_key) => {
                if norm_key == "k" {
                    self.new_chat(cx);
                } else if norm_key == "f" {
                    let has_messages = self.active_chat().is_some_and(|c| !c.messages.is_empty());
                    if !self.thread_find_open && !has_messages {
                        return;
                    }
                    if !self.thread_find_open {
                        self.thread_find_open = true;
                    } else {
                        self.thread_find_input
                            .update(cx, |ti, _| ti.buffer.select_all());
                    }
                    let handle = self.thread_find_input.read(cx).focus_handle.clone();
                    window.focus(&handle, cx);
                    cx.notify();
                } else if norm_key == "t" {
                    // New tab (unsent chat; its tab materializes on first send).
                    self.new_chat(cx);
                } else if norm_key == "w" {
                    self.close_active_tab(cx);
                }
            }
            GlobalShortcut::None => {}
        }
    }
}

pub(super) fn slash_command_requires_inference(id: SlashCommandId, args: &str) -> bool {
    let trimmed = args.trim();
    match id {
        SlashCommandId::Compact => true,
        SlashCommandId::Book => !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("off"),
        SlashCommandId::Goal => {
            super::goals::starts_goal(trimmed)
                || matches!(trimmed.to_ascii_lowercase().as_str(), "resume" | "verify")
        }
        _ => false,
    }
}

fn motion_start_at(now: Instant, progress: f32, duration: f32) -> Instant {
    now - Duration::from_secs_f32(progress * duration)
}

impl Render for UtterApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::frame(cx);
        if self.approvals.opened.is_some()
            && (self.streaming()
                || self.has_blocking_modal()
                || self.slash_palette.is_open()
                || self.prediction_ui.is_open()
                || self.tab_context_menu.is_some()
                || self.sidebar_chat_menu.is_some())
        {
            self.approvals.opened = None;
        }
        if self.context_popover_opened.is_some()
            && (self.has_blocking_modal()
                || self.details_open
                || self.slash_palette.is_open()
                || self.prediction_ui.is_open()
                || self.tab_context_menu.is_some()
                || self.sidebar_chat_menu.is_some())
        {
            self.context_popover_opened = None;
        }
        self.sync_predictions();
        if self.chat_start_suggestions.in_use()
            && self.starter_flight.is_none()
            && (!self.composer_input.read(cx).value.is_empty()
                || !self.pending_attachments.is_empty()
                || self
                    .active_chat()
                    .is_some_and(|chat| !chat.messages.is_empty() || chat.goal.is_some()))
        {
            self.chat_start_suggestions.release();
        }
        if self.decor_observers.is_empty() {
            self.observe_decor_pause(window, cx);
        }
        // Settle before choosing focus so None can dismiss and focus in one paint.
        self.settle_intro();
        if self.pending_sidebar_org_focus
            && self.sidebar_org_prompt.is_some()
            && self.intro.is_none()
        {
            self.pending_sidebar_org_focus = false;
            let fh = if matches!(
                self.sidebar_org_prompt,
                Some(super::sidebar::SidebarOrgPrompt::RemoveFolder { .. })
            ) {
                self.root_focus.clone()
            } else {
                self.sidebar_org_input.read(cx).focus_handle.clone()
            };
            window.focus(&fh, cx);
        } else if self.pending_command_palette_focus
            && self.command_palette.open
            && self.intro.is_none()
        {
            self.pending_command_palette_focus = false;
            let fh = self.command_palette_input.read(cx).focus_handle.clone();
            window.focus(&fh, cx);
        } else if self.pending_model_modal_focus && self.model_modal.open && self.intro.is_none() {
            self.pending_model_modal_focus = false;
            let fh = self.model_modal_input.read(cx).focus_handle.clone();
            window.focus(&fh, cx);
        } else if self.pending_sidebar_search_focus && self.search_open && self.intro.is_none() {
            self.pending_sidebar_search_focus = false;
            let fh = self.search_input.read(cx).focus_handle.clone();
            window.focus(&fh, cx);
        } else if self.pending_thread_find_focus && self.thread_find_open && self.intro.is_none() {
            self.pending_thread_find_focus = false;
            let fh = self.thread_find_input.read(cx).focus_handle.clone();
            window.focus(&fh, cx);
        } else if self.pending_composer_focus
            && self.intro.is_none()
            && !self.settings_open
            && !self.command_palette.open
            && !self.model_modal.open
            && self.sidebar_org_prompt.is_none()
        {
            self.pending_composer_focus = false;
            let fh = self.composer_input.read(cx).focus_handle.clone();
            window.focus(&fh, cx);
        }
        if self.pending_settings_search_focus && self.settings_open && self.intro.is_none() {
            self.pending_settings_search_focus = false;
            let fh = self.settings_search_input.read(cx).focus_handle.clone();
            window.focus(&fh, cx);
        } else if self.pending_settings_focus && self.settings_open && self.intro.is_none() {
            self.pending_settings_focus = false;
            window.focus(&self.settings_focus, cx);
        }
        if self.pending_restore.is_some() && !self.root_focus.is_focused(window) {
            window.focus(&self.root_focus, cx);
        }
        let intro_opaque = self.intro.as_ref().is_some_and(IntroState::is_opaque);
        let can_send = !intro_opaque && self.send_enabled(cx);
        self.advance_frame(window, cx, can_send);
        self.input_focused_last_render = self.any_text_input_focused(window, cx);
        if self.synced_titlebar_theme != Some(self.theme_look()) {
            sync_native_titlebar_theme(window, self.theme_look());
            self.synced_titlebar_theme = Some(self.theme_look());
        }
        let theme = self.theme();
        let sb_eased = self.sidebar_anim;
        let stage_ml = px(10.0 * (1.0 - sb_eased));
        let palette_visible = self
            .command_palette
            .is_visible(Instant::now(), self.settings.motion);
        let model_modal_visible = self
            .model_modal
            .is_visible(Instant::now(), self.settings.motion);
        let settings_visible =
            self.settings_ui
                .is_visible(self.settings_open, Instant::now(), self.settings.motion);
        let usage_visible = self.is_modal_anim_visible(ModalKind::Usage);
        let book_visible = self.is_modal_anim_visible(ModalKind::BookIndex);
        let import_visible = self.is_modal_anim_visible(ModalKind::Import);
        let toast_above_modal = palette_visible
            || model_modal_visible
            || self.changes.is_some()
            || self.sidebar_org_prompt.is_some()
            || settings_visible
            || usage_visible
            || book_visible
            || import_visible;

        div()
            .id("utter-root")
            .track_focus(&self.root_focus)
            .on_key_down(cx.listener(Self::handle_global_key))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _window, cx| {
                if this.composer_session.batch.is_some() || !this.has_blocking_modal() {
                    this.attach_paths(paths.paths(), cx);
                }
            }))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .font_family(FONT_SANS)
            .bg(theme.sidebar)
            .text_color(theme.fg)
            .overflow_hidden()
            .when(theme.has_gradient(), |el| {
                el.child(render_chrome_gradient(theme))
            })
            // Skip building & painting the entire hidden app while the opaque intro covers it
            .when(!intro_opaque, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .pt(px(crate::ui::titlebar::TITLEBAR_HEIGHT))
                        // Smooth animated collapsible sidebar (`--sidebar-w: 280px`)
                        .when(self.sidebar_anim > 0.01, |el| {
                            el.child(self.render_sidebar(window, cx))
                        })
                        // Main Stage reaches straight up to the titlebar bottom edge so
                        // folder tabs inside the titlebar fuse directly into its top edge.
                        .child({
                            let stage_tl = self.tab_motion.stage_tl_radius_with_sidebar(sb_eased);
                            let stage_r = super::tabs::STAGE_RADIUS;
                            let stage_b = super::tabs::stage_border(theme.contrast_factor);
                            div()
                                .flex()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .pb_2p5()
                                .pr_2p5()
                                .pl(stage_ml)
                                .child(
                                    div()
                                        .relative()
                                        .flex()
                                        .flex_col()
                                        .size_full()
                                        .rounded_tl(px(stage_tl))
                                        .rounded_tr(px(stage_r))
                                        .rounded_b(px(stage_r))
                                        .when(stage_b > 0.0, |el| {
                                            el.border(px(stage_b))
                                                .border_color(super::tabs::stage_stroke(theme))
                                        })
                                        .bg(theme.bg)
                                        .shadow(theme.shadow_md())
                                        .overflow_hidden()
                                        .when(theme.has_gradient(), |el| {
                                            el.child(render_stage_gradient(theme))
                                        })
                                        // Header
                                        .child(self.render_header(window, cx))
                                        // Scrollable chat area (empty state or messages)
                                        .child(self.render_chat_area(window, cx))
                                        // Composer
                                        .child(self.render_composer(window, cx, can_send))
                                        // Toast notification (inside stage when no modal is visible)
                                        .when(self.toast.is_some() && !toast_above_modal, |el| {
                                            el.child(self.render_toast(false, cx))
                                        }),
                                )
                        }),
                )
            })
            // Custom Utter Harness titlebar + folder tabs: painted AFTER the body so active
            // folder-tab concave outer fillets seamlessly cover the main stage's top edge,
            // and active above intro & modals for native drag/min/max/close.
            .child(self.render_titlebar(window, cx))
            .when(!intro_opaque, |el| {
                el
                    // Full-window transparent click-outside catcher for open popovers (covers both sidebar & main stage)
                    .when(self.details_open || self.slash_palette.is_open(), |el| {
                        el.child(
                            div()
                                .id("popover-dismiss-catcher")
                                .absolute()
                                .top(px(crate::ui::titlebar::TITLEBAR_HEIGHT))
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        let on_slash_pill =
                                            this.hovers.read(cx).is_hovered("cmp:pill:slash");
                                        if this.details_open {
                                            this.begin_popover_exit(PopoverExit::Details);
                                            this.details_open = false;
                                        }
                                        if !on_slash_pill {
                                            this.close_slash_palette();
                                        }
                                        cx.notify();
                                    }),
                                ),
                        )
                    })
                    .when_some(self.approvals.opened, |el, at| {
                        el.child(self.render_approval_menu(at, cx))
                    })
                    .when_some(self.context_popover_opened, |el, at| {
                        el.child(self.render_context_popover(at, cx))
                    })
                    // Header popover (Details) anchored above the catcher.
                    .when(
                        self.details_open || self.popover_exit_is(PopoverExit::Details),
                        |el| el.child(self.render_details_popover(window, cx)),
                    )
                    // Right-click tab context menu (above titlebar tabs and stage).
                    .when(self.tab_context_menu.is_some(), |el| {
                        el.child(self.render_tab_context_menu(window, cx))
                    })
                    // Right-click sidebar chat context menu.
                    .when(self.sidebar_chat_menu.is_some(), |el| {
                        el.child(self.render_sidebar_chat_menu(window, cx))
                    })
                    // Sidebar folder / tags organizer dialog.
                    .when(self.sidebar_org_prompt.is_some(), |el| {
                        el.child(self.render_sidebar_org_prompt(window, cx))
                    })
                    // Centered floating Settings modal (smooth entrance & exit).
                    .when(settings_visible, |el| {
                        el.child(self.render_settings_modal(window, cx))
                    })
                    // Unified keyboard command palette (Ctrl+Shift+P).
                    .when(palette_visible, |el| {
                        el.child(self.render_command_palette(window, cx))
                    })
                    // Centered glass model & connected-provider modal.
                    .when(model_modal_visible, |el| {
                        el.child(self.render_model_modal(window, cx))
                    })
                    // Usage, Book Index and Import modals
                    .when(usage_visible, |el| {
                        el.child(self.render_usage_modal(window, cx))
                    })
                    .when(book_visible, |el| {
                        el.child(self.render_book_index_modal(window, cx))
                    })
                    .when(self.changes.is_some(), |el| {
                        el.child(self.render_changes(cx))
                    })
                    .when(import_visible, |el| el.child(self.render_import_modal(cx)))
                    // Lift toast above Settings & workspace modals so actions triggered
                    // inside them (Refresh models, Export all, Reset, Add/Remove folder)
                    // remain clearly visible and interactive.
                    .when(self.toast.is_some() && toast_above_modal, |el| {
                        el.child(self.render_toast(true, cx))
                    })
                    // Harness permission approval
                    .when(self.pending_approval.is_some(), |el| {
                        el.child(self.render_approval_modal(window, cx))
                    })
                    .when(self.pending_restore.is_some(), |el| {
                        el.child(self.render_restore_modal(cx))
                    })
            })
            // First-launch intro covers everything below the titlebar until dismissed
            .when(self.intro.is_some(), |el| {
                el.child(self.render_intro(window, cx))
            })
    }
}

impl Drop for UtterApp {
    fn drop(&mut self) {
        if let Some(flag) = self.chatgpt_sign_in_cancel.take() {
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(flag) = self.update_cancel.take() {
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        // A manual quit after deferral should apply the staged update without
        // opening another window. An explicit restart already consumed it.
        #[cfg(windows)]
        if let UpdateState::Installed(crate::updater::RestartRequest::WindowsStaged {
            staged,
            ..
        }) = &self.update_state
        {
            self.shutdown_reporter
                .request_restart(crate::updater::RestartRequest::WindowsStaged {
                    staged: staged.clone(),
                    relaunch: false,
                });
        }
        self.cancel_prediction();
        self.composer_session.cancel_batch();
        self.cancel_all_runs();
        self.mcp_manager.shutdown_all();
        super::markdown::cleanup_previews();
        self.shutdown_reporter.set_language(self.settings.language);
        // Always flush synchronously on exit so no in-flight async save is lost.
        let state = PersistedState {
            conversations: self.chats.clone(),
            active_id: self.active_id.clone(),
            settings: self.settings.clone(),
            theme: self.theme_mode,
            sidebar_collapsed: self.sidebar_collapsed,
            intro_seen: self.intro_seen,
            open_tabs: self.open_tabs.clone(),
            pinned_tabs: self.pinned_tabs.clone(),
            last_dark_theme: Some(self.last_dark_theme),
            sidebar_folders: self.sidebar_folders.clone(),
            search_book_bodies: self.search_book_bodies,
        };
        if let Err(error) = crate::storage::save_state_now(&state) {
            // Native dialogs belong to main, after the GPUI event loop and
            // profile writer have stopped, not to entity destruction.
            self.shutdown_reporter.report_state(format!("{error:#}"));
        }
        if let Some(runtime) = self.runtime.take() {
            // Do not wait indefinitely for blocked tool I/O during window
            // teardown. Async work is cancelled; the process exits after main
            // joins the independent persistence writers.
            runtime.shutdown_background();
        }
    }
}

#[cfg(test)]
mod selection_tests {
    use super::repair_chat_selection;
    use crate::models::Conversation;
    use std::sync::Arc;

    #[test]
    fn update_restart_defers_until_explicit_idle_retry() {
        let reporter = crate::shutdown::ShutdownReporter::default();
        let request = crate::updater::RestartRequest::Binary("app.exe".into());
        let state = super::UpdateState::Installed(request.clone());
        assert!(!state.schedule_restart_if_idle(true, &reporter));
        assert_eq!(reporter.take_restart(), None);
        assert!(state.schedule_restart_if_idle(false, &reporter));
        assert_eq!(reporter.take_restart(), Some(request));
        assert!(!super::UpdateState::Installing.schedule_restart_if_idle(false, &reporter));
        assert_eq!(reporter.take_restart(), None);
    }

    fn chat(id: &str) -> Arc<Conversation> {
        Arc::new(
            serde_json::from_value(serde_json::json!({
                "id": id, "title": id, "createdAt": 0, "updatedAt": 0, "messages": []
            }))
            .unwrap(),
        )
    }

    #[test]
    fn context_meter_tracks_latest_usage_and_resets_after_compaction() {
        let mut chat: Conversation = serde_json::from_value(serde_json::json!({
            "id":"a", "title":"example","createdAt":1,"updatedAt":2,
            "messages":[
                {"id":"one","role":"assistant","content":"Done","usage":{"total_tokens":109072}},
                {"id":"two","role":"user","content":"next"}
            ]
        }))
        .unwrap();
        let (used, measured) = super::context_tokens(&chat, None, None);
        assert_eq!(used, 109073);
        assert!(measured);
        let text = crate::app_text::Language::English;
        assert_eq!(text.context_readout(used, Some(272000)), "40.1%/272K");
        assert_eq!(text.context_readout(used, None), "109073 tokens");
        assert_eq!(text.context_readout(used, Some(0)), "109073 tokens");
        chat.compaction = Some(crate::models::CompactionState {
            through_message_id: "one".into(),
            summary: "brief".into(),
            created_at: 2,
            saved_tokens: 109000,
            focus: None,
        });
        let (post_compact, post_measured) = super::context_tokens(&chat, None, None);
        assert!(post_compact < 100);
        assert!(!post_measured);

        let empty = self::chat("empty");
        assert_eq!(super::context_tokens(&empty, None, None), (0, false));
    }

    #[test]
    fn context_breakdown_clamps_baseline_and_sums_to_total() {
        assert_eq!(super::split_context_tokens(1_200, 300), (300, 900));
        assert_eq!(super::split_context_tokens(200, 500), (200, 0));
        assert_eq!(super::split_context_tokens(0, 400), (0, 0));
    }

    #[test]
    fn startup_repairs_invalid_active_and_all_duplicate_tabs() {
        let chats = vec![chat("a"), chat("b")];
        let tabs = vec![
            "a".into(),
            "b".into(),
            "a".into(),
            "missing".into(),
            "b".into(),
        ];
        let (active, tabs, pinned) =
            repair_chat_selection(&chats, Some("missing".into()), &tabs, &["b".into()]);
        assert_eq!(active.as_deref(), Some("b"));
        assert_eq!(tabs, vec!["b".to_string(), "a".to_string()]);
        assert_eq!(pinned, vec!["b".to_string()]);

        let (active, tabs, pinned) =
            repair_chat_selection(&chats, Some("b".into()), &["a".into()], &["missing".into()]);
        assert_eq!(active.as_deref(), Some("b"));
        assert_eq!(tabs, vec!["a".to_string(), "b".to_string()]);
        assert!(pinned.is_empty());
    }

    #[test]
    fn tokio_worker_threads_are_capped() {
        assert_eq!(super::tokio_worker_threads_for(0), 1);
        assert_eq!(super::tokio_worker_threads_for(1), 1);
        assert_eq!(super::tokio_worker_threads_for(2), 2);
        assert_eq!(super::tokio_worker_threads_for(16), 2);
    }
}

#[cfg(test)]
mod shortcut_tests {
    use super::{GlobalShortcut, classify_global_shortcut};
    use gpui::Modifiers;

    #[test]
    fn tab_cycles_before_generic_command_shortcuts() {
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        assert_eq!(
            classify_global_shortcut("tab", ctrl),
            GlobalShortcut::CycleTab(false)
        );
        assert_eq!(
            classify_global_shortcut(
                "tab",
                Modifiers {
                    shift: true,
                    ..ctrl
                }
            ),
            GlobalShortcut::CycleTab(true)
        );
        assert_eq!(
            classify_global_shortcut("k", ctrl),
            GlobalShortcut::Command("k".into())
        );
        assert_eq!(
            classify_global_shortcut(
                "p",
                Modifiers {
                    shift: true,
                    ..ctrl
                }
            ),
            GlobalShortcut::CommandPalette
        );
        assert_eq!(
            classify_global_shortcut(
                "P",
                Modifiers {
                    platform: true,
                    shift: true,
                    ..Default::default()
                }
            ),
            GlobalShortcut::CommandPalette
        );
        assert_eq!(
            classify_global_shortcut(
                "p",
                Modifiers {
                    shift: true,
                    alt: true,
                    ..ctrl
                }
            ),
            GlobalShortcut::None
        );
        assert_eq!(
            classify_global_shortcut("tab", Modifiers { alt: true, ..ctrl }),
            GlobalShortcut::None
        );

        let cmd_shift = Modifiers {
            platform: true,
            shift: true,
            ..Default::default()
        };
        assert_eq!(
            classify_global_shortcut("[", cmd_shift),
            GlobalShortcut::CycleTab(true)
        );
        assert_eq!(
            classify_global_shortcut("{", cmd_shift),
            GlobalShortcut::CycleTab(true)
        );
        assert_eq!(
            classify_global_shortcut("]", cmd_shift),
            GlobalShortcut::CycleTab(false)
        );
        assert_eq!(
            classify_global_shortcut("}", cmd_shift),
            GlobalShortcut::CycleTab(false)
        );

        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };
        assert_eq!(
            classify_global_shortcut("up", alt),
            GlobalShortcut::JumpPrompt(-1)
        );
        assert_eq!(
            classify_global_shortcut("down", alt),
            GlobalShortcut::JumpPrompt(1)
        );
        // AltGr (Ctrl+Alt) must never hijack prompt navigation.
        assert_eq!(
            classify_global_shortcut(
                "up",
                Modifiers {
                    control: true,
                    ..alt
                }
            ),
            GlobalShortcut::None
        );
    }
}

#[cfg(test)]
mod toast_clock_tests {
    use super::{ToastAction, ToastState};
    use std::time::{Duration, Instant};

    #[test]
    fn toast_clock_replacement_and_single_use_undo() {
        let now = Instant::now();
        let chat = serde_json::from_value(serde_json::json!({
            "id":"chat", "title":"deleted", "createdAt":0, "updatedAt":0, "messages":[]
        }))
        .unwrap();
        let mut toast = Some(ToastState::new(
            "deleted".into(),
            Some(ToastAction::UndoDelete(chat, 2)),
            now,
            6_000,
        ));
        toast
            .as_mut()
            .unwrap()
            .clock
            .set_hovered(true, now + Duration::from_secs(1));
        let later = now + Duration::from_secs(30);
        let state = toast.as_mut().unwrap();
        assert!(
            matches!(state.take_action(later), Some(ToastAction::UndoDelete(chat, 2)) if chat.id == "chat")
        );
        assert!(state.take_action(later).is_none());

        toast = Some(ToastState::new(
            "exported".into(),
            Some(ToastAction::OpenFolder("export".into())),
            later,
            6_000,
        ));
        let state = toast.as_mut().unwrap();
        assert!(!state.clock.paused());
        assert_eq!(state.clock.remaining(later), Duration::from_secs(6));
        assert!(state.take_action(later + Duration::from_secs(6)).is_none());
        drop(toast.take()); // Dismissal also drops the action and any pause state.
        assert!(toast.is_none());
    }
}

#[cfg(test)]
mod draft_tests {
    use super::{
        ComposerSession, Conversation, apply_message_edit, create_pasted_image_attachment,
    };
    use crate::ui::text_input::TextBuffer;
    #[test]
    fn edit_send_keeps_original_files_and_restores_the_unsent_draft() {
        use crate::attachments::MAX_CHARS_TOTAL_NORMAL;
        use serde_json::json;

        let mut chat: Conversation = serde_json::from_value(json!({
        "id":"chat", "title":"test", "createdAt":0, "updatedAt":0,
        "messages":[
            {"role":"user", "id":"one", "content":"before", "attachments":[
                {"id":"old", "name":"book.txt", "kind":"TXT", "size":1, "chars":1, "text":"x"}
            ]},
            {"role":"assistant", "id":"two", "content":"obsolete"}
        ],
        "compaction":{"summary":"obsolete", "throughMessageId":"two", "createdAt":0, "savedTokens":0}
    })).unwrap();
        let old = &mut chat.messages[0].attachments[0];
        old.text = "x".repeat(MAX_CHARS_TOTAL_NORMAL - 2).into();
        old.chars = old.text.len();
        let mut input = TextBuffer::new(true);
        input.set_value("private draft");
        input.set_cursor(3, false);
        let mut pending = vec![create_pasted_image_attachment(b"private", "png").unwrap()];
        let private_id = pending[0].id.clone();
        let mut session = ComposerSession::default();
        session.begin(&mut input, &mut pending);
        pending.push(
            serde_json::from_value(json!({
                "id":"new", "name":"new.txt", "kind":"TXT", "size":6, "chars":3, "text":"нов"
            }))
            .unwrap(),
        );
        pending.push(create_pasted_image_attachment(b"public", "png").unwrap());
        apply_message_edit(&mut chat, 0, "after".into(), std::mem::take(&mut pending));
        let draft = session.finish(&mut pending).unwrap();

        assert_eq!(chat.messages.len(), 1);
        assert!(chat.compaction.is_none());
        let sent = &chat.messages[0];
        assert_eq!(sent.content, "after");
        assert_eq!(sent.attachments.len(), 3);
        assert_eq!(sent.attachments[0].id, "old");
        assert_eq!(sent.attachments[0].text.len(), MAX_CHARS_TOTAL_NORMAL - 2);
        assert_eq!(&*sent.attachments[1].text, "но");
        assert_eq!(sent.attachments[1].truncated, Some(true));
        assert!(
            sent.attachments[2]
                .text
                .starts_with("data:image/png;base64,")
        );
        assert!(!sent.attachments.iter().any(|a| a.id == private_id));
        assert_eq!(draft.input.value, "private draft");
        assert_eq!(draft.input.cursor, 3);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, private_id);
    }

    #[test]
    fn attachment_batch_reopening_edits_rejects_late_files_and_preserves_the_draft() {
        use super::{AttachmentBudget, AttachmentEvent};

        let mut session = ComposerSession::default();
        let mut input = TextBuffer::new(true);
        input.set_value("keep");
        let file = || create_pasted_image_attachment(b"late", "png").unwrap();
        let mut pending = vec![file()];
        let original = pending[0].id.clone();
        let (draft_job, _) = session
            .start_batch(Some(1), AttachmentBudget::new(false, &[]))
            .unwrap();
        session.begin(&mut input, &mut pending);
        let (first_edit, _) = session
            .start_batch(Some(1), AttachmentBudget::new(false, &[]))
            .unwrap();
        assert!(
            session
                .accept_attachment_event(draft_job, AttachmentEvent::File(Ok(file())), &mut pending)
                .is_none()
        );
        session.accept_attachment_event(
            first_edit,
            AttachmentEvent::File(Ok(file())),
            &mut pending,
        );
        input.set_value("discard");
        session.begin(&mut input, &mut pending);
        assert!(pending.is_empty());
        let (second_edit, _) = session
            .start_batch(Some(1), AttachmentBudget::new(false, &[]))
            .unwrap();
        let mut restored = session.finish(&mut pending).unwrap().input;
        assert_eq!(restored.value, "keep");
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, original);
        session.begin(&mut restored, &mut pending);
        let (reopened, _) = session
            .start_batch(Some(1), AttachmentBudget::new(false, &[]))
            .unwrap();
        assert!(
            session
                .accept_attachment_event(
                    second_edit,
                    AttachmentEvent::Settled { interrupted: true },
                    &mut pending
                )
                .is_none()
        );
        let added = file();
        let added_id = added.id.clone();
        session.accept_attachment_event(reopened, AttachmentEvent::File(Ok(added)), &mut pending);
        session.accept_attachment_event(
            reopened,
            AttachmentEvent::Settled { interrupted: false },
            &mut pending,
        );
        assert_eq!(
            pending.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            [added_id.as_str()]
        );
    }

    #[test]
    fn tab_draft_store_isolates_text_cursor_files_and_skill_per_tab() {
        use super::{SkillId, TabDraftKey, TabDraftStore};

        let mut store = TabDraftStore::default();
        let mut buf_a = TextBuffer::new(true);
        buf_a.set_value("prompt for chat A");
        buf_a.set_cursor(6, false);
        let file_a = create_pasted_image_attachment(b"img-a", "png").unwrap();
        let file_a_id = file_a.id.clone();

        let mut buf_b = TextBuffer::new(true);
        buf_b.set_value("prompt for chat B");
        buf_b.set_cursor(10, false);

        let mut buf_pending = TextBuffer::new(true);
        buf_pending.set_value("draft for new chat");

        store.save(
            TabDraftKey::Chat("a".into()),
            buf_a,
            vec![file_a],
            None,
            Vec::new(),
        );
        store.save(
            TabDraftKey::Chat("b".into()),
            buf_b,
            Vec::new(),
            None,
            Vec::new(),
        );
        store.save(
            TabDraftKey::Pending,
            buf_pending,
            Vec::new(),
            Some(SkillId::Book),
            Vec::new(),
        );

        assert!(store.has_draft(&TabDraftKey::Chat("a".into())));
        assert!(store.has_draft(&TabDraftKey::Chat("b".into())));
        assert!(store.has_draft(&TabDraftKey::Pending));
        assert!(!store.has_draft(&TabDraftKey::Chat("c".into())));

        // Empty save prunes the entry.
        store.save(
            TabDraftKey::Chat("b".into()),
            TextBuffer::new(true),
            Vec::new(),
            None,
            Vec::new(),
        );
        assert!(!store.has_draft(&TabDraftKey::Chat("b".into())));
        assert!(store.take(&TabDraftKey::Chat("b".into())).is_none());

        // Chat A keeps its exact buffer, cursor, and staged attachment.
        let restored_a = store.take(&TabDraftKey::Chat("a".into())).unwrap();
        assert_eq!(restored_a.input.value, "prompt for chat A");
        assert_eq!(restored_a.input.cursor, 6);
        assert_eq!(restored_a.files.len(), 1);
        assert_eq!(restored_a.files[0].id, file_a_id);
        assert_eq!(restored_a.skill, None);
        assert!(!store.has_draft(&TabDraftKey::Chat("a".into())));

        // Pending keeps its skill and draft independently.
        let restored_pending = store.take(&TabDraftKey::Pending).unwrap();
        assert_eq!(restored_pending.input.value, "draft for new chat");
        assert_eq!(restored_pending.skill, Some(SkillId::Book));

        // Removing a deleted chat drops only that chat's draft.
        let mut buf_d = TextBuffer::new(true);
        buf_d.set_value("temp");
        store.save(
            TabDraftKey::Chat("d".into()),
            buf_d,
            Vec::new(),
            None,
            Vec::new(),
        );
        store.remove(&TabDraftKey::Chat("d".into()));
        assert!(!store.has_draft(&TabDraftKey::Chat("d".into())));
    }
}

#[cfg(test)]
mod attachment_batch {
    use super::{AttachmentBatchId, AttachmentEvent, AttachmentUpdate, ComposerSession};
    use crate::attachments::{
        AttachmentBudget, MAX_CHARS_PER_FILE_NORMAL, MAX_CHARS_TOTAL_NORMAL,
        create_pasted_image_attachment, fit_attachments_to_budget,
    };
    use crate::models::AttachmentFile;
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    fn text_file(id: &str, text: &str) -> AttachmentFile {
        AttachmentFile {
            id: id.into(),
            name: format!("{id}.txt"),
            kind: "TXT".into(),
            size: text.len() as u64,
            chars: text.chars().count(),
            text: text.into(),
            truncated: None,
            book_meta: None,
            error: None,
        }
    }

    fn ids(files: &[AttachmentFile]) -> Vec<&str> {
        files.iter().map(|f| f.id.as_str()).collect()
    }

    fn start(
        session: &mut ComposerSession,
        total: Option<usize>,
        staged: &[AttachmentFile],
    ) -> AttachmentBatchId {
        let mut budget = AttachmentBudget::new(false, &[]);
        for file in staged {
            budget.account_staged(file);
        }
        session.start_batch(total, budget).unwrap().0
    }

    fn settled() -> AttachmentEvent {
        AttachmentEvent::Settled { interrupted: false }
    }

    #[test]
    fn early_enter_cannot_submit_and_later_send_takes_files_in_selection_order() {
        let mut session = ComposerSession::default();
        let mut staged = vec![text_file("prior", "keep")];
        let mut turns: Vec<Vec<AttachmentFile>> = Vec::new();
        let batch = start(&mut session, Some(2), &staged);
        session.accept_attachment_event(
            batch,
            AttachmentEvent::File(Ok(text_file("first", "едно"))),
            &mut staged,
        );
        turns.extend(session.take_submission_files(false, &mut staged));
        assert!(turns.is_empty());
        assert_eq!(ids(&staged), ["prior"]);

        session.accept_attachment_event(
            batch,
            AttachmentEvent::File(Ok(text_file("second", "два"))),
            &mut staged,
        );
        assert!(!session.can_submit(false));
        session.accept_attachment_event(batch, settled(), &mut staged);
        assert_eq!(ids(&staged), ["prior", "first", "second"]);
        assert!(turns.is_empty());

        turns.extend(session.take_submission_files(false, &mut staged));
        assert_eq!(turns.len(), 1);
        assert_eq!(ids(&turns[0]), ["prior", "first", "second"]);
        assert!(staged.is_empty());
    }

    #[test]
    fn cancel_a_then_late_results_cannot_clear_or_pollute_b() {
        let mut session = ComposerSession::default();
        let mut staged = vec![text_file("prior", "keep")];
        let a = start(&mut session, Some(2), &staged);
        let cancel_a = session.batch.as_ref().unwrap().cancel.clone();
        session.accept_attachment_event(
            a,
            AttachmentEvent::File(Ok(text_file("cancelled", "discard"))),
            &mut staged,
        );
        assert!(
            session
                .start_batch(Some(1), AttachmentBudget::new(false, &[]))
                .is_none()
        );
        assert!(session.cancel_batch());
        assert!(cancel_a.load(Ordering::Relaxed));

        let b = start(&mut session, Some(1), &staged);
        for event in [
            AttachmentEvent::File(Err("stale.txt".into())),
            AttachmentEvent::File(Ok(text_file("late", "discard"))),
            AttachmentEvent::Settled { interrupted: true },
        ] {
            assert!(
                session
                    .accept_attachment_event(a, event, &mut staged)
                    .is_none()
            );
        }
        assert!(!session.can_submit(false));
        assert_eq!(ids(&staged), ["prior"]);
        session.accept_attachment_event(
            b,
            AttachmentEvent::File(Ok(text_file("next", "keep"))),
            &mut staged,
        );
        assert!(matches!(
            session.accept_attachment_event(b, settled(), &mut staged),
            Some(AttachmentUpdate::Settled { failed, interrupted: false, capacity_exceeded: false }) if failed.is_empty()
        ));
        assert_eq!(ids(&staged), ["prior", "next"]);
    }

    #[test]
    fn partial_failure_keeps_unicode_prefix_and_image_without_refitting_prior_files() {
        let mut session = ComposerSession::default();
        let prior = "к".repeat(MAX_CHARS_TOTAL_NORMAL);
        let normal = "а".repeat(MAX_CHARS_PER_FILE_NORMAL);
        let remaining_prior =
            "б".repeat(MAX_CHARS_TOTAL_NORMAL - 2 * MAX_CHARS_PER_FILE_NORMAL - 2);
        let mut staged = vec![
            text_file("prior-book-mode", &prior),
            text_file("prior-normal", &normal),
            text_file("prior-short", &remaining_prior),
        ];
        let batch = start(&mut session, Some(4), &staged);
        let mut image = create_pasted_image_attachment(b"fixture", "png").unwrap();
        image.id = "image".into();
        let original_image = image.text.clone();
        for result in [
            Err("unreadable.txt".into()),
            Ok(text_file("unicode", "😀ёда")),
            Ok(image),
            Ok(text_file("overflow", "no remaining space")),
        ] {
            session.accept_attachment_event(batch, AttachmentEvent::File(result), &mut staged);
        }
        let outcome = session.accept_attachment_event(batch, settled(), &mut staged);
        assert!(
            matches!(outcome, Some(AttachmentUpdate::Settled { failed, interrupted: false, capacity_exceeded: true }) if failed == ["unreadable.txt", "overflow.txt"])
        );
        assert_eq!(
            ids(&staged),
            [
                "prior-book-mode",
                "prior-normal",
                "prior-short",
                "unicode",
                "image"
            ]
        );
        assert_eq!(&*staged[0].text, prior.as_str());
        assert_eq!(&*staged[3].text, "😀ё");
        assert_eq!(staged[3].chars, 2);
        assert_eq!(staged[3].truncated, Some(true));
        assert!(Arc::ptr_eq(&staged[4].text, &original_image));
        let mut normal = AttachmentBudget::new(false, &[]);
        assert!(!normal.account_draft(&staged));
        assert_eq!(normal.remaining(), 0);
        assert!(AttachmentBudget::new(true, &[]).account_draft(&staged));
        assert_eq!(&*staged[0].text, prior.as_str());

        let mut outgoing = session.take_submission_files(false, &mut staged).unwrap();
        assert!(fit_attachments_to_budget(&mut outgoing, false));
        assert_eq!(outgoing[0].chars, MAX_CHARS_PER_FILE_NORMAL);
        assert_eq!(&*outgoing[3].text, "😀ё");
        assert!(Arc::ptr_eq(&outgoing[4].text, &original_image));
    }

    #[test]
    fn blank_files_and_whitespace_prefixes_do_not_consume_the_last_characters() {
        let mut session = ComposerSession::default();
        let mut staged = Vec::new();
        let (id, _) = session
            .start_batch(
                Some(4),
                AttachmentBudget::from_used(false, MAX_CHARS_TOTAL_NORMAL - 2),
            )
            .unwrap();
        for file in [
            text_file("blank", "  \n"),
            text_file("empty", ""),
            text_file("prefix", "  body"),
            text_file("ok", "аж"),
        ] {
            session.accept_attachment_event(id, AttachmentEvent::File(Ok(file)), &mut staged);
        }
        let result = session.accept_attachment_event(id, settled(), &mut staged);
        assert!(
            matches!(result, Some(AttachmentUpdate::Settled { failed, capacity_exceeded: true, .. }) if failed == ["blank.txt", "empty.txt", "prefix.txt"])
        );
        assert_eq!(ids(&staged), ["ok"]);
        assert_eq!(&*staged[0].text, "аж");
    }

    #[test]
    fn dismissal_and_worker_loss_release_the_picker_and_preserve_prior_chips() {
        let mut session = ComposerSession::default();
        let mut staged = vec![text_file("prior", "keep")];
        let picker = start(&mut session, None, &staged);
        assert!(!session.can_submit(false));
        session.accept_attachment_event(picker, AttachmentEvent::Selected(0), &mut staged);
        assert!(matches!(
            session.accept_attachment_event(picker, settled(), &mut staged),
            Some(AttachmentUpdate::Settled { failed, interrupted: false, capacity_exceeded: false }) if failed.is_empty()
        ));
        let worker = start(&mut session, Some(2), &staged);
        session.accept_attachment_event(
            worker,
            AttachmentEvent::File(Ok(text_file("finished", "keep"))),
            &mut staged,
        );
        assert!(matches!(
            session.accept_attachment_event(
                worker,
                AttachmentEvent::Settled { interrupted: true },
                &mut staged
            ),
            Some(AttachmentUpdate::Settled {
                interrupted: true,
                ..
            })
        ));
        assert_eq!(ids(&staged), ["prior", "finished"]);
        assert!(session.can_submit(false));
    }

    #[test]
    fn slash_command_inference_requirement_matches_behavior() {
        use crate::commands::SlashCommandId;
        assert!(super::slash_command_requires_inference(
            SlashCommandId::Compact,
            ""
        ));
        assert!(!super::slash_command_requires_inference(
            SlashCommandId::Book,
            ""
        ));
        assert!(!super::slash_command_requires_inference(
            SlashCommandId::Book,
            "off"
        ));
        assert!(super::slash_command_requires_inference(
            SlashCommandId::Book,
            "summarize"
        ));
        for non_inf in ["", "show", "pause", "off", "budget 10", "verifier off"] {
            assert!(
                !super::slash_command_requires_inference(SlashCommandId::Goal, non_inf),
                "unexpected inference requirement for /goal {non_inf}"
            );
        }
        for inf in ["resume", "verify", "ship feature"] {
            assert!(
                super::slash_command_requires_inference(SlashCommandId::Goal, inf),
                "expected inference requirement for /goal {inf}"
            );
        }
        for cmd in [
            SlashCommandId::Switch,
            SlashCommandId::Effort,
            SlashCommandId::Usage,
            SlashCommandId::New,
            SlashCommandId::Export,
            SlashCommandId::Theme,
            SlashCommandId::Rename,
            SlashCommandId::Fork,
            SlashCommandId::Stats,
            SlashCommandId::Settings,
        ] {
            assert!(
                !super::slash_command_requires_inference(cmd, ""),
                "unexpected inference requirement for {cmd:?}"
            );
        }
    }
}
