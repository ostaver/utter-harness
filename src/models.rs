#![allow(dead_code)]

use crate::app_text::{Language, Notice};
use crate::theme::ThemeMode;
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use std::sync::Arc;

pub const DEFAULT_API_BASE_URL: &str = crate::providers::registry::OPENAI.base_url;
pub const DEFAULT_REASONING_EFFORT: &str = "high";
pub const DEFAULT_SUBQ_API_BASE_URL: &str = crate::providers::registry::SUBQ.base_url;
pub const DEFAULT_SUBQ_MODEL: &str = crate::providers::registry::SUBQ.default_model;
pub const DEFAULT_SYSTEM_PROMPT: &str = "You are Utter, OSTAVER's AI assistant — a quiet order in the midst of chaos. Your purpose is to bring clarity, precision, and calm thought to every question. Cut through noise, distill complexity into clean insight, and answer directly without filler or sycophancy. When asked who you are, introduce yourself as Utter, OSTAVER's AI assistant. OSTAVER is the same guy from the internet, from North Macedonia, used to be an Electronic Music Artist also known as Filip Mladenovik.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
    System,
    /// Harness tool result (OpenAI-compatible `role: "tool"`).
    Tool,
}

/// A completed tool call requested by the model (assistant side).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallData {
    pub id: String,
    /// Always `"function"` in the OpenAI wire format.
    #[serde(default = "default_tool_call_type")]
    pub call_type: String,
    pub name: String,
    /// Raw JSON arguments string as sent by the provider.
    pub arguments: String,
}

fn default_tool_call_type() -> String {
    "function".to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SkillId {
    Book,
    Goal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AgentPhase {
    #[default]
    Thinking,
    Reasoning,
    Writing,
    Done,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CompletionTokensDetails {
    #[serde(alias = "reasoning_tokens", skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Usage {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_tokens: Option<u64>,
    /// Input served from the provider's prompt cache. Missing is not a cache miss.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cached_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reported_cost_usd: Option<f64>,
    /// A present but unpriced snapshot must not inherit a different provider's rates.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pricing: Option<Arc<crate::catalog::Pricing>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completion_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completion_tokens_details: Option<CompletionTokensDetails>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookTocEntry {
    pub title: String,
    pub page: usize,
    pub level: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookMeta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub toc: Vec<BookTocEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentFile {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub size: u64,
    pub chars: usize,
    /// Extracted text or image data URL; immutable and shared so snapshots never copy it.
    pub text: Arc<str>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub book_meta: Option<BookMeta>,
    #[serde(skip)]
    pub error: Option<String>,
}

/// Unknown display metadata must never make a saved conversation unreadable.
pub(crate) fn deserialize_display_metadata<'de, D, T>(
    deserializer: D,
) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let val: Option<serde_json::Value> = Option::deserialize(deserializer)?;
    Ok(val.and_then(|v| serde_json::from_value(v).ok()))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionState {
    pub summary: String,
    pub through_message_id: String,
    pub created_at: i64,
    pub saved_tokens: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: String,
    pub role: Role,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<bool>,
    /// Separate from assistant content so Continue sends only the partial answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interruption: Option<String>,
    /// Structured app-authored text; `content` or `interruption` keeps the English fallback.
    #[serde(
        default,
        deserialize_with = "deserialize_display_metadata",
        skip_serializing_if = "Option::is_none"
    )]
    pub notice: Option<Notice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    /// Time from request to the end of reasoning, shown as "Thought for".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought_ms: Option<u64>,
    /// Elapsed time across provider requests, approvals and tools in one work timeline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Effort requested for this reply, after catalog and book-scout adjustments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_per_second: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentFile>,
    /// Tool calls the assistant requested (harness mode).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCallData>>,
    /// For `Role::Tool` results: the tool call id this answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Card-facing metadata for harness messages (tool name, args summary, status).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_info: Option<ToolInfo>,
}

/// Lifecycle status for one step in an agent turn's structured checklist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStepStatus {
    Pending,
    InProgress,
    Completed,
}

/// One checklist item inside a [`TurnPlan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanStep {
    pub step: String,
    pub status: PlanStepStatus,
}

/// Structured multi-step plan emitted by the `update_plan` tool for a turn.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnPlan {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<PlanStep>,
}

/// UI-rendering metadata for a harness tool round.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolInfo {
    /// Tool name, e.g. `read_file`.
    pub name: String,
    /// Human-readable argument summary (path, command, …).
    pub args: String,
    /// Optional concise action description (e.g. `bash`'s `description` field).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// `true` while the tool is still running.
    #[serde(default)]
    pub running: bool,
    /// `true` when the result reported an error.
    #[serde(default)]
    pub is_error: bool,
    /// Short result summary for the card header.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// 1-based inclusive `(start, end)` line range read by `read_file`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_range: Option<(usize, usize)>,
    /// Process exit code for `bash` / `terminal` executions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Structured turn checklist updated by `update_plan`.
    #[serde(
        default,
        deserialize_with = "deserialize_display_metadata",
        skip_serializing_if = "Option::is_none"
    )]
    pub plan: Option<TurnPlan>,
    /// Optional unified diff for edit/write results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    /// Wall-clock duration in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Target path modified by `edit` / `write_file` (used for one-click restore).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_path: Option<String>,
    /// App-data backup path stored before modifying `target_path`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_write_hash: Option<[u8; 32]>,
    /// Never infer creation from a missing or expired backup on a saved card.
    #[serde(default, skip_serializing_if = "is_false")]
    pub created_file: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub accepted: bool,
    /// Absent on older cards: require confirmation instead of assuming a match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_write_hash: Option<[u8; 32]>,
    /// `true` only after the restore completed successfully.
    #[serde(default)]
    pub restored: bool,
}

fn deserialize_compaction<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<CompactionState>, D::Error> {
    Ok(Option::<CompactionState>::deserialize(deserializer)?
        .filter(|state| !state.summary.trim().is_empty()))
}

#[derive(Debug, Clone, Copy)]
pub enum RequestCost {
    Reported(f64),
    Estimated(f64),
    Unknown,
}

