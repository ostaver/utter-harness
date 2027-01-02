//! Tool registry: the contract every harness tool implements.

use serde_json::Value;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Permission class of a tool, used for default gating and settings UI.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PermLevel {
    /// Read-only filesystem access.
    Read,
    /// Filesystem writes.
    Write,
    /// Shell execution.
    Exec,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolInterruption {
    Cancelled,
    TimedOut,
}

/// Execution context handed to every tool run.
#[derive(Clone)]
pub struct ToolContext {
    /// Canonicalized trusted roots (already validated by the engine).
    pub roots: Vec<std::path::PathBuf>,
    /// Kill switch — abort long-running work between steps.
    pub cancel: Arc<AtomicBool>,
    /// Cooperative per-call timeout budget, checked by every built-in tool.
    pub deadline: std::time::Instant,
    /// Configured shell timeout (settings), also the default for tools.
    pub shell_timeout: Duration,
    /// Web search and reader configuration (keys redacted in Debug).
    pub web: crate::harness::web::WebRuntimeConfig,
}

impl ToolContext {
    pub fn user_cancelled(&self) -> bool {
        self.cancel.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn interruption(&self) -> Option<ToolInterruption> {
        if self.user_cancelled() {
            Some(ToolInterruption::Cancelled)
        } else if std::time::Instant::now() >= self.deadline {
            Some(ToolInterruption::TimedOut)
        } else {
            None
        }
    }

    /// True for either cooperative cancellation or an expired deadline.
    pub fn cancelled(&self) -> bool {
        self.interruption().is_some()
    }

    pub fn interruption_result(&self, operation: &str) -> Option<ToolResult> {
        match self.interruption()? {
            ToolInterruption::Cancelled => Some(
                ToolResult::err(format!("{operation} cancelled by user")).with_summary("cancelled"),
            ),
            ToolInterruption::TimedOut => {
                Some(ToolResult::err(format!("{operation} timed out")).with_summary("timed out"))
            }
        }
    }

    pub fn ensure_active(&self, operation: &str) -> anyhow::Result<()> {
        match self.interruption() {
            Some(ToolInterruption::Cancelled) => {
                anyhow::bail!("{operation} cancelled by user")
            }
            Some(ToolInterruption::TimedOut) => anyhow::bail!("{operation} timed out"),
            None => Ok(()),
        }
    }
}

/// Result of a tool run: what the model sees plus card-facing metadata.
#[derive(Debug, Clone)]
pub struct ToolResult {
    /// Text content returned to the model (`role: "tool"` message body).
    pub content: String,
    /// The run failed (content should still explain why).
    pub is_error: bool,
    /// Short human summary for the card header (e.g. `142 lines`, `3 matches`).
    pub summary: Option<String>,
    /// Optional unified diff for the UI card (edit/write).
    pub diff: Option<String>,
    /// 1-based inclusive `(start, end)` line range read by `read_file`.
    pub line_range: Option<(usize, usize)>,
    /// Process exit code for shell commands.
    pub exit_code: Option<i32>,
    /// Structured task plan snapshot for `update_plan`.
    pub plan: Option<crate::models::TurnPlan>,
    /// Target path touched by a write/edit tool (for backup restore UI).
    pub target_path: Option<String>,
    /// Backup path saved under `backups_dir()` (for one-click revert).
    pub backup_path: Option<String>,
    /// A successful write with no pre-image created a new file.
    pub pre_write_hash: Option<[u8; 32]>,
    /// SHA-256 of the exact bytes the tool wrote.
    pub post_write_hash: Option<[u8; 32]>,
}

impl ToolResult {
    pub fn ok(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: false,
            summary: None,
            diff: None,
            line_range: None,
            exit_code: None,
            plan: None,
            target_path: None,
            backup_path: None,
            pre_write_hash: None,
            post_write_hash: None,
        }
    }

    pub fn err(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: true,
            summary: None,
            diff: None,
            line_range: None,
            exit_code: None,
            plan: None,
            target_path: None,
            backup_path: None,
            pre_write_hash: None,
            post_write_hash: None,
        }
    }

    pub fn with_summary(mut self, summary: impl Into<String>) -> Self {
        self.summary = Some(summary.into());
        self
    }

    pub fn with_diff(mut self, diff: impl Into<String>) -> Self {
        self.diff = Some(diff.into());
        self
    }

    pub fn with_line_range(mut self, start: usize, end: usize) -> Self {
        self.line_range = Some((start, end));
        self
    }

    pub fn with_exit_code(mut self, code: i32) -> Self {
        self.exit_code = Some(code);
        self
    }

    pub fn with_plan(mut self, plan: crate::models::TurnPlan) -> Self {
        self.plan = Some(plan);
        self
    }

    pub(super) fn with_write(
        mut self,
        target: &std::path::Path,
        backup: Option<std::path::PathBuf>,
        before: Option<[u8; 32]>,
        post_write_hash: [u8; 32],
    ) -> Self {
        self.target_path = Some(target.to_string_lossy().into_owned());
        self.backup_path = backup.map(|p| p.to_string_lossy().into_owned());
        self.pre_write_hash = before;
        self.post_write_hash = Some(post_write_hash);
        self
    }
}

