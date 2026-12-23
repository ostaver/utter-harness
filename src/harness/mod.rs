//! Agent harness: tool registry, permission engine, and executor.

pub mod executor;
pub mod fs_read;
pub mod fs_write;
pub mod permission;
pub mod registry;
pub mod shell;
pub mod web;

#[allow(unused_imports)]
pub use permission::{Decision, Effect, PathResolution, PermissionEngine, Rule, Scope};
#[allow(unused_imports)]
pub use registry::{
    PermLevel, Registry, Tool, ToolContext, ToolResult, default_registry, shared_default_registry,
};

/// Monotonic id for unique test scratch dirs (never contains ':' like Instant Debug).
#[cfg(test)]
pub(crate) fn test_unique_id() -> u64 {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}