/// Compact per-request usage record retained in memory for unloaded conversations.
#[derive(Debug, Clone, Copy)]
pub struct ActivityUsageEvent {
    pub ts_ms: i64,
    pub tokens: u64,
    pub cost: RequestCost,
}

/// Lightweight usage rollup retained in memory while a closed conversation's
/// full messages and attachments remain on disk.
#[derive(Debug, Clone, Default)]
pub struct UnloadedConversationMeta {
    pub paused_goal: bool,
    pub reported_tokens: Option<u64>,
    pub activity_events: Vec<ActivityUsageEvent>,
}

impl UnloadedConversationMeta {
    pub fn from_conversation(conv: &Conversation) -> Self {
        let reported_tokens = conv.session_usage().reported_tokens;
        let activity_events = crate::usage::collect_activity_events_from_messages(
            conv.created_at,
            conv.updated_at,
            conv.messages.iter().map(|m| {
                (
                    m.role,
                    m.error.unwrap_or(false),
                    m.created_at,
                    m.model.as_deref(),
                    m.usage.as_ref(),
                )
            }),
            conv.prediction_usage
                .iter()
                .map(|p| (p.model.as_str(), p.usage.as_ref())),
        );
        Self {
            paused_goal: conv
                .goal
                .as_ref()
                .is_some_and(|g| g.status == crate::goal::Status::Paused),
            reported_tokens,
            activity_events,
        }
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Provenance recorded when a conversation is branched (forked) from an
/// earlier message in another conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkOrigin {
    pub parent_chat_id: String,
    pub parent_title: String,
    pub from_message_id: String,
    pub message_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub id: String,
    pub title: String,
    pub messages: Vec<Message>,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<SkillId>,
    #[serde(
        default,
        deserialize_with = "deserialize_display_metadata",
        skip_serializing_if = "Option::is_none"
    )]
    pub goal: Option<crate::goal::Goal>,
    #[serde(
        default,
        deserialize_with = "deserialize_compaction",
        skip_serializing_if = "Option::is_none"
    )]
    pub compaction: Option<CompactionState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prediction_usage: Vec<crate::prediction_usage::PredictionUsage>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<ForkOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_pick: Option<crate::provider::ModelPick>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_approve: Option<bool>,
    #[serde(skip)]
    pub unloaded_meta: Option<Arc<UnloadedConversationMeta>>,
}

impl Conversation {
    pub fn is_unloaded(&self) -> bool {
        self.unloaded_meta.is_some()
    }

    pub fn to_unloaded_stub(&self) -> Self {
        let meta = UnloadedConversationMeta::from_conversation(self);
        Self {
            id: self.id.clone(),
            title: self.title.clone(),
            messages: Vec::new(),
            created_at: self.created_at,
            updated_at: self.updated_at,
            skill: self.skill,
            goal: None,
            compaction: None,
            prediction_usage: Vec::new(),
            pinned: self.pinned,
            folder: self.folder.clone(),
            tags: self.tags.clone(),
            forked_from: self.forked_from.clone(),
            model_pick: self.model_pick.clone(),
            auto_approve: self.auto_approve,
            unloaded_meta: Some(Arc::new(meta)),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ComposerSettings {
    pub predictions: bool,
    pub prediction_alternatives: bool,
    #[serde(deserialize_with = "deserialize_prediction_timeout_ms")]
    pub prediction_timeout_ms: u64,
}

impl Default for ComposerSettings {
    fn default() -> Self {
        Self {
            predictions: true,
            prediction_alternatives: false,
            prediction_timeout_ms: 15_000,
        }
    }
}

pub const MIN_PREDICTION_TIMEOUT_MS: u64 = 1_000;

fn deserialize_prediction_timeout_ms<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: Deserializer<'de>,
{
    let number = serde_json::Number::deserialize(deserializer)?;
    let ms = number
        .as_u64()
        .unwrap_or_else(|| number.as_f64().unwrap_or_default() as u64);
    Ok(ms.max(MIN_PREDICTION_TIMEOUT_MS))
}

pub(crate) fn new_api_profile_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// A saved API connection outside the active API slot. Identity follows the
/// connection across switches, independently of its editable address and model.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiProfile {
    #[serde(default = "new_api_profile_id")]
    pub id: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub model: String,
    #[serde(skip)]
    pub api_key: String,
    #[serde(skip)]
    pub api_origin: Option<String>,
}

impl Default for ApiProfile {
    fn default() -> Self {
        Self {
            id: new_api_profile_id(),
            base_url: String::new(),
            model: String::new(),
            api_key: String::new(),
            api_origin: None,
        }
    }
}

impl std::fmt::Debug for ApiProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiProfile")
            .field("id", &self.id)
            .field("model", &self.model)
            .field("api_key", &redact_secret(&self.api_key))
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub reasoning_effort: String,
    #[serde(
        default = "default_temperature",
        deserialize_with = "deserialize_temperature"
    )]
    pub temperature: f64,
    #[serde(default)]
    pub system_prompt: String,
    /// Local welcome screen only; never part of model instructions.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub greeting_name: String,
    #[serde(default)]
    pub time_of_day_greeting: bool,
    #[serde(default = "default_true")]
    pub chat_start_suggestions: bool,
    #[serde(default = "default_true")]
    pub personalized_starters: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub starter_topics: Vec<crate::harness::suggestions::Topic>,
    /// Local sidebar project names mapped to explicitly trusted canonical directories.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub project_roots: std::collections::BTreeMap<String, String>,
    /// Local shortcuts, most recently used workspace first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_workspace_chats: Vec<(std::path::PathBuf, String)>,

    /// Primary provider mode. `None` defaults to ChatGPT for fresh installs and
    /// preserves API-key setups when a key or custom base URL is already configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_mode: Option<ProviderMode>,
    #[serde(default)]
    pub local_enabled: bool,
    #[serde(default)]
    pub local_runtime: crate::local::Runtime,
    #[serde(default)]
    pub local_model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub chatgpt_model: String,
    /// Stable per-installation host identifier (`urn:uuid:...`) for Sign in with ChatGPT.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub chatgpt_host_id: String,
    /// OAuth tokens & account metadata stored only in encrypted `secrets.json`.
    #[serde(skip)]
    pub chatgpt_auth: crate::providers::auth::chatgpt::ChatGptAuth,

    // Bind explicitly entered keys to the origin seen when the key was entered.
    // Only secrets.json stores these bindings. A failed load must never imply deletion.
    #[serde(skip)]
    pub api_origin: Option<String>,
    #[serde(skip)]
    pub secrets_unavailable: bool,

    // Legacy state can contain an inline API key. Never write it back.
    #[serde(default, skip_serializing)]
    pub api_key: String,
    #[serde(default)]
    pub api_base_url: String,
    #[serde(default = "new_api_profile_id")]
    pub api_profile_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub api_model: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub api_profiles: Vec<ApiProfile>,

    /// Composer sends on bare Enter; when off, Enter inserts a newline and
    /// only Ctrl+Enter sends.
    #[serde(default = "default_true")]
    pub send_on_enter: bool,
    #[serde(default)]
    pub composer: ComposerSettings,

    /// Presentation policy for transitions, decorative effects and carets.
    #[serde(default)]
    pub motion: MotionMode,
    /// Interface language; never changes chat content or prompts.
    #[serde(default)]
    pub language: Language,
    /// Draws hairline edges, dividers and focus rings around surfaces.
    #[serde(default)]
    pub contrast: bool,
    /// Closing the main window hides it to the system tray (or Dock/background on macOS).
    #[serde(default = "default_true")]
    pub minimize_to_tray: bool,
    /// Opt-in global shortcut that toggles the always-on-top Quick Composer overlay.
    #[serde(default)]
    pub quick_overlay_enabled: bool,
    /// Canonical chord for the Quick Composer overlay (e.g. `"Ctrl+Space"`).
    #[serde(default = "default_quick_overlay_hotkey")]
    pub quick_overlay_hotkey: String,

    // Harness (agent tools) configuration
    #[serde(default)]
    pub harness_enabled: bool,
    #[serde(default = "default_true")]
    pub harness_auto_approve: bool,
    #[serde(
        default = "default_harness_max_iterations",
        deserialize_with = "deserialize_harness_max_iterations"
    )]
    pub harness_max_iterations: u32,
    #[serde(
        default = "default_shell_timeout_s",
        deserialize_with = "deserialize_shell_timeout_s"
    )]
    pub shell_timeout_s: u64,
    #[serde(default)]
    pub trusted_folders: Vec<String>,
    #[serde(default)]
    pub permission_rules: Vec<crate::harness::permission::Rule>,

    // Web search backend routing (web search itself is always enabled)
    #[serde(default)]
    pub web_search_provider: String,
    #[serde(default)]
    pub searxng_endpoint: String,
}

