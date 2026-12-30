//! Verified session environment and capability manifest injected at turn start.
//!
//! Collects only live, runtime-verified facts (OS, version if reliably probed,
//! architecture, shell, workspace roots, exact exposed tools, observation
//! boundaries, and MCP server lifecycle states) so the model reasons from what
//! is actually available in this session rather than guessing or claiming broad
//! computer control.

use crate::harness::mcp::{McpServerLifecycle, McpStatusSnapshot};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::OnceLock;

/// Verified OS/runtime environment facts for the current session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentFacts {
    pub os: String,
    pub os_version: Option<String>,
    pub arch: String,
    /// Exposed shell runtime when `bash` is enabled in this session; `None` otherwise.
    pub shell: Option<String>,
    /// Canonical active trusted workspace folders.
    pub workspace_roots: Vec<String>,
    /// Default working directory for local tools (first active trusted root).
    pub default_cwd: Option<String>,
}

impl EnvironmentFacts {
    /// Probes live runtime environment facts for the current host and session.
    pub fn detect_current(shell_exposed: bool, active_roots: &[PathBuf]) -> Self {
        let workspace_roots: Vec<String> = active_roots
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        let default_cwd = if shell_exposed || !workspace_roots.is_empty() {
            workspace_roots.first().cloned()
        } else {
            None
        };
        Self {
            os: current_os_name().to_string(),
            os_version: cached_os_version().cloned(),
            arch: std::env::consts::ARCH.to_string(),
            shell: shell_exposed.then(crate::harness::shell::current_shell_description),
            workspace_roots,
            default_cwd,
        }
    }
}

fn current_os_name() -> &'static str {
    match std::env::consts::OS {
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        other => other,
    }
}

fn cached_os_version() -> Option<&'static String> {
    static VERSION: OnceLock<Option<String>> = OnceLock::new();
    VERSION.get_or_init(probe_os_version).as_ref()
}

#[cfg(target_os = "macos")]
fn probe_os_version() -> Option<String> {
    let out = std::process::Command::new("/usr/bin/sw_vers")
        .arg("-productVersion")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let version = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!version.is_empty()).then_some(version)
}

#[cfg(target_os = "linux")]
fn probe_os_version() -> Option<String> {
    let text = std::fs::read_to_string("/etc/os-release").ok()?;
    let mut pretty = None;
    let mut version_id = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("PRETTY_NAME=") {
            pretty = Some(rest.trim().trim_matches('"').to_string());
        } else if let Some(rest) = line.strip_prefix("VERSION_ID=") {
            version_id = Some(rest.trim().trim_matches('"').to_string());
        }
    }
    pretty.or(version_id).filter(|s| !s.trim().is_empty())
}

