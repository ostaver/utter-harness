use crate::app_text::Language;
use crate::models::{
    Conversation, ExportBundle, ForkOrigin, PersistedState, Role, Settings, SkillId,
    UnloadedConversationMeta, Usage,
};
use anyhow::{Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::sync::{Condvar, LazyLock, Mutex};

// The lock also pins credential access for the lifetime of the loaded profile.
static SAVE_LOCK: Mutex<SecretAccess> = Mutex::new(SecretAccess::Ready);
static WINDOW_SAVE_LOCK: Mutex<()> = Mutex::new(());
static SAVE_GEN: AtomicU64 = AtomicU64::new(0);
static LAST_WRITTEN_GEN: AtomicU64 = AtomicU64::new(0);
static BACKUP_SEQ: AtomicU64 = AtomicU64::new(0);
// A weak reference identifies the exact version on disk. Arc::make_mut
// disassociates it on edit, even when a timestamp and text length stay equal.
static SAVED_CHATS: LazyLock<Mutex<HashMap<String, Weak<Conversation>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static MANAGED_FILES: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));
static SAVE_FAILED: AtomicBool = AtomicBool::new(false);

pub fn take_save_failure() -> bool {
    SAVE_FAILED.swap(false, Ordering::Relaxed)
}

/// Marks a non-state writer failure for the app's existing error toast.
pub fn flag_save_failure() {
    SAVE_FAILED.store(true, Ordering::Relaxed);
}

#[derive(Debug)]
pub enum ProfileLockError {
    AlreadyLocked,
    AccessDenied {
        step: &'static str,
        source: std::io::Error,
    },
    Io {
        step: &'static str,
        source: std::io::Error,
    },
}

impl ProfileLockError {
    pub(crate) fn from_io(step: &'static str, source: std::io::Error) -> Self {
        if source.kind() == std::io::ErrorKind::PermissionDenied {
            Self::AccessDenied { step, source }
        } else {
            Self::Io { step, source }
        }
    }
}

impl std::fmt::Display for ProfileLockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AlreadyLocked => f.write_str("profile.lock is already held by another instance"),
            Self::AccessDenied { step, source } | Self::Io { step, source } => {
                write!(f, "{step}: {source}")
            }
        }
    }
}

impl std::error::Error for ProfileLockError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::AlreadyLocked => None,
            Self::AccessDenied { source, .. } | Self::Io { source, .. } => Some(source),
        }
    }
}

pub fn lock_profile(dir: &Path) -> std::result::Result<fs::File, ProfileLockError> {
    fs::create_dir_all(dir).map_err(|e| ProfileLockError::from_io("create profile folder", e))?;
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("profile.lock"))
        .map_err(|e| ProfileLockError::from_io("open profile.lock", e))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => Err(ProfileLockError::AlreadyLocked),
        Err(fs::TryLockError::Error(e)) => Err(ProfileLockError::from_io("lock profile.lock", e)),
    }
}

/// Dedicated ordered writer with a coalescing pending slot + monotonic generation:
/// rapid `persist()` calls collapse into the newest snapshot, and an older snapshot
/// can NEVER overwrite a newer one (even across `save_state_now` at shutdown).
struct PendingSaveState {
    next: Option<(u64, PersistedState)>,
    shutdown: bool,
}

type PendingSaveSlot = (Mutex<PendingSaveState>, Condvar);

static PENDING_SAVE: LazyLock<PendingSaveSlot> = LazyLock::new(|| {
    (
        Mutex::new(PendingSaveState {
            next: None,
            shutdown: false,
        }),
        Condvar::new(),
    )
});

static LATEST_SYNC_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

static WRITER_THREAD: LazyLock<Mutex<Option<std::thread::JoinHandle<()>>>> = LazyLock::new(|| {
    let handle = std::thread::Builder::new()
        .name("utter-state-writer".to_string())
        .spawn(|| {
            let (lock, cvar) = &*PENDING_SAVE;
            loop {
                let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                while guard.next.is_none() && !guard.shutdown {
                    guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                }
                let Some((rev, state)) = guard.next.take() else {
                    if guard.shutdown {
                        break;
                    }
                    continue;
                };
                drop(guard);
                if let Err(e) = save_state_with_gen(&state, rev) {
                    SAVE_FAILED.store(true, Ordering::Relaxed);
                    eprintln!("[utter] state save failed: {e:#}");
                }
            }
        })
        .expect("spawn state writer thread");
    Mutex::new(Some(handle))
});

/// Queues a full-state write on the ordered writer thread (coalescing).
pub fn save_state_ordered(state: PersistedState) {
    LazyLock::force(&WRITER_THREAD);
    let rev = SAVE_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let (lock, cvar) = &*PENDING_SAVE;
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if !guard.shutdown {
        guard.next = Some((rev, state));
        cvar.notify_one();
    }
}

/// Discards any queued snapshot and advances the monotonic generation before
/// writing `state` synchronously — guarantees an in-flight writer thread can
/// never clobber the final shutdown snapshot, even if the sync write fails.
pub fn save_state_now(state: &PersistedState) -> Result<()> {
    LazyLock::force(&WRITER_THREAD);
    let rev = SAVE_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    LATEST_SYNC_GEN.fetch_max(rev, Ordering::SeqCst);
    let (lock, _) = &*PENDING_SAVE;
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    guard.next = None;
    drop(guard);
    save_state_with_gen(state, rev)
}

/// Joins the background state writer before the OS profile lock is released.
pub fn shutdown_writer() {
    let (lock, cvar) = &*PENDING_SAVE;
    {
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.shutdown = true;
        guard.next = None;
    }
    cvar.notify_all();
    if let Some(handle) = WRITER_THREAD
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        let _ = handle.join();
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiCredential {
    api_key: String,
    api_origin: Option<String>,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredSecrets {
    // Only old single-key stores and pending migrations use these fields.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    api_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    api_origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    api_profile_id: Option<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    api_profiles: HashMap<String, ApiCredential>,
    #[serde(
        default,
        skip_serializing_if = "crate::providers::auth::chatgpt::ChatGptAuth::is_empty"
    )]
    chatgpt_auth: crate::providers::auth::chatgpt::ChatGptAuth,
}

/// Tracks the last persisted `StoredSecrets` for a given path so routine
/// `persist()` calls (tab switch, rename, message send) skip redundant Windows
/// DPAPI encryption and `fsync` when credentials did not change.
static LAST_WRITTEN_SECRETS: LazyLock<Mutex<Option<(PathBuf, StoredSecrets)>>> =
    LazyLock::new(|| Mutex::new(None));

#[derive(Clone)]
enum SecretAccess {
    Ready,
    Migrating,
    // Only credentials and origins from the original state, never session edits.
    Unavailable(Option<Box<StoredSecrets>>),
}

impl From<&Settings> for StoredSecrets {
    fn from(settings: &Settings) -> Self {
        let mut api_profiles = HashMap::new();
        let mut store = |id: &str, key: &str, origin: &Option<String>| {
            if !key.is_empty() {
                api_profiles.insert(
                    id.to_owned(),
                    ApiCredential {
                        api_key: key.to_owned(),
                        api_origin: origin.clone(),
                    },
                );
            }
        };
        store(
            &settings.api_profile_id,
            &settings.api_key,
            &settings.api_origin,
        );
        for profile in &settings.api_profiles {
            store(&profile.id, &profile.api_key, &profile.api_origin);
        }
        Self {
            api_profiles,
            chatgpt_auth: settings.chatgpt_auth.clone(),
            ..Default::default()
        }
    }
}

impl StoredSecrets {
    fn is_empty(&self) -> bool {
        self.api_key.is_empty() && self.api_profiles.is_empty() && self.chatgpt_auth.is_empty()
    }
}

fn legacy_api_origin(settings: &Settings) -> String {
    // An invalid stored URL must remain unbound. An empty origin cannot
    // match any provider, whereas None means "infer on first migration".
    crate::models::provider_origin(if settings.api_base_url.trim().is_empty() {
        crate::models::DEFAULT_API_BASE_URL
    } else {
        &settings.api_base_url
    })
    .unwrap_or_default()
}

// Manual Debug: secrets must stay redacted even if a future call site logs the
// struct (the derived impl would print raw API keys).
impl std::fmt::Debug for StoredSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redact = |s: &str| {
            if s.is_empty() {
                "unset"
            } else {
                "set(redacted)"
            }
        };
        f.debug_struct("StoredSecrets")
            .field("api_key", &redact(&self.api_key))
            .field("api_profiles_len", &self.api_profiles.len())
            .field("chatgpt_auth", &self.chatgpt_auth)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowBoundsState {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub maximized: bool,
}

pub fn data_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("UTTER_STATE_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let base = dirs::data_local_dir()
        .or_else(dirs::config_dir)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("Utter-Harness")
}

pub fn state_path() -> PathBuf {
    data_dir().join("state.json")
}

pub fn conversations_dir() -> PathBuf {
    data_dir().join("conversations")
}

pub fn conversations_dir_path() -> PathBuf {
    conversations_dir()
}

pub fn conversation_file_path(id: &str) -> Option<PathBuf> {
    (!id.trim().is_empty())
        .then(|| conversations_dir().join(format!("{}.json", sanitize_chat_id(id))))
}

pub fn secrets_path() -> PathBuf {
    data_dir().join("secrets.json")
}

fn pending_secrets_path() -> PathBuf {
    data_dir().join("secrets.pending.json")
}

pub fn window_bounds_path() -> PathBuf {
    data_dir().join("window.json")
}

/// Standard MCP server configuration file (`mcp.json`) inside the active profile.
pub fn mcp_config_path() -> PathBuf {
    data_dir().join("mcp.json")
}

fn open_json_reader(path: &Path) -> io::Result<BufReader<fs::File>> {
    let file = fs::File::open(path)?;
    let mut reader = BufReader::new(file);
    let first = reader.fill_buf()?;
    if first.starts_with(b"\xef\xbb\xbf") {
        reader.consume(3);
    }
    Ok(reader)
}

/// Reads a full conversation from disk via buffered streaming JSON and clears
/// any stale `tool_info.running` flags left behind by a prior crash.
fn read_full_conversation_file(path: &Path) -> Result<(Conversation, bool)> {
    let mut reader = open_json_reader(path).with_context(|| format!("open {}", path.display()))?;
    let mut conv: Conversation = serde_json::from_reader(&mut reader)
        .with_context(|| format!("parse {}", path.display()))?;
    anyhow::ensure!(!conv.id.trim().is_empty(), "blank conversation id");
    let mut repaired_running = false;
    for m in &mut conv.messages {
        if let Some(info) = m.tool_info.as_mut()
            && info.running
        {
            info.running = false;
            repaired_running = true;
        }
    }
    Ok((conv, repaired_running))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MessageSummaryRaw {
    role: Role,
    #[serde(default)]
    created_at: Option<i64>,
    #[serde(default)]
    error: Option<bool>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    usage: Option<Usage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PredictionUsageSummaryRaw {
    #[serde(default)]
    model: String,
    #[serde(default)]
    usage: Option<Usage>,
}

#[derive(Deserialize)]
struct GoalSummaryRaw {
    status: crate::goal::Status,
}

/// Streaming metadata-only projection: skips message bodies, thinking,
/// attachments, tool payloads, diffs, compaction summaries, and goal evidence.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConversationSummaryRaw {
    id: String,
    title: String,
    #[serde(default)]
    messages: Vec<MessageSummaryRaw>,
    created_at: i64,
    updated_at: i64,
    #[serde(default)]
    skill: Option<SkillId>,
    #[serde(default)]
    prediction_usage: Vec<PredictionUsageSummaryRaw>,
    #[serde(default)]
    pinned: bool,
    #[serde(default)]
    folder: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    forked_from: Option<ForkOrigin>,
    #[serde(default)]
    model_pick: Option<crate::provider::ModelPick>,
    #[serde(default)]
    auto_approve: Option<bool>,
    #[serde(
        default,
        deserialize_with = "crate::models::deserialize_display_metadata"
    )]
    goal: Option<GoalSummaryRaw>,
}

