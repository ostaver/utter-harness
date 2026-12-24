//! Stdio Model Context Protocol (MCP) host for Utter Harness.
//!
//! Reads standard `"mcpServers"` configuration from `<data_dir>/mcp.json`,
//! spawns enabled stdio servers with stripped Utter provider credentials,
//! performs the JSON-RPC 2.0 `initialize` + `tools/list` handshake, tracks
//! distinct lifecycle states (`not configured`, `configured not started`,
//! `starting`, `started (tools unverified)`, `tools verified`, `error`), and
//! dispatches verified `tools/call` invocations with cancellation and timeouts.

use crate::harness::executor::truncate_output;
use crate::harness::registry::ToolResult;
use crate::harness::shell::STRIPPED_CHILD_ENV_VARS;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MCP_PROTOCOL_VERSION: &str = "2024-11-05";
const MAX_JSONRPC_LINE_BYTES: usize = 4 * 1024 * 1024;
const MAX_STDERR_BYTES: usize = 32 * 1024;
const MAX_TOOL_OUTPUT_CHARS: usize = 24_000;
const MAX_LIST_PAGES: usize = 20;
const MAX_TOOLS_PER_SERVER: usize = 256;
const MAX_SERVER_INSTRUCTIONS_CHARS: usize = 2_000;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

/// Returns true for wire-format MCP tool names (`mcp__<server>__<tool>`).
pub fn is_mcp_tool(name: &str) -> bool {
    name.starts_with("mcp__")
}

/// Extracts and bounds the optional `instructions` string from an MCP `initialize` result.
pub fn extract_server_instructions(init_result: &Value) -> Option<String> {
    let raw = init_result
        .get("instructions")
        .and_then(Value::as_str)?
        .trim();
    if raw.is_empty() {
        return None;
    }
    Some(truncate_output(raw, MAX_SERVER_INSTRUCTIONS_CHARS))
}

/// Top-level `mcp.json` document matching the standard MCP host schema.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpConfigFile {
    #[serde(default)]
    pub mcp_servers: BTreeMap<String, McpServerConfig>,
}

impl fmt::Debug for McpConfigFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpConfigFile")
            .field("mcp_servers", &self.mcp_servers)
            .finish()
    }
}

/// Single stdio MCP server entry inside `mcpServers`.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct McpServerConfig {
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// Whether to inject the server's `initialize.instructions` into `<session_context>` (default `true`).
    #[serde(
        default = "default_enabled",
        rename = "instructions",
        skip_serializing_if = "is_true"
    )]
    pub include_instructions: bool,
}

fn default_enabled() -> bool {
    true
}

fn is_true(v: &bool) -> bool {
    *v
}

impl fmt::Debug for McpServerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Redact env values so server tokens/keys never appear in diagnostics.
        let redacted_env: BTreeMap<&str, &str> = self
            .env
            .keys()
            .map(|k| (k.as_str(), "<redacted>"))
            .collect();
        f.debug_struct("McpServerConfig")
            .field("command", &self.command)
            .field("args", &self.args)
            .field("env", &redacted_env)
            .field("cwd", &self.cwd)
            .field("enabled", &self.enabled)
            .field("include_instructions", &self.include_instructions)
            .finish()
    }
}

/// Classification of MCP configuration or runtime failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpErrorKind {
    InvalidConfig,
    MissingExecutable,
    PermissionDenied,
    StartupFailed,
    ProtocolError,
    Exited,
}

/// Error returned when reading or parsing `mcp.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpConfigError {
    pub kind: McpErrorKind,
    pub message: String,
}

impl fmt::Display for McpConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for McpConfigError {}

/// A tool discovered via `tools/list` from an active MCP server.
#[derive(Debug, Clone, PartialEq)]
pub struct McpDiscoveredTool {
    pub wire_name: String,
    pub server_name: String,
    pub remote_name: String,
    pub description: String,
    pub input_schema: Value,
}

/// Distinct lifecycle states for a configured MCP server.
#[derive(Debug, Clone, PartialEq)]
pub enum McpServerLifecycle {
    /// Server is configured in `mcp.json`, but has not been started.
    ConfiguredNotStarted { reason: String },
    /// Process launch and handshake are currently in progress.
    Starting,
    /// Process started and MCP `initialize` succeeded, but `tools/list` is not yet confirmed.
    StartedUnverified,
    /// Process started and `tools/list` succeeded with verified tools.
    ToolsVerified { tools: Vec<McpDiscoveredTool> },
    /// Config, executable, startup, or protocol failure.
    Error { kind: McpErrorKind, message: String },
}

/// Read-only status record for one configured MCP server (never includes env secrets).
#[derive(Debug, Clone, PartialEq)]
pub struct McpServerStatus {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub enabled: bool,
    pub lifecycle: McpServerLifecycle,
    /// Optional server-provided usage instructions from MCP `initialize` (truncated).
    pub instructions: Option<String>,
}

impl McpServerStatus {
    #[allow(dead_code)]
    pub fn verified_tool_names(&self) -> Vec<String> {
        match &self.lifecycle {
            McpServerLifecycle::ToolsVerified { tools } => {
                tools.iter().map(|t| t.wire_name.clone()).collect()
            }
            _ => Vec::new(),
        }
    }
}

/// Snapshot of MCP host configuration and server lifecycle state.
#[derive(Debug, Clone, PartialEq)]
pub struct McpStatusSnapshot {
    pub config_path: PathBuf,
    pub config_exists: bool,
    pub config_error: Option<McpConfigError>,
    pub servers: Vec<McpServerStatus>,
}