#[cfg(windows)]
fn probe_os_version() -> Option<String> {
    #[repr(C)]
    struct RtlOsVersionInfoW {
        dw_os_version_info_size: u32,
        dw_major_version: u32,
        dw_minor_version: u32,
        dw_build_number: u32,
        dw_platform_id: u32,
        sz_csd_version: [u16; 128],
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn RtlGetVersion(lp_version_information: *mut RtlOsVersionInfoW) -> i32;
    }

    let mut info = RtlOsVersionInfoW {
        dw_os_version_info_size: std::mem::size_of::<RtlOsVersionInfoW>() as u32,
        dw_major_version: 0,
        dw_minor_version: 0,
        dw_build_number: 0,
        dw_platform_id: 0,
        sz_csd_version: [0u16; 128],
    };
    let status = unsafe { RtlGetVersion(&mut info) };
    if status != 0 || info.dw_major_version == 0 {
        return None;
    }
    Some(format!(
        "{}.{}.{}",
        info.dw_major_version, info.dw_minor_version, info.dw_build_number
    ))
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn probe_os_version() -> Option<String> {
    None
}

/// Complete, session-scoped capability manifest rendered into `<session_context>`.
#[derive(Debug, Clone)]
pub struct SessionCapabilityManifest {
    pub env: EnvironmentFacts,
    pub exposed_tools: Vec<String>,
    pub local_harness_enabled: bool,
    pub yolo_auto_approve: bool,
    pub shell_available: bool,
    pub file_read_available: bool,
    pub file_write_available: bool,
    pub web_available: bool,
    /// GUI or screen-observation tools explicitly exposed in this session (empty by default).
    pub gui_screen_tools: Vec<String>,
    /// Whether an MCP config-management tool is exposed to the model in this session.
    pub mcp_management_exposed: bool,
    pub mcp: McpStatusSnapshot,
}

impl SessionCapabilityManifest {
    /// Extracts wire tool names from the exact tool schema list sent to the provider
    /// and constructs a verified session manifest from current runtime state.
    pub fn from_runtime(
        tool_schemas: Option<&[Value]>,
        local_harness_enabled: bool,
        yolo_auto_approve: bool,
        active_roots: &[PathBuf],
        mcp: McpStatusSnapshot,
    ) -> Self {
        let mut exposed_tools: Vec<String> = Vec::new();
        if let Some(schemas) = tool_schemas {
            for item in schemas {
                if item.get("type").and_then(Value::as_str) == Some("web_search") {
                    exposed_tools.push("web_search (hosted)".to_string());
                } else if let Some(name) = item
                    .get("function")
                    .and_then(|f| f.get("name"))
                    .and_then(Value::as_str)
                {
                    exposed_tools.push(name.to_string());
                }
            }
        }
        let shell_available = exposed_tools.iter().any(|t| t == "bash");
        let file_read_available = exposed_tools
            .iter()
            .any(|t| matches!(t.as_str(), "read_file" | "list_dir" | "glob" | "grep"));
        let file_write_available = exposed_tools
            .iter()
            .any(|t| matches!(t.as_str(), "edit" | "write_file"));
        let web_available = exposed_tools
            .iter()
            .any(|t| t == "web_search" || t == "web_search (hosted)" || t == "web_fetch");

        let env = EnvironmentFacts::detect_current(shell_available, active_roots);
        Self {
            env,
            exposed_tools,
            local_harness_enabled,
            yolo_auto_approve,
            shell_available,
            file_read_available,
            file_write_available,
            web_available,
            gui_screen_tools: Vec::new(),
            mcp_management_exposed: false,
            mcp,
        }
    }

    /// Renders a concise, trustworthy `<session_context>` block for the system prompt.
    pub fn render_prompt_block(&self) -> String {
        let os_version = self.env.os_version.as_deref().unwrap_or("unknown");
        let shell_line = match &self.env.shell {
            Some(s) => format!("{s} (exposed via `bash`)"),
            None => "none (no shell tool exposed in this session)".to_string(),
        };
        let workspace_line = if self.env.workspace_roots.is_empty() {
            "none configured".to_string()
        } else {
            self.env.workspace_roots.join(", ")
        };
        let cwd_line = self
            .env
            .default_cwd
            .as_deref()
            .unwrap_or("none (no active workspace)");
        let tools_line = if self.exposed_tools.is_empty() {
            "none (tools disabled for this turn)".to_string()
        } else {
            self.exposed_tools.join(", ")
        };

        let approval_mode = if !self.local_harness_enabled {
            "Agent Harness OFF (local file, shell, and MCP tools are not exposed)"
        } else if self.yolo_auto_approve {
            "Agent Harness ON · YOLO auto-approval ON (unmatched calls inside trusted folders run automatically; explicit Deny/Ask rules and trusted-folder boundaries still apply)"
        } else {
            "Agent Harness ON · Approval required (unmatched calls and guarded/destructive shell commands prompt for user confirmation)"
        };

        let mut out = String::new();
        out.push_str("<session_context>\n");
        out.push_str("Verified runtime facts for THIS session only (do not assume prior sessions share this OS, workspace, or tools):\n\n");

        out.push_str("Environment:\n");
        out.push_str(&format!(
            "- OS: {} (version: {}, arch: {})\n",
            self.env.os, os_version, self.env.arch
        ));
        out.push_str(&format!("- Shell: {shell_line}\n"));
        out.push_str(&format!("- Trusted workspace roots: {workspace_line}\n"));
        out.push_str(&format!("- Default working directory: {cwd_line}\n\n"));

        out.push_str("Exposed capabilities & boundaries:\n");
        out.push_str(&format!("- Exposed tools: {tools_line}\n"));
        out.push_str(&format!(
            "- Capability summary: shell={}, file_read={}, file_write={}, web={}, gui_screen={}, mcp_config_edit={}\n",
            yn(self.shell_available),
            yn(self.file_read_available),
            yn(self.file_write_available),
            yn(self.web_available),
            if self.gui_screen_tools.is_empty() {
                "no".to_string()
            } else {
                format!("yes ({})", self.gui_screen_tools.join(", "))
            },
            yn(self.mcp_management_exposed),
        ));
        out.push_str(&format!("- Permissions: {approval_mode}\n"));
        if self.shell_available {
            out.push_str("- Shell boundary: `bash` runs as the local OS user with `cwd` confined to trusted folders (not an OS sandbox). It can launch local commands permitted on this OS, but exit code 0 only confirms process exit — NOT what visibly appeared on screen or whether a GUI window opened.\n");
            if let Some(app_guidance) = local_app_guidance(&self.env.os) {
                out.push_str(&format!("- Local desktop apps: {app_guidance}\n"));
            }
        } else {
            out.push_str("- Shell boundary: No shell or local command-execution tool is exposed in this session. Do not claim you can execute local commands.\n");
        }
        if self.gui_screen_tools.is_empty() {
            out.push_str("- Observation limit: No screen capture, window inspection, or GUI automation tool is exposed in this session.\n");
        } else {
            out.push_str(&format!(
                "- GUI/screen tools: {} — observation and interaction are strictly limited to what these exposed tools support and return.\n",
                self.gui_screen_tools.join(", ")
            ));
        }

        out.push_str("\nMCP host status:\n");
        out.push_str(&format!(
            "- Config file: {} ({})\n",
            self.mcp.config_path.display(),
            if self.mcp.config_exists {
                "present"
            } else {
                "not created yet"
            }
        ));
        if self.mcp_management_exposed {
            out.push_str("- MCP config access: exposed via tool in this session.\n");
        } else {
            out.push_str("- MCP config access: not editable by the model in this session (user edits `mcp.json` via Settings -> Agent Harness -> MCP Servers and clicks Reload).\n");
        }
        if let Some(ref err) = self.mcp.config_error {
            out.push_str(&format!("- Config error: {}\n", err.message));
        } else if self.mcp.servers.is_empty() {
            out.push_str("- Servers: none configured\n");
        } else {
            out.push_str("- Servers:\n");
            for srv in &self.mcp.servers {
                let state = match &srv.lifecycle {
                    McpServerLifecycle::ConfiguredNotStarted { reason } => {
                        format!("configured, not started ({reason})")
                    }
                    McpServerLifecycle::Starting => "starting (not yet verified)".to_string(),
                    McpServerLifecycle::StartedUnverified => {
                        "started (tools not yet verified)".to_string()
                    }
                    McpServerLifecycle::ToolsVerified { tools } => {
                        if tools.is_empty() {
                            "started, tools verified (0 tools)".to_string()
                        } else {
                            let names: Vec<&str> =
                                tools.iter().map(|t| t.wire_name.as_str()).collect();
                            format!("started, tools verified: {}", names.join(", "))
                        }
                    }
                    McpServerLifecycle::Error { message, .. } => format!("error: {message}"),
                };
                out.push_str(&format!("  - {}: {state}\n", srv.name));
                if matches!(srv.lifecycle, McpServerLifecycle::ToolsVerified { .. })
                    && let Some(ref instr) = srv.instructions
                {
                    let compact = instr.lines().map(str::trim).collect::<Vec<_>>().join(" ");
                    if !compact.is_empty() {
                        out.push_str(&format!("    instructions: {compact}\n"));
                    }
                }
            }
        }

        out.push_str("\nCapability & reporting rules:\n");
        out.push_str("- Check the exposed tools and OS above before claiming an action is impossible; use an exposed tool when permitted rather than guessing.\n");
        out.push_str("- Never guess or fabricate a website URL (such as `https://<name>.com`) when the user refers to an app or browser by name without giving a URL; verify whether it is a locally installed app first (if `bash` is exposed) or ask the user to clarify.\n");
        out.push_str("- Never fabricate tools, paths, OS facts, or capabilities, and never imply unrestricted computer control merely because a shell tool exists.\n");
        out.push_str("- Report tool results accurately (including exit codes where relevant) and distinguish command execution from visual/GUI confirmation; do not claim a file visibly opened, a UI changed, or a host setting took effect without direct evidence.\n");
        out.push_str("- Treat MCP states (`requested`, `configured`, `started`, `tools verified`) separately; never report a server as active or its tools as available until confirmed above.\n");
        out.push_str("- Ask the user for missing access or configuration details only after verifying what this session exposes.\n");
        out.push_str("</session_context>");
        out
    }

    /// Build a compact per-turn `<session_context_update>` note when the live UTC date
    /// or live `<session_context>` differs from what was last reported in this chat.
    /// Keeping the pinned date and initial `<session_context>` immutable in the system
    /// prompt prevents mid-chat permission toggles, MCP lifecycle changes, or UTC midnight
    /// rollovers from invalidating provider prompt caches.
    pub fn build_session_delta_note(
        last_reported_date: &str,
        live_date: &str,
        last_reported_context: &str,
        live_context: &str,
    ) -> Option<String> {
        let date_changed = last_reported_date != live_date;
        let ctx_changed = last_reported_context != live_context;
        if !date_changed && !ctx_changed {
            return None;
        }
        let mut out = String::from(
            "<session_context_update>\nMid-session runtime update (supersedes earlier date / <session_context> in the system prompt):",
        );
        if date_changed {
            out.push_str(&format!("\nCurrent date: {live_date}."));
        }
        if ctx_changed {
            out.push('\n');
            out.push_str(live_context);
        }
        out.push_str("\n</session_context_update>");
        Some(out)
    }
}

fn yn(v: bool) -> &'static str {
    if v { "yes" } else { "no" }
}