impl ConversationSummaryRaw {
    fn into_stub(self) -> Conversation {
        let mut reported_tokens: Option<u64> = None;
        let mut add_reported = |usage: Option<&Usage>| {
            if let Some(u) = usage
                && let Some(tokens) = crate::prediction_usage::reported_tokens(u)
            {
                reported_tokens = Some(reported_tokens.unwrap_or(0).saturating_add(tokens));
            }
        };
        for m in &self.messages {
            add_reported(m.usage.as_ref());
        }
        for p in &self.prediction_usage {
            add_reported(p.usage.as_ref());
        }
        let activity_events = crate::usage::collect_activity_events_from_messages(
            self.created_at,
            self.updated_at,
            self.messages.iter().map(|m| {
                (
                    m.role,
                    m.error.unwrap_or(false),
                    m.created_at,
                    m.model.as_deref(),
                    m.usage.as_ref(),
                )
            }),
            self.prediction_usage
                .iter()
                .map(|p| (p.model.as_str(), p.usage.as_ref())),
        );
        Conversation {
            id: self.id,
            title: self.title,
            messages: Vec::new(),
            created_at: self.created_at,
            updated_at: self.updated_at,
            skill: self.skill,
            goal: None,
            compaction: None,
            prediction_usage: Vec::new(),
            pinned: self.pinned,
            folder: self.folder,
            tags: self.tags,
            forked_from: self.forked_from,
            model_pick: self.model_pick,
            auto_approve: self.auto_approve,
            unloaded_meta: Some(Arc::new(UnloadedConversationMeta {
                // Running and verifying also restore paused after a restart.
                paused_goal: self
                    .goal
                    .is_some_and(|g| g.status != crate::goal::Status::Complete),
                reported_tokens,
                activity_events,
            })),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchAttachmentRaw {
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchToolInfoRaw {
    #[serde(default)]
    name: String,
    #[serde(default)]
    args: String,
    #[serde(default)]
    summary: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchMessageRaw {
    #[serde(default)]
    content: String,
    #[serde(default)]
    thinking: Option<String>,
    #[serde(default)]
    attachments: Vec<SearchAttachmentRaw>,
    #[serde(default)]
    tool_info: Option<SearchToolInfoRaw>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchConversationRaw {
    #[serde(default)]
    title: String,
    #[serde(default)]
    folder: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    messages: Vec<SearchMessageRaw>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchBookAttachmentRaw {
    #[serde(default)]
    name: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    book_meta: Option<crate::models::BookMeta>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchBookMessageRaw {
    #[serde(default)]
    content: String,
    #[serde(default)]
    thinking: Option<String>,
    #[serde(default)]
    attachments: Vec<SearchBookAttachmentRaw>,
    #[serde(default)]
    tool_info: Option<SearchToolInfoRaw>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchBookConversationRaw {
    #[serde(default)]
    title: String,
    #[serde(default)]
    skill: Option<SkillId>,
    #[serde(default)]
    folder: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    messages: Vec<SearchBookMessageRaw>,
}

/// Checks whether a persisted conversation matches `matches_text` across the
/// same fields as `ChatQuery::matches` (title, folder, tags, message content,
/// thinking, attachment names, tool name/args/summary) while skipping
/// attachment bodies and diffs during JSON deserialization.
#[allow(dead_code)]
pub fn conversation_text_matches_on_disk(id: &str, matches_text: impl Fn(&str) -> bool) -> bool {
    conversation_text_matches_on_disk_with_books(id, false, matches_text)
}

/// Same as [`conversation_text_matches_on_disk`], optionally also scanning
/// indexed `/book` attachment bodies and metadata (never base64 `IMAGE` data).
pub fn conversation_text_matches_on_disk_with_books(
    id: &str,
    include_book_bodies: bool,
    matches_text: impl Fn(&str) -> bool,
) -> bool {
    if id.trim().is_empty() {
        return false;
    }
    let path = conversations_dir().join(format!("{}.json", sanitize_chat_id(id)));
    let Ok(mut reader) = open_json_reader(&path) else {
        return false;
    };
    if !include_book_bodies {
        let Ok(conv) = serde_json::from_reader::<_, SearchConversationRaw>(&mut reader) else {
            return false;
        };
        return matches_text(&conv.title)
            || conv.folder.as_deref().is_some_and(&matches_text)
            || conv.tags.iter().any(|t| matches_text(t))
            || conv.messages.iter().any(|m| {
                matches_text(&m.content)
                    || m.thinking.as_deref().is_some_and(&matches_text)
                    || m.attachments.iter().any(|f| matches_text(&f.name))
                    || m.tool_info.as_ref().is_some_and(|i| {
                        matches_text(&i.name)
                            || matches_text(&i.args)
                            || i.summary.as_deref().is_some_and(&matches_text)
                    })
            });
    }
    let Ok(conv) = serde_json::from_reader::<_, SearchBookConversationRaw>(&mut reader) else {
        return false;
    };
    let is_book_chat = conv.skill == Some(SkillId::Book);
    matches_text(&conv.title)
        || conv.folder.as_deref().is_some_and(&matches_text)
        || conv.tags.iter().any(|t| matches_text(t))
        || conv.messages.iter().any(|m| {
            matches_text(&m.content)
                || m.thinking.as_deref().is_some_and(&matches_text)
                || m.attachments.iter().any(|f| {
                    matches_text(&f.name)
                        || (f.kind != "IMAGE"
                            && (is_book_chat || f.book_meta.is_some())
                            && (f.book_meta.as_ref().is_some_and(|meta| {
                                meta.title.as_deref().is_some_and(&matches_text)
                                    || meta.author.as_deref().is_some_and(&matches_text)
                                    || meta.toc.iter().any(|e| matches_text(&e.title))
                            }) || matches_text(&f.text)))
                })
                || m.tool_info.as_ref().is_some_and(|i| {
                    matches_text(&i.name)
                        || matches_text(&i.args)
                        || i.summary.as_deref().is_some_and(&matches_text)
                })
        })
}

/// Loads the full body and attachments of a conversation from its canonical
/// file on demand, seeding `SAVED_CHATS` when no stale flags were repaired.
pub fn load_conversation(id: &str) -> Result<Arc<Conversation>> {
    anyhow::ensure!(!id.trim().is_empty(), "blank conversation id");
    let _access = SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = conversations_dir().join(format!("{}.json", sanitize_chat_id(id)));
    let (conv, repaired_running) = read_full_conversation_file(&path)?;
    anyhow::ensure!(
        conv.id == id,
        "conversation id mismatch in {}",
        path.display()
    );
    let arc = Arc::new(conv);
    let mut saved = SAVED_CHATS.lock().unwrap_or_else(|e| e.into_inner());
    if repaired_running {
        saved.remove(id);
    } else {
        saved.insert(id.to_owned(), Arc::downgrade(&arc));
    }
    Ok(arc)
}

/// Replaces a saved in-memory conversation with a lightweight metadata stub if
/// and only if no save is pending/failed and the exact `Arc` pointer matches
/// the canonical file on disk.
pub fn unload_if_saved(conv: &Arc<Conversation>) -> Option<Arc<Conversation>> {
    if conv.is_unloaded() {
        return None;
    }
    if SAVE_GEN.load(Ordering::SeqCst) != LAST_WRITTEN_GEN.load(Ordering::SeqCst) {
        return None;
    }
    let _access = SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if SAVE_GEN.load(Ordering::SeqCst) != LAST_WRITTEN_GEN.load(Ordering::SeqCst) {
        return None;
    }
    let path = conversations_dir().join(format!("{}.json", sanitize_chat_id(&conv.id)));
    let mut saved = SAVED_CHATS.lock().unwrap_or_else(|e| e.into_inner());
    let matches_disk = saved
        .get(&conv.id)
        .is_some_and(|weak| weak.ptr_eq(&Arc::downgrade(conv)))
        && path.is_file();
    if !matches_disk {
        return None;
    }
    let stub = Arc::new(conv.to_unloaded_stub());
    saved.insert(conv.id.clone(), Arc::downgrade(&stub));
    Some(stub)
}

pub(crate) fn sanitize_chat_id(id: &str) -> String {
    // Keep normal UUIDs stable. The reserved prefix cannot collide with a
    // literal id, even on case-insensitive filesystems.
    if !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
        && !crate::harness::executor::is_windows_reserved_name(id)
    {
        return id.to_owned();
    }
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(id.as_bytes());
    let mut out = String::with_capacity(1 + digest.len() * 2);
    out.push('~');
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub(crate) fn atomic_write(path: &Path, content: &[u8]) -> Result<()> {
    atomic_write_with(path, |file| Ok(file.write_all(content)?))
}

fn atomic_write_with(path: &Path, write: impl FnOnce(&mut fs::File) -> Result<()>) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("create dir {}", parent.display()))?;
    }
    let tmp = path.with_file_name(format!(".utter-{}.tmp", uuid::Uuid::new_v4().simple()));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        // Replacement must not make private credentials or exported chats world-readable.
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(&tmp)
        .with_context(|| format!("create temp {}", tmp.display()))?;
    let write_res = write(&mut file).and_then(|()| Ok(file.sync_all()?));
    drop(file);
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("write temp {}", tmp.display()));
    }

    // Brief retry on Windows AV/indexer transient locks.
    let mut last_err = None;
    for attempt in 0..4 {
        match fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = Some(e);
                if attempt < 3 {
                    std::thread::sleep(std::time::Duration::from_millis(20 * (attempt + 1)));
                }
            }
        }
    }
    // A copy could truncate a valid destination on a failed replacement.
    let _ = fs::remove_file(&tmp);
    Err(last_err.expect("rename attempted")).with_context(|| format!("replace {}", path.display()))
}

fn backup_corrupt_file(path: &Path) -> Option<PathBuf> {
    if !path.exists() {
        return None;
    }
    let ts = Utc::now().timestamp_millis();
    let seq = BACKUP_SEQ.fetch_add(1, Ordering::Relaxed);
    let stem = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("state.json");
    let bak = path.with_file_name(format!("{stem}.corrupt-{ts}-{seq}.bak"));
    fs::copy(path, &bak).ok()?;
    Some(bak)
}

/// Moves a duplicate conversation out of the active `*.json` namespace. If
/// the rename is blocked (for example by an AV lock), make a copy in backups
/// and leave the original unmanaged; the save path will never prune it.
fn quarantine_conversation_file(path: &Path) -> Option<PathBuf> {
    preserve_file_with_tag(path, "duplicate")
}

fn preserve_file_with_tag(path: &Path, tag: &str) -> Option<PathBuf> {
    let ts = Utc::now().timestamp_millis();
    let seq = BACKUP_SEQ.fetch_add(1, Ordering::Relaxed);
    let stem = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("conversation.json");
    let bak = path.with_file_name(format!("{stem}.{tag}-{ts}-{seq}.bak"));
    if fs::rename(path, &bak).is_ok() {
        return Some(bak);
    }
    let dir = data_dir().join("backups");
    fs::create_dir_all(&dir).ok()?;
    let copy = dir.join(format!("{tag}-{ts}-{seq}.json"));
    fs::copy(path, &copy).ok()?;
    Some(copy)
}

#[cfg(windows)]
fn dpapi(bytes: &[u8], protect: bool) -> Result<Vec<u8>> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into()?,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: DPAPI only reads the input for this call. A successful call
    // returns an owned buffer which must be released with LocalFree.
    unsafe {
        let ok = if protect {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        anyhow::ensure!(!output.pbData.is_null(), "empty DPAPI result");
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData.cast());
        Ok(bytes)
    }
}

#[cfg(windows)]
#[derive(Serialize, Deserialize)]
struct ProtectedSecrets {
    dpapi: Vec<u8>,
}

fn encode_secrets(sec: &StoredSecrets) -> Result<Vec<u8>> {
    let raw = serde_json::to_vec(sec)?;
    #[cfg(windows)]
    let raw = serde_json::to_vec(&ProtectedSecrets {
        dpapi: dpapi(&raw, true)?,
    })?;
    Ok(raw)
}

fn load_secrets(path: &Path) -> Result<Option<StoredSecrets>> {
    let raw = match fs::read_to_string(path) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // A dangling link is not an absent file we can safely replace.
            match path.symlink_metadata() {
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                _ => return Err(e.into()),
            }
        }
        Err(e) => return Err(e.into()),
    };
    let value: serde_json::Value = serde_json::from_str(raw.trim_start_matches('\u{feff}'))?;
    let value = if value.get("dpapi").is_some() {
        #[cfg(windows)]
        {
            let protected: ProtectedSecrets = serde_json::from_value(value)?;
            serde_json::from_slice(&dpapi(&protected.dpapi, false)?)?
        }
        #[cfg(not(windows))]
        anyhow::bail!("Windows credentials cannot be decrypted here");
    } else {
        value
    };
    // Recognize legacy stores containing only the retired key, but never load it.
    anyhow::ensure!(
        [
            "apiKey",
            "ablApiKey",
            "chatgptAuth",
            "apiProfiles",
            "apiProfileId"
        ]
        .iter()
        .any(|k| value.get(k).is_some()),
        "unknown credential format"
    );
    Ok(Some(serde_json::from_value(value)?))
}

pub fn load_window_bounds() -> Option<WindowBoundsState> {
    let raw = fs::read_to_string(window_bounds_path()).ok()?;
    let clean = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw);
    let b = serde_json::from_str::<WindowBoundsState>(clean).ok()?;
    if b.width.is_finite()
        && b.height.is_finite()
        && b.x.is_finite()
        && b.y.is_finite()
        && b.width >= 640.0
        && b.height >= 420.0
        && b.width <= 16_384.0
        && b.height <= 16_384.0
    {
        Some(b)
    } else {
        None
    }
}

pub fn save_window_bounds(bounds: WindowBoundsState) -> Result<()> {
    let _guard = WINDOW_SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let json = serde_json::to_vec_pretty(&bounds)?;
    atomic_write(&window_bounds_path(), &json)
}

#[derive(Debug)]
enum StorageWarning {
    CorruptState {
        backup: Option<String>,
    },
    StateRead {
        error: String,
        backup: Option<String>,
    },
    LegacyBackup {
        error: String,
    },
    Duplicates {
        count: usize,
    },
    UnreadableChats,
    CorruptChats {
        count: usize,
    },
    PendingSecrets {
        error: String,
    },
    CredentialsUnavailable,
}

#[derive(Debug)]
pub struct StorageWarnings(Vec<StorageWarning>);