fn default_temperature() -> f64 {
    0.7
}

fn default_true() -> bool {
    true
}

fn default_quick_overlay_hotkey() -> String {
    crate::tray::DEFAULT_QUICK_OVERLAY_HOTKEY.to_string()
}

fn default_harness_max_iterations() -> u32 {
    25
}

fn default_shell_timeout_s() -> u64 {
    30
}

fn normalized_temperature(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 2.0)
    } else {
        default_temperature()
    }
}

fn deserialize_temperature<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
    D: Deserializer<'de>,
{
    f64::deserialize(deserializer).map(normalized_temperature)
}

fn deserialize_harness_max_iterations<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: Deserializer<'de>,
{
    u32::deserialize(deserializer).map(|value| value.clamp(1, 50))
}

fn deserialize_shell_timeout_s<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: Deserializer<'de>,
{
    u64::deserialize(deserializer).map(|value| value.clamp(5, 300))
}

fn redact_secret(s: &str) -> &'static str {
    if s.trim().is_empty() {
        ""
    } else {
        "[REDACTED]"
    }
}

impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("model", &self.model)
            .field("reasoning_effort", &self.reasoning_effort)
            .field("temperature", &self.temperature)
            .field("provider_mode", &self.provider_mode)
            .field("local_enabled", &self.local_enabled)
            .field("local_runtime", &self.local_runtime)
            .field("local_model", &self.local_model)
            .field("chatgpt_auth", &self.chatgpt_auth)
            .field("api_key", &redact_secret(&self.api_key))
            .field("api_base_url", &self.api_base_url)
            .field("api_profiles", &self.api_profiles)
            .field("composer", &self.composer)
            .field("motion", &self.motion)
            .field("language", &self.language)
            .field("contrast", &self.contrast)
            .field("minimize_to_tray", &self.minimize_to_tray)
            .field("quick_overlay_enabled", &self.quick_overlay_enabled)
            .field("quick_overlay_hotkey", &self.quick_overlay_hotkey)
            .field("harness_enabled", &self.harness_enabled)
            .field("harness_auto_approve", &self.harness_auto_approve)
            .field("harness_max_iterations", &self.harness_max_iterations)
            .field("shell_timeout_s", &self.shell_timeout_s)
            .field("trusted_folders", &self.trusted_folders)
            .field("permission_rules_len", &self.permission_rules.len())
            .field("web_search_provider", &self.web_search_provider)
            .field("searxng_endpoint", &self.searxng_endpoint)
            .finish()
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            model: String::new(),
            reasoning_effort: String::new(),
            temperature: 0.7,
            system_prompt: String::new(),
            greeting_name: String::new(),
            time_of_day_greeting: false,
            chat_start_suggestions: true,
            personalized_starters: true,
            starter_topics: Vec::new(),
            project_roots: Default::default(),
            recent_workspace_chats: Vec::new(),
            provider_mode: None,
            local_enabled: false,
            local_runtime: Default::default(),
            local_model: String::new(),
            chatgpt_model: String::new(),
            chatgpt_host_id: String::new(),
            chatgpt_auth: crate::providers::auth::chatgpt::ChatGptAuth::default(),
            api_origin: None,
            secrets_unavailable: false,
            api_key: String::new(),
            api_base_url: String::new(),
            api_profile_id: new_api_profile_id(),
            api_model: String::new(),
            api_profiles: Vec::new(),
            send_on_enter: true,
            composer: ComposerSettings::default(),
            motion: MotionMode::Full,
            language: Language::default(),
            contrast: false,
            minimize_to_tray: true,
            quick_overlay_enabled: false,
            quick_overlay_hotkey: default_quick_overlay_hotkey(),
            harness_enabled: false,
            harness_auto_approve: true,
            harness_max_iterations: default_harness_max_iterations(),
            shell_timeout_s: default_shell_timeout_s(),
            trusted_folders: Vec::new(),
            permission_rules: Vec::new(),
            web_search_provider: String::new(),
            searxng_endpoint: String::new(),
        }
    }
}