impl McpStatusSnapshot {
    #[allow(dead_code)]
    pub fn empty(config_path: PathBuf) -> Self {
        Self {
            config_path,
            config_exists: false,
            config_error: None,
            servers: Vec::new(),
        }
    }
}

/// Reads and validates `mcp.json`. Returns `Ok(None)` when the file does not exist.
/// Never modifies or overwrites an unreadable or malformed file.
pub fn load_mcp_config(path: &Path) -> std::result::Result<Option<McpConfigFile>, McpConfigError> {
    let raw = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err(McpConfigError {
                kind: McpErrorKind::PermissionDenied,
                message: format!("permission denied reading {}: {e}", path.display()),
            });
        }
        Err(e) => {
            return Err(McpConfigError {
                kind: McpErrorKind::InvalidConfig,
                message: format!("could not read {}: {e}", path.display()),
            });
        }
    };
    let parsed: McpConfigFile = serde_json::from_str(&raw).map_err(|e| McpConfigError {
        kind: McpErrorKind::InvalidConfig,
        message: format!("invalid JSON in {}: {e}", path.display()),
    })?;
    Ok(Some(parsed))
}

/// Creates a starter `mcp.json` only if it does not already exist.
/// Never overwrites an existing file (even if invalid).
pub fn ensure_starter_mcp_config(path: &Path) -> Result<()> {
    if path.try_exists().unwrap_or(false) {
        return Ok(());
    }
    let starter = "{\n  \"mcpServers\": {}\n}\n";
    crate::storage::atomic_write(path, starter.as_bytes())
}

/// Safely adds or updates one server entry in `mcp.json`, preserving all other
/// configured servers. Fails without overwriting if the existing file is unreadable
/// or contains invalid JSON.
#[allow(dead_code)]
pub fn upsert_mcp_server_config(path: &Path, name: &str, entry: McpServerConfig) -> Result<()> {
    let trimmed_name = name.trim();
    if trimmed_name.is_empty() {
        bail!("MCP server name must not be empty");
    }
    if entry.command.trim().is_empty() {
        bail!("MCP server command must not be empty");
    }
    let mut config = match load_mcp_config(path) {
        Ok(Some(existing)) => existing,
        Ok(None) => McpConfigFile::default(),
        Err(err) => {
            bail!("refusing to overwrite existing MCP config: {err}");
        }
    };
    config.mcp_servers.insert(trimmed_name.to_string(), entry);
    let mut bytes = serde_json::to_vec_pretty(&config)?;
    bytes.push(b'\n');
    crate::storage::atomic_write(path, &bytes)
}

/// Builds a valid, collision-free OpenAI/Responses wire tool name (`<= 64` chars).
pub fn make_mcp_wire_name(server: &str, tool: &str, used: &mut HashSet<String>) -> String {
    fn sanitize(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for ch in s.chars() {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                out.push(ch);
            } else {
                out.push('_');
            }
        }
        let trimmed = out.trim_matches('_');
        if trimmed.is_empty() {
            "unnamed".to_string()
        } else {
            trimmed.to_string()
        }
    }

    let srv = sanitize(server);
    let tl = sanitize(tool);
    let base = format!("mcp__{srv}__{tl}");
    let truncate = |s: &str, max: usize| -> String { s.chars().take(max).collect() };
    let candidate = truncate(&base, 64);
    if used.insert(candidate.clone()) {
        return candidate;
    }
    for n in 2..=9999 {
        let suffix = format!("_{n}");
        let stem = truncate(&base, 64usize.saturating_sub(suffix.len()));
        let next = format!("{stem}{suffix}");
        if used.insert(next.clone()) {
            return next;
        }
    }
    candidate
}

/// Checks whether a configured command resolves to an executable file before spawning.
fn validate_executable(
    command: &str,
    effective_path: Option<&std::ffi::OsStr>,
) -> std::result::Result<PathBuf, (McpErrorKind, String)> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return Err((
            McpErrorKind::InvalidConfig,
            "missing `command` in MCP server entry".to_string(),
        ));
    }
    let path = Path::new(trimmed);
    let has_separator = trimmed.contains('/') || trimmed.contains('\\') || path.is_absolute();
    if has_separator {
        return check_executable_file(path);
    }

    if let Some(paths) = effective_path {
        for dir in std::env::split_paths(paths) {
            let candidate = dir.join(trimmed);
            if candidate.is_file() {
                return check_executable_file(&candidate);
            }
            #[cfg(windows)]
            {
                for ext in [".exe", ".cmd", ".bat", ".com"] {
                    let with_ext = dir.join(format!("{trimmed}{ext}"));
                    if with_ext.is_file() {
                        return check_executable_file(&with_ext);
                    }
                }
            }
        }
    }
    Err((
        McpErrorKind::MissingExecutable,
        format!("executable not found on PATH: {trimmed}"),
    ))
}