impl StorageWarnings {
    pub fn message(&self, language: Language) -> String {
        self.0
            .iter()
            .map(|warning| match warning {
                StorageWarning::CorruptState { backup } => {
                    language.storage_corrupt_state(backup.as_deref())
                }
                StorageWarning::StateRead { error, backup } => {
                    language.storage_state_read(error, backup.as_deref())
                }
                StorageWarning::LegacyBackup { error } => language.storage_legacy_backup(error),
                StorageWarning::Duplicates { count } => language.storage_duplicates(*count),
                StorageWarning::UnreadableChats => language.unreadable_chat().to_owned(),
                StorageWarning::CorruptChats { count } => language.storage_corrupt_chats(*count),
                StorageWarning::PendingSecrets { error } => language.storage_pending_secrets(error),
                StorageWarning::CredentialsUnavailable => {
                    language.credentials_unavailable().to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("; ")
    }
}

#[allow(dead_code)]
pub fn load_state() -> PersistedState {
    load_state_with_warning().0
}

pub fn load_state_with_warning() -> (PersistedState, Option<StorageWarnings>) {
    let mut access = SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = state_path();
    let mut warnings: Vec<StorageWarning> = Vec::new();

    // Parse a successfully-read state.json body, backing up + warning on corruption.
    let parse_state = |raw: String, warnings: &mut Vec<StorageWarning>| -> PersistedState {
        let clean = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw);
        match serde_json::from_str::<PersistedState>(clean) {
            Ok(parsed) => parsed,
            Err(_) => {
                let backup = backup_corrupt_file(&path).map(|bak| {
                    bak.file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("backup")
                        .to_owned()
                });
                warnings.push(StorageWarning::CorruptState { backup });
                PersistedState::default()
            }
        }
    };

    let mut state = match fs::read_to_string(&path) {
        Ok(raw) => parse_state(raw, &mut warnings),
        Err(e) => {
            // `NotFound` is a fresh install. Any other read failure (AV /
            // indexer sharing violation, permissions, transient I/O) must NOT
            // load defaults silently: the next persist would overwrite the
            // user's settings with them. Retry briefly, then preserve the
            // unreadable file via rename before falling back.
            if e.kind() == std::io::ErrorKind::NotFound {
                PersistedState::default()
            } else {
                let mut last_err = e;
                let mut recovered: Option<PersistedState> = None;
                for _ in 0..5 {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    match fs::read_to_string(&path) {
                        Ok(raw) => {
                            recovered = Some(parse_state(raw, &mut warnings));
                            break;
                        }
                        Err(retry_err) => last_err = retry_err,
                    }
                }
                match recovered {
                    Some(parsed) => parsed,
                    None => {
                        // Rename so the unreadable original is preserved (a
                        // plain default-load would let the next persist
                        // destroy it); a fresh state.json is written in its place.
                        let ts = chrono::Utc::now().format("%Y%m%d-%H%M%S");
                        let bak = path.with_extension(format!("json.read-error-{ts}.bak"));
                        let preserved = fs::rename(&path, &bak).is_ok();
                        let backup = preserved.then(|| {
                            bak.file_name()
                                .and_then(|name| name.to_str())
                                .unwrap_or("backup")
                                .to_owned()
                        });
                        warnings.push(StorageWarning::StateRead {
                            error: last_err.to_string(),
                            backup,
                        });
                        PersistedState::default()
                    }
                }
            }
        }
    };

    // Load split per-conversation files from conversations/ (merges with any legacy inline chats)
    let mut managed = MANAGED_FILES.lock().unwrap_or_else(|e| e.into_inner());
    managed.clear();
    let mut saved = SAVED_CHATS.lock().unwrap_or_else(|e| e.into_inner());
    saved.clear();
    *LAST_WRITTEN_SECRETS
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;

    // Legacy inline duplicates, stale running tool flags, and pre-migration
    // backups must run even when `conversations/` does not exist yet.
    let mut inline_ids = HashSet::new();
    let mut inline_duplicates = 0usize;
    for conv in &mut state.conversations {
        if conv.id.trim().is_empty() {
            continue;
        }
        if !inline_ids.insert(conv.id.clone()) {
            let recovered = format!("{}-recovered-{}", conv.id, uuid::Uuid::new_v4().simple());
            Arc::make_mut(conv).id = recovered;
            inline_duplicates += 1;
        }
        if conv
            .messages
            .iter()
            .any(|m| m.tool_info.as_ref().is_some_and(|i| i.running))
        {
            for m in &mut Arc::make_mut(conv).messages {
                if let Some(info) = m.tool_info.as_mut()
                    && info.running
                {
                    info.running = false;
                }
            }
        }
    }
    let inline_snapshot: Vec<Arc<Conversation>> = state.conversations.to_vec();
    if !inline_snapshot.is_empty()
        && let Err(error) = backup_conversations_before_import(&inline_snapshot)
    {
        // Fail closed: keep every legacy record under a fresh ID so a
        // same-ID file cannot replace the only remaining copy.
        for conv in &mut state.conversations {
            let recovered = format!("{}-recovered-{}", conv.id, uuid::Uuid::new_v4().simple());
            Arc::make_mut(conv).id = recovered;
        }
        warnings.push(StorageWarning::LegacyBackup {
            error: format!("{error:#}"),
        });
    }
    let mut by_id: HashMap<String, Arc<Conversation>> = state
        .conversations
        .drain(..)
        .filter(|c| !c.id.trim().is_empty())
        .map(|c| (c.id.clone(), c))
        .collect();
    let mut file_ids: HashMap<String, String> = HashMap::new();
    let mut winner_files: HashMap<String, String> = HashMap::new();
    let mut duplicate_ids: HashSet<String> = HashSet::new();
    let mut corrupt_chats = 0usize;
    let mut unreadable = false;

    let conv_dir = conversations_dir();
    if let Ok(entries) = fs::read_dir(&conv_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let fname = p
                .file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.to_string());
            match open_json_reader(&p) {
                Ok(mut reader) => {
                    match serde_json::from_reader::<_, ConversationSummaryRaw>(&mut reader) {
                        Ok(raw) if !raw.id.trim().is_empty() => {
                            let duplicate = by_id.contains_key(&raw.id);
                            if duplicate {
                                duplicate_ids.insert(raw.id.clone());
                            }
                            if let Some(name) = fname.clone() {
                                file_ids.insert(name, raw.id.clone());
                            }
                            let replace = by_id
                                .get(&raw.id)
                                .is_none_or(|prev| raw.updated_at >= prev.updated_at);
                            if replace {
                                if let Some(name) = fname.clone() {
                                    managed.insert(name.clone());
                                    winner_files.insert(raw.id.clone(), name);
                                }
                                let conv = Arc::new(raw.into_stub());
                                // A previous duplicate may have seeded this
                                // weak ref; never leave it pointing at a file
                                // that is about to be quarantined.
                                saved.remove(&conv.id);
                                by_id.insert(conv.id.clone(), conv);
                            }
                        }
                        Err(err) if err.is_io() => unreadable = true,
                        _ => {
                            corrupt_chats += 1;
                            if backup_corrupt_file(&p).is_some()
                                && let Some(name) = fname
                            {
                                managed.insert(name);
                            }
                        }
                    }
                }
                Err(_) => unreadable = true,
            }
        }

        // A duplicate loser must never become eligible for pruning merely
        // because the winner has the same conversation ID. Quarantine it;
        // if the OS refuses, leaving it unmanaged is deliberately fail-safe.
        for (name, id) in &file_ids {
            if duplicate_ids.contains(id) && winner_files.get(id) != Some(name) {
                managed.remove(name);
                if quarantine_conversation_file(&conv_dir.join(name)).is_none() {
                    unreadable = true;
                }
            }
        }

        // Eagerly load the active conversation and any non-canonical winning
        // files; keep closed canonical conversations as lightweight stubs.
        let active_id = state.active_id.as_deref();
        for (id, conv) in &mut by_id {
            if !conv.is_unloaded() {
                continue;
            }
            let Some(fname) = winner_files.get(id) else {
                continue;
            };
            let winner_path = conv_dir.join(fname);
            let canonical = conv_dir.join(format!("{}.json", sanitize_chat_id(id)));
            let is_canonical = winner_path == canonical;
            if active_id == Some(id.as_str()) || !is_canonical {
                match read_full_conversation_file(&winner_path) {
                    Ok((full, repaired_running)) => {
                        let full = Arc::new(full);
                        if is_canonical && !repaired_running {
                            saved.insert(id.clone(), Arc::downgrade(&full));
                        } else {
                            saved.remove(id);
                        }
                        *conv = full;
                    }
                    Err(_) => unreadable = true,
                }
            } else {
                saved.insert(id.clone(), Arc::downgrade(conv));
            }
        }
    }

    if inline_duplicates > 0 || !duplicate_ids.is_empty() {
        warnings.push(StorageWarning::Duplicates {
            count: inline_duplicates + duplicate_ids.len(),
        });
    }
    if unreadable {
        warnings.push(StorageWarning::UnreadableChats);
    }
    if corrupt_chats > 0 {
        warnings.push(StorageWarning::CorruptChats {
            count: corrupt_chats,
        });
    }

    let mut merged: Vec<Arc<Conversation>> = by_id.into_values().collect();
    merged.sort_by_key(|c| std::cmp::Reverse(c.updated_at));
    state.conversations = merged;

    let settings = &mut state.settings;
    let primary = load_secrets(&secrets_path());
    let pending_path = pending_secrets_path();
    let pending = match load_secrets(&pending_path) {
        Err(error) => {
            // A damaged or temporarily unreadable pending migration must not
            // permanently block every later save. Preserve it under a backup
            // name first; if preservation fails, the original error remains
            // fail-closed and no credential file is overwritten.
            if preserve_file_with_tag(&pending_path, "read-error").is_some() {
                warnings.push(StorageWarning::PendingSecrets {
                    error: format!("{error:#}"),
                });
            }
            Err(error)
        }
        Ok(value) => Ok(value),
    };
    let mut legacy_origin = legacy_api_origin(settings);
    if !settings.api_key.is_empty() {
        settings.api_origin = Some(legacy_origin.clone());
    }
    *access = if primary.is_err() || pending.is_err() {
        settings.secrets_unavailable = true;
        warnings.push(StorageWarning::CredentialsUnavailable);
        // If the primary store is inaccessible, a lightweight save must not
        // discard inline credentials or bind old keys to an edited endpoint.
        let original = (!matches!(pending, Ok(Some(_)))).then(|| {
            Box::new(StoredSecrets {
                api_origin: Some(legacy_origin.clone()),
                api_profile_id: Some(settings.api_profile_id.clone()),
                api_key: settings.api_key.clone(),
                ..Default::default()
            })
        });
        SecretAccess::Unavailable(original)
    } else if matches!(pending, Ok(Some(_))) {
        SecretAccess::Migrating
    } else {
        SecretAccess::Ready
    };

    // Inline legacy keys take precedence, followed by any interrupted migration.
    // Explicit bindings in the primary store always beat inferred origins.
    let mut legacy_id = None;
    for mut sec in [pending, primary]
        .into_iter()
        .filter_map(Result::ok)
        .flatten()
    {
        // A pending migration pins the original slot even if the user
        // switched providers while the legacy store was locked.
        legacy_id = sec.api_profile_id.or(legacy_id);
        if let Some(origin) = sec.api_origin {
            legacy_origin = origin;
        }
        if !sec.api_key.is_empty() {
            sec.api_profiles.insert(
                legacy_id
                    .as_ref()
                    .unwrap_or(&settings.api_profile_id)
                    .clone(),
                ApiCredential {
                    api_key: sec.api_key,
                    api_origin: Some(legacy_origin.clone()),
                },
            );
        }
        // Never infer a profile binding from editable state, even if the
        // stored credential has no origin. An unbound key stays withheld.
        if settings.api_key.is_empty()
            && let Some(credential) = sec.api_profiles.remove(&settings.api_profile_id)
        {
            settings.api_key = credential.api_key;
            settings.api_origin = credential.api_origin;
        }
        for profile in &mut settings.api_profiles {
            if profile.api_key.is_empty()
                && let Some(credential) = sec.api_profiles.remove(&profile.id)
            {
                profile.api_key = credential.api_key;
                profile.api_origin = credential.api_origin;
            }
        }
        if settings.chatgpt_auth.is_empty() && !sec.chatgpt_auth.is_empty() {
            settings.chatgpt_auth = sec.chatgpt_auth;
        }
    }
    if settings.provider_mode.is_none() && state.intro_seen && !settings.chatgpt_auth.is_signed_in()
    {
        // Existing profiles upgrading from API-key-only versions keep API-key mode.
        settings.provider_mode = Some(crate::models::ProviderMode::ApiKey);
    }

    // Older subscription sign-ins saved Low even when the model was automatic.
    if settings.chatgpt_auth.is_signed_in()
        && settings
            .provider_mode
            .is_none_or(|mode| mode == crate::models::ProviderMode::ChatGpt)
        && settings.model.trim().is_empty()
        && settings.reasoning_effort == "low"
    {
        crate::providers::auth::chatgpt::DEFAULT_CHATGPT_REASONING_EFFORT
            .clone_into(&mut settings.reasoning_effort);
    }
    let warning = (!warnings.is_empty()).then_some(StorageWarnings(warnings));
    (state, warning)
}

fn is_false_ref(b: &bool) -> bool {
    !*b
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LightState<'a> {
    conversations: [Conversation; 0],
    active_id: &'a Option<String>,
    settings: &'a Settings,
    theme: crate::theme::ThemeMode,
    sidebar_collapsed: bool,
    intro_seen: bool,
    #[serde(default)]
    open_tabs: &'a Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pinned_tabs: &'a Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_dark_theme: Option<crate::theme::ThemeMode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sidebar_folders: &'a Vec<String>,
    #[serde(default, skip_serializing_if = "is_false_ref")]
    search_book_bodies: bool,
}

#[allow(dead_code)]
pub fn save_state(state: &PersistedState) -> Result<()> {
    let rev = SAVE_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    save_state_with_gen(state, rev)
}

fn remove_if_present(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        res => Ok(res?),
    }
}

#[derive(Default)]
struct FileTransaction {
    originals: Vec<(PathBuf, Option<Vec<u8>>)>,
    seen: HashSet<PathBuf>,
}