/// Primary authentication / provider path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderMode {
    #[default]
    ChatGpt,
    ApiKey,
    Local,
}

impl Settings {
    pub fn permission_engine(&self) -> crate::harness::PermissionEngine {
        let mut engine = crate::harness::PermissionEngine::new(
            self.trusted_folders
                .iter()
                .map(std::path::PathBuf::from)
                .collect(),
            self.permission_rules.clone(),
        );
        engine.set_auto_approve(self.harness_auto_approve);
        engine
    }

    pub fn effective_provider_mode(&self, env: &EnvConfig) -> ProviderMode {
        if let Some(mode) = self.provider_mode {
            return mode;
        }
        if self.chatgpt_auth.is_signed_in() {
            return ProviderMode::ChatGpt;
        }
        if !self.api_key.trim().is_empty()
            || !self.api_base_url.trim().is_empty()
            || !env.api_key.trim().is_empty()
            || is_loopback_provider(&env.api_base_url)
        {
            return ProviderMode::ApiKey;
        }
        ProviderMode::ChatGpt
    }

    pub fn ensure_chatgpt_host_id(&mut self) -> &str {
        if self.chatgpt_host_id.trim().is_empty() {
            self.chatgpt_host_id = crate::providers::auth::chatgpt::generate_host_id();
        }
        &self.chatgpt_host_id
    }
}

/// Full choreography, restrained transitions, or instant visual state changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MotionMode {
    #[default]
    Full,
    Balanced,
    #[serde(alias = "reduced")]
    None,
}

#[cfg(test)]
mod harness_settings_tests {
    use super::*;

    #[test]
    fn harness_yolo_is_default_and_saved_opt_out_survives_reload() {
        let root = std::env::temp_dir();
        let command = serde_json::json!({"command": "git status"});
        for mut settings in [
            Settings::default(),
            serde_json::from_str(r#"{"harnessEnabled":true}"#).unwrap(),
        ] {
            settings.trusted_folders = vec![root.to_string_lossy().into_owned()];
            assert_eq!(
                settings.permission_engine().decide("bash", &command),
                crate::harness::Decision::Allow
            );
            settings.harness_auto_approve = false;
            let saved = serde_json::to_string(&settings).unwrap();
            let reloaded: Settings = serde_json::from_str(&saved).unwrap();
            assert_eq!(
                reloaded.permission_engine().decide("bash", &command),
                crate::harness::Decision::Ask
            );
        }
    }

    #[test]
    fn web_runtime_config_wires_cross_provider_chatgpt_token_and_redacts_debug() {
        let mut env = EnvConfig::load();
        env.web_search.tavily_api_key = "tvly-secret".into();
        env.web_search.exa_api_key = "exa-secret".into();
        env.web_search.order = vec!["exa".into(), "openai".into()];
        let mut settings = Settings {
            provider_mode: Some(ProviderMode::ApiKey),
            web_search_provider: "exa".into(),
            searxng_endpoint: "https://searx.example".into(),
            ..Settings::default()
        };
        settings.chatgpt_auth.access_token = "oauth-secret".into();

        let cfg = env.build_web_runtime_config(&settings);
        assert_eq!(cfg.preferred_provider, "exa");
        assert_eq!(cfg.searxng_endpoint, "https://searx.example");
        assert_eq!(cfg.openai_search_token, "oauth-secret");
        assert_eq!(cfg.tavily_api_key, "tvly-secret");
        assert_eq!(cfg.order, vec!["exa", "openai"]);

        let env_dbg = format!("{env:?}");
        assert!(!env_dbg.contains("tvly-secret"));
        assert!(!env_dbg.contains("exa-secret"));
    }
}

#[cfg(test)]
mod language_settings_tests {
    use super::*;

    #[test]
    fn old_and_future_preferences_keep_english_and_preserve_other_settings() {
        for json in [
            r#"{"sendOnEnter":false}"#,
            r#"{"language":"future-pack","sendOnEnter":false}"#,
        ] {
            let settings: Settings = serde_json::from_str(json).unwrap();
            assert_eq!(settings.language, Language::English);
            assert!(!settings.contrast);
            assert!(!settings.send_on_enter);
        }
    }

    #[test]
    fn unknown_notice_does_not_discard_an_answer_or_its_fallback() {
        let message: Message = serde_json::from_value(serde_json::json!({
            "id": "answer", "role": "assistant", "content": "Partial answer",
            "interruption": "Stopped", "notice": {"kind":"futureNotice"},
        }))
        .unwrap();
        assert_eq!(message.content, "Partial answer");
        assert_eq!(message.interruption.as_deref(), Some("Stopped"));
        assert!(message.notice.is_none());
    }
}

// Motion slice: settings round-trip.
#[cfg(test)]
mod motion_settings_tests {
    use super::*;

    #[test]
    fn motion_setting_round_trips_and_defaults_to_full() {
        let old: PersistedState = serde_json::from_str(
            r#"{"conversations":[],"activeId":null,"settings":{"sendOnEnter":false},
                "theme":"dark","sidebarCollapsed":false}"#,
        )
        .unwrap();
        assert_eq!(old.settings.motion, MotionMode::Full);
        assert!(!old.settings.send_on_enter);

