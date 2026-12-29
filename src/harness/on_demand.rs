//! On-demand tool/integration context pulled ONLY when the user mentions it.
//!
//! By default Utter assumes nothing about optional external CLIs or companion
//! apps on the user's machine. When the user's message references a supported
//! tool (such as the Aside AI browser & CLI), this module performs a bounded,
//! read-only local probe off the UI thread and returns a focused context block
//! with verified local status plus accurate CLI usage (`aside exec`, `aside repl`,
//! `aside guide`, `aside session`, `aside mcp`).

use crate::harness::executor::truncate_output;
use crate::harness::mcp::{McpServerLifecycle, McpStatusSnapshot};
use crate::harness::shell::STRIPPED_CHILD_ENV_VARS;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const GUIDE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_GUIDE_CHARS: usize = 3_000;
const MAX_PROJECT_FILE_BYTES: usize = 16 * 1024;
const MAX_PROJECT_FILE_CHARS: usize = 8_000;
const MAX_PROJECT_CONTEXT_CHARS: usize = 16_000;

/// Verified local probe result for the Aside CLI, desktop browser, and MCP server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsideProbe {
    pub cli_path: Option<PathBuf>,
    pub desktop_app_path: Option<PathBuf>,
    pub mcp_status: Option<String>,
    pub live_guide: Option<String>,
}

/// Returns true when the text appears to refer to the Aside browser/CLI rather
/// than an ordinary English idiom ("set aside", "aside from", "all jokes aside").
pub fn mentions_aside(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let needle = b"aside";
    let mut start = 0;

    while let Some(rel) = lower[start..].find("aside") {
        let idx = start + rel;
        let end = idx + needle.len();
        start = end;

        let prev_is_word = idx > 0 && is_word_byte(bytes[idx - 1]);
        let next_is_word = end < bytes.len() && is_word_byte(bytes[end]);
        if prev_is_word || next_is_word {
            continue;
        }

        // Skip common English idioms where "aside" is an adverb/preposition.
        let after = lower[end..].trim_start();
        if after.starts_with("from ") || after == "from" {
            continue;
        }
        let before = lower[..idx].trim_end();
        let last_word = before
            .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '\'')
            .next()
            .unwrap_or("");
        if matches!(
            last_word,
            "set"
                | "sets"
                | "setting"
                | "put"
                | "puts"
                | "putting"
                | "step"
                | "steps"
                | "stepping"
                | "stepped"
                | "stand"
                | "stands"
                | "standing"
                | "stood"
                | "push"
                | "pushes"
                | "pushing"
                | "pushed"
                | "cast"
                | "casts"
                | "casting"
                | "brush"
                | "brushes"
                | "brushing"
                | "brushed"
                | "leave"
                | "leaves"
                | "leaving"
                | "left"
                | "laid"
                | "lay"
                | "lays"
                | "laying"
                | "move"
                | "moves"
                | "moving"
                | "moved"
                | "pull"
                | "pulls"
                | "pulling"
                | "pulled"
                | "toss"
                | "tossed"
                | "swept"
                | "sweep"
                | "shove"
                | "shoved"
                | "joke"
                | "jokes"
                | "joking"
                | "kidding"
                | "that"
                | "this"
                | "all"
                | "an"
                | "brief"
                | "quick"
                | "small"
        ) {
            continue;
        }

        return true;
    }
    false
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Result of splitting session-stable workspace/skill metadata from turn-scoped
/// on-demand blocks so the system prompt prefix stays byte-identical across turns.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SplitTurnContext {
    /// Stable across turns in a session (workspace project instructions +
    /// sorted skill metadata index). Safe to place in the system prompt.
    pub static_session_context: Option<String>,
    /// Turn-scoped on-demand blocks (explicit `/skill:<name>` bodies,
    /// mentioned `SKILL.md` bodies, and live Aside probe). Attach to the
    /// triggering user message rather than mutating the system prompt.
    pub turn_on_demand_context: Option<String>,
}