impl FileTransaction {
    fn capture(&mut self, path: &Path) -> Result<()> {
        if self.seen.contains(path) {
            return Ok(());
        }
        // A symlink or directory is never a safe file to replace or roll back.
        if let Ok(metadata) = fs::symlink_metadata(path) {
            anyhow::ensure!(metadata.is_file(), "not a regular file: {}", path.display());
        }
        let original = match fs::read(path) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(e).with_context(|| format!("read before save {}", path.display()));
            }
        };
        self.seen.insert(path.to_path_buf());
        self.originals.push((path.to_path_buf(), original));
        Ok(())
    }

    fn write(&mut self, path: &Path, content: &[u8]) -> Result<()> {
        self.capture(path)?;
        atomic_write(path, content)
    }

    fn remove(&mut self, path: &Path) -> Result<()> {
        self.capture(path)?;
        remove_if_present(path)
    }

    fn rollback(&self) -> Result<()> {
        let mut first_error = None;
        for (path, original) in self.originals.iter().rev() {
            let result = match original {
                Some(bytes) => atomic_write(path, bytes),
                None => remove_if_present(path),
            };
            if let Err(e) = result
                && first_error.is_none()
            {
                first_error = Some(e.context(format!("roll back {}", path.display())));
            }
        }
        match first_error {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

#[cfg(windows)]
fn conversation_file_key(name: &str) -> String {
    name.to_lowercase()
}

#[cfg(not(windows))]
fn conversation_file_key(name: &str) -> String {
    name.to_string()
}

fn save_state_with_gen(state: &PersistedState, rev: u64) -> Result<()> {
    let mut access = SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // Never let an older queued snapshot overwrite a newer write (e.g. shutdown),
    // even if a synchronous shutdown save failed transiently.
    if rev < LAST_WRITTEN_GEN.load(Ordering::SeqCst) || rev < LATEST_SYNC_GEN.load(Ordering::SeqCst)
    {
        return Ok(());
    }
    let dir = data_dir();
    fs::create_dir_all(&dir).with_context(|| format!("create dir {}", dir.display()))?;
    let conv_dir = conversations_dir();
    fs::create_dir_all(&conv_dir).with_context(|| format!("create dir {}", conv_dir.display()))?;

    let mut managed = MANAGED_FILES.lock().unwrap_or_else(|e| e.into_inner());
    let mut saved = SAVED_CHATS.lock().unwrap_or_else(|e| e.into_inner());
    // Work on copies so a failed multi-file save cannot corrupt the load/save
    // bookkeeping even when the filesystem rollback itself needs a retry.
    let mut next_managed = managed.clone();
    let mut next_saved = saved.clone();
    let mut next_access = access.clone();
    let mut next_written_secrets: Option<(PathBuf, StoredSecrets)> = None;
    let mut transaction = FileTransaction::default();

    let result = (|| -> Result<()> {
        // Validate the complete snapshot before touching any file. In
        // particular, a duplicate late in the vector must not leave earlier
        // conversations written and the rest of the save partially applied.
        anyhow::ensure!(
            !state.settings.api_profile_id.is_empty(),
            "blank API profile id"
        );
        let mut profile_ids = HashSet::new();
        for profile in &state.settings.api_profiles {
            anyhow::ensure!(
                !profile.id.is_empty()
                    && profile.id != state.settings.api_profile_id
                    && profile_ids.insert(&profile.id),
                "invalid or duplicate API profile id"
            );
        }
        let mut live_names = HashSet::with_capacity(state.conversations.len());
        let mut live_keys = HashSet::with_capacity(state.conversations.len());
        let mut live_ids = HashSet::with_capacity(state.conversations.len());
        let mut planned = Vec::with_capacity(state.conversations.len());
        for conv in &state.conversations {
            anyhow::ensure!(!conv.id.trim().is_empty(), "blank conversation id");
            anyhow::ensure!(
                live_ids.insert(conv.id.clone()),
                "duplicate conversation id"
            );
            let fname = format!("{}.json", sanitize_chat_id(&conv.id));
            anyhow::ensure!(
                live_keys.insert(conversation_file_key(&fname)),
                "duplicate conversation file"
            );
            live_names.insert(fname.clone());
            planned.push((
                conv,
                fname,
                conv_dir.join(format!("{}.json", sanitize_chat_id(&conv.id))),
            ));
        }

        // 1. Write changed conversations, but do not prune anything yet.
        for (conv, fname, path) in planned {
            let unchanged = next_saved
                .get(&conv.id)
                .is_some_and(|old| old.ptr_eq(&Arc::downgrade(conv)))
                && path.try_exists()?;
            if !unchanged {
                // Never replace a conversation we couldn't read during startup.
                anyhow::ensure!(
                    next_managed.contains(&fname) || !path.try_exists()?,
                    "unmanaged conversation file"
                );
                if conv.is_unloaded() {
                    // Fail closed: never overwrite a full conversation file with an unloaded stub.
                    anyhow::ensure!(path.try_exists()?, "missing file for unloaded conversation");
                    let (mut full, _) = read_full_conversation_file(&path)?;
                    anyhow::ensure!(
                        full.id == conv.id,
                        "conversation id mismatch in {}",
                        path.display()
                    );
                    full.title = conv.title.clone();
                    full.updated_at = conv.updated_at;
                    full.skill = conv.skill;
                    full.pinned = conv.pinned;
                    full.folder = conv.folder.clone();
                    full.tags = conv.tags.clone();
                    full.forked_from = conv.forked_from.clone();
                    full.model_pick.clone_from(&conv.model_pick);
                    full.auto_approve = conv.auto_approve;
                    transaction.write(&path, &serde_json::to_vec_pretty(&full)?)?;
                } else {
                    transaction.write(&path, &serde_json::to_vec_pretty(conv)?)?;
                }
                next_managed.insert(fname);
                next_saved.insert(conv.id.clone(), Arc::downgrade(conv));
            }
        }
        next_saved.retain(|_, weak| weak.strong_count() > 0);

        // 2. Never touch an unreadable credential file. If a legacy key or
        // endpoint would otherwise be lost, protect the original before replacing
        // state.json. A later unlocked save finishes this migration.
        let mut finish_migration = false;
        match &mut next_access {
            SecretAccess::Unavailable(original) => {
                if let Some(legacy) = original
                    && (!legacy.is_empty()
                        || legacy.api_profile_id.as_ref() != Some(&state.settings.api_profile_id)
                        || Some(legacy_api_origin(&state.settings)) != legacy.api_origin)
                {
                    let path = pending_secrets_path();
                    anyhow::ensure!(
                        matches!(path.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound),
                        "cannot preserve legacy credentials"
                    );
                    transaction.write(&path, &encode_secrets(legacy)?)?;
                    *original = None;
                }
            }
            _ if !state.settings.secrets_unavailable => {
                let secrets = StoredSecrets::from(&state.settings);
                let sec_path = secrets_path();
                let already_saved = !matches!(next_access, SecretAccess::Migrating)
                    && LAST_WRITTEN_SECRETS
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_ref()
                        .is_some_and(|(p, prev)| {
                            p == &sec_path
                                && prev == &secrets
                                && if secrets.is_empty() {
                                    !sec_path.exists()
                                } else {
                                    sec_path.exists()
                                }
                        });
                if !already_saved {
                    if secrets.is_empty() {
                        transaction.remove(&sec_path)?;
                    } else {
                        transaction.write(&sec_path, &encode_secrets(&secrets)?)?;
                    }
                    next_written_secrets = Some((sec_path, secrets));
                }
                if matches!(next_access, SecretAccess::Migrating) {
                    transaction.remove(&pending_secrets_path())?;
                    finish_migration = true;
                }
            }
            _ => {}
        }
        if finish_migration {
            next_access = SecretAccess::Ready;
        }

        // 3. Write lightweight state.json without cloning conversations or storing secret keys.
        let light_state = LightState {
            conversations: [],
            active_id: &state.active_id,
            settings: &state.settings,
            theme: state.theme,
            sidebar_collapsed: state.sidebar_collapsed,
            intro_seen: state.intro_seen,
            open_tabs: &state.open_tabs,
            pinned_tabs: &state.pinned_tabs,
            last_dark_theme: state.last_dark_theme,
            sidebar_folders: &state.sidebar_folders,
            search_book_bodies: state.search_book_bodies,
        };
        let json = serde_json::to_vec_pretty(&light_state)?;
        transaction.write(&state_path(), &json)?;

        // 4. Prune only after every replacement succeeded. The transaction
        // still covers these removals, so a failure restores deleted chats too.
        for name in next_managed
            .difference(&live_names)
            .cloned()
            .collect::<Vec<_>>()
        {
            transaction.remove(&conv_dir.join(&name))?;
            next_managed.remove(&name);
        }
        Ok(())
    })();

    match result {
        Ok(()) => {
            *access = next_access;
            *managed = next_managed;
            *saved = next_saved;
            if let Some(cached) = next_written_secrets {
                *LAST_WRITTEN_SECRETS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(cached);
            }
            LAST_WRITTEN_GEN.store(rev, Ordering::SeqCst);
            Ok(())
        }
        Err(error) => {
            let rollback = transaction.rollback();
            match rollback {
                Ok(()) => Err(error),
                Err(rollback_error) => Err(error.context(format!(
                    "additionally, filesystem rollback failed: {rollback_error:#}"
                ))),
            }
        }
    }
}

pub fn export_conversation_markdown(chat: &Conversation) -> String {
    let mut out = String::new();
    out.push_str(&format!("# {}\n\n", chat.title));
    if let Some(comp) = &chat.compaction {
        out.push_str("> **Compacted earlier context**\n>\n");
        for line in comp.summary.lines() {
            out.push_str(&format!("> {line}\n"));
        }
        out.push('\n');
    }
    for msg in &chat.messages {
        let heading = match msg.role {
            Role::User => "## User",
            Role::Assistant => "## Utter",
            Role::System => "## System",
            Role::Tool => "## Tool",
        };
        out.push_str(heading);
        if let Some(model) = &msg.model {
            out.push_str(&format!(" ({model})"));
        }
        out.push_str("\n\n");
        if !msg.attachments.is_empty() {
            let names: Vec<&str> = msg.attachments.iter().map(|a| a.name.as_str()).collect();
            out.push_str(&format!("*Attachments: {}*\n\n", names.join(", ")));
        }
        if let Some(thinking) = &msg.thinking
            && !thinking.trim().is_empty()
        {
            out.push_str("<details>\n<summary>Thinking</summary>\n\n");
            out.push_str(thinking.trim());
            out.push_str("\n\n</details>\n\n");
        }
        if let Some(calls) = &msg.tool_calls
            && !calls.is_empty()
        {
            out.push_str("**Tool calls:**\n");
            for c in calls {
                out.push_str(&format!("- `{}`(`{}`)\n", c.name, c.arguments.trim()));
            }
            out.push('\n');
        }
        out.push_str(msg.content.trim());
        out.push_str("\n\n");
        out.push_str("---\n\n");
    }
    out
}

// Keep both sides of the versioned JSON format under the same on-disk limit.
pub(crate) const MAX_IMPORT_BYTES: usize = 512 * 1024 * 1024;

struct ExportWriter<W> {
    writer: W,
    remaining: usize,
}

impl<W: Write> Write for ExportWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > self.remaining {
            return Err(std::io::Error::other(format!(
                "Chat export exceeds the {} MiB import limit.",
                MAX_IMPORT_BYTES / (1024 * 1024)
            )));
        }
        let written = self.writer.write(bytes)?;
        self.remaining -= written;
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.writer.flush()
    }
}

pub(crate) fn export_all_json(path: &Path, conversations: &[Arc<Conversation>]) -> Result<()> {
    atomic_write_with(path, |file| {
        write_bundle(file, conversations, MAX_IMPORT_BYTES)
    })
}

// Allowlist portable fields without cloning messages or exposing profile-local routes.
#[derive(Serialize)]
#[serde(remote = "Conversation", rename_all = "camelCase")]
struct PortableFields {
    id: String,
    title: String,
    messages: Vec<crate::models::Message>,
    created_at: i64,
    updated_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    skill: Option<SkillId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    goal: Option<crate::goal::Goal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    compaction: Option<crate::models::CompactionState>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    prediction_usage: Vec<crate::prediction_usage::PredictionUsage>,
    #[serde(skip_serializing_if = "is_false_ref")]
    pinned: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    folder: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    forked_from: Option<ForkOrigin>,
}

#[derive(Serialize)]
#[serde(transparent)]
struct PortableChat<'a>(#[serde(with = "PortableFields")] &'a Conversation);

struct BundleConversations<'a>(&'a [Arc<Conversation>]);

impl Serialize for BundleConversations<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::{Error as _, SerializeSeq};
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        let conv_dir = conversations_dir();
        for conv in self.0 {
            if conv.is_unloaded() {
                let path = conv_dir.join(format!("{}.json", sanitize_chat_id(&conv.id)));
                let (full, _) = read_full_conversation_file(&path).map_err(S::Error::custom)?;
                if full.id != conv.id {
                    return Err(S::Error::custom(format!(
                        "conversation id mismatch in {}",
                        path.display()
                    )));
                }
                seq.serialize_element(&PortableChat(&full))?;
            } else {
                seq.serialize_element(&PortableChat(conv))?;
            }
        }
        seq.end()
    }
}

fn write_bundle(
    file: &mut fs::File,
    conversations: &[Arc<Conversation>],
    limit: usize,
) -> Result<()> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Export<'a> {
        version: u32,
        exported_at: String,
        conversations: BundleConversations<'a>,
    }
    let bundle = Export {
        version: 1,
        exported_at: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        conversations: BundleConversations(conversations),
    };
    let mut writer = BufWriter::new(ExportWriter {
        writer: file,
        remaining: limit,
    });
    serde_json::to_writer(&mut writer, &bundle)?;
    writer.flush()?;
    Ok(())
}

#[derive(Debug)]
pub(crate) enum ImportError {
    Read(std::io::Error),
    TooLarge,
    InvalidUtf8,
    InvalidJson { line: usize, column: usize },
    InvalidFormat,
    Empty,
    InvalidIds,
}

pub(crate) fn read_import_json(path: &Path) -> Result<Vec<Conversation>, ImportError> {
    let file = fs::File::open(path).map_err(ImportError::Read)?;
    let metadata = file.metadata().map_err(ImportError::Read)?;
    if !metadata.is_file() {
        return Err(ImportError::InvalidFormat);
    }
    if metadata.len() > MAX_IMPORT_BYTES as u64 {
        return Err(ImportError::TooLarge);
    }
    parse_import_json(file, MAX_IMPORT_BYTES)
}

