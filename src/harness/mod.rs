//! Agent harness: tool registry, permission engine, MCP host, runtime context, and executor.

pub mod executor;
pub mod fs_read;
pub mod fs_write;
pub mod mcp;
pub mod on_demand;
pub mod permission;
pub mod plan;
pub mod registry;
pub mod runtime_context;
pub mod shell;
pub mod skills_discovery;
pub(crate) mod suggestions;
pub mod web;

#[allow(unused_imports)]
pub use mcp::{
    McpConfigError, McpConfigFile, McpDiscoveredTool, McpErrorKind, McpManager, McpServerConfig,
    McpServerLifecycle, McpServerStatus, McpStatusSnapshot, is_mcp_tool,
};
#[allow(unused_imports)]
pub use permission::{Decision, Effect, PathResolution, PermissionEngine, Rule, Scope};
#[allow(unused_imports)]
pub use registry::{
    PermLevel, Registry, Tool, ToolContext, ToolResult, default_registry, shared_default_registry,
};
#[allow(unused_imports)]
pub use runtime_context::{EnvironmentFacts, SessionCapabilityManifest};

/// Monotonic id for unique test scratch dirs (never contains ':' like Instant Debug).
#[cfg(test)]
pub(crate) fn test_unique_id() -> u64 {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}