/// Extracts already-injected skill names (lowercased) and whether an Aside
/// probe block is already present in an existing `<on_demand_context>` string.
pub fn extract_injected_topics(context: &str) -> (Vec<String>, bool) {
    let mut skills = Vec::new();
    let mut has_aside = false;
    let marker = "<on_demand_context topic=\"";
    let mut rest = context;
    while let Some(pos) = rest.find(marker) {
        rest = &rest[pos + marker.len()..];
        let Some(end) = rest.find('"') else {
            break;
        };
        let topic = &rest[..end];
        if topic == "aside" {
            has_aside = true;
        } else if let Some(skill) = topic.strip_prefix("skill:") {
            let lower = skill.trim().to_ascii_lowercase();
            if !lower.is_empty() {
                skills.push(lower);
            }
        }
        rest = &rest[end + 1..];
    }
    (skills, has_aside)
}

/// Builds session-stable metadata (for the system prompt) separately from
/// turn-scoped on-demand context (for the triggering user message) so provider
/// prompt caches are never invalidated by per-turn mentions or `/skill:` calls.
#[allow(clippy::too_many_arguments)]
pub fn build_split_turn_context(
    user_texts: &[&str],
    local_harness_enabled: bool,
    shell_available: bool,
    read_skill_available: bool,
    active_roots: &[PathBuf],
    mcp: &McpStatusSnapshot,
    forced_skills: &[crate::harness::skills_discovery::DiscoveredSkill],
    compute_turn_on_demand: bool,
    already_injected_skills: &std::collections::HashSet<String>,
    already_injected_aside: bool,
) -> SplitTurnContext {
    let mut static_sections: Vec<String> = Vec::new();
    let mut dynamic_sections: Vec<String> = Vec::new();

    // 0. Workspace project context files (AGENTS.md / CLAUDE.md / RULES.md) from active trusted roots.
    if local_harness_enabled
        && !active_roots.is_empty()
        && let Some(project_ctx) = load_workspace_project_context(active_roots)
    {
        static_sections.push(project_ctx);
    }

    let discovered_skills = if local_harness_enabled {
        crate::harness::skills_discovery::discover_skills(active_roots)
    } else {
        Vec::new()
    };

    // 1. Lightweight skill metadata index (name + 1-line description), oh-my-pi style.
    if read_skill_available && !discovered_skills.is_empty() {
        let mut idx = String::from("<available_skills>\n");
        idx.push_str("Discovered local SKILL.md packs (call `read_skill` with `name` to load full instructions on demand):\n");
        for s in &discovered_skills {
            if s.description.is_empty() {
                idx.push_str(&format!("- {} [{}]\n", s.name, s.source));
            } else {
                idx.push_str(&format!("- {} [{}]: {}\n", s.name, s.source, s.description));
            }
        }
        idx.push_str("</available_skills>");
        static_sections.push(idx);
    }

    if compute_turn_on_demand {
        // 2. Pull full SKILL.md bodies explicitly selected via `/skill:<name>` or
        //    mentioned in the user's message(s), deduplicated by skill name.
        let mut injected_names: std::collections::HashSet<String> = already_injected_skills.clone();
        let mut forced_mentions_aside = false;
        for skill in forced_skills {
            let key = skill.name.to_ascii_lowercase();
            if key.contains("aside") {
                forced_mentions_aside = true;
            }
            if !injected_names.insert(key) {
                continue;
            }
            if let Ok(body) = crate::harness::skills_discovery::load_skill_body(skill) {
                dynamic_sections.push(format!(
                    "<on_demand_context topic=\"skill:{}\" path=\"{}\">\n{}\n</on_demand_context>",
                    skill.name,
                    skill.path.display(),
                    body
                ));
            }
        }

        if !discovered_skills.is_empty() {
            for skill in crate::harness::skills_discovery::match_mentioned_skills(
                &discovered_skills,
                user_texts,
            )
            .into_iter()
            .filter(|s| injected_names.insert(s.name.to_ascii_lowercase()))
            .take(2)
            {
                if let Ok(body) = crate::harness::skills_discovery::load_skill_body(skill) {
                    dynamic_sections.push(format!(
                        "<on_demand_context topic=\"skill:{}\" path=\"{}\">\n{}\n</on_demand_context>",
                        skill.name,
                        skill.path.display(),
                        body
                    ));
                }
            }
        }

        // 3. Live Aside CLI/app/MCP probe when the user explicitly mentions Aside
        //    or invokes an Aside skill (unless already injected in this conversation).
        if !already_injected_aside
            && (forced_mentions_aside || user_texts.iter().any(|t| mentions_aside(t)))
        {
            let probe = probe_aside(shell_available, mcp);
            dynamic_sections.push(render_aside_context(&probe, shell_available));
        }
    }

    SplitTurnContext {
        static_session_context: (!static_sections.is_empty()).then(|| static_sections.join("\n\n")),
        turn_on_demand_context: (!dynamic_sections.is_empty())
            .then(|| dynamic_sections.join("\n\n")),
    }
}