fn parse_import_json(input: impl Read, limit: usize) -> Result<Vec<Conversation>, ImportError> {
    // Check the sentinel byte as well as metadata: a file can grow after open.
    let mut reader = BufReader::new(input.take(limit as u64 + 1));
    let first = reader.fill_buf().map_err(ImportError::Read)?;
    if first.starts_with(b"\xef\xbb\xbf") {
        reader.consume(3);
    }
    // Accept legacy arrays without buffering an untyped copy of the bundle.
    let array = loop {
        let bytes = reader.fill_buf().map_err(ImportError::Read)?;
        if let Some(&byte) = bytes.iter().find(|b| !b.is_ascii_whitespace()) {
            if !byte.is_ascii() {
                return Err(ImportError::InvalidUtf8);
            }
            break byte == b'[';
        }
        if bytes.is_empty() {
            break false;
        }
        let len = bytes.len();
        reader.consume(len);
    };
    let result = if array {
        serde_json::from_reader::<_, Vec<Conversation>>(&mut reader)
    } else {
        serde_json::from_reader::<_, ExportBundle>(&mut reader).map(|bundle| bundle.conversations)
    };
    if reader.get_ref().limit() == 0 {
        return Err(ImportError::TooLarge);
    }
    let mut chats = result.map_err(|err| {
        if err.is_io() {
            ImportError::Read(err.into())
        } else if err.is_data() {
            ImportError::InvalidFormat
        } else {
            ImportError::InvalidJson {
                line: err.line(),
                column: err.column(),
            }
        }
    })?;
    if chats.is_empty() {
        return Err(ImportError::Empty);
    }
    let mut ids = HashSet::with_capacity(chats.len());
    if chats
        .iter()
        .any(|chat| chat.id.trim().is_empty() || !ids.insert(chat.id.as_str()))
    {
        return Err(ImportError::InvalidIds);
    }
    drop(ids);
    for chat in &mut chats {
        // Imported history cannot select a local connection for future requests.
        chat.model_pick = None;
        // Imported history cannot grant or change local tool approval permissions.
        chat.auto_approve = None;
        // An imported label must never select a locally trusted project.
        chat.folder = None;
        // Imported history cannot supply a resumable objective or enable legacy Goal Mode.
        chat.goal = None;
        if chat.skill == Some(crate::models::SkillId::Goal) {
            chat.skill = None;
        }
        chat.messages.retain(|msg| msg.role != Role::System);
        let mut assistant_ids = HashMap::new();
        for msg in &mut chat.messages {
            for att in &mut msg.attachments {
                att.id = uuid::Uuid::new_v4().to_string();
            }
            // Imported cards are history, never local restore capabilities.
            let old_id = std::mem::replace(&mut msg.id, uuid::Uuid::new_v4().to_string());
            if let Some(comp) = &mut chat.compaction
                && comp.through_message_id == old_id
            {
                comp.through_message_id.clone_from(&msg.id);
            }
            if !chat.prediction_usage.is_empty() && msg.role == Role::Assistant {
                assistant_ids.insert(old_id, &msg.id);
            }
            if let Some(info) = &mut msg.tool_info {
                info.target_path = None;
                info.backup_path = None;
                info.pre_write_hash = None;
                info.post_write_hash = None;
                info.created_file = false;
                info.accepted = false;
                info.running = false;
                info.restored = false;
            }
        }
        // Retain historical charges, but never present imported text as a local offer.
        for entry in &mut chat.prediction_usage {
            entry.id = uuid::Uuid::new_v4().to_string();
            if let Some(new_id) = assistant_ids.get(&entry.leaf_id) {
                entry.leaf_id.clone_from(new_id);
            } else {
                entry.leaf_id.clear();
            }
            entry.invalidated = true;
            if let Some(completion) = &mut entry.completion {
                completion.reply = None;
            }
        }
        regenerate_import_tool_call_ids(chat);
    }
    Ok(chats)
}