fn check_executable_file(path: &Path) -> std::result::Result<PathBuf, (McpErrorKind, String)> {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err((
                McpErrorKind::MissingExecutable,
                format!("executable not found: {}", path.display()),
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err((
                McpErrorKind::PermissionDenied,
                format!("permission denied accessing {}", path.display()),
            ));
        }
        Err(e) => {
            return Err((
                McpErrorKind::StartupFailed,
                format!("cannot inspect {}: {e}", path.display()),
            ));
        }
    };
    if !meta.is_file() {
        return Err((
            McpErrorKind::MissingExecutable,
            format!("command path is not a file: {}", path.display()),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return Err((
                McpErrorKind::PermissionDenied,
                format!("executable bit not set on {}", path.display()),
            ));
        }
    }
    Ok(path.to_path_buf())
}

/// Synchronous newline-delimited JSON-RPC 2.0 MCP client over any Read/Write pair.
/// Runs on blocking worker threads so GPUI and Tokio executors stay responsive.
pub(crate) struct McpJsonRpcClient<R, W> {
    reader: BufReader<R>,
    writer: W,
    next_id: AtomicU64,
}

impl<R: Read, W: Write> McpJsonRpcClient<R, W> {
    pub fn new(reader: R, writer: W) -> Self {
        Self {
            reader: BufReader::new(reader),
            writer,
            next_id: AtomicU64::new(1),
        }
    }

    fn write_message(&mut self, msg: &Value) -> Result<()> {
        let mut line = serde_json::to_vec(msg)?;
        line.push(b'\n');
        self.writer
            .write_all(&line)
            .context("write MCP JSON-RPC message")?;
        self.writer.flush().context("flush MCP JSON-RPC message")?;
        Ok(())
    }

    fn read_line_bounded(&mut self) -> Result<Option<String>> {
        let mut buf: Vec<u8> = Vec::new();
        loop {
            let chunk = self.reader.fill_buf().context("read MCP JSON-RPC stream")?;
            if chunk.is_empty() {
                if buf.is_empty() {
                    return Ok(None);
                }
                break;
            }
            if let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
                if buf.len() + pos > MAX_JSONRPC_LINE_BYTES {
                    bail!("MCP server response exceeded 4 MiB line limit");
                }
                buf.extend_from_slice(&chunk[..pos]);
                self.reader.consume(pos + 1);
                break;
            }
            if buf.len() + chunk.len() > MAX_JSONRPC_LINE_BYTES {
                bail!("MCP server response exceeded 4 MiB line limit");
            }
            buf.extend_from_slice(chunk);
            let consumed = chunk.len();
            self.reader.consume(consumed);
        }
        if buf.ends_with(b"\r") {
            buf.pop();
        }
        let text = String::from_utf8(buf).context("MCP server sent non-UTF-8 JSON-RPC line")?;
        Ok(Some(text))
    }

    pub fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        self.write_message(&req)?;

        loop {
            let Some(line) = self.read_line_bounded()? else {
                bail!("MCP server closed stdout before replying to `{method}`");
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let parsed: Value = match serde_json::from_str(trimmed) {
                Ok(v) => v,
                Err(_) => {
                    // Ignore stray non-JSON stdout banners until valid JSON-RPC arrives.
                    continue;
                }
            };
            let resp_id = parsed.get("id");
            let matches_id = match resp_id {
                Some(Value::Number(n)) => n.as_u64() == Some(id),
                Some(Value::String(s)) => s == &id.to_string(),
                _ => false,
            };
            if !matches_id {
                continue;
            }
            if let Some(err) = parsed.get("error") {
                let code = err.get("code").and_then(Value::as_i64).unwrap_or(-1);
                let msg = err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown JSON-RPC error");
                bail!("MCP `{method}` failed (code {code}): {msg}");
            }
            return Ok(parsed.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    pub fn notify(&mut self, method: &str, params: Option<Value>) -> Result<()> {
        let msg = match params {
            Some(p) => json!({ "jsonrpc": "2.0", "method": method, "params": p }),
            None => json!({ "jsonrpc": "2.0", "method": method }),
        };
        self.write_message(&msg)
    }

    /// Runs the standard MCP `initialize` + `notifications/initialized` handshake.
    pub fn initialize(&mut self) -> Result<Value> {
        let result = self.request(
            "initialize",
            json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {
                    "name": "Utter Harness",
                    "version": env!("CARGO_PKG_VERSION"),
                },
            }),
        )?;
        let _ = self.notify("notifications/initialized", None);
        Ok(result)
    }

    /// Discovers tools via `tools/list` (supporting cursor pagination).
    pub fn list_tools(
        &mut self,
        server_name: &str,
        used_wire_names: &mut HashSet<String>,
    ) -> Result<Vec<McpDiscoveredTool>> {
        let mut cursor: Option<String> = None;
        let mut out = Vec::new();
        for _ in 0..MAX_LIST_PAGES {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let result = self.request("tools/list", params)?;
            let Some(arr) = result.get("tools").and_then(Value::as_array) else {
                bail!("MCP `tools/list` response missing `tools` array");
            };
            for item in arr {
                if out.len() >= MAX_TOOLS_PER_SERVER {
                    break;
                }
                let Some(remote_name) = item
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let description = item
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let mut input_schema = item
                    .get("inputSchema")
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                if !input_schema.is_object() {
                    input_schema = json!({ "type": "object", "properties": {} });
                }
                let wire_name = make_mcp_wire_name(server_name, remote_name, used_wire_names);
                out.push(McpDiscoveredTool {
                    wire_name,
                    server_name: server_name.to_string(),
                    remote_name: remote_name.to_string(),
                    description,
                    input_schema,
                });
            }
            if out.len() >= MAX_TOOLS_PER_SERVER {
                break;
            }
            cursor = result
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        Ok(out)
    }

    /// Invokes a remote MCP tool via `tools/call`.
    pub fn call_tool(&mut self, remote_name: &str, arguments: Value) -> Result<ToolResult> {
        let result = self.request(
            "tools/call",
            json!({
                "name": remote_name,
                "arguments": arguments,
            }),
        )?;
        Ok(format_mcp_tool_result(&result))
    }
}

fn format_mcp_tool_result(result: &Value) -> ToolResult {
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut parts: Vec<String> = Vec::new();
    if let Some(items) = result.get("content").and_then(Value::as_array) {
        for item in items {
            let kind = item.get("type").and_then(Value::as_str).unwrap_or("text");
            match kind {
                "text" => {
                    if let Some(t) = item.get("text").and_then(Value::as_str) {
                        parts.push(t.to_string());
                    }
                }
                "resource" => {
                    if let Some(res) = item.get("resource") {
                        let uri = res.get("uri").and_then(Value::as_str).unwrap_or("");
                        if let Some(t) = res.get("text").and_then(Value::as_str) {
                            if uri.is_empty() {
                                parts.push(t.to_string());
                            } else {
                                parts.push(format!("[resource: {uri}]\n{t}"));
                            }
                        } else if !uri.is_empty() {
                            parts.push(format!("[resource: {uri}]"));
                        }
                    }
                }
                "image" => {
                    let mime = item
                        .get("mimeType")
                        .and_then(Value::as_str)
                        .unwrap_or("image");
                    parts.push(format!("[MCP returned image content ({mime})]"));
                }
                other => {
                    parts.push(format!("[MCP {other} content: {item}]"));
                }
            }
        }
    } else if let Some(structured) = result.get("structuredContent") {
        parts.push(structured.to_string());
    } else if !result.is_null() {
        parts.push(result.to_string());
    }

    let joined = parts.join("\n");
    let body = truncate_output(&joined, MAX_TOOL_OUTPUT_CHARS);
    let summary = if is_error {
        "MCP tool error".to_string()
    } else {
        format!("{} chars", joined.chars().count())
    };
    if is_error {
        ToolResult::err(if body.is_empty() {
            "MCP tool returned an error".to_string()
        } else {
            body
        })
        .with_summary(summary)
    } else {
        ToolResult::ok(body).with_summary(summary)
    }
}

struct RunningServer {
    child: Mutex<Child>,
    client: Mutex<McpJsonRpcClient<ChildStdout, ChildStdin>>,
    stderr_tail: Arc<Mutex<String>>,
}

impl RunningServer {
    fn stderr_snippet(&self) -> String {
        self.stderr_tail
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .trim()
            .to_string()
    }

    fn has_exited(&self) -> bool {
        let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
        matches!(child.try_wait(), Ok(Some(_)))
    }

    fn kill_now(&self) {
        let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
        let _ = child.kill();
        let _ = child.try_wait();
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        self.kill_now();
    }
}

fn spawn_stdio_server(
    config: &McpServerConfig,
) -> std::result::Result<Arc<RunningServer>, (McpErrorKind, String)> {
    #[allow(unused_mut)]
    let mut effective_path = std::env::var_os("PATH");
    #[cfg(target_os = "macos")]
    if let Some(augmented) = crate::harness::shell::augment_macos_path(
        effective_path.as_deref(),
        dirs::home_dir().as_deref(),
        |p| p.is_dir(),
    ) {
        effective_path = Some(augmented);
    }

    let resolved = validate_executable(&config.command, effective_path.as_deref())?;

    let mut cmd = Command::new(&resolved);
    cmd.args(&config.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    for key in STRIPPED_CHILD_ENV_VARS {
        cmd.env_remove(key);
    }
    if let Some(ref p) = effective_path {
        cmd.env("PATH", p);
    }
    for (k, v) in &config.env {
        cmd.env(k, v);
    }
    if let Some(ref cwd) = config.cwd {
        let trimmed = cwd.trim();
        if !trimmed.is_empty() {
            let cwd_path = PathBuf::from(trimmed);
            if !cwd_path.is_dir() {
                return Err((
                    McpErrorKind::InvalidConfig,
                    format!("configured cwd is not an existing directory: {trimmed}"),
                ));
            }
            cmd.current_dir(cwd_path);
        }
    }

    let mut child = cmd.spawn().map_err(|e| {
        let kind = match e.kind() {
            std::io::ErrorKind::NotFound => McpErrorKind::MissingExecutable,
            std::io::ErrorKind::PermissionDenied => McpErrorKind::PermissionDenied,
            _ => McpErrorKind::StartupFailed,
        };
        (kind, format!("failed to start {}: {e}", resolved.display()))
    })?;

    let stdin = child.stdin.take().ok_or_else(|| {
        (
            McpErrorKind::StartupFailed,
            "child stdin pipe unavailable".to_string(),
        )
    })?;
    let stdout = child.stdout.take().ok_or_else(|| {
        (
            McpErrorKind::StartupFailed,
            "child stdout pipe unavailable".to_string(),
        )
    })?;
    let stderr = child.stderr.take();

    let stderr_tail = Arc::new(Mutex::new(String::new()));
    if let Some(mut err_stream) = stderr {
        let tail = stderr_tail.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match err_stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let chunk = String::from_utf8_lossy(&buf[..n]);
                        let mut guard = tail.lock().unwrap_or_else(|e| e.into_inner());
                        if guard.len() < MAX_STDERR_BYTES {
                            let take = (MAX_STDERR_BYTES - guard.len()).min(chunk.len());
                            guard.push_str(&chunk[..take]);
                        }
                    }
                }
            }
        });
    }

    Ok(Arc::new(RunningServer {
        child: Mutex::new(child),
        client: Mutex::new(McpJsonRpcClient::new(stdout, stdin)),
        stderr_tail,
    }))
}