/// Builds progressive-disclosure skill metadata and any on-demand context
/// blocks triggered by the user's message(s). Returns `None` when no skills
/// exist and no optional integration was mentioned (zero overhead).
#[cfg(test)]
pub fn build_turn_dynamic_context(
    user_texts: &[&str],
    local_harness_enabled: bool,
    shell_available: bool,
    read_skill_available: bool,
    active_roots: &[PathBuf],
    mcp: &McpStatusSnapshot,
    forced_skills: &[crate::harness::skills_discovery::DiscoveredSkill],
) -> Option<String> {
    let split = build_split_turn_context(
        user_texts,
        local_harness_enabled,
        shell_available,
        read_skill_available,
        active_roots,
        mcp,
        forced_skills,
        true,
        &std::collections::HashSet::new(),
        false,
    );
    match (split.static_session_context, split.turn_on_demand_context) {
        (Some(s), Some(d)) => Some(format!("{s}\n\n{d}")),
        (Some(s), None) => Some(s),
        (None, Some(d)) => Some(d),
        (None, None) => None,
    }
}

/// Builds any on-demand context blocks triggered by the user's message(s).
/// Returns `None` when no optional integration was mentioned (zero overhead).
#[cfg(test)]
pub fn build_on_demand_context(
    user_texts: &[&str],
    shell_available: bool,
    mcp: &McpStatusSnapshot,
) -> Option<String> {
    let triggered_aside = user_texts.iter().any(|t| mentions_aside(t));
    if !triggered_aside {
        return None;
    }

    let probe = probe_aside(shell_available, mcp);
    Some(render_aside_context(&probe, shell_available))
}

/// Loads bounded project instruction files (`AGENTS.md`, fallback `CLAUDE.md`,
/// and `RULES.md`) from active trusted workspace roots, staying strictly inside
/// verified roots.
pub fn load_workspace_project_context(active_roots: &[PathBuf]) -> Option<String> {
    use std::io::Read;

    let mut blocks: Vec<String> = Vec::new();
    let mut total_chars = 0usize;

    for root in active_roots.iter().take(4) {
        // Prefer AGENTS.md over CLAUDE.md within the same root to avoid duplicate instructions.
        let mut candidates: Vec<(&str, PathBuf)> = Vec::new();
        let agents_md = root.join("AGENTS.md");
        let claude_md = root.join("CLAUDE.md");
        if agents_md.is_file() {
            candidates.push(("project-instructions", agents_md));
        } else if claude_md.is_file() {
            candidates.push(("project-instructions", claude_md));
        }
        let rules_md = root.join("RULES.md");
        if rules_md.is_file() {
            candidates.push(("sticky-rules", rules_md));
        }

        for (kind, path) in candidates {
            if total_chars >= MAX_PROJECT_CONTEXT_CHARS {
                break;
            }
            let Ok(verified) =
                crate::harness::permission::verify_existing_path_within_roots(&path, active_roots)
            else {
                continue;
            };
            let Ok(file) = std::fs::File::open(&verified) else {
                continue;
            };
            let mut buf = Vec::new();
            if file
                .take(MAX_PROJECT_FILE_BYTES as u64)
                .read_to_end(&mut buf)
                .is_err()
            {
                continue;
            }
            let raw = String::from_utf8_lossy(&buf);
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let remaining = MAX_PROJECT_CONTEXT_CHARS.saturating_sub(total_chars);
            let cap = remaining.min(MAX_PROJECT_FILE_CHARS);
            let content = truncate_output(trimmed, cap);
            total_chars += content.chars().count();
            blocks.push(format!("### {} ({kind})\n{}", verified.display(), content));
        }
    }

    if blocks.is_empty() {
        return None;
    }
    Some(format!(
        "<project_context>\nWorkspace instruction files discovered in active trusted folder(s):\n\n{}\n</project_context>",
        blocks.join("\n\n")
    ))
}