fn local_app_guidance(os: &str) -> Option<&'static str> {
    match os {
        "Windows" => Some(
            "When asked to open or check a desktop app or browser by name (even an unfamiliar one), inspect locally installed apps first via `bash` (`Get-StartApps` or Start Menu shortcuts in `$env:ProgramData\\Microsoft\\Windows\\Start Menu\\Programs` and `$env:APPDATA\\Microsoft\\Windows\\Start Menu\\Programs`) before asking what it is or assuming it is a website. Because `bash` terminates direct child processes on exit, launch found apps through the Windows shell (`Start-Process \"shell:AppsFolder\\<AppID>\"` from `Get-StartApps`, or `explorer.exe \"<path>\"`) rather than invoking an `.exe` directly.",
        ),
        "macOS" => Some(
            "When asked to open or check a desktop app or browser by name (even an unfamiliar one), inspect locally installed apps first via `bash` (`/Applications`, `/System/Applications`, `~/Applications`, or `mdfind \"kMDItemKind == 'Application'\"`) before asking what it is or assuming it is a website. Launch found apps with `open -a \"<App>\"` so LaunchServices hosts the app outside the shell's process group.",
        ),
        "Linux" => Some(
            "When asked to open or check a desktop app or browser by name (even an unfamiliar one), inspect locally installed apps first via `bash` (`.desktop` files in `/usr/share/applications`, `/usr/local/share/applications`, and `~/.local/share/applications`, or `command -v`) before asking what it is or assuming it is a website. Because `bash` kills its process group on exit, launch GUI apps detached in a new session (e.g. `setsid -f ... >/dev/null 2>&1`).",
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::mcp::{
        McpDiscoveredTool, McpErrorKind, McpServerLifecycle, McpServerStatus,
    };
    use serde_json::json;

    fn sample_mcp_empty() -> McpStatusSnapshot {
        McpStatusSnapshot::empty(PathBuf::from("/tmp/utter/mcp.json"))
    }

    #[test]
    fn macos_with_shell_and_no_screen_tool_distinguishes_execution_from_visual_confirmation() {
        let manifest = SessionCapabilityManifest {
            env: EnvironmentFacts {
                os: "macOS".to_string(),
                os_version: Some("15.3".to_string()),
                arch: "aarch64".to_string(),
                shell: Some("/bin/sh".to_string()),
                workspace_roots: vec!["/Users/example/Documents/Books".to_string()],
                default_cwd: Some("/Users/example/Documents/Books".to_string()),
            },
            exposed_tools: vec![
                "read_file".into(),
                "bash".into(),
                "web_search (hosted)".into(),
                "web_fetch".into(),
            ],
            local_harness_enabled: true,
            yolo_auto_approve: true,
            shell_available: true,
            file_read_available: true,
            file_write_available: false,
            web_available: true,
            gui_screen_tools: Vec::new(),
            mcp_management_exposed: false,
            mcp: sample_mcp_empty(),
        };

        let rendered = manifest.render_prompt_block();
        assert!(rendered.contains("OS: macOS (version: 15.3, arch: aarch64)"));
        assert!(rendered.contains("Shell: /bin/sh (exposed via `bash`)"));
        assert!(rendered.contains("/Users/example/Documents/Books"));
        assert!(rendered.contains("shell=yes"));
        assert!(rendered.contains("gui_screen=no"));
        assert!(rendered.contains(
            "No screen capture, window inspection, or GUI automation tool is exposed in this session."
        ));
        assert!(rendered.contains("exit code 0 only confirms process exit"));
        assert!(rendered.contains(
            "Check the exposed tools and OS above before claiming an action is impossible"
        ));
        assert!(rendered.contains("distinguish command execution from visual/GUI confirmation"));
        assert!(rendered.contains("Local desktop apps:"));
        assert!(rendered.contains("open -a"));
        assert!(rendered.contains("Never guess or fabricate a website URL"));
    }

    #[test]
    fn windows_and_linux_with_shell_include_os_specific_local_app_guidance() {
        let win = SessionCapabilityManifest {
            env: EnvironmentFacts {
                os: "Windows".to_string(),
                os_version: Some("10.0.26200".to_string()),
                arch: "x86_64".to_string(),
                shell: Some("Windows PowerShell".to_string()),
                workspace_roots: vec!["C:\\Work".to_string()],
                default_cwd: Some("C:\\Work".to_string()),
            },
            exposed_tools: vec!["bash".into()],
            local_harness_enabled: true,
            yolo_auto_approve: true,
            shell_available: true,
            file_read_available: false,
            file_write_available: false,
            web_available: false,
            gui_screen_tools: Vec::new(),
            mcp_management_exposed: false,
            mcp: sample_mcp_empty(),
        }
        .render_prompt_block();
        assert!(win.contains("Get-StartApps"));
        assert!(win.contains("shell:AppsFolder\\<AppID>"));
        assert!(win.contains("Never guess or fabricate a website URL"));

        let linux = SessionCapabilityManifest {
            env: EnvironmentFacts {
                os: "Linux".to_string(),
                os_version: Some("Ubuntu 24.04".to_string()),
                arch: "x86_64".to_string(),
                shell: Some("/bin/sh".to_string()),
                workspace_roots: vec!["/home/user/work".to_string()],
                default_cwd: Some("/home/user/work".to_string()),
            },
            exposed_tools: vec!["bash".into()],
            local_harness_enabled: true,
            yolo_auto_approve: true,
            shell_available: true,
            file_read_available: false,
            file_write_available: false,
            web_available: false,
            gui_screen_tools: Vec::new(),
            mcp_management_exposed: false,
            mcp: sample_mcp_empty(),
        }
        .render_prompt_block();
        assert!(linux.contains("/usr/share/applications"));
        assert!(linux.contains("setsid -f"));
    }

    #[test]
    fn without_shell_tool_context_forbids_claiming_local_execution() {
        let manifest = SessionCapabilityManifest {
            env: EnvironmentFacts {
                os: "macOS".to_string(),
                os_version: None,
                arch: "aarch64".to_string(),
                shell: None,
                workspace_roots: Vec::new(),
                default_cwd: None,
            },
            exposed_tools: vec!["web_search (hosted)".into(), "web_fetch".into()],
            local_harness_enabled: false,
            yolo_auto_approve: true,
            shell_available: false,
            file_read_available: false,
            file_write_available: false,
            web_available: true,
            gui_screen_tools: Vec::new(),
            mcp_management_exposed: false,
            mcp: sample_mcp_empty(),
        };

        let rendered = manifest.render_prompt_block();
        assert!(rendered.contains("version: unknown"));
        assert!(rendered.contains("shell=no"));
        assert!(rendered.contains("Shell: none (no shell tool exposed in this session)"));
        assert!(rendered.contains(
            "No shell or local command-execution tool is exposed in this session. Do not claim you can execute local commands."
        ));
        assert!(!rendered.contains("Local desktop apps:"));
        assert!(rendered.contains("Never guess or fabricate a website URL"));
    }

    #[test]
    fn explicit_gui_screen_tools_are_named_with_their_limits() {
        let manifest = SessionCapabilityManifest {
            env: EnvironmentFacts {
                os: "macOS".to_string(),
                os_version: Some("15.3".to_string()),
                arch: "aarch64".to_string(),
                shell: Some("/bin/sh".to_string()),
                workspace_roots: vec!["/Users/example/Work".to_string()],
                default_cwd: Some("/Users/example/Work".to_string()),
            },
            exposed_tools: vec!["bash".into(), "mcp__screen__capture_window".into()],
            local_harness_enabled: true,
            yolo_auto_approve: false,
            shell_available: true,
            file_read_available: false,
            file_write_available: false,
            web_available: false,
            gui_screen_tools: vec!["mcp__screen__capture_window".into()],
            mcp_management_exposed: false,
            mcp: sample_mcp_empty(),
        };

        let rendered = manifest.render_prompt_block();
        assert!(rendered.contains("gui_screen=yes (mcp__screen__capture_window)"));
        assert!(rendered.contains("GUI/screen tools: mcp__screen__capture_window"));
        assert!(rendered.contains("strictly limited to what these exposed tools support"));
        assert!(!rendered.contains("No screen capture, window inspection"));
    }

    #[test]
    fn mcp_lifecycle_states_are_rendered_distinctly() {
        let mcp = McpStatusSnapshot {
            config_path: PathBuf::from("/tmp/utter/mcp.json"),
            config_exists: true,
            config_error: None,
            servers: vec![
                McpServerStatus {
                    name: "alpha".into(),
                    command: "/bin/alpha".into(),
                    args: vec![],
                    enabled: true,
                    lifecycle: McpServerLifecycle::ConfiguredNotStarted {
                        reason: "Agent Harness is off".into(),
                    },
                    instructions: None,
                },
                McpServerStatus {
                    name: "beta".into(),
                    command: "/bin/beta".into(),
                    args: vec![],
                    enabled: true,
                    lifecycle: McpServerLifecycle::StartedUnverified,
                    instructions: None,
                },
                McpServerStatus {
                    name: "aside".into(),
                    command: "/usr/local/bin/aside".into(),
                    args: vec!["mcp".into()],
                    enabled: true,
                    lifecycle: McpServerLifecycle::ToolsVerified {
                        tools: vec![McpDiscoveredTool {
                            wire_name: "mcp__aside__search".into(),
                            server_name: "aside".into(),
                            remote_name: "search".into(),
                            description: "Search notes".into(),
                            input_schema: json!({"type": "object"}),
                        }],
                    },
                    instructions: Some(
                        "Use mcp__aside__search for signed-in browser lookups.".into(),
                    ),
                },
                McpServerStatus {
                    name: "broken".into(),
                    command: "/missing/bin".into(),
                    args: vec![],
                    enabled: true,
                    lifecycle: McpServerLifecycle::Error {
                        kind: McpErrorKind::MissingExecutable,
                        message: "executable not found: /missing/bin".into(),
                    },
                    instructions: None,
                },
            ],
        };

        let manifest = SessionCapabilityManifest {
            env: EnvironmentFacts {
                os: "macOS".into(),
                os_version: Some("15.3".into()),
                arch: "aarch64".into(),
                shell: None,
                workspace_roots: vec![],
                default_cwd: None,
            },
            exposed_tools: vec!["mcp__aside__search".into()],
            local_harness_enabled: true,
            yolo_auto_approve: true,
            shell_available: false,
            file_read_available: false,
            file_write_available: false,
            web_available: false,
            gui_screen_tools: vec![],
            mcp_management_exposed: false,
            mcp,
        };

        let rendered = manifest.render_prompt_block();
        assert!(rendered.contains("alpha: configured, not started (Agent Harness is off)"));
        assert!(rendered.contains("beta: started (tools not yet verified)"));
        assert!(rendered.contains("aside: started, tools verified: mcp__aside__search"));
        assert!(
            rendered
                .contains("instructions: Use mcp__aside__search for signed-in browser lookups.")
        );
        assert!(rendered.contains("broken: error: executable not found: /missing/bin"));
        assert!(rendered.contains(
            "Treat MCP states (`requested`, `configured`, `started`, `tools verified`) separately"
        ));
    }

    #[test]
    fn from_runtime_extracts_wire_tools_and_detects_current_host() {
        let schemas = vec![
            json!({"type": "web_search"}),
            json!({"type": "function", "function": {"name": "web_fetch"}}),
            json!({"type": "function", "function": {"name": "read_file"}}),
            json!({"type": "function", "function": {"name": "bash"}}),
            json!({"type": "function", "function": {"name": "mcp__aside__search"}}),
        ];
        let manifest = SessionCapabilityManifest::from_runtime(
            Some(&schemas),
            true,
            false,
            &[],
            sample_mcp_empty(),
        );
        assert!(manifest.shell_available);
        assert!(manifest.file_read_available);
        assert!(!manifest.file_write_available);
        assert!(manifest.web_available);
        assert!(manifest.gui_screen_tools.is_empty());
        assert!(!manifest.env.os.is_empty());
        assert!(!manifest.env.arch.is_empty());
        assert!(manifest.env.shell.is_some());
        assert!(
            manifest
                .exposed_tools
                .contains(&"mcp__aside__search".to_string())
        );
    }

    #[test]
    fn session_delta_note_is_none_when_unchanged_and_emits_updates_when_changed() {
        let base_ctx = "<session_context>\nPermissions: Approval required\n</session_context>";
        assert!(
            SessionCapabilityManifest::build_session_delta_note(
                "2026-12-30",
                "2026-12-30",
                base_ctx,
                base_ctx,
            )
            .is_none()
        );

        let date_only = SessionCapabilityManifest::build_session_delta_note(
            "2026-12-30",
            "2026-12-31",
            base_ctx,
            base_ctx,
        )
        .unwrap();
        assert!(date_only.contains("<session_context_update>"));
        assert!(date_only.contains("Current date: 2026-12-31."));
        assert!(!date_only.contains("Permissions:"));

        let updated_ctx =
            "<session_context>\nPermissions: YOLO auto-approval ON\n</session_context>";
        let ctx_only = SessionCapabilityManifest::build_session_delta_note(
            "2026-12-30",
            "2026-12-30",
            base_ctx,
            updated_ctx,
        )
        .unwrap();
        assert!(ctx_only.contains("<session_context_update>"));
        assert!(ctx_only.contains("YOLO auto-approval ON"));
        assert!(!ctx_only.contains("Current date:"));
    }
}