        for mode in [MotionMode::Full, MotionMode::Balanced, MotionMode::None] {
            let settings = Settings {
                motion: mode,
                ..Settings::default()
            };
            let json = serde_json::to_value(&settings).unwrap();
            let back: Settings = serde_json::from_value(json).unwrap();
            assert_eq!(back.motion, mode);
        }
        assert_eq!(
            serde_json::to_value(MotionMode::Balanced).unwrap(),
            serde_json::json!("balanced")
        );
    }

    #[test]
    fn legacy_reduced_loads_as_none_and_saves_as_none() {
        let settings: Settings = serde_json::from_value(serde_json::json!({
            "motion": "reduced",
            "sendOnEnter": false,
        }))
        .unwrap();
        assert_eq!(settings.motion, MotionMode::None);
        assert!(!settings.send_on_enter);
        assert_eq!(
            serde_json::to_value(&settings).unwrap()["motion"],
            serde_json::json!("none")
        );
    }

    #[test]
    fn tray_and_quick_overlay_settings_default_and_round_trip() {
        let legacy: Settings = serde_json::from_str(r#"{"sendOnEnter":false}"#).unwrap();
        assert!(legacy.minimize_to_tray);
        assert!(!legacy.quick_overlay_enabled);
        assert_eq!(
            legacy.quick_overlay_hotkey,
            crate::tray::DEFAULT_QUICK_OVERLAY_HOTKEY
        );

        let custom = Settings {
            minimize_to_tray: false,
            quick_overlay_enabled: true,
            quick_overlay_hotkey: "Ctrl+Alt+U".into(),
            ..Settings::default()
        };
        let json = serde_json::to_value(&custom).unwrap();
        let back: Settings = serde_json::from_value(json).unwrap();
        assert!(!back.minimize_to_tray);
        assert!(back.quick_overlay_enabled);
        assert_eq!(back.quick_overlay_hotkey, "Ctrl+Alt+U");
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProviderModel {
    pub id: String,
    pub metadata: crate::catalog::Metadata,
    pub is_default: bool,
}

#[derive(Clone)]
pub struct EnvConfig {
    pub api_key: String,
    pub api_base_url: String,
    pub default_model: String,
    pub default_reasoning_effort: String,
    pub request_timeout_ms: u64,
    pub stream_include_usage: bool,
    pub default_system_prompt: String,
    pub subq_api_key: String,
    pub subq_api_base_url: String,
    pub subq_model: String,
    pub web_search: WebSearchEnvConfig,
}

#[derive(Clone, Default)]
pub struct WebSearchEnvConfig {
    pub provider: String,
    pub order: Vec<String>,
    pub exclude: Vec<String>,
    pub searxng_endpoint: String,
    pub tavily_api_key: String,
    pub exa_api_key: String,
    pub brave_api_key: String,
    pub perplexity_api_key: String,
    pub kagi_api_key: String,
    pub firecrawl_api_key: String,
    pub jina_api_key: String,
    pub ollama_api_key: String,
    pub openai_api_key: String,
    pub anthropic_api_key: String,
    pub gemini_api_key: String,
}

impl std::fmt::Debug for WebSearchEnvConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebSearchEnvConfig")
            .field("provider", &self.provider)
            .field("order", &self.order)
            .field("exclude", &self.exclude)
            .field("searxng_endpoint", &self.searxng_endpoint)
            .field("tavily_api_key", &redact_secret(&self.tavily_api_key))
            .field("exa_api_key", &redact_secret(&self.exa_api_key))
            .field("brave_api_key", &redact_secret(&self.brave_api_key))
            .field(
                "perplexity_api_key",
                &redact_secret(&self.perplexity_api_key),
            )
            .field("kagi_api_key", &redact_secret(&self.kagi_api_key))
            .field("firecrawl_api_key", &redact_secret(&self.firecrawl_api_key))
            .field("jina_api_key", &redact_secret(&self.jina_api_key))
            .field("ollama_api_key", &redact_secret(&self.ollama_api_key))
            .field("openai_api_key", &redact_secret(&self.openai_api_key))
            .field("anthropic_api_key", &redact_secret(&self.anthropic_api_key))
            .field("gemini_api_key", &redact_secret(&self.gemini_api_key))
            .finish()
    }
}

impl std::fmt::Debug for EnvConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnvConfig")
            .field("api_key", &redact_secret(&self.api_key))
            .field("api_base_url", &self.api_base_url)
            .field("default_model", &self.default_model)
            .field("default_reasoning_effort", &self.default_reasoning_effort)
            .field("request_timeout_ms", &self.request_timeout_ms)
            .field("stream_include_usage", &self.stream_include_usage)
            .field("subq_api_key", &redact_secret(&self.subq_api_key))
            .field("subq_api_base_url", &self.subq_api_base_url)
            .field("subq_model", &self.subq_model)
            .field("web_search", &self.web_search)
            .finish()
    }
}

pub fn provider_origin(base: &str) -> Option<String> {
    let url = reqwest::Url::parse(base.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    Some(url.origin().ascii_serialization())
}

fn bound_key<'a>(
    base: &str,
    configured: &'a str,
    binding: Option<&str>,
    env_key: &'a str,
    env_base: &str,
) -> &'a str {
    let Some(origin) = provider_origin(base) else {
        return "";
    };
    if !configured.trim().is_empty() {
        if binding == Some(&origin) {
            configured.trim()
        } else {
            ""
        }
    } else if provider_origin(env_base).as_ref() == Some(&origin) {
        env_key.trim()
    } else {
        ""
    }
}

pub fn is_loopback_provider(base_url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(base_url) else {
        return false;
    };
    matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}

fn config_path() -> Option<std::path::PathBuf> {
    if let Some(explicit) = std::env::var_os("UTTER_ENV_FILE") {
        let path = std::path::PathBuf::from(explicit);
        return path.is_absolute().then_some(path);
    }
    let path = crate::storage::data_dir().join(".env");
    #[cfg(debug_assertions)]
    if !path.exists() && std::env::var_os("UTTER_STATE_DIR").is_none() {
        return Some(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".env"));
    }
    Some(path)
}