/// Probes the local host for the Aside CLI, desktop browser, and MCP status.
fn probe_aside(shell_available: bool, mcp: &McpStatusSnapshot) -> AsideProbe {
    let cli_path = find_aside_cli();
    let desktop_app_path = find_aside_desktop_app();
    let mcp_status = mcp
        .servers
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case("aside"))
        .map(|s| match &s.lifecycle {
            McpServerLifecycle::ConfiguredNotStarted { reason } => {
                format!("configured, not started ({reason})")
            }
            McpServerLifecycle::Starting => "starting (not yet verified)".to_string(),
            McpServerLifecycle::StartedUnverified => "started (tools not yet verified)".to_string(),
            McpServerLifecycle::ToolsVerified { tools } => {
                let names: Vec<&str> = tools.iter().map(|t| t.wire_name.as_str()).collect();
                if names.is_empty() {
                    "started, tools verified (0 tools)".to_string()
                } else {
                    format!("started, tools verified: {}", names.join(", "))
                }
            }
            McpServerLifecycle::Error { message, .. } => format!("error: {message}"),
        });

    let live_guide = if shell_available {
        cli_path.as_deref().and_then(cached_aside_guide)
    } else {
        None
    };

    AsideProbe {
        cli_path,
        desktop_app_path,
        mcp_status,
        live_guide,
    }
}