/// The contract every harness tool implements.
pub trait Tool: Send + Sync {
    /// Stable tool name the model calls (`read_file`, `bash`, …).
    fn name(&self) -> &'static str;
    /// One-paragraph description for the model.
    fn description(&self) -> &'static str;
    /// Permission class.
    #[allow(dead_code)]
    fn perm(&self) -> PermLevel {
        PermLevel::Read
    }
    /// JSON Schema (`type: object`) for the parameters object.
    fn parameters_schema(&self) -> Value;
    /// Execute with validated-ish args (JSON value from the model).
    fn execute(&self, args: &Value, ctx: &ToolContext) -> anyhow::Result<ToolResult>;
}

/// Ordered registry of tools; assembles the wire-format `tools` array.
pub struct Registry {
    tools: Vec<Box<dyn Tool>>,
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

impl Registry {
    pub fn new() -> Self {
        Self { tools: Vec::new() }
    }

    pub fn register(&mut self, tool: Box<dyn Tool>) {
        if !self.tools.iter().any(|t| t.name() == tool.name()) {
            self.tools.push(tool);
        }
    }

    pub fn get(&self, name: &str) -> Option<&dyn Tool> {
        self.tools
            .iter()
            .find(|t| t.name() == name)
            .map(|t| t.as_ref())
    }

    #[allow(dead_code)]
    pub fn names(&self) -> Vec<&'static str> {
        self.tools.iter().map(|t| t.name()).collect()
    }

    /// OpenAI-compatible `tools` array for the chat completions payload.
    #[cfg(test)]
    pub fn wire_schemas(&self) -> Vec<Value> {
        self.wire_schemas_filtered(|_| true)
    }

    /// Filtered OpenAI-compatible `tools` array matching `predicate` on tool name.
    pub fn wire_schemas_filtered(&self, predicate: impl Fn(&str) -> bool) -> Vec<Value> {
        self.tools
            .iter()
            .filter(|t| predicate(t.name()))
            .map(|t| {
                serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": t.name(),
                        "description": t.description(),
                        "parameters": t.parameters_schema(),
                    }
                })
            })
            .collect()
    }
}

/// Builds the default registry with all built-in tools.
pub fn default_registry() -> Registry {
    let mut reg = Registry::new();
    reg.register(Box::new(crate::harness::fs_read::ReadFileTool));
    reg.register(Box::new(crate::harness::fs_read::ListDirTool));
    reg.register(Box::new(crate::harness::fs_read::GlobTool));
    reg.register(Box::new(crate::harness::fs_read::GrepTool));
    reg.register(Box::new(crate::harness::fs_write::EditTool));
    reg.register(Box::new(crate::harness::fs_write::WriteFileTool));
    reg.register(Box::new(crate::harness::shell::BashTool));
    reg.register(Box::new(crate::harness::skills_discovery::ReadSkillTool));
    reg.register(Box::new(crate::harness::suggestions::SuggestionsTool));
    reg.register(Box::new(crate::harness::web::WebSearchTool));
    reg.register(Box::new(crate::harness::web::WebFetchTool));
    reg.register(Box::new(crate::harness::plan::UpdatePlanTool));
    reg
}

/// Shared process-wide default registry so callers don't rebuild it per request.
pub fn shared_default_registry() -> &'static Arc<Registry> {
    static REGISTRY: std::sync::OnceLock<Arc<Registry>> = std::sync::OnceLock::new();
    REGISTRY.get_or_init(|| Arc::new(default_registry()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(deadline: std::time::Instant) -> ToolContext {
        ToolContext {
            roots: Vec::new(),
            cancel: Arc::new(AtomicBool::new(false)),
            deadline,
            shell_timeout: Duration::from_secs(1),
            web: Default::default(),
        }
    }

    #[test]
    fn deadline_and_user_cancellation_have_distinct_results() {
        let expired = context(std::time::Instant::now() - Duration::from_millis(1));
        assert!(!expired.user_cancelled());
        assert_eq!(expired.interruption(), Some(ToolInterruption::TimedOut));
        let result = expired.interruption_result("read").unwrap();
        assert!(result.is_error);
        assert_eq!(result.summary.as_deref(), Some("timed out"));
        assert!(result.content.contains("read timed out"));
        assert!(expired.ensure_active("read").is_err());

        let cancelled = context(std::time::Instant::now() + Duration::from_secs(60));
        cancelled
            .cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(cancelled.user_cancelled());
        assert_eq!(cancelled.interruption(), Some(ToolInterruption::Cancelled));
        let result = cancelled.interruption_result("read").unwrap();
        assert_eq!(result.summary.as_deref(), Some("cancelled"));
        assert!(result.content.contains("cancelled by user"));
    }
}