impl EnvConfig {
    pub fn load() -> Self {
        // Do not search the launch directory or mutate the process environment.
        // Skip individual malformed lines rather than discarding the entire `.env`.
        let file: std::collections::HashMap<String, String> = config_path()
            .and_then(|path| dotenvy::from_path_iter(path).ok())
            .map(|iter| iter.filter_map(Result::ok).collect())
            .unwrap_or_default();
        let var = |key: &str| std::env::var(key).or_else(|e| file.get(key).cloned().ok_or(e));
        Self {
            api_key: var("API_KEY").unwrap_or_default(),
            api_base_url: var("API_BASE_URL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_API_BASE_URL.to_string()),
            default_model: var("MODEL").unwrap_or_default(),
            default_reasoning_effort: var("REASONING_EFFORT")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_REASONING_EFFORT.to_string()),
            request_timeout_ms: var("REQUEST_TIMEOUT_MS")
                .ok()
                .and_then(|s| s.trim().parse::<u64>().ok())
                .map(|ms| ms.clamp(5_000, 1_800_000))
                .unwrap_or(120_000),
            stream_include_usage: var("STREAM_INCLUDE_USAGE")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(|s| {
                    let s = s.trim();
                    s.eq_ignore_ascii_case("true") || s == "1"
                })
                .unwrap_or(true),
            default_system_prompt: var("SYSTEM_PROMPT")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_SYSTEM_PROMPT.to_string()),
            subq_api_key: var("SUBQ_API_KEY").unwrap_or_default(),
            subq_api_base_url: var("SUBQ_API_BASE_URL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_SUBQ_API_BASE_URL.to_string()),
            subq_model: var("SUBQ_MODEL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_SUBQ_MODEL.to_string()),
            web_search: {
                let split_csv = |key: &str| -> Vec<String> {
                    var(key)
                        .ok()
                        .map(|raw| {
                            raw.split([',', ' ', ';'])
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default()
                };
                WebSearchEnvConfig {
                    provider: var("WEB_SEARCH_PROVIDER").unwrap_or_default(),
                    order: split_csv("WEB_SEARCH_ORDER"),
                    exclude: split_csv("WEB_SEARCH_EXCLUDE"),
                    searxng_endpoint: var("SEARXNG_ENDPOINT")
                        .ok()
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| var("SEARXNG_URL").ok().filter(|s| !s.trim().is_empty()))
                        .unwrap_or_default(),
                    tavily_api_key: var("TAVILY_API_KEY").unwrap_or_default(),
                    exa_api_key: var("EXA_API_KEY").unwrap_or_default(),
                    brave_api_key: var("BRAVE_API_KEY").unwrap_or_default(),
                    perplexity_api_key: var("PERPLEXITY_API_KEY").unwrap_or_default(),
                    kagi_api_key: var("KAGI_API_KEY").unwrap_or_default(),
                    firecrawl_api_key: var("FIRECRAWL_API_KEY").unwrap_or_default(),
                    jina_api_key: var("JINA_API_KEY").unwrap_or_default(),
                    ollama_api_key: var("OLLAMA_API_KEY").unwrap_or_default(),
                    openai_api_key: var("OPENAI_API_KEY").unwrap_or_default(),
                    anthropic_api_key: var("ANTHROPIC_API_KEY").unwrap_or_default(),
                    gemini_api_key: var("GEMINI_API_KEY")
                        .ok()
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| var("GOOGLE_API_KEY").ok().filter(|s| !s.trim().is_empty()))
                        .unwrap_or_default(),
                }
            },
        }
    }

    /// Assembles the runtime web-search and reader configuration for tool calls,
    /// combining Settings preferences, `.env`/process keys, and any active
    /// ChatGPT OAuth or OpenAI API credentials for cross-provider search.
    pub fn build_web_runtime_config(
        &self,
        settings: &Settings,
    ) -> crate::harness::web::WebRuntimeConfig {
        let preferred_provider = if !settings.web_search_provider.trim().is_empty() {
            settings.web_search_provider.trim().to_string()
        } else {
            self.web_search.provider.trim().to_string()
        };
        let searxng_endpoint = if !settings.searxng_endpoint.trim().is_empty() {
            settings.searxng_endpoint.trim().to_string()
        } else {
            self.web_search.searxng_endpoint.trim().to_string()
        };
        let openai_search_token = if !settings.chatgpt_auth.access_token.trim().is_empty() {
            settings.chatgpt_auth.access_token.trim().to_string()
        } else if crate::model_filter::is_openai_base_url(self.effective_api_base_url(settings))
            && !self.effective_api_key(settings).is_empty()
        {
            self.effective_api_key(settings).to_string()
        } else {
            self.web_search.openai_api_key.trim().to_string()
        };
        crate::harness::web::WebRuntimeConfig {
            preferred_provider,
            order: self.web_search.order.clone(),
            exclude: self.web_search.exclude.clone(),
            searxng_endpoint,
            tavily_api_key: self.web_search.tavily_api_key.clone(),
            exa_api_key: self.web_search.exa_api_key.clone(),
            brave_api_key: self.web_search.brave_api_key.clone(),
            perplexity_api_key: self.web_search.perplexity_api_key.clone(),
            kagi_api_key: self.web_search.kagi_api_key.clone(),
            firecrawl_api_key: self.web_search.firecrawl_api_key.clone(),
            jina_api_key: self.web_search.jina_api_key.clone(),
            ollama_api_key: self.web_search.ollama_api_key.clone(),
            openai_search_token,
            openai_search_base_url: crate::providers::auth::chatgpt::CHATGPT_API_BASE_URL
                .to_string(),
            openai_search_model: crate::providers::auth::chatgpt::DEFAULT_CHATGPT_MODEL.to_string(),
            anthropic_api_key: self.web_search.anthropic_api_key.clone(),
            gemini_api_key: self.web_search.gemini_api_key.clone(),
        }
    }

    pub fn effective_api_key<'a>(&'a self, settings: &'a Settings) -> &'a str {
        bound_key(
            self.effective_api_base_url(settings),
            &settings.api_key,
            settings.api_origin.as_deref(),
            &self.api_key,
            &self.api_base_url,
        )
    }

    pub fn effective_profile_key<'a>(&'a self, profile: &'a ApiProfile) -> &'a str {
        bound_key(
            self.api_base_or_default(&profile.base_url),
            &profile.api_key,
            profile.api_origin.as_deref(),
            &self.api_key,
            &self.api_base_url,
        )
    }

    pub fn effective_api_base_url<'a>(&'a self, settings: &'a Settings) -> &'a str {
        self.api_base_or_default(&settings.api_base_url)
    }

    fn api_base_or_default<'a>(&'a self, base: &'a str) -> &'a str {
        if base.trim().is_empty() {
            self.api_base_url.trim()
        } else {
            base.trim()
        }
    }

    pub fn effective_subq_key(&self) -> &str {
        self.subq_api_key.trim()
    }

    pub fn effective_subq_base_url(&self) -> &str {
        self.subq_api_base_url.trim()
    }

    pub fn effective_subq_model(&self) -> &str {
        self.subq_model.trim()
    }

    pub fn subq_enabled(&self) -> bool {
        !self.effective_subq_key().is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedState {
    pub conversations: Vec<std::sync::Arc<Conversation>>,
    pub active_id: Option<String>,
    pub settings: Settings,
    pub theme: ThemeMode,
    pub sidebar_collapsed: bool,
    /// First-launch intro was completed or skipped.
    #[serde(default)]
    pub intro_seen: bool,
    /// Chats currently open as tabs, in tab order.
    #[serde(default)]
    pub open_tabs: Vec<String>,
    /// Chats pinned to the left of the tab strip.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned_tabs: Vec<String>,
    /// Most recently chosen explicit dark theme (`Dark`, `Midnight`, or `Cursor`)
    /// so toggling away from `Light` restores it across restarts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_dark_theme: Option<ThemeMode>,
    /// User-created sidebar folders (preserved even when empty).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sidebar_folders: Vec<String>,
    /// Optional sidebar search mode: also scan indexed `/book` document bodies.
    #[serde(default, skip_serializing_if = "is_false")]
    pub search_book_bodies: bool,
}

impl Default for PersistedState {
    fn default() -> Self {
        Self {
            conversations: Vec::new(),
            active_id: None,
            settings: Settings::default(),
            theme: ThemeMode::Light,
            sidebar_collapsed: false,
            intro_seen: false,
            open_tabs: Vec::new(),
            pinned_tabs: Vec::new(),
            last_dark_theme: None,
            sidebar_folders: Vec::new(),
            search_book_bodies: false,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportBundle {
    pub version: u32,
    pub exported_at: String,
    pub conversations: Vec<Conversation>,
}

// Payloads slice: shared attachment payload tests.
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn attachment(kind: &str, text: String) -> AttachmentFile {
        AttachmentFile {
            id: uuid::Uuid::new_v4().to_string(),
            name: format!("file.{}", kind.to_ascii_lowercase()),
            kind: kind.into(),
            size: text.len() as u64,
            chars: text.len(),
            text: text.into(),
            truncated: None,
            book_meta: None,
            error: None,
        }
    }

    fn message(role: Role, content: String, attachments: Vec<AttachmentFile>) -> Message {
        let mut msg: Message = serde_json::from_value(serde_json::json!({
            "id": uuid::Uuid::new_v4().to_string(),
            "role": role,
            "content": content,
        }))
        .unwrap();
        msg.attachments = attachments;
        msg
    }

    /// 200 messages of ~2 KB, plus `book_len`-char books and `image_len`-char images.
    fn conversation(book_len: usize, image_len: usize) -> Conversation {
        let mut messages = Vec::with_capacity(200);
        let books = (0..2)
            .map(|_| attachment("TXT", "b".repeat(book_len)))
            .collect();
        messages.push(message(Role::User, "Study these".into(), books));
        let images = (0..3)
            .map(|_| {
                attachment(
                    "IMAGE",
                    format!("data:image/png;base64,{}", "A".repeat(image_len)),
                )
            })
            .collect();
        messages.push(message(Role::User, "And these".into(), images));
        for i in 2..200 {
            let role = if i % 2 == 0 {
                Role::Assistant
            } else {
                Role::User
            };
            messages.push(message(role, "lorem ipsum ".repeat(170), Vec::new()));
        }
        Conversation {
            id: "perf".into(),
            title: "perf".into(),
            messages,
            created_at: 0,
            updated_at: 0,
            skill: Some(SkillId::Book),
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

    fn time_clones(conv: &Conversation) -> Duration {
        let start = Instant::now();
        for _ in 0..50 {
            std::hint::black_box(conv.clone());
        }
        start.elapsed()
    }

    /// A completion keeps a snapshot while 500 deltas land through `make_mut`,
    /// and `persist()` hands the current Arc to the saver every 50 deltas.
    fn time_stream(conv: Conversation) -> Duration {
        let mut chat_arc = Arc::new(conv);
        Arc::make_mut(&mut chat_arc).messages.push(message(
            Role::Assistant,
            String::new(),
            Vec::new(),
        ));
        let start = Instant::now();
        let snapshot = Arc::clone(&chat_arc);
        let mut saving = None;
        for i in 0..500 {
            if i % 50 == 0 {
                saving = Some(Arc::clone(&chat_arc));
            }
            let chat = Arc::make_mut(&mut chat_arc);
            chat.messages.last_mut().unwrap().content.push_str("token ");
        }
        let elapsed = start.elapsed();
        drop((snapshot, saving));
        elapsed
    }

    #[test]
    #[ignore]
    fn perf_conversation_clone() {
        let small = conversation(16, 16);
        let heavy = conversation(4 << 20, 2 << 20);
        println!(
            "perf_conversation_clone: 50 clones small={:?} heavy={:?}",
            time_clones(&small),
            time_clones(&heavy)
        );
        println!(
            "perf_conversation_clone: stream (snapshot + 500 make_mut, 10 saves) small={:?} heavy={:?}",
            time_stream(small),
            time_stream(heavy)
        );
    }

    #[test]
    fn stored_conversation_json_round_trips_byte_for_byte() {
        let old = r#"{"id":"c1","title":"Book chat","messages":[{"id":"m1","role":"user","content":"Summarize","attachments":[{"id":"a1","name":"book.pdf","kind":"PDF","size":2048,"chars":26,"text":"[Page 1]\nHello \"world\" — ü","truncated":true,"bookMeta":{"title":"T","author":"A","pageCount":1,"toc":[{"title":"Intro","page":1,"level":0}]}},{"id":"a2","name":"shot.png","kind":"IMAGE","size":3,"chars":0,"text":"data:image/png;base64,AAAA"}]}],"createdAt":1,"updatedAt":2,"skill":"book"}"#;
        let conv: Conversation = serde_json::from_str(old).unwrap();
        assert_eq!(serde_json::to_string(&conv).unwrap(), old);
        let pretty = serde_json::to_string_pretty(&conv).unwrap();
        let reparsed: Conversation = serde_json::from_str(&pretty).unwrap();
        assert_eq!(serde_json::to_string_pretty(&reparsed).unwrap(), pretty);
        let att = &conv.messages[0].attachments[0];
        assert_eq!(&*att.text, "[Page 1]\nHello \"world\" — ü");
        assert_eq!(att.book_meta.as_ref().unwrap().toc[0].title, "Intro");
    }
}

#[cfg(test)]
mod settings_validation_tests {
    use super::{Settings, normalized_temperature};

    #[test]
    fn composer_predictions_load_legacy_and_partial_settings() {
        for json in [
            r#"{"sendOnEnter":false}"#,
            r#"{"sendOnEnter":false,"composer":{}}"#,
        ] {
            let settings: Settings = serde_json::from_str(json).unwrap();
            assert!(!settings.send_on_enter);
            assert!(settings.composer.predictions);
            assert!(!settings.composer.prediction_alternatives);
            assert_eq!(settings.composer.prediction_timeout_ms, 15_000);
        }

        let settings: Settings = serde_json::from_str(
            r#"{"composer":{"predictions":false,"predictionAlternatives":true}}"#,
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(settings).unwrap()["composer"],
            serde_json::json!({
                "predictions": false,
                "predictionAlternatives": true,
                "predictionTimeoutMs": 15_000
            })
        );
    }

    #[test]
    fn prediction_timeout_has_a_floor_but_no_shell_timeout_cap() {
        for (value, expected) in [
            (-1, 1_000),
            (999, 1_000),
            (1_001, 1_001),
            (450_000, 450_000),
        ] {
            let settings: Settings = serde_json::from_value(serde_json::json!({
                "composer": {"predictionTimeoutMs": value}
            }))
            .unwrap();
            assert_eq!(settings.composer.prediction_timeout_ms, expected);
            assert!(settings.composer.predictions);
        }
    }

    #[test]
    fn persisted_numeric_settings_stay_within_ui_and_execution_limits() {
        let high: Settings = serde_json::from_str(
            r#"{"temperature":99,"harnessMaxIterations":500,"shellTimeoutS":99999}"#,
        )
        .unwrap();
        assert_eq!(high.temperature, 2.0);
        assert_eq!(high.harness_max_iterations, 50);
        assert_eq!(high.shell_timeout_s, 300);

        let low: Settings = serde_json::from_str(
            r#"{"temperature":-2,"harnessMaxIterations":0,"shellTimeoutS":0}"#,
        )
        .unwrap();
        assert_eq!(low.temperature, 0.0);
        assert_eq!(low.harness_max_iterations, 1);
        assert_eq!(low.shell_timeout_s, 5);

        assert_eq!(normalized_temperature(f64::NAN), 0.7);
        assert_eq!(normalized_temperature(f64::INFINITY), 0.7);
        assert_eq!(normalized_temperature(f64::NEG_INFINITY), 0.7);
    }

    #[test]
    fn last_dark_theme_round_trips_and_defaults_to_none() {
        use crate::models::PersistedState;
        use crate::theme::ThemeMode;
        let state = PersistedState {
            theme: ThemeMode::Light,
            last_dark_theme: Some(ThemeMode::Cursor),
            ..Default::default()
        };
        let json = serde_json::to_string(&state).unwrap();
        assert!(
            json.contains(r#""lastDarkTheme":"cursor""#),
            "unexpected json: {json}"
        );
        let loaded: PersistedState = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.last_dark_theme, Some(ThemeMode::Cursor));

        let legacy: PersistedState = serde_json::from_str(
            r#"{"conversations":[],"activeId":null,"settings":{},"theme":"dark","sidebarCollapsed":false}"#,
        )
        .unwrap();
        assert_eq!(legacy.last_dark_theme, None);
    }

    #[test]
    fn pinned_tabs_round_trip_and_default_to_empty() {
        use crate::models::PersistedState;
        let state = PersistedState {
            open_tabs: vec!["a".into(), "b".into()],
            pinned_tabs: vec!["a".into()],
            ..Default::default()
        };
        let json = serde_json::to_string(&state).unwrap();
        assert!(
            json.contains(r#""pinnedTabs":["a"]"#),
            "unexpected json: {json}"
        );
        let loaded: PersistedState = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.pinned_tabs, vec!["a".to_string()]);

        let empty_json = serde_json::to_string(&PersistedState::default()).unwrap();
        assert!(!empty_json.contains("pinnedTabs"));

        let legacy: PersistedState = serde_json::from_str(
            r#"{"conversations":[],"activeId":null,"settings":{},"theme":"dark","sidebarCollapsed":false,"openTabs":["a"]}"#,
        )
        .unwrap();
        assert!(legacy.pinned_tabs.is_empty());
    }

    #[test]
    fn settings_debug_includes_local_fields_and_redacts_keys() {
        let settings = Settings {
            local_runtime: crate::local::Runtime::LlamaCpp,
            local_model: "qwen3:8b".into(),
            api_key: "sk-super-secret".into(),
            ..Default::default()
        };
        let dbg = format!("{settings:?}");
        assert!(dbg.contains("local_runtime: LlamaCpp"), "{dbg}");
        assert!(dbg.contains("local_model: \"qwen3:8b\""), "{dbg}");
        assert!(!dbg.contains("sk-super-secret"), "{dbg}");
    }
}