struct McpInner {
    config_path: PathBuf,
    config_exists: bool,
    config_error: Option<McpConfigError>,
    servers: BTreeMap<String, McpServerStatus>,
    running: HashMap<String, Arc<RunningServer>>,
    wire_index: HashMap<String, McpDiscoveredTool>,
    reload_gen: u64,
}

/// Process-lifetime manager for stdio MCP servers configured in `<data_dir>/mcp.json`.
pub struct McpManager {
    inner: Mutex<McpInner>,
}

impl McpManager {
    pub fn new(config_path: PathBuf) -> Self {
        Self {
            inner: Mutex::new(McpInner {
                config_path,
                config_exists: false,
                config_error: None,
                servers: BTreeMap::new(),
                running: HashMap::new(),
                wire_index: HashMap::new(),
                reload_gen: 0,
            }),
        }
    }

    pub fn config_path(&self) -> PathBuf {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .config_path
            .clone()
    }

    /// Reads `mcp.json` and records all servers as `ConfiguredNotStarted` without
    /// spawning any child processes (used when Agent Harness is disabled).
    pub fn load_config_only(&self, reason_not_started: &str) {
        let path = self.config_path();
        let loaded = load_mcp_config(&path);
        let old_running = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.reload_gen = inner.reload_gen.wrapping_add(1);
            inner.wire_index.clear();
            inner.servers.clear();
            match loaded {
                Ok(None) => {
                    inner.config_exists = false;
                    inner.config_error = None;
                }
                Ok(Some(cfg)) => {
                    inner.config_exists = true;
                    inner.config_error = None;
                    for (name, srv) in cfg.mcp_servers {
                        let reason = if !srv.enabled {
                            "disabled in mcp.json".to_string()
                        } else {
                            reason_not_started.to_string()
                        };
                        inner.servers.insert(
                            name.clone(),
                            McpServerStatus {
                                name,
                                command: srv.command,
                                args: srv.args,
                                enabled: srv.enabled,
                                lifecycle: McpServerLifecycle::ConfiguredNotStarted { reason },
                                instructions: None,
                            },
                        );
                    }
                }
                Err(err) => {
                    inner.config_exists = true;
                    inner.config_error = Some(err);
                }
            }
            std::mem::take(&mut inner.running)
        };
        kill_running_servers(old_running);
    }

    /// Reloads `mcp.json`. When `start_enabled` is true, spawns every enabled server,
    /// performs `initialize` and `tools/list`, and publishes verified tools.
    pub async fn reload_and_start(&self, start_enabled: bool) {
        if !start_enabled {
            self.load_config_only("Agent Harness is off");
            return;
        }
        let path = self.config_path();
        let loaded = load_mcp_config(&path);
        let (reload_gen, to_start, old_running) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.reload_gen = inner.reload_gen.wrapping_add(1);
            let reload_gen = inner.reload_gen;
            inner.wire_index.clear();
            inner.servers.clear();
            let old = std::mem::take(&mut inner.running);
            let mut list: Vec<(String, McpServerConfig)> = Vec::new();
            match loaded {
                Ok(None) => {
                    inner.config_exists = false;
                    inner.config_error = None;
                }
                Ok(Some(cfg)) => {
                    inner.config_exists = true;
                    inner.config_error = None;
                    for (name, srv) in cfg.mcp_servers {
                        if !srv.enabled {
                            inner.servers.insert(
                                name.clone(),
                                McpServerStatus {
                                    name,
                                    command: srv.command,
                                    args: srv.args,
                                    enabled: false,
                                    lifecycle: McpServerLifecycle::ConfiguredNotStarted {
                                        reason: "disabled in mcp.json".to_string(),
                                    },
                                    instructions: None,
                                },
                            );
                        } else {
                            inner.servers.insert(
                                name.clone(),
                                McpServerStatus {
                                    name: name.clone(),
                                    command: srv.command.clone(),
                                    args: srv.args.clone(),
                                    enabled: true,
                                    lifecycle: McpServerLifecycle::Starting,
                                    instructions: None,
                                },
                            );
                            list.push((name, srv));
                        }
                    }
                }
                Err(err) => {
                    inner.config_exists = true;
                    inner.config_error = Some(err);
                }
            }
            (reload_gen, list, old)
        };
        kill_running_servers(old_running);

        let mut used_wire_names: HashSet<String> = HashSet::new();
        for (name, cfg) in to_start {
            if self.current_gen() != reload_gen {
                return;
            }
            let spawned = spawn_stdio_server(&cfg);
            let server = match spawned {
                Ok(s) => s,
                Err((kind, message)) => {
                    self.set_server_lifecycle(
                        reload_gen,
                        &name,
                        McpServerLifecycle::Error { kind, message },
                    );
                    continue;
                }
            };

            let include_instructions = cfg.include_instructions;
            let srv_init = server.clone();
            let init_join = tokio::task::spawn_blocking(move || {
                let mut client = srv_init.client.lock().unwrap_or_else(|e| e.into_inner());
                client.initialize()
            });
            let init_instructions: Option<String> =
                match tokio::time::timeout(HANDSHAKE_TIMEOUT, init_join).await {
                    Ok(Ok(Ok(init_result))) => {
                        self.set_server_lifecycle(
                            reload_gen,
                            &name,
                            McpServerLifecycle::StartedUnverified,
                        );
                        if include_instructions {
                            extract_server_instructions(&init_result)
                        } else {
                            None
                        }
                    }
                    Ok(Ok(Err(e))) => {
                        let detail = append_stderr(
                            format!("initialize failed: {e}"),
                            &server.stderr_snippet(),
                        );
                        server.kill_now();
                        self.set_server_lifecycle(
                            reload_gen,
                            &name,
                            McpServerLifecycle::Error {
                                kind: McpErrorKind::StartupFailed,
                                message: detail,
                            },
                        );
                        continue;
                    }
                    Ok(Err(_)) => {
                        server.kill_now();
                        self.set_server_lifecycle(
                            reload_gen,
                            &name,
                            McpServerLifecycle::Error {
                                kind: McpErrorKind::StartupFailed,
                                message: "initialize worker panicked".to_string(),
                            },
                        );
                        continue;
                    }
                    Err(_) => {
                        let detail = append_stderr(
                            "initialize timed out after 15s".to_string(),
                            &server.stderr_snippet(),
                        );
                        server.kill_now();
                        self.set_server_lifecycle(
                            reload_gen,
                            &name,
                            McpServerLifecycle::Error {
                                kind: McpErrorKind::StartupFailed,
                                message: detail,
                            },
                        );
                        continue;
                    }
                };

            let srv_list = server.clone();
            let name_for_list = name.clone();
            let mut used_copy = used_wire_names.clone();
            let list_join = tokio::task::spawn_blocking(move || {
                let mut client = srv_list.client.lock().unwrap_or_else(|e| e.into_inner());
                let res = client.list_tools(&name_for_list, &mut used_copy);
                (res, used_copy)
            });
            match tokio::time::timeout(HANDSHAKE_TIMEOUT, list_join).await {
                Ok(Ok((Ok(tools), updated_used))) => {
                    used_wire_names = updated_used;
                    let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if inner.reload_gen != reload_gen {
                        drop(inner);
                        server.kill_now();
                        return;
                    }
                    for tool in &tools {
                        inner
                            .wire_index
                            .insert(tool.wire_name.clone(), tool.clone());
                    }
                    inner.running.insert(name.clone(), server);
                    if let Some(st) = inner.servers.get_mut(&name) {
                        st.lifecycle = McpServerLifecycle::ToolsVerified { tools };
                        st.instructions = init_instructions;
                    }
                }
                Ok(Ok((Err(e), _))) => {
                    let detail = append_stderr(
                        format!("tool discovery failed: {e}"),
                        &server.stderr_snippet(),
                    );
                    server.kill_now();
                    self.set_server_lifecycle(
                        reload_gen,
                        &name,
                        McpServerLifecycle::Error {
                            kind: McpErrorKind::ProtocolError,
                            message: detail,
                        },
                    );
                }
                Ok(Err(_)) => {
                    server.kill_now();
                    self.set_server_lifecycle(
                        reload_gen,
                        &name,
                        McpServerLifecycle::Error {
                            kind: McpErrorKind::ProtocolError,
                            message: "tool discovery worker panicked".to_string(),
                        },
                    );
                }
                Err(_) => {
                    let detail = append_stderr(
                        "tool discovery (`tools/list`) timed out after 15s".to_string(),
                        &server.stderr_snippet(),
                    );
                    server.kill_now();
                    self.set_server_lifecycle(
                        reload_gen,
                        &name,
                        McpServerLifecycle::Error {
                            kind: McpErrorKind::ProtocolError,
                            message: detail,
                        },
                    );
                }
            }
        }
    }

    fn current_gen(&self) -> u64 {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reload_gen
    }

    fn set_server_lifecycle(&self, reload_gen: u64, name: &str, lifecycle: McpServerLifecycle) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.reload_gen != reload_gen {
            return;
        }
        if let Some(st) = inner.servers.get_mut(name) {
            st.lifecycle = lifecycle;
        }
    }

    /// Returns a fast, secret-free snapshot of MCP configuration and server states.
    pub fn status_snapshot(&self) -> McpStatusSnapshot {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        McpStatusSnapshot {
            config_path: inner.config_path.clone(),
            config_exists: inner.config_exists,
            config_error: inner.config_error.clone(),
            servers: inner.servers.values().cloned().collect(),
        }
    }

    /// Wire-format OpenAI/Responses tool schemas for every verified MCP tool.
    pub fn verified_tool_schemas(&self) -> Vec<Value> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut tools: Vec<&McpDiscoveredTool> = inner.wire_index.values().collect();
        tools.sort_by(|a, b| a.wire_name.cmp(&b.wire_name));
        tools
            .into_iter()
            .map(|t| {
                let desc = if t.description.is_empty() {
                    format!(
                        "MCP tool `{}` from server `{}`.",
                        t.remote_name, t.server_name
                    )
                } else {
                    format!("[MCP: {}] {}", t.server_name, t.description)
                };
                json!({
                    "type": "function",
                    "function": {
                        "name": t.wire_name,
                        "description": desc,
                        "parameters": t.input_schema,
                    }
                })
            })
            .collect()
    }

    /// Resolves a verified wire tool name to its `(server_name, remote_name)`.
    pub fn resolve_tool(&self, wire_name: &str) -> Option<(String, String)> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .wire_index
            .get(wire_name)
            .map(|t| (t.server_name.clone(), t.remote_name.clone()))
    }

    /// Calls a verified MCP tool over stdio with cooperative cancellation and deadline.
    pub async fn call_tool(
        &self,
        wire_name: &str,
        arguments: Value,
        cancel: Arc<AtomicBool>,
        deadline: Instant,
    ) -> ToolResult {
        let lookup = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.wire_index.get(wire_name).and_then(|tool| {
                inner.running.get(&tool.server_name).map(|srv| {
                    (
                        tool.server_name.clone(),
                        tool.remote_name.clone(),
                        srv.clone(),
                    )
                })
            })
        };
        let Some((server_name, remote_name, server_handle)) = lookup else {
            return ToolResult::err(format!(
                "MCP tool not available or server not running: {wire_name}"
            ))
            .with_summary("unavailable");
        };

        if cancel.load(Ordering::Relaxed) {
            return ToolResult::err("MCP tool call cancelled by user").with_summary("cancelled");
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return ToolResult::err("MCP tool call timed out").with_summary("timed out");
        }

        let srv_call = server_handle.clone();
        let remote_for_call = remote_name.clone();
        let call_join = tokio::task::spawn_blocking(move || {
            let mut client = srv_call.client.lock().unwrap_or_else(|e| e.into_inner());
            client.call_tool(&remote_for_call, arguments)
        });

        let cancel_wait = async {
            while !cancel.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };

        tokio::select! {
            biased;
            _ = cancel_wait => {
                ToolResult::err("MCP tool call cancelled by user").with_summary("cancelled")
            }
            _ = tokio::time::sleep(remaining) => {
                ToolResult::err(format!("MCP tool `{remote_name}` timed out")).with_summary("timed out")
            }
            joined = call_join => {
                match joined {
                    Ok(Ok(tool_res)) => tool_res,
                    Ok(Err(err)) => {
                        let exited = server_handle.has_exited();
                        let detail = append_stderr(err.to_string(), &server_handle.stderr_snippet());
                        if exited {
                            self.mark_server_exited(&server_name, detail.clone());
                        }
                        ToolResult::err(format!("MCP server `{server_name}` error: {detail}"))
                            .with_summary("MCP error")
                    }
                    Err(_) => ToolResult::err("MCP tool worker panicked").with_summary("MCP error"),
                }
            }
        }
    }

    fn mark_server_exited(&self, server_name: &str, message: String) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.running.remove(server_name);
        inner.wire_index.retain(|_, t| t.server_name != server_name);
        if let Some(st) = inner.servers.get_mut(server_name) {
            st.lifecycle = McpServerLifecycle::Error {
                kind: McpErrorKind::Exited,
                message,
            };
        }
    }

    /// Synchronously stops and drops all active MCP server child processes.
    pub fn shutdown_all(&self) {
        let old_running = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.reload_gen = inner.reload_gen.wrapping_add(1);
            inner.wire_index.clear();
            std::mem::take(&mut inner.running)
        };
        kill_running_servers(old_running);
    }
}