/// Searches `PATH` and standard Aside CLI installation locations without spawning a shell.
fn find_aside_cli() -> Option<PathBuf> {
    let bin_names: &[&str] = if cfg!(windows) {
        &["aside.exe", "aside.cmd", "aside.bat"]
    } else {
        &["aside"]
    };

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for name in bin_names {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }

    let mut fallback_dirs: Vec<PathBuf> = Vec::new();
    if let Some(home) = dirs::home_dir() {
        fallback_dirs.push(home.join(".local").join("bin"));
        fallback_dirs.push(home.join(".aside").join("bin"));
    }
    #[cfg(windows)]
    {
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
            let base = PathBuf::from(local_app_data);
            fallback_dirs.push(base.join("Aside").join("bin"));
            fallback_dirs.push(base.join("Programs").join("Aside"));
        }
        if let Ok(app_data) = std::env::var("APPDATA") {
            fallback_dirs.push(PathBuf::from(app_data).join("npm"));
        }
    }
    #[cfg(not(windows))]
    {
        fallback_dirs.push(PathBuf::from("/opt/homebrew/bin"));
        fallback_dirs.push(PathBuf::from("/usr/local/bin"));
    }

    for dir in fallback_dirs {
        for name in bin_names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Checks standard OS locations for the Aside desktop browser binary/bundle.
fn find_aside_desktop_app() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let mut candidates = vec![PathBuf::from(
            "C:\\Program Files\\Aside\\Application\\Aside.exe",
        )];
        if let Ok(pf) = std::env::var("ProgramFiles") {
            candidates.push(PathBuf::from(pf).join("Aside\\Application\\Aside.exe"));
        }
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            candidates.push(PathBuf::from(local).join("Aside\\Application\\Aside.exe"));
        }
        candidates.into_iter().find(|p| p.is_file())
    }
    #[cfg(target_os = "macos")]
    {
        let mut candidates = vec![PathBuf::from("/Applications/Aside.app")];
        if let Some(home) = dirs::home_dir() {
            candidates.push(home.join("Applications/Aside.app"));
        }
        candidates.into_iter().find(|p| p.exists())
    }
    #[cfg(target_os = "linux")]
    {
        let candidates = [
            PathBuf::from("/usr/bin/aside-browser"),
            PathBuf::from("/opt/Aside/aside"),
        ];
        candidates.into_iter().find(|p| p.is_file())
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

/// Runs `aside guide` (falling back to `aside --help`) with a short timeout and
/// caches the trimmed output per CLI path for this process.
fn cached_aside_guide(cli_path: &Path) -> Option<String> {
    type CachedGuide = (PathBuf, Option<String>);
    static CACHE: OnceLock<Mutex<Option<CachedGuide>>> = OnceLock::new();
    let lock = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = lock.lock()
        && let Some((cached_path, cached_text)) = guard.as_ref()
        && cached_path == cli_path
    {
        return cached_text.clone();
    }

    let result = run_short_command(cli_path, &["guide"])
        .or_else(|| run_short_command(cli_path, &["--help"]))
        .map(|s| truncate_output(s.trim(), MAX_GUIDE_CHARS));

    if let Ok(mut guard) = lock.lock() {
        *guard = Some((cli_path.to_path_buf(), result.clone()));
    }
    result
}

fn run_short_command(bin: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for key in STRIPPED_CHILD_ENV_VARS {
        cmd.env_remove(key);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd.spawn().ok()?;
    let deadline = Instant::now() + GUIDE_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let out = child.wait_with_output().ok()?;
                let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
                return (!text.is_empty()).then_some(text);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// Renders the focused `<on_demand_context topic="aside">` block.
pub fn render_aside_context(probe: &AsideProbe, shell_available: bool) -> String {
    let cli_line = match &probe.cli_path {
        Some(p) => format!("installed at {}", p.display()),
        None => "not found on PATH or standard install locations".to_string(),
    };
    let app_line = match &probe.desktop_app_path {
        Some(p) => format!("installed at {}", p.display()),
        None => "not detected in standard OS locations".to_string(),
    };
    let mcp_line = probe
        .mcp_status
        .as_deref()
        .unwrap_or("not configured in mcp.json");

    let mut out = String::new();
    out.push_str("<on_demand_context topic=\"aside\">\n");
    out.push_str("Pulled on demand because the user mentioned Aside.\n\n");

    out.push_str("Verified local Aside status:\n");
    out.push_str(&format!("- Aside CLI (`aside`): {cli_line}\n"));
    out.push_str(&format!("- Aside desktop browser: {app_line}\n"));
    out.push_str(&format!("- Aside MCP server: {mcp_line}\n\n"));

    out.push_str("What Aside is & how to use it (docs.aside.com / `aside guide`):\n");
    out.push_str("- Aside is an AI-native desktop browser with a CLI (`aside`) and stdio MCP server (`aside mcp`) for driving signed-in browser sessions.\n");
    out.push_str("- Primary command: `aside exec [options] \"<prompt>\"` (shorthand: `aside \"<prompt>\"`) delegates a browser task to Aside's browser agent in the user's signed-in profile. Common options: `--json`, `--timeout <duration>` (e.g. `5m`), `--account <id>`, `--profile <id>`, `--host <host>`, `--incognito`. Prefix read-only lookups with `READ-ONLY:` so forms/messages are not submitted.\n");
    out.push_str("- Other core commands: `aside repl [options] \"<js>\"` (deterministic Playwright-style JS on the active page), `aside session list|inspect|resume|stop|steer|queue`, `aside memory search \"<query>\" [--json]`, `aside host list|profiles|use|status`, `aside account list`, `aside status`, `aside mcp`, and `aside guide` / `aside exec --help` (for exact flags of the installed build).\n\n");

    if let Some(ref guide) = probe.live_guide {
        out.push_str("Live `aside guide` output from this machine:\n");
        out.push_str(guide);
        out.push_str("\n\n");
    }

    out.push_str("Execution rules for Aside:\n");
    if probe.cli_path.is_some() && shell_available {
        let invoke = probe
            .cli_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "aside".to_string());
        out.push_str(&format!(
            "- Prefer `aside exec` (via `bash`, e.g. `& \"{invoke}\" exec \"<task>\"` on Windows or `\"{invoke}\" exec \"<task>\"` on Unix) when the user asks to open Aside or perform a browser task in Aside — do NOT just launch the raw browser executable directly unless the user explicitly asks for a plain launch without `aside exec`.\n"
        ));
        out.push_str("- Run `aside guide` or `aside exec --help` if you need to confirm a flag on this build, and set an adequate `timeout_s` on `bash` (and `--timeout` on `aside exec`) for multi-step browser tasks.\n");
    } else if probe.cli_path.is_none() {
        out.push_str("- The `aside` CLI binary is NOT currently installed/found on PATH. Do NOT guess `https://aside.com` and do NOT silently launch the raw Aside browser executable as a substitute for `aside exec`.\n");
        out.push_str("- Tell the user clearly that the `aside` CLI was not found (mentioning whether the Aside desktop browser was detected above) and how to install/enable it: open Aside → **Settings → Developers** → Install CLI (or on macOS/Linux: `curl -fsSL https://releases.aside.com/install.sh | bash`), then restart or ensure `aside` is on `PATH`.\n");
    } else {
        out.push_str("- `bash` is not exposed in this session (Agent Harness is off), so you cannot run `aside exec` locally; tell the user to enable Agent Harness or run the `aside exec` command themselves.\n");
    }
    out.push_str("</on_demand_context>");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mentions_aside_matches_tool_mentions_and_skips_english_idioms() {
        assert!(mentions_aside("hey, open up aside"));
        assert!(mentions_aside("open up aside browser and open youtube"));
        assert!(mentions_aside("run aside exec to check github"));
        assert!(mentions_aside("Use Aside for this"));
        assert!(mentions_aside("aside?"));

        assert!(!mentions_aside("aside from that, looks good"));
        assert!(!mentions_aside("set aside 10 minutes for review"));
        assert!(!mentions_aside("putting aside the performance issue"));
        assert!(!mentions_aside("all jokes aside, let's ship it"));
        assert!(!mentions_aside("just a quick aside about rust"));
        assert!(!mentions_aside("help me refactor this function"));
        assert!(!mentions_aside("let's check the roadside map"));
    }

    #[test]
    fn build_on_demand_context_returns_none_when_not_mentioned() {
        let mcp = McpStatusSnapshot::empty(PathBuf::from("/tmp/utter/mcp.json"));
        assert!(build_on_demand_context(&["refactor main.rs"], true, &mcp).is_none());
        assert!(build_on_demand_context(&["aside from that, fix tests"], true, &mcp).is_none());
    }

    #[test]
    fn render_aside_context_with_cli_installed_prefers_aside_exec() {
        let probe = AsideProbe {
            cli_path: Some(PathBuf::from("/usr/local/bin/aside")),
            desktop_app_path: Some(PathBuf::from("/Applications/Aside.app")),
            mcp_status: None,
            live_guide: Some("Usage: aside exec [options] <prompt>".to_string()),
        };
        let rendered = render_aside_context(&probe, true);
        assert!(rendered.contains("<on_demand_context topic=\"aside\">"));
        assert!(rendered.contains("installed at /usr/local/bin/aside"));
        assert!(rendered.contains("Prefer `aside exec`"));
        assert!(rendered.contains("Live `aside guide` output from this machine:"));
        assert!(rendered.contains("Usage: aside exec [options] <prompt>"));
    }

    #[test]
    fn render_aside_context_without_cli_does_not_silently_open_raw_browser() {
        let probe = AsideProbe {
            cli_path: None,
            desktop_app_path: Some(PathBuf::from(
                "C:\\Program Files\\Aside\\Application\\Aside.exe",
            )),
            mcp_status: None,
            live_guide: None,
        };
        let rendered = render_aside_context(&probe, true);
        assert!(rendered.contains("not found on PATH or standard install locations"));
        assert!(rendered.contains("Settings → Developers"));
        assert!(rendered.contains("do NOT silently launch the raw Aside browser executable"));
    }

    #[test]
    fn load_workspace_project_context_prefers_agents_over_claude_and_includes_rules() {
        let base = std::env::temp_dir().join(format!(
            "utter-project-ctx-test-{}",
            crate::harness::test_unique_id()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let canonical = dunce::canonicalize(&base).unwrap();
        std::fs::write(
            canonical.join("AGENTS.md"),
            "# Agents\nFollow workspace rules.",
        )
        .unwrap();
        std::fs::write(canonical.join("CLAUDE.md"), "# Claude\nShould be skipped.").unwrap();
        std::fs::write(canonical.join("RULES.md"), "Always run cargo test.").unwrap();

        let rendered = load_workspace_project_context(std::slice::from_ref(&canonical))
            .expect("project context");
        assert!(rendered.contains("<project_context>"));
        assert!(rendered.contains("Follow workspace rules."));
        assert!(!rendered.contains("Should be skipped."));
        assert!(rendered.contains("Always run cargo test."));
        assert!(rendered.contains("(sticky-rules)"));

        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn forced_skills_inject_body_into_context_even_without_harness_or_mention() {
        let base = std::env::temp_dir().join(format!(
            "utter-forced-skill-test-{}",
            crate::harness::test_unique_id()
        ));
        let skill_dir = base.join("docs/SKILLS/voxtral");
        std::fs::create_dir_all(&skill_dir).unwrap();
        let skill_file = skill_dir.join("SKILL.md");
        std::fs::write(
            &skill_file,
            "---\nname: mistral-text-to-speech\ndescription: Prepare speech text\n---\n# Voxtral\nUse [pause] tags.",
        )
        .unwrap();

        let skill = crate::harness::skills_discovery::DiscoveredSkill {
            name: "mistral-text-to-speech".into(),
            description: "Prepare speech text".into(),
            source: "workspace".into(),
            path: skill_file,
        };
        let mcp = McpStatusSnapshot::empty(base.join("mcp.json"));
        let rendered = build_turn_dynamic_context(
            &["Read this paragraph aloud"],
            false,
            false,
            false,
            &[],
            &mcp,
            &[skill],
        )
        .expect("forced skill context");
        assert!(rendered.contains("<on_demand_context topic=\"skill:mistral-text-to-speech\""));
        assert!(rendered.contains("Use [pause] tags."));

        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn split_turn_context_keeps_static_system_prefix_stable_and_deduplicates_topics() {
        let base = std::env::temp_dir().join(format!(
            "utter-split-ctx-test-{}",
            crate::harness::test_unique_id()
        ));
        let skill_dir = base.join(".utter/skills/deploy");
        std::fs::create_dir_all(&skill_dir).unwrap();
        let canonical = dunce::canonicalize(&base).unwrap();
        std::fs::write(canonical.join("AGENTS.md"), "# Rules\nKeep prefix stable.").unwrap();
        let skill_file = canonical.join(".utter/skills/deploy/SKILL.md");
        std::fs::write(
            &skill_file,
            "---\nname: deploy-helper\ndescription: Release checklist\n---\n# Deploy\nRun checks first.",
        )
        .unwrap();

        let mcp = McpStatusSnapshot::empty(canonical.join("mcp.json"));
        let forced = vec![crate::harness::skills_discovery::DiscoveredSkill {
            name: "deploy-helper".into(),
            description: "Release checklist".into(),
            source: "workspace".into(),
            path: skill_file,
        }];

        // Turn 1: forced skill lands ONLY in `turn_on_demand_context`, not in `static_session_context`.
        let turn1 = build_split_turn_context(
            &["Ship release"],
            true,
            true,
            true,
            std::slice::from_ref(&canonical),
            &mcp,
            &forced,
            true,
            &std::collections::HashSet::new(),
            false,
        );
        let static1 = turn1.static_session_context.expect("static context");
        assert!(static1.contains("<project_context>"));
        assert!(static1.contains("<available_skills>"));
        assert!(!static1.contains("<on_demand_context"));
        let dyn1 = turn1.turn_on_demand_context.expect("dynamic context");
        assert!(dyn1.contains("<on_demand_context topic=\"skill:deploy-helper\""));
        assert!(dyn1.contains("Run checks first."));

        // Tool-loop continuation (`compute_turn_on_demand: false`) keeps exact static prefix and emits no extra dynamic block.
        let round2 = build_split_turn_context(
            &["Ship release"],
            true,
            true,
            true,
            std::slice::from_ref(&canonical),
            &mcp,
            &[],
            false,
            &std::collections::HashSet::new(),
            false,
        );
        assert_eq!(
            round2.static_session_context.as_deref(),
            Some(static1.as_str())
        );
        assert!(round2.turn_on_demand_context.is_none());

        // Turn 2 mentioning the same skill deduplicates via `extract_injected_topics` and keeps `static_session_context` byte-identical.
        let (skills, aside) = extract_injected_topics(&dyn1);
        assert_eq!(skills, vec!["deploy-helper".to_string()]);
        assert!(!aside);
        let already: std::collections::HashSet<String> = skills.into_iter().collect();
        let turn2 = build_split_turn_context(
            &["Please run deploy-helper again"],
            true,
            true,
            true,
            std::slice::from_ref(&canonical),
            &mcp,
            &[],
            true,
            &already,
            aside,
        );
        assert_eq!(
            turn2.static_session_context.as_deref(),
            Some(static1.as_str())
        );
        assert!(turn2.turn_on_demand_context.is_none());

        let _ = std::fs::remove_dir_all(base);
    }
}