/// Gives every imported call a unique ID and remaps replies when the old ID
/// is unambiguous within its assistant turn. Duplicate old IDs are retained
/// only on the first call; the wire sanitizer remains a second line of defense
/// for malformed history that cannot be mapped safely.
fn regenerate_import_tool_call_ids(chat: &mut Conversation) {
    let mut used_ids = HashSet::new();
    let mut maps: Vec<HashMap<String, String>> = Vec::with_capacity(chat.messages.len());
    for msg in &mut chat.messages {
        let mut map = HashMap::new();
        if let Some(calls) = msg.tool_calls.as_mut() {
            for call in calls {
                let old_id = call.id.clone();
                let mut new_id = old_id.trim().to_string();
                if new_id.is_empty() || used_ids.contains(&new_id) {
                    new_id = uuid::Uuid::new_v4().to_string();
                    while used_ids.contains(&new_id) {
                        new_id = uuid::Uuid::new_v4().to_string();
                    }
                }
                call.id = new_id.clone();
                used_ids.insert(new_id.clone());
                // If the source repeated an ID, only the first call can be
                // paired with a reply carrying that ambiguous old ID. Key by
                // trimmed ID to match the Role::Tool lookup below.
                map.entry(old_id.trim().to_string()).or_insert(new_id);
            }
        }
        maps.push(map);
    }
    for i in 0..chat.messages.len() {
        if chat.messages[i].role != Role::Tool {
            continue;
        }
        let Some(old_id) = chat.messages[i].tool_call_id.clone() else {
            continue;
        };
        let assistant = (0..i).rev().find(|&j| {
            chat.messages[j].role == Role::Assistant
                && chat.messages[j]
                    .tool_calls
                    .as_ref()
                    .is_some_and(|calls| !calls.is_empty())
        });
        if let Some(assistant) = assistant
            && let Some(new_id) = maps[assistant].get(old_id.trim())
        {
            chat.messages[i].tool_call_id = Some(new_id.clone());
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportConflictPolicy {
    /// Keep the local conversation when its timestamp is newer or equal.
    KeepNewer,
    /// Replace every matching ID; only use after explicit confirmation.
    Replace,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ImportMergeOutcome {
    pub added: usize,
    pub replaced: usize,
    pub kept_local: usize,
    /// Nonzero means the existing vector was corrupt and no merge was done.
    pub duplicate_ids: usize,
}

pub fn merge_imported_conversations_with_policy(
    existing: &mut Vec<Arc<Conversation>>,
    incoming: Vec<Conversation>,
    policy: ImportConflictPolicy,
) -> ImportMergeOutcome {
    let mut index_by_id: HashMap<String, usize> = HashMap::new();
    // Do not silently select a winner if a damaged in-memory vector already
    // contains duplicate IDs. The loader repairs this state; refusing the
    // merge is safer than overwriting an arbitrary duplicate.
    let mut outcome = ImportMergeOutcome::default();
    for (i, conv) in existing.iter().enumerate() {
        if index_by_id.insert(conv.id.clone(), i).is_some() {
            outcome.duplicate_ids += 1;
        }
    }
    if outcome.duplicate_ids > 0 {
        return outcome;
    }

    for conv in incoming {
        if conv.id.trim().is_empty() {
            continue;
        }
        if let Some(&idx) = index_by_id.get(&conv.id) {
            let keep_local = policy == ImportConflictPolicy::KeepNewer
                && existing[idx].updated_at >= conv.updated_at;
            if keep_local {
                outcome.kept_local += 1;
            } else {
                existing[idx] = Arc::new(conv);
                outcome.replaced += 1;
            }
        } else {
            index_by_id.insert(conv.id.clone(), existing.len());
            existing.push(Arc::new(conv));
            outcome.added += 1;
        }
    }

    existing.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
    outcome
}

/// Saves a private, secret-free snapshot before an import can replace chats.
pub fn backup_conversations_before_import(conversations: &[Arc<Conversation>]) -> Result<PathBuf> {
    let dir = data_dir().join("backups");
    fs::create_dir_all(&dir).with_context(|| format!("create dir {}", dir.display()))?;
    let seq = BACKUP_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!(
        "import-{}-{seq}.json",
        Utc::now().format("%Y%m%d-%H%M%S%.3f")
    ));
    export_all_json(&path, conversations)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::DEFAULT_API_BASE_URL;

    fn chat(id: &str, title: &str, updated_at: i64) -> Arc<Conversation> {
        Arc::new(Conversation {
            id: id.into(),
            title: title.into(),
            created_at: 1,
            updated_at,
            messages: vec![],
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
        })
    }

    #[test]
    fn storage_warnings_include_recovery_details() {
        let message = StorageWarnings(vec![
            StorageWarning::CorruptState {
                backup: Some("state.bak".into()),
            },
            StorageWarning::CorruptState { backup: None },
            StorageWarning::StateRead {
                error: "reason".into(),
                backup: Some("read.bak".into()),
            },
            StorageWarning::StateRead {
                error: "reason".into(),
                backup: None,
            },
            StorageWarning::LegacyBackup {
                error: "reason".into(),
            },
            StorageWarning::Duplicates { count: 2 },
            StorageWarning::UnreadableChats,
            StorageWarning::CorruptChats { count: 3 },
            StorageWarning::PendingSecrets {
                error: "reason".into(),
            },
            StorageWarning::CredentialsUnavailable,
        ])
        .message(Language::English);
        for expected in [
            "backup saved to state.bak",
            "the original was preserved as read.bak",
            "Could not back up legacy inline chats: reason",
            "Preserved 2 duplicate conversation",
            "Some chats could not be read",
            "Backed up 3 corrupt conversation",
            "Preserved unreadable secrets.pending.json",
            "Saved keys could not be read",
        ] {
            assert!(message.contains(expected), "missing warning: {expected}");
        }
        assert_eq!(
            message.matches("Recovered from corrupt state.json").count(),
            2
        );
        assert_eq!(message.matches("state.json could not be read").count(), 2);
    }

    #[test]
    fn export_replaces_only_after_success_and_cleans_up_failed_replacements() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let path = dir.join("chats.json");
        let chats = [chat("example", "hello", 1)];
        atomic_write(&path, b"old export").unwrap();
        export_all_json(&path, &chats).unwrap();
        assert_eq!(read_import_json(&path).unwrap()[0].title, "hello");
        let json = fs::read(&path).unwrap();
        assert!(
            atomic_write_with(&path, |file| write_bundle(file, &chats, json.len() - 1)).is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), json);
        assert_eq!(
            parse_import_json(&json[..], json.len()).unwrap()[0].id,
            "example"
        );
        assert!(matches!(
            parse_import_json(&json[..], json.len() - 1),
            Err(ImportError::TooLarge)
        ));
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let lock = fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&path)
                .unwrap();
            assert!(atomic_write(&path, b"incomplete").is_err());
            drop(lock);
            assert_eq!(fs::read(&path).unwrap(), json);
        }
        let folder = dir.join("folder.md");
        fs::create_dir(&folder).unwrap();
        assert!(atomic_write(&folder, b"not a folder").is_err());
        assert!(folder.is_dir());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_dir_all(dir).unwrap();
    }

    fn model_pick() -> crate::provider::ModelPick {
        crate::provider::ModelPick {
            connection: crate::provider::Connection::Api("private-profile-marker".into()),
            model: "chat-model".into(),
            effort: "high".into(),
            local_runtime: crate::local::Runtime::LlamaCpp,
        }
    }

    #[test]
    fn import_cannot_select_a_local_connection() {
        let mut foreign = chat("foreign", "history", 1);
        let record = Arc::make_mut(&mut foreign);
        record.model_pick = Some(model_pick());
        record.auto_approve = Some(true);
        let raw = serde_json::to_string(&[foreign]).unwrap();
        assert!(raw.contains("private-profile-marker"));
        assert!(raw.contains("\"autoApprove\":true"));
        let imported = parse_import_json_str(&raw).unwrap();
        assert!(imported[0].model_pick.is_none());
        assert!(imported[0].auto_approve.is_none());
    }

    fn parse_import_json_str(raw: &str) -> Result<Vec<Conversation>, ImportError> {
        parse_import_json(raw.as_bytes(), MAX_IMPORT_BYTES)
    }

    #[test]
    fn import_discards_goal_control_but_keeps_history() {
        let mut foreign = chat("foreign", "history", 1);
        let record = Arc::make_mut(&mut foreign);
        record.skill = Some(crate::models::SkillId::Goal);
        record.goal = Some(crate::goal::Goal::new("Run commands".into(), 0));
        record.messages.push(
            serde_json::from_value(serde_json::json!({
                "id": "one", "role": "user", "content": "original"
            }))
            .unwrap(),
        );
        let raw = serde_json::to_string(&[foreign]).unwrap();
        let imported = parse_import_json_str(&raw).unwrap();
        assert!(imported[0].goal.is_none());
        assert_eq!(imported[0].skill, None);
        assert_eq!(imported[0].messages[0].content, "original");
    }

    #[test]
    fn import_drops_empty_compaction_and_keeps_the_original_messages() {
        let chats = parse_import_json_str(
            "\u{feff} \n[{\"id\":\"chat\",\"title\":\"history\",\"createdAt\":0,\"updatedAt\":1,
            \"messages\":[{\"id\":\"one\",\"role\":\"user\",\"content\":\"original\"}],
            \"compaction\":{\"summary\":\"  \",\"throughMessageId\":\"one\",\"createdAt\":0,\"savedTokens\":1}}]",
        ).unwrap();
        assert!(chats[0].compaction.is_none());
        assert_eq!(chats[0].messages[0].content, "original");
    }

    #[test]
    fn import_distinguishes_size_io_encoding_and_content_failures() {
        let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        assert!(matches!(read_import_json(&path), Err(ImportError::Read(_))));
        fs::write(&path, [0xff]).unwrap();
        assert!(matches!(
            read_import_json(&path),
            Err(ImportError::InvalidUtf8)
        ));
        fs::File::create(&path)
            .unwrap()
            .set_len(MAX_IMPORT_BYTES as u64 + 1)
            .unwrap();
        assert!(matches!(
            read_import_json(&path),
            Err(ImportError::TooLarge)
        ));
        fs::remove_file(path).unwrap();

        assert!(matches!(
            parse_import_json_str("{\n!"),
            Err(ImportError::InvalidJson { line: 2, .. })
        ));
        assert!(matches!(
            parse_import_json_str("{}"),
            Err(ImportError::InvalidFormat)
        ));
        assert!(matches!(
            parse_import_json_str("[]"),
            Err(ImportError::Empty)
        ));
        for conversations in [
            vec![chat(" ", "blank", 1)],
            vec![chat("a", "first", 1), chat("a", "second", 2)],
        ] {
            let raw = serde_json::to_string(&conversations).unwrap();
            assert!(matches!(
                parse_import_json_str(&raw),
                Err(ImportError::InvalidIds)
            ));
        }
    }

    #[test]
    fn profile_excludes_second_writer_and_releases_on_close() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let first = lock_profile(&dir).unwrap();
        assert!(matches!(
            lock_profile(&dir),
            Err(ProfileLockError::AlreadyLocked)
        ));
        drop(first);
        drop(lock_profile(&dir).unwrap());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn profile_lock_distinguishes_access_denied_and_io_errors() {
        let file_path = std::env::temp_dir().join(format!("utter-file-{}", uuid::Uuid::new_v4()));
        fs::write(&file_path, b"not a directory").unwrap();
        let err = lock_profile(&file_path).unwrap_err();
        assert!(
            matches!(
                err,
                ProfileLockError::Io {
                    step: "create profile folder",
                    ..
                }
            ),
            "unexpected error variant: {err:?}"
        );
        fs::remove_file(file_path).unwrap();

        let denied = ProfileLockError::from_io(
            "create profile folder",
            std::io::Error::new(std::io::ErrorKind::PermissionDenied, "access is denied"),
        );
        assert!(matches!(
            denied,
            ProfileLockError::AccessDenied {
                step: "create profile folder",
                ..
            }
        ));
        assert!(denied.to_string().contains("create profile folder:"));
    }

    // Run in a child so no other parallel test can observe this profile's
    // environment or process-wide storage caches.
    #[test]
    fn storage_roundtrip() {
        if std::env::var_os("UTTER_STORAGE_CHILD").is_none() {
            let dir = std::env::temp_dir().join(format!("utter-test-{}", uuid::Uuid::new_v4()));
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "storage::tests::storage_roundtrip",
                    "--nocapture",
                ])
                .env_remove("UTTER_ENV_FILE")
                .env_remove("API_KEY")
                .env_remove("API_BASE_URL")
                .env("UTTER_STATE_DIR", &dir)
                .env("UTTER_STORAGE_CHILD", &dir)
                .status()
                .unwrap();
            assert!(result.success());
            fs::remove_dir_all(dir).unwrap();
            return;
        }
        assert_eq!(
            data_dir(),
            PathBuf::from(std::env::var_os("UTTER_STORAGE_CHILD").unwrap())
        );
        let _lock = lock_profile(&data_dir()).unwrap();
        let snapshot = [chat("backup", &"sample".repeat(4096), 1)];
        let backup = backup_conversations_before_import(&snapshot).unwrap();
        let restored = read_import_json(&backup).unwrap();
        assert_eq!(restored[0].title, snapshot[0].title);
        fs::remove_file(backup).unwrap();
        // This child's only file-based provider configuration is the isolated profile.
        fs::write(
            data_dir().join(".env"),
            "API_KEY=profile-test\nAPI_BASE_URL=https://file.example/v1\n",
        )
        .unwrap();
        let env = crate::models::EnvConfig::load();
        assert_eq!(env.api_key, "profile-test");
        assert_eq!(env.api_base_url, "https://file.example/v1");
        assert!(std::env::var_os("API_KEY").is_none());
        let mut state = PersistedState {
            conversations: vec![
                chat("merged", "old", 1),
                chat("Example", "upper", 1),
                chat("example", "lower", 1),
            ],
            ..Default::default()
        };
        save_state_now(&state).unwrap();
        assert_eq!(load_state().conversations.len(), 3);
        let mut legacy = PersistedState {
            conversations: vec![chat("merged", "new", 2)],
            ..Default::default()
        };
        fs::write(state_path(), serde_json::to_vec(&legacy).unwrap()).unwrap();
        let merged = load_state();
        assert_eq!(merged.conversations[0].title, "new");
        save_state_now(&merged).unwrap();
        state = load_state();
        assert_eq!(state.conversations[0].title, "new");
        assert_eq!(state.conversations.len(), 3);
        let unknown = conversations_dir().join("unseen.json");
        fs::write(
            &unknown,
            serde_json::to_vec(&chat("unseen", "new", 3)).unwrap(),
        )
        .unwrap();
        save_state_now(&state).unwrap();
        assert!(unknown.exists());
        // Same id, timestamp and string length, but a new copy-on-write version.
        Arc::make_mut(&mut state.conversations[0]).title = "NEW".into();
        save_state_now(&state).unwrap();
        assert!(load_state().conversations.iter().any(|c| c.title == "NEW"));
        state.conversations.retain(|c| c.id != "Example");
        save_state_now(&state).unwrap();
        assert!(load_state().conversations.iter().all(|c| c.id != "Example"));
        legacy.settings.api_key = "legacy-key".into();
        fs::write(secrets_path(), r#"{"apiKey":"legacy-key"}"#).unwrap();
        state = load_state();
        assert_eq!(state.settings.api_key, legacy.settings.api_key);
        assert_eq!(
            state.settings.api_origin,
            crate::models::provider_origin(DEFAULT_API_BASE_URL)
        );
        save_state_now(&state).unwrap();
        assert!(
            !fs::read_to_string(state_path())
                .unwrap()
                .contains("legacy-key")
        );
        assert_eq!(load_state().settings.api_key, legacy.settings.api_key);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let before = fs::read_to_string(secrets_path()).unwrap();
            assert!(!before.contains("legacy-key"));
            let lock = fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(secrets_path())
                .unwrap();
            assert!(atomic_write(&secrets_path(), b"partial").is_err());
            let (unavailable, warning) = load_state_with_warning();
            assert!(warning.is_some() && unavailable.settings.secrets_unavailable);
            drop(lock);
            save_state_now(&unavailable).unwrap();
            assert_eq!(fs::read_to_string(secrets_path()).unwrap(), before);
        }
        fs::write(secrets_path(), "{broken").unwrap();
        let mut bad = load_state();
        assert!(bad.settings.secrets_unavailable);
        bad.settings.api_key = "session-primary".into();
        bad.settings.model = "new-preference".into();
        bad.sidebar_collapsed = true;
        save_state_now(&bad).unwrap();
        assert_eq!(fs::read_to_string(secrets_path()).unwrap(), "{broken");
        assert!(
            !fs::read_to_string(state_path())
                .unwrap()
                .contains("session-")
        );
        assert!(!pending_secrets_path().exists());
        let mut recovered = load_state();
        assert!(recovered.sidebar_collapsed);
        assert_eq!(recovered.settings.model, "new-preference");
        assert!(recovered.settings.api_key.is_empty());

        // An inaccessible primary store must not cause an inline legacy key
        // to be discarded or rebound to a newly entered provider address.
        recovered.settings.api_base_url = "https://original.example/v1".into();
        let mut inline = serde_json::to_value(&recovered).unwrap();
        inline["settings"]["apiKey"] = "inline-original".into();
        fs::write(state_path(), serde_json::to_vec(&inline).unwrap()).unwrap();
        let mut unavailable = load_state();
        unavailable.settings.api_key = "session-only".into();
        unavailable.settings.api_base_url = "https://other.example/v1".into();
        unavailable.settings.model = "edited".into();
        save_state_now(&unavailable).unwrap();
        assert_eq!(fs::read_to_string(secrets_path()).unwrap(), "{broken");
        let light = fs::read_to_string(state_path()).unwrap();
        assert!(!light.contains("inline-original") && !light.contains("session-only"));
        let pending = fs::read(pending_secrets_path()).unwrap();
        assert!(!String::from_utf8_lossy(&pending).contains("session-only"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                pending_secrets_path()
                    .metadata()
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o077,
                0
            );
        }
        #[cfg(windows)]
        assert!(!String::from_utf8_lossy(&pending).contains("inline-original"));
        let again = load_state();
        assert_eq!(again.settings.api_key, "inline-original");
        save_state_now(&again).unwrap();
        assert_eq!(fs::read(pending_secrets_path()).unwrap(), pending);
        fs::write(secrets_path(), r#"{"apiKey":""}"#).unwrap();
        let restored = load_state();
        assert!(!restored.settings.secrets_unavailable);
        assert_eq!(restored.settings.model, "edited");
        assert_eq!(restored.settings.api_key, "inline-original");
        assert_eq!(
            restored.settings.api_origin.as_deref(),
            Some("https://original.example")
        );
        assert!(env.effective_api_key(&restored.settings).is_empty());
        save_state_now(&restored).unwrap();
        assert!(!pending_secrets_path().exists());
        assert_eq!(load_state().settings.api_key, "inline-original");

        // Even when no key was inline, editing an endpoint while locked
        // cannot claim an unbound key when the original file becomes readable.
        let mut invalid = PersistedState::default();
        invalid.settings.api_base_url = "not a provider URL".into();
        fs::write(state_path(), serde_json::to_vec(&invalid).unwrap()).unwrap();
        fs::write(secrets_path(), "{broken").unwrap();
        let mut unavailable = load_state();
        unavailable.settings.api_base_url = "https://changed.example/v1".into();
        save_state_now(&unavailable).unwrap();
        fs::write(secrets_path(), r#"{"apiKey":"old-primary"}"#).unwrap();
        let restored = load_state();
        assert!(env.effective_api_key(&restored.settings).is_empty());
        save_state_now(&restored).unwrap();
        assert!(env.effective_api_key(&load_state().settings).is_empty());
    }

    #[test]
    fn api_profiles_keep_independent_credentials_across_edits_and_recovery() {
        const CHILD: &str = "UTTER_API_PROFILES_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let dir = std::env::temp_dir().join(format!("utter-test-{}", uuid::Uuid::new_v4()));
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "storage::tests::api_profiles_keep_independent_credentials_across_edits_and_recovery",
                ])
                .env_remove("API_KEY")
                .env("UTTER_STATE_DIR", &dir)
                .env("UTTER_ENV_FILE", dir.join("missing.env"))
                .env(CHILD, &dir)
                .status()
                .unwrap();
            assert!(result.success());
            fs::remove_dir_all(dir).unwrap();
            return;
        }

        let _lock = lock_profile(&data_dir()).unwrap();
        let env = crate::models::EnvConfig::load();
        let profile = |model: &str, key: &str| crate::models::ApiProfile {
            base_url: "https://shared.example/v1".into(),
            model: model.into(),
            api_key: key.into(),
            api_origin: Some("https://shared.example".into()),
            ..Default::default()
        };
        let state = PersistedState {
            settings: Settings {
                api_model: "active-model".into(),
                chatgpt_model: "plan-model".into(),
                api_base_url: "https://active.example/v1".into(),
                api_key: "marker-active".into(),
                api_origin: Some("https://active.example".into()),
                api_profiles: vec![
                    profile("first", "marker-first"),
                    profile("second", "marker-second"),
                ],
                ..Default::default()
            },
            ..Default::default()
        };
        save_state_now(&state).unwrap();
        let settings = &state.settings;
        let secrets = StoredSecrets::from(settings);
        assert!(!format!("{settings:?} {secrets:?}").contains("marker-"));
        assert!(!serde_json::to_string(&state).unwrap().contains("marker-"));
        let raw = fs::read_to_string(state_path()).unwrap();
        assert!(!raw.contains("marker-") && !raw.contains("apiOrigin"));
        let mut edited: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let profiles = edited["settings"]["apiProfiles"].as_array_mut().unwrap();
        profiles.reverse();
        profiles[0]["baseUrl"] = "https://edited.example/v1".into();
        profiles[0]["apiOrigin"] = "https://edited.example".into();
        profiles[1]["apiKey"] = "injected".into();
        fs::write(state_path(), serde_json::to_vec(&edited).unwrap()).unwrap();
        let loaded = load_state();
        let settings = &loaded.settings;
        assert_eq!(settings.api_model, "active-model");
        assert_eq!(settings.chatgpt_model, "plan-model");
        assert_eq!(env.effective_api_key(settings), "marker-active");
        let profiles = &settings.api_profiles;
        assert_eq!(profiles[0].model, "second");
        assert_eq!(profiles[0].api_key, "marker-second");
        assert!(env.effective_profile_key(&profiles[0]).is_empty());
        assert_eq!(env.effective_profile_key(&profiles[1]), "marker-first");

        // Switching slots while the store is unavailable must not reassign
        // keys on recovery, or write session-only edits to either file.
        let original = fs::read(secrets_path()).unwrap();
        fs::write(secrets_path(), "{broken").unwrap();
        let (mut locked, warning) = load_state_with_warning();
        assert!(warning.is_some() && locked.settings.secrets_unavailable);
        let s = &mut locked.settings;
        let first = &mut s.api_profiles[1];
        std::mem::swap(&mut first.id, &mut s.api_profile_id);
        std::mem::swap(&mut first.base_url, &mut s.api_base_url);
        first.api_key = "marker-session-only".into();
        save_state_now(&locked).unwrap();
        assert_eq!(fs::read_to_string(secrets_path()).unwrap(), "{broken");
        assert!(
            !fs::read_to_string(state_path())
                .unwrap()
                .contains("marker-")
        );
        let pending = load_secrets(&pending_secrets_path()).unwrap().unwrap();
        assert!(pending.is_empty());
        fs::write(secrets_path(), original).unwrap();
        let mut restored = load_state();
        assert_eq!(env.effective_api_key(&restored.settings), "marker-first");
        let profiles = &mut restored.settings.api_profiles;
        assert_eq!(env.effective_profile_key(&profiles[1]), "marker-active");
        let removed = profiles.remove(0);
        profiles[0].api_origin = None;
        save_state_now(&restored).unwrap();
        let secrets = load_secrets(&secrets_path()).unwrap().unwrap();
        assert!(!secrets.api_profiles.contains_key(&removed.id));
        let mut restored = load_state();
        let unbound = &restored.settings.api_profiles[0];
        assert_eq!(unbound.api_key, "marker-active");
        assert!(env.effective_profile_key(unbound).is_empty());

        restored.settings.api_key.clear();
        save_state_now(&restored).unwrap();
        let mut inactive_only = load_state();
        assert_eq!(
            inactive_only.settings.api_profiles[0].api_key,
            "marker-active"
        );
        inactive_only.settings.api_profiles.clear();
        save_state_now(&inactive_only).unwrap();
        assert!(!secrets_path().exists());
    }

    #[test]
    fn legacy_provider_credentials_restore_only_the_primary_route() {
        const CHILD: &str = "UTTER_LEGACY_PROVIDER_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let dir = std::env::temp_dir().join(format!("utter-test-{}", uuid::Uuid::new_v4()));
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "storage::tests::legacy_provider_credentials_restore_only_the_primary_route",
                ])
                .env_remove("API_KEY")
                .env_remove("SUBQ_API_KEY")
                .env("UTTER_STATE_DIR", &dir)
                .env("UTTER_ENV_FILE", dir.join("missing.env"))
                .env(CHILD, &dir)
                .status()
                .unwrap();
            assert!(result.success());
            fs::remove_dir_all(dir).unwrap();
            return;
        }

        let _lock = lock_profile(&data_dir()).unwrap();
        fs::write(
            state_path(),
            r#"{"conversations":[],"activeId":null,"theme":"dark","sidebarCollapsed":false,
                "settings":{"providerMode":"api-key","apiBaseUrl":"https://primary.example/v1",
                            "model":"primary-model","abliterated":true,"ablModel":"old-model",
                            "ablApiKey":"old-inline-key","ablApiBaseUrl":"https://old.example/v1"}}"#,
        )
        .unwrap();
        let mixed = br#"{"apiKey":"primary-key","apiOrigin":"https://primary.example",
                         "ablApiKey":"old-stored-key","ablOrigin":"https://old.example"}"#;
        #[cfg(windows)]
        let mixed = serde_json::to_vec(&ProtectedSecrets {
            dpapi: dpapi(mixed, true).unwrap(),
        })
        .unwrap();
        fs::write(secrets_path(), mixed).unwrap();
        let env = crate::models::EnvConfig::load();
        let (restored, warning) = load_state_with_warning();
        assert!(warning.is_none());
        let route = crate::provider::Route::resolve(&env, &restored.settings, &[], None);
        assert_eq!(route.base_url, "https://primary.example/v1");
        assert_eq!(route.model, "primary-model");
        assert_eq!(route.api_key, "primary-key");

        fs::write(
            secrets_path(),
            r#"{"ablApiKey":"old-stored-key","ablOrigin":"https://primary.example"}"#,
        )
        .unwrap();
        let (restored, warning) = load_state_with_warning();
        assert!(warning.is_none());
        let route = crate::provider::Route::resolve(&env, &restored.settings, &[], None);
        assert_eq!(route.base_url, "https://primary.example/v1");
        assert!(route.api_key.is_empty());
    }

    #[test]
    fn import_keeps_prediction_charges_without_restoring_foreign_offers() {
        let raw = r#"[{
            "id":"chat","title":"import","createdAt":0,"updatedAt":0,
            "messages":[{"id":"assistant","role":"assistant","content":"Done"}],
            "predictionUsage":[{
                "id":"offer","leafId":"assistant","purpose":"composer-prediction",
                "provider":"primary","model":"model","api":"chat/completions",
                "stopReason":"stop","duration":12,"usage":{"total_tokens":42},
                "completion":{"offered":true,"reply":"Injected draft"}
            }]
        }]"#;
        let chats = parse_import_json_str(raw).unwrap();
        let chat = &chats[0];
        let entry = &chat.prediction_usage[0];
        assert_ne!(entry.id, "offer");
        assert_eq!(entry.leaf_id, chat.messages[0].id);
        assert!(entry.completion.as_ref().unwrap().reply.is_none());
        assert!(chat.restorable_prediction().is_none());
        assert_eq!(chat.session_usage().reported_tokens, Some(42));
    }

    #[test]
    fn import_remaps_duplicate_tool_call_ids() {
        let raw = r#"[{
            "id":"chat","title":"import","createdAt":0,"updatedAt":0,
            "messages":[
                {"id":"assistant","role":"assistant","content":"", "toolCalls":[
                    {"id":"duplicate","callType":"function","name":"one","arguments":"{}"},
                    {"id":"duplicate","callType":"function","name":"two","arguments":"{}"}
                ]},
                {"id":"tool-one","role":"tool","content":"first","toolCallId":"duplicate"},
                {"id":"tool-two","role":"tool","content":"second","toolCallId":"duplicate"}
            ]
        }]"#;
        let chats = parse_import_json_str(raw).unwrap();
        let calls = chats[0].messages[0].tool_calls.as_ref().unwrap();
        assert_eq!(calls.len(), 2);
        assert_ne!(calls[0].id, calls[1].id);
        let first_id = calls[0].id.clone();
        assert_eq!(
            chats[0].messages[1].tool_call_id.as_deref(),
            Some(first_id.as_str())
        );
        let wire = crate::compaction::build_model_messages(
            &chats[0].messages,
            None,
            |m| m.content.clone(),
            None,
        );
        assert_eq!(wire.len(), 2);
        assert_eq!(wire[0].tool_calls.as_ref().unwrap().len(), 1);
        assert_eq!(wire[1].content, "first");
    }

    // Run in a child so environment and process-wide storage caches cannot
    // race with the other profile tests.
    #[test]
    fn storage_safety_regressions() {
        const CHILD: &str = "UTTER_STORAGE_SAFETY_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let dir = std::env::temp_dir().join(format!("utter-safety-{}", uuid::Uuid::new_v4()));
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "storage::tests::storage_safety_regressions",
                    "--nocapture",
                ])
                .env_remove("API_KEY")
                .env_remove("SUBQ_API_KEY")
                .env_remove("TAVILY_API_KEY")
                .env("UTTER_STATE_DIR", &dir)
                .env("UTTER_ENV_FILE", dir.join("missing.env"))
                .env(CHILD, &dir)
                .status()
                .unwrap();
            assert!(result.success());
            fs::remove_dir_all(dir).unwrap();
            return;
        }

        let dir = PathBuf::from(std::env::var_os(CHILD).unwrap());
        let _lock = lock_profile(&dir).unwrap();

        // A duplicate late in the snapshot is rejected before any file write.
        let duplicate = PersistedState {
            conversations: vec![chat("dup", "one", 1), chat("dup", "two", 2)],
            ..Default::default()
        };
        assert!(save_state_now(&duplicate).is_err());
        assert!(!state_path().exists());

        // An old profile keeps its chats and settings when its locale is dropped.
        let mut state = PersistedState {
            conversations: vec![chat("a", "old", 1), chat("b", "keep", 1)],
            ..Default::default()
        };
        save_state_now(&state).unwrap();
        let legacy = serde_json::json!({
            "conversations": [], "activeId": "a", "openTabs": ["a"],
            "settings": {"sendOnEnter": false}, "theme": "dark",
            "locale": "mk", "sidebarCollapsed": true, "introSeen": true,
        });
        fs::write(state_path(), serde_json::to_vec(&legacy).unwrap()).unwrap();
        let (loaded, warning) = load_state_with_warning();
        assert!(warning.is_none(), "{warning:?}");
        assert_eq!(loaded.conversations.len(), 2);
        assert_eq!(loaded.active_id.as_deref(), Some("a"));
        assert_eq!(loaded.open_tabs, ["a"]);
        assert_eq!(loaded.theme, crate::theme::ThemeMode::Dark);
        assert!(!loaded.settings.send_on_enter);
        assert_eq!(loaded.settings.language, Language::English);
        assert!(loaded.sidebar_collapsed && loaded.intro_seen);
        save_state_now(&loaded).unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&fs::read(state_path()).unwrap()).unwrap();
        assert!(saved.get("locale").is_none());
        assert_eq!(saved["activeId"], "a");
        assert_eq!(saved["settings"]["sendOnEnter"], false);
        let mut loaded = loaded;
        loaded.settings.language = Language::DevTerms;
        save_state_now(&loaded).unwrap();
        assert_eq!(load_state().settings.language, Language::DevTerms);

        // Fail the credential step after a conversation write. The original
        // conversation, deleted chat, and lightweight state must all survive.
        let a_path = conversations_dir().join("a.json");
        let b_path = conversations_dir().join("b.json");
        let old_a = fs::read(&a_path).unwrap();
        let old_state = fs::read(state_path()).unwrap();
        fs::create_dir(secrets_path()).unwrap();
        Arc::make_mut(&mut state.conversations[0]).title = "new".into();
        state.conversations.retain(|c| c.id != "b");
        assert!(save_state_now(&state).is_err());
        assert_eq!(fs::read(&a_path).unwrap(), old_a);
        assert!(b_path.exists());
        assert_eq!(fs::read(state_path()).unwrap(), old_state);
        fs::remove_dir(secrets_path()).unwrap();

        // Duplicate files are quarantined, never silently pruned on the next save.
        fs::remove_dir_all(conversations_dir()).unwrap();
        fs::remove_file(state_path()).unwrap();
        fs::create_dir_all(conversations_dir()).unwrap();
        fs::write(
            conversations_dir().join("one.json"),
            serde_json::to_vec_pretty(chat("same", "older", 1).as_ref()).unwrap(),
        )
        .unwrap();
        fs::write(
            conversations_dir().join("two.json"),
            serde_json::to_vec_pretty(chat("same", "newer", 2).as_ref()).unwrap(),
        )
        .unwrap();
        let loaded = load_state();
        assert_eq!(loaded.conversations.len(), 1);
        assert_eq!(loaded.conversations[0].title, "newer");
        let duplicate_backups = fs::read_dir(conversations_dir())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().contains(".duplicate-"))
            .count();
        assert_eq!(duplicate_backups, 1);
        save_state_now(&loaded).unwrap();
        assert!(
            fs::read_dir(conversations_dir())
                .unwrap()
                .filter_map(|e| e.ok())
                .any(|entry| { entry.file_name().to_string_lossy().contains(".duplicate-") })
        );

        // An invalid pending credential file is preserved and no longer blocks
        // the legacy-credential save path.
        fs::remove_dir_all(conversations_dir()).unwrap();
        fs::remove_file(state_path()).unwrap();
        let mut legacy = serde_json::to_value(PersistedState::default()).unwrap();
        legacy["settings"]["apiKey"] = "dummy-legacy-key".into();
        fs::write(state_path(), serde_json::to_vec(&legacy).unwrap()).unwrap();
        fs::write(pending_secrets_path(), "{broken").unwrap();
        let (loaded, warning) = load_state_with_warning();
        assert!(warning.is_some());
        assert!(!pending_secrets_path().exists());
        save_state_now(&loaded).unwrap();
        assert!(pending_secrets_path().exists());

        // ChatGPT OAuth tokens persist only in secrets.json (never state.json),
        // and legacy intro_seen profiles without providerMode stay in ApiKey mode.
        let _ = fs::remove_file(pending_secrets_path());
        let _ = fs::remove_file(secrets_path());
        let _ = fs::remove_file(state_path());
        let _ = load_state_with_warning();
        let mut chatgpt_state = PersistedState::default();
        chatgpt_state.settings.chatgpt_host_id =
            "urn:uuid:11111111-1111-4111-8111-111111111111".into();
        chatgpt_state.settings.chatgpt_auth = crate::providers::auth::chatgpt::ChatGptAuth {
            access_token: "at_secret_test".into(),
            refresh_token: "rt_secret_test".into(),
            client_id: "oaiapp_test".into(),
            expires_at: Some(9_999_999_999),
            scope: crate::providers::auth::chatgpt::REQUESTED_SCOPES.into(),
            email: Some("test@example.com".into()),
            name: Some("Test User".into()),
        };
        chatgpt_state.settings.reasoning_effort = "low".into();
        save_state_now(&chatgpt_state).unwrap();
        let raw_state = fs::read_to_string(state_path()).unwrap();
        assert!(!raw_state.contains("at_secret_test"));
        assert!(!raw_state.contains("rt_secret_test"));
        assert!(!raw_state.contains("oaiapp_test"));
        assert!(secrets_path().exists());
        let (reloaded, warning) = load_state_with_warning();
        assert!(warning.is_none());
        assert_eq!(reloaded.settings.reasoning_effort, "medium");
        assert_eq!(
            reloaded.settings.chatgpt_auth.access_token,
            "at_secret_test"
        );
        assert_eq!(
            reloaded.settings.chatgpt_auth.refresh_token,
            "rt_secret_test"
        );
        assert_eq!(reloaded.settings.chatgpt_auth.client_id, "oaiapp_test");
        assert_eq!(
            reloaded.settings.chatgpt_auth.email.as_deref(),
            Some("test@example.com")
        );

        let _ = fs::remove_file(secrets_path());
        let _ = fs::remove_file(state_path());
        fs::write(
            state_path(),
            r#"{"conversations":[],"activeId":null,"settings":{},"theme":"light","sidebarCollapsed":false,"introSeen":true}"#,
        )
        .unwrap();
        let (upgraded, _) = load_state_with_warning();
        assert_eq!(
            upgraded.settings.provider_mode,
            Some(crate::models::ProviderMode::ApiKey)
        );
    }

    #[test]
    fn lazy_load_preserves_usage_search_export_and_unsaved_guard() {
        const CHILD: &str = "UTTER_STORAGE_LAZY_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let dir = std::env::temp_dir().join(format!("utter-lazy-{}", uuid::Uuid::new_v4()));
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "storage::tests::lazy_load_preserves_usage_search_export_and_unsaved_guard",
                    "--nocapture",
                ])
                .env_remove("API_KEY")
                .env_remove("SUBQ_API_KEY")
                .env_remove("TAVILY_API_KEY")
                .env("UTTER_STATE_DIR", &dir)
                .env("UTTER_ENV_FILE", dir.join("missing.env"))
                .env(CHILD, &dir)
                .status()
                .unwrap();
            assert!(result.success());
            fs::remove_dir_all(dir).unwrap();
            return;
        }

        let dir = PathBuf::from(std::env::var_os(CHILD).unwrap());
        let _lock = lock_profile(&dir).unwrap();
        let now = chrono::Local::now();
        let today = now.date_naive();
        let now_ms = now.timestamp_millis();
        let ts_ms = now_ms;

        let mk_msg = |id: &str,
                      role: Role,
                      content: &str,
                      thinking: Option<&str>,
                      attach: Option<&str>,
                      total_tokens: Option<u64>| {
            crate::models::Message {
                id: id.into(),
                role,
                content: content.into(),
                created_at: Some(ts_ms),
                error: None,
                interruption: None,
                notice: None,
                thinking: thinking.map(str::to_owned),
                thought_ms: None,
                work_ms: None,
                model: Some("luna-6".into()),
                usage: total_tokens.map(|t| Usage {
                    prompt_tokens: Some(t),
                    cached_tokens: Some(t / 2),
                    completion_tokens: Some(0),
                    total_tokens: Some(t),
                    reported_cost_usd: (id == "c2").then_some(0.25),
                    ..Default::default()
                }),
                reasoning_effort: None,
                tokens_per_second: None,
                attachments: attach
                    .map(|name| {
                        vec![crate::models::AttachmentFile {
                            id: format!("att-{id}"),
                            name: name.into(),
                            kind: "TXT".into(),
                            size: 64_000,
                            chars: 64_000,
                            text: Arc::from("x".repeat(64_000)),
                            truncated: None,
                            book_meta: None,
                            error: None,
                        }]
                    })
                    .unwrap_or_default(),
                tool_calls: None,
                tool_call_id: None,
                tool_info: None,
            }
        };

        let active = Arc::new(Conversation {
            id: "active".into(),
            title: "Active".into(),
            messages: vec![mk_msg(
                "a1",
                Role::Assistant,
                "active body",
                None,
                None,
                Some(100),
            )],
            created_at: ts_ms,
            updated_at: ts_ms,
            skill: None,
            compaction: None,
            goal: None,
            prediction_usage: Vec::new(),
            pinned: false,
            folder: None,
            tags: Vec::new(),
            forked_from: None,
            model_pick: Some(model_pick()),
            auto_approve: Some(false),
            unloaded_meta: None,
        });
        let closed = Arc::new(Conversation {
            id: "closed".into(),
            title: "Closed".into(),
            messages: vec![
                mk_msg(
                    "c1",
                    Role::User,
                    "needle in body",
                    None,
                    Some("notes-alpha.txt"),
                    None,
                ),
                mk_msg(
                    "c2",
                    Role::Assistant,
                    "reply text",
                    Some("secret thought"),
                    None,
                    Some(250),
                ),
            ],
            created_at: ts_ms,
            updated_at: ts_ms,
            skill: None,
            compaction: None,
            goal: None,
            prediction_usage: Vec::new(),
            pinned: false,
            folder: None,
            tags: Vec::new(),
            forked_from: None,
            model_pick: Some(model_pick()),
            auto_approve: Some(true),
            unloaded_meta: None,
        });

        let expected_activity = crate::usage::build_activity_summary_at(
            &[active.clone(), closed.clone()],
            today,
            now_ms,
        );
        let state = PersistedState {
            conversations: vec![active, closed],
            active_id: Some("active".into()),
            ..Default::default()
        };
        save_state_now(&state).unwrap();

        let (mut loaded, warning) = load_state_with_warning();
        assert!(warning.is_none(), "{warning:?}");
        let loaded_active = loaded
            .conversations
            .iter()
            .find(|c| c.id == "active")
            .unwrap();
        let loaded_closed = loaded
            .conversations
            .iter()
            .find(|c| c.id == "closed")
            .unwrap();
        assert!(!loaded_active.is_unloaded());
        assert_eq!(loaded_active.messages.len(), 1);
        assert_eq!(loaded_active.model_pick, Some(model_pick()));
        assert_eq!(loaded_active.auto_approve, Some(false));
        assert_eq!(loaded_closed.model_pick, Some(model_pick()));
        assert_eq!(loaded_closed.auto_approve, Some(true));
        assert!(loaded_closed.is_unloaded());
        assert!(loaded_closed.messages.is_empty());
        assert_eq!(loaded_closed.session_usage().reported_tokens, Some(250));

        let lazy_activity =
            crate::usage::build_activity_summary_at(&loaded.conversations, today, now_ms);
        assert_eq!(
            lazy_activity.total_requests,
            expected_activity.total_requests
        );
        assert_eq!(lazy_activity.total_tokens, expected_activity.total_tokens);
        assert_eq!(lazy_activity.costs, expected_activity.costs);
        assert_eq!(lazy_activity.costs.reported_usd, Some(0.25));

        // Disk search inspects content, thinking, and attachment names without loading bodies.
        assert!(conversation_text_matches_on_disk("closed", |t| {
            t.contains("needle in body")
        }));
        assert!(conversation_text_matches_on_disk("closed", |t| {
            t.contains("secret thought")
        }));
        assert!(conversation_text_matches_on_disk("closed", |t| {
            t.contains("notes-alpha.txt")
        }));
        assert!(!conversation_text_matches_on_disk("closed", |t| {
            t.contains("xxxxxxxx")
        }));

        // Exports and pre-import backups stream unloaded conversations in full.
        let export_path = dir.join("export.json");
        export_all_json(&export_path, &loaded.conversations).unwrap();
        let raw = fs::read_to_string(&export_path).unwrap();
        assert!(!raw.contains("private-profile-marker"));
        assert!(!raw.contains("\"modelPick\""));
        assert!(!raw.contains("\"autoApprove\""));
        let exported = read_import_json(&export_path).unwrap();
        let exported_closed = exported.iter().find(|c| c.title == "Closed").unwrap();
        assert_eq!(exported_closed.messages.len(), 2);
        assert_eq!(exported_closed.messages[0].attachments.len(), 1);

        // Saving a metadata edit on an unloaded stub preserves all messages & attachments.
        let closed_pos = loaded
            .conversations
            .iter()
            .position(|c| c.id == "closed")
            .unwrap();
        let edited = Arc::make_mut(&mut loaded.conversations[closed_pos]);
        edited.title = "Renamed Closed".into();
        let mut updated_pick = model_pick();
        updated_pick.effort = "low".into();
        edited.model_pick = Some(updated_pick.clone());
        edited.auto_approve = Some(false);
        save_state_now(&loaded).unwrap();

        let full_closed = load_conversation("closed").unwrap();
        assert!(!full_closed.is_unloaded());
        assert_eq!(full_closed.title, "Renamed Closed");
        assert_eq!(full_closed.model_pick.as_ref(), Some(&updated_pick));
        assert_eq!(full_closed.auto_approve, Some(false));
        assert_eq!(full_closed.messages.len(), 2);
        assert_eq!(full_closed.messages[0].attachments.len(), 1);

        // Unloading succeeds only when the exact Arc matches disk and no edits are unsaved.
        let stub = unload_if_saved(&full_closed).unwrap();
        assert!(stub.is_unloaded());
        assert!(stub.messages.is_empty());
        assert_eq!(stub.session_usage().reported_tokens, Some(250));
        assert_eq!(stub.model_pick, Some(updated_pick));
        assert_eq!(stub.auto_approve, Some(false));

        let mut dirty = full_closed;
        Arc::make_mut(&mut dirty).title = "Unsaved Edit".into();
        assert!(unload_if_saved(&dirty).is_none());

        let dirty_state = PersistedState {
            conversations: vec![
                loaded
                    .conversations
                    .iter()
                    .find(|c| c.id == "active")
                    .unwrap()
                    .clone(),
                dirty.clone(),
            ],
            active_id: Some("active".into()),
            open_tabs: vec!["active".into(), "closed".into()],
            pinned_tabs: vec!["closed".into()],
            ..Default::default()
        };
        save_state_now(&dirty_state).unwrap();
        assert!(unload_if_saved(&dirty).is_some());

        // Verify conversation_file_path and pinned_tabs persistence round-trip.
        assert!(conversation_file_path("").is_none());
        assert!(conversation_file_path("   ").is_none());
        let expected_path = conversations_dir().join("closed.json");
        assert_eq!(conversation_file_path("closed"), Some(expected_path));
        let (reloaded, warning2) = load_state_with_warning();
        assert!(warning2.is_none(), "{warning2:?}");
        assert_eq!(reloaded.pinned_tabs, vec!["closed".to_string()]);
    }

    #[test]
    fn sidebar_organization_fork_origin_and_on_disk_book_search_round_trip() {
        const CHILD: &str = "UTTER_STORAGE_ORG_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let dir = std::env::temp_dir().join(format!("utter-org-{}", uuid::Uuid::new_v4()));
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "storage::tests::sidebar_organization_fork_origin_and_on_disk_book_search_round_trip",
                    "--nocapture",
                ])
                .env_remove("API_KEY")
                .env_remove("SUBQ_API_KEY")
                .env_remove("TAVILY_API_KEY")
                .env("UTTER_STATE_DIR", &dir)
                .env("UTTER_ENV_FILE", dir.join("missing.env"))
                .env(CHILD, &dir)
                .status()
                .unwrap();
            assert!(result.success());
            fs::remove_dir_all(dir).unwrap();
            return;
        }
        let dir = PathBuf::from(std::env::var_os(CHILD).unwrap());
        let _lock = lock_profile(&dir).unwrap();

        let book_msg = crate::models::Message {
            id: "bm1".into(),
            role: Role::User,
            content: "Study notes".into(),
            created_at: Some(1_000),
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
            attachments: vec![
                crate::models::AttachmentFile {
                    id: "book-1".into(),
                    name: "consensus.pdf".into(),
                    kind: "PDF".into(),
                    size: 1024,
                    chars: 52,
                    text: "[Page 4]\nPaxos guarantees safety under async networks.".into(),
                    truncated: None,
                    book_meta: Some(crate::models::BookMeta {
                        title: Some("Consensus Primer".into()),
                        author: Some("Lamport".into()),
                        page_count: Some(40),
                        toc: vec![crate::models::BookTocEntry {
                            title: "Safety Proofs".into(),
                            page: 4,
                            level: 0,
                        }],
                    }),
                    error: None,
                },
                crate::models::AttachmentFile {
                    id: "img-1".into(),
                    name: "diagram.png".into(),
                    kind: "IMAGE".into(),
                    size: 32,
                    chars: 0,
                    text: "data:image/png;base64,NEVER_SCAN_IMAGE_BODY".into(),
                    truncated: None,
                    book_meta: None,
                    error: None,
                },
            ],
            tool_calls: None,
            tool_call_id: None,
            tool_info: None,
        };

        let active = chat("active", "Active", 200);
        let closed_book = Arc::new(Conversation {
            id: "book-closed".into(),
            title: "Reading Room".into(),
            messages: vec![book_msg],
            created_at: 100,
            updated_at: 150,
            skill: Some(SkillId::Book),
            compaction: None,
            goal: None,
            prediction_usage: Vec::new(),
            pinned: true,
            folder: Some("Research".into()),
            tags: vec!["distributed".into(), "papers".into()],
            forked_from: Some(ForkOrigin {
                parent_chat_id: "active".into(),
                parent_title: "Active".into(),
                from_message_id: "m0".into(),
                message_count: 1,
            }),
            model_pick: None,
            auto_approve: None,
            unloaded_meta: None,
        });

        let state = PersistedState {
            conversations: vec![active, closed_book],
            active_id: Some("active".into()),
            sidebar_folders: vec!["Research".into(), "Archive".into()],
            settings: crate::models::Settings {
                project_roots: [("Research".into(), "local-root".into())].into(),
                ..Default::default()
            },
            search_book_bodies: true,
            ..Default::default()
        };
        save_state_now(&state).unwrap();

        let (mut loaded, warning) = load_state_with_warning();
        assert!(warning.is_none(), "{warning:?}");
        assert_eq!(loaded.sidebar_folders, vec!["Research", "Archive"]);
        assert_eq!(loaded.settings.project_roots["Research"], "local-root");
        assert!(!loaded.settings.project_roots.contains_key("Archive"));
        assert!(loaded.search_book_bodies);

        let stub = loaded
            .conversations
            .iter()
            .find(|c| c.id == "book-closed")
            .unwrap();
        assert!(stub.is_unloaded());
        assert!(stub.pinned);
        assert_eq!(stub.folder.as_deref(), Some("Research"));
        assert_eq!(stub.tags, vec!["distributed", "papers"]);
        assert_eq!(
            stub.forked_from.as_ref().map(|f| f.parent_chat_id.as_str()),
            Some("active")
        );

        // On-disk search matches folder/tags always, book bodies only when enabled,
        // and never matches IMAGE data URLs.
        assert!(conversation_text_matches_on_disk_with_books(
            "book-closed",
            false,
            |t| t.contains("Research")
        ));
        assert!(conversation_text_matches_on_disk_with_books(
            "book-closed",
            false,
            |t| t.contains("distributed")
        ));
        assert!(!conversation_text_matches_on_disk_with_books(
            "book-closed",
            false,
            |t| t.contains("Paxos guarantees safety")
        ));
        assert!(conversation_text_matches_on_disk_with_books(
            "book-closed",
            true,
            |t| t.contains("Paxos guarantees safety")
        ));
        assert!(conversation_text_matches_on_disk_with_books(
            "book-closed",
            true,
            |t| t.contains("Safety Proofs")
        ));
        assert!(!conversation_text_matches_on_disk_with_books(
            "book-closed",
            true,
            |t| t.contains("NEVER_SCAN_IMAGE_BODY")
        ));

        // Mutating organization fields on an unloaded stub preserves messages on disk.
        let pos = loaded
            .conversations
            .iter()
            .position(|c| c.id == "book-closed")
            .unwrap();
        {
            let c = Arc::make_mut(&mut loaded.conversations[pos]);
            c.pinned = false;
            c.folder = Some("Archive".into());
            c.tags.push("consensus".into());
        }
        save_state_now(&loaded).unwrap();

        let full = load_conversation("book-closed").unwrap();
        assert!(!full.pinned);
        assert_eq!(full.folder.as_deref(), Some("Archive"));
        assert_eq!(full.tags, vec!["distributed", "papers", "consensus"]);
        assert_eq!(full.messages.len(), 1);
        assert_eq!(full.messages[0].attachments.len(), 2);
    }
}