fn kill_running_servers(mut map: HashMap<String, Arc<RunningServer>>) {
    for (_, srv) in map.drain() {
        srv.kill_now();
    }
}

fn append_stderr(mut msg: String, stderr: &str) -> String {
    if stderr.is_empty() {
        return msg;
    }
    let first_lines: String = stderr.lines().take(4).collect::<Vec<_>>().join(" | ");
    let clipped: String = first_lines.chars().take(300).collect();
    if !clipped.is_empty() {
        msg.push_str(&format!(" (stderr: {clipped})"));
    }
    msg
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn temp_config_path(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "utter-mcp-{label}-{}-{}",
            std::process::id(),
            crate::harness::test_unique_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("mcp.json")
    }

    #[test]
    fn config_upsert_preserves_existing_servers_and_refuses_to_overwrite_invalid_json() {
        let path = temp_config_path("upsert");
        let dir = path.parent().unwrap().to_path_buf();

        let existing = McpServerConfig {
            command: "/usr/local/bin/other".into(),
            args: vec!["serve".into()],
            env: BTreeMap::new(),
            cwd: None,
            enabled: true,
            include_instructions: true,
        };
        upsert_mcp_server_config(&path, "other", existing.clone()).unwrap();

        let aside = McpServerConfig {
            command: "/Users/example/.local/bin/aside".into(),
            args: vec!["mcp".into()],
            env: BTreeMap::new(),
            cwd: None,
            enabled: true,
            include_instructions: true,
        };
        upsert_mcp_server_config(&path, "aside", aside.clone()).unwrap();

        let loaded = load_mcp_config(&path).unwrap().expect("config present");
        assert_eq!(loaded.mcp_servers.get("other"), Some(&existing));
        assert_eq!(loaded.mcp_servers.get("aside"), Some(&aside));

        // Corrupt the config and verify neither upsert nor starter creation overwrites it.
        std::fs::write(&path, "{ not valid json").unwrap();
        let err = load_mcp_config(&path).unwrap_err();
        assert_eq!(err.kind, McpErrorKind::InvalidConfig);
        assert!(upsert_mcp_server_config(&path, "new", aside).is_err());
        ensure_starter_mcp_config(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not valid json");

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn debug_redacts_server_env_secrets() {
        let mut env = BTreeMap::new();
        env.insert("ASIDE_TOKEN".into(), "secret-token-xyz-999".into());
        let cfg = McpServerConfig {
            command: "aside".into(),
            args: vec!["mcp".into()],
            env,
            cwd: None,
            enabled: true,
            include_instructions: true,
        };
        let dbg = format!("{cfg:?}");
        assert!(dbg.contains("ASIDE_TOKEN"));
        assert!(dbg.contains("<redacted>"));
        assert!(!dbg.contains("secret-token-xyz-999"));
    }

    #[test]
    fn wire_name_sanitization_and_collision_safety() {
        let mut used = HashSet::new();
        let a = make_mcp_wire_name("aside.local", "search notes/v1", &mut used);
        assert!(a.starts_with("mcp__"));
        assert!(a.len() <= 64);
        assert!(
            a.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        );

        let b = make_mcp_wire_name("aside.local", "search notes/v1", &mut used);
        assert_ne!(a, b);
        assert!(b.ends_with("_2"));

        let long_server = "s".repeat(40);
        let long_tool = "t".repeat(40);
        let c = make_mcp_wire_name(&long_server, &long_tool, &mut used);
        assert!(c.len() <= 64);
    }

    #[test]
    fn jsonrpc_stdio_handshake_discovery_pagination_and_tool_call() {
        // Scripted server responses:
        // - Stray banner line (must be ignored)
        // - Server notification (must be ignored)
        // - id=1: initialize result
        // - id=2: tools/list page 1 with nextCursor
        // - id=3: tools/list page 2 (final)
        // - id=4: tools/call success (text + resource)
        // - id=5: tools/call isError=true
        let server_stdout = concat!(
            "aside mcp starting on stdio...\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\",\"params\":{\"level\":\"info\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":\"2024-11-05\",\"capabilities\":{\"tools\":{}},\"instructions\":\"Use aside search before creating duplicate notes.\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"search\",\"description\":\"Search saved notes\",\"inputSchema\":{\"type\":\"object\",\"properties\":{\"query\":{\"type\":\"string\"}}}}],\"nextCursor\":\"p2\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"tools\":[{\"name\":\"save\",\"description\":\"Save a note\",\"inputSchema\":{\"type\":\"object\",\"properties\":{\"text\":{\"type\":\"string\"}}}}]}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":4,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"Found 1 note\"},{\"type\":\"resource\",\"resource\":{\"uri\":\"aside://note/1\",\"text\":\"Hello\"}}],\"isError\":false}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":5,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"Note not found\"}],\"isError\":true}}\n",
        );

        let mut written = Vec::<u8>::new();
        let mut client = McpJsonRpcClient::new(Cursor::new(server_stdout.as_bytes()), &mut written);

        let init = client.initialize().unwrap();
        assert_eq!(init["protocolVersion"], "2024-11-05");
        assert_eq!(
            extract_server_instructions(&init).as_deref(),
            Some("Use aside search before creating duplicate notes.")
        );

        let mut used = HashSet::new();
        let tools = client.list_tools("aside", &mut used).unwrap();
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0].wire_name, "mcp__aside__search");
        assert_eq!(tools[0].remote_name, "search");
        assert_eq!(tools[1].wire_name, "mcp__aside__save");

        let ok_res = client
            .call_tool("search", json!({"query": "hello"}))
            .unwrap();
        assert!(!ok_res.is_error);
        assert!(ok_res.content.contains("Found 1 note"));
        assert!(ok_res.content.contains("[resource: aside://note/1]"));

        let err_res = client
            .call_tool("search", json!({"query": "none"}))
            .unwrap();
        assert!(err_res.is_error);
        assert!(err_res.content.contains("Note not found"));

        // Verify exact JSON-RPC methods were sent on stdin.
        let sent = String::from_utf8(written).unwrap();
        let sent_lines: Vec<Value> = sent
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .collect();
        assert_eq!(sent_lines[0]["method"], "initialize");
        assert_eq!(sent_lines[1]["method"], "notifications/initialized");
        assert_eq!(sent_lines[2]["method"], "tools/list");
        assert_eq!(sent_lines[3]["method"], "tools/list");
        assert_eq!(sent_lines[3]["params"]["cursor"], "p2");
        assert_eq!(sent_lines[4]["method"], "tools/call");
        assert_eq!(sent_lines[4]["params"]["name"], "search");
    }

    #[tokio::test]
    async fn manager_handles_harness_off_missing_executable_and_invalid_config() {
        let path = temp_config_path("manager");
        let dir = path.parent().unwrap().to_path_buf();
        let missing_bin = dir.join("definitely-missing-aside-bin");

        upsert_mcp_server_config(
            &path,
            "aside",
            McpServerConfig {
                command: missing_bin.to_string_lossy().into_owned(),
                args: vec!["mcp".into()],
                env: BTreeMap::new(),
                cwd: None,
                enabled: true,
                include_instructions: true,
            },
        )
        .unwrap();

        let mgr = McpManager::new(path.clone());

        // When Agent Harness is off, server stays ConfiguredNotStarted and exposes 0 tools.
        mgr.reload_and_start(false).await;
        let snap_off = mgr.status_snapshot();
        assert!(snap_off.config_exists);
        assert!(snap_off.config_error.is_none());
        assert_eq!(snap_off.servers.len(), 1);
        assert!(matches!(
            snap_off.servers[0].lifecycle,
            McpServerLifecycle::ConfiguredNotStarted { .. }
        ));
        assert!(mgr.verified_tool_schemas().is_empty());

        // When Agent Harness is on, missing executable transitions to Error without claiming active.
        mgr.reload_and_start(true).await;
        let snap_err = mgr.status_snapshot();
        assert_eq!(snap_err.servers.len(), 1);
        assert!(matches!(
            snap_err.servers[0].lifecycle,
            McpServerLifecycle::Error {
                kind: McpErrorKind::MissingExecutable,
                ..
            }
        ));
        assert!(mgr.verified_tool_schemas().is_empty());

        // Invalid config surfaces structured config_error and zero verified tools.
        std::fs::write(&path, "not-json").unwrap();
        mgr.reload_and_start(true).await;
        let snap_invalid = mgr.status_snapshot();
        assert!(snap_invalid.config_error.is_some());
        assert!(snap_invalid.servers.is_empty());
        assert!(mgr.verified_tool_schemas().is_empty());

        mgr.shutdown_all();
        let _ = std::fs::remove_dir_all(dir);
    }
}
