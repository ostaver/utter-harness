//! Shell tool: runs PowerShell commands with a hard timeout, output capture,
//! workspace-pinned working directory, and a stop-safe wait loop.

use crate::harness::executor::truncate_output;
use crate::harness::permission::verify_existing_path_within_roots;
use crate::harness::registry::PermLevel;
use crate::harness::registry::{Tool, ToolContext, ToolResult};
use serde_json::Value;

const MAX_OUTPUT_CHARS: usize = 24_000;
const MAX_TIMEOUT_SECS: u64 = 300;
/// Hard byte cap per stdout/stderr pipe reader to prevent OOM on noisy commands.
const MAX_PIPE_BYTES: usize = 2 * 1024 * 1024;
/// How long `join_pipe` waits for a pipe reader before giving up. Bounds the
/// hang when a descendant inherited the pipe write-ends and never closes them.
const PIPE_JOIN_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

fn err(msg: &str) -> anyhow::Error {
    anyhow::anyhow!("{msg}")
}

struct PipeBuffer {
    buf: Vec<u8>,
    capped: bool,
    done: bool,
}

type PipeHandle = std::sync::Arc<(std::sync::Mutex<PipeBuffer>, std::sync::Condvar)>;

/// Drains a child pipe in a background thread into a shared bounded `Vec<u8>`
/// so the child never deadlocks on full OS pipe buffers AND partial output is
/// preserved even if a lingering descendant forces `join_pipe` to time out.
fn spawn_pipe_reader<R: std::io::Read + Send + 'static>(mut reader: R) -> PipeHandle {
    let shared = std::sync::Arc::new((
        std::sync::Mutex::new(PipeBuffer {
            buf: Vec::new(),
            capped: false,
            done: false,
        }),
        std::sync::Condvar::new(),
    ));
    let worker = shared.clone();
    std::thread::spawn(move || {
        let mut chunk = [0u8; 16 * 1024];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let (lock, _) = &*worker;
                    let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                    if state.buf.len() < MAX_PIPE_BYTES {
                        let take = (MAX_PIPE_BYTES - state.buf.len()).min(n);
                        state.buf.extend_from_slice(&chunk[..take]);
                        if take < n {
                            state.capped = true;
                        }
                    } else {
                        state.capped = true;
                    }
                }
            }
        }
        let (lock, cv) = &*worker;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        state.done = true;
        cv.notify_all();
    });
    shared
}

#[cfg(windows)]
mod win_job {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    type Handle = isize;
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: i32 = 9;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;

    #[repr(C)]
    #[derive(Default)]
    struct JobObjectBasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct JobObjectExtendedLimitInformation {
        basic_limit_information: JobObjectBasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(security_attributes: *const c_void, name: *const u16) -> Handle;
        fn SetInformationJobObject(
            job: Handle,
            info_class: i32,
            info: *const c_void,
            info_len: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
        fn TerminateJobObject(job: Handle, exit_code: u32) -> i32;
        fn CloseHandle(object: Handle) -> i32;
    }

    /// Ensures the spawned child and all of its descendants terminate if Utter exits
    /// or when explicitly cancelled/timed out.
    pub struct JobGuard {
        handle: Handle,
    }

    impl JobGuard {
        pub fn attach(child: &std::process::Child) -> Option<Self> {
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job == 0 {
                    return None;
                }
                let guard = Self { handle: job };
                let mut info = JobObjectExtendedLimitInformation::default();
                info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    job,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                    (&raw const info).cast::<c_void>(),
                    std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
                );
                if ok == 0 {
                    return None;
                }
                let assigned = AssignProcessToJobObject(job, child.as_raw_handle() as Handle);
                if assigned == 0 {
                    return None;
                }
                Some(guard)
            }
        }

        pub fn terminate(&self) {
            unsafe {
                let _ = TerminateJobObject(self.handle, 1);
            }
        }
    }

    impl Drop for JobGuard {
        fn drop(&mut self) {
            if self.handle != 0 {
                unsafe {
                    let _ = CloseHandle(self.handle);
                }
            }
        }
    }
}

fn kill_process_tree(
    child: &mut std::process::Child,
    #[cfg(windows)] job: Option<&win_job::JobGuard>,
    #[cfg(not(windows))] _job: Option<&()>,
) {
    #[cfg(windows)]
    if let Some(guard) = job {
        guard.terminate();
        let _ = child.wait();
        return;
    }
    let pid = child.id();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    #[cfg(not(windows))]
    {
        // The child leads its own process group (see `build_command`), so
        // killing the group takes down its descendants too. Best effort.
        unsafe {
            let _ = libc::killpg(pid as i32, libc::SIGKILL);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Collects a pipe reader's output with a bounded wait, preserving any bytes
/// already captured even if a lingering descendant keeps the write-end open.
fn join_pipe(handle: Option<PipeHandle>, cancel: Option<&std::sync::atomic::AtomicBool>) -> String {
    let Some(shared) = handle else {
        return String::new();
    };
    let (lock, cv) = &*shared;
    let deadline = std::time::Instant::now() + PIPE_JOIN_GRACE;
    let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut timed_out = false;
    while !state.done {
        if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) {
            break;
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            timed_out = true;
            break;
        }
        let step = (deadline - now).min(std::time::Duration::from_millis(50));
        let (next, _) = cv
            .wait_timeout(state, step)
            .unwrap_or_else(|e| e.into_inner());
        state = next;
    }
    let mut text = String::from_utf8_lossy(&state.buf).into_owned();
    if state.capped {
        text.push_str("\n… [output capped at 2 MB] …\n");
    }
    if timed_out && !state.done {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str("… [timed out waiting for output streams] …\n");
    }
    text
}

pub struct BashTool;

#[derive(Debug, Clone)]
pub(crate) struct ShellRunOutcome {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
    pub cancelled: bool,
    pub timed_out: bool,
    pub wait_error: Option<String>,
}

/// Parses an inline `!!` terminal command from composer input.
/// Returns `Some(trimmed_command)` (which may be empty if the user typed only `!!`).
pub(crate) fn parse_terminal_bang(input: &str) -> Option<&str> {
    input.trim().strip_prefix("!!").map(str::trim)
}

/// Short display name for the OS shell used by `!!` terminal commands.
/// Uses the lowest-overhead built-in shell per OS (Windows PowerShell 5.1 with
/// `-NoProfile` on Windows, POSIX `/bin/sh` on Unix), spawned on demand so idle
/// memory stays at 0 bytes.
pub(crate) fn terminal_shell_name() -> &'static str {
    #[cfg(windows)]
    {
        "PowerShell"
    }
    #[cfg(not(windows))]
    {
        "sh"
    }
}

/// Detects a standalone `cd` (or PowerShell `Set-Location`) with no chaining,
/// piping, redirection, or variable expansion so `!! cd <dir>` can update the
/// chat's per-session working directory without keeping a persistent shell alive.
pub(crate) fn parse_pure_cd(command: &str) -> Option<&str> {
    let trimmed = command.trim();
    if trimmed.is_empty()
        || trimmed.bytes().any(|b| {
            matches!(
                b,
                b';' | b'|' | b'&' | b'\n' | b'\r' | b'>' | b'<' | b'`' | b'$' | b'(' | b')'
            )
        })
    {
        return None;
    }
    let (head, rest) = match trimmed.find(char::is_whitespace) {
        Some(idx) => (&trimmed[..idx], trimmed[idx..].trim()),
        None => (trimmed, ""),
    };
    let is_cd = if cfg!(windows) {
        head.eq_ignore_ascii_case("cd") || head.eq_ignore_ascii_case("set-location")
    } else {
        head == "cd"
    };
    if !is_cd {
        return None;
    }
    // Let shell flags (e.g. `cd -`, `cd -L foo`, `Set-Location -Path foo`) run
    // directly in the OS shell rather than guessing flag semantics.
    if rest.starts_with('-') {
        return None;
    }
    let unquoted = if (rest.starts_with('"') && rest.ends_with('"') && rest.len() >= 2)
        || (rest.starts_with('\'') && rest.ends_with('\'') && rest.len() >= 2)
    {
        &rest[1..rest.len() - 1]
    } else {
        rest
    };
    Some(unquoted)
}

/// Resolves a pure `cd` target relative to `current_cwd` (supporting `~` and bare `cd`).
pub(crate) fn resolve_cd_target(
    current_cwd: &std::path::Path,
    arg: &str,
) -> Result<std::path::PathBuf, String> {
    let raw = if arg.is_empty() || arg == "~" {
        dirs::home_dir().ok_or_else(|| "home directory is unavailable".to_string())?
    } else if let Some(rest) = arg.strip_prefix("~/").or_else(|| arg.strip_prefix("~\\")) {
        dirs::home_dir()
            .ok_or_else(|| "home directory is unavailable".to_string())?
            .join(rest)
    } else {
        let p = std::path::Path::new(arg);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            current_cwd.join(p)
        }
    };
    let canonical = dunce::canonicalize(&raw)
        .map_err(|e| format!("cannot access directory `{}`: {e}", raw.display()))?;
    if !canonical.is_dir() {
        return Err(format!("not a directory: {}", canonical.display()));
    }
    Ok(canonical)
}

fn run_shell_process(
    command: &str,
    cwd: &std::path::Path,
    timeout_s: u64,
    deadline: std::time::Instant,
    cancel: &std::sync::atomic::AtomicBool,
) -> anyhow::Result<ShellRunOutcome> {
    let mut child = isolated_command(command)
        .current_dir(cwd)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .stdin(std::process::Stdio::null())
        .spawn()
        .map_err(|e| err(&format!("failed to spawn: {e}")))?;

    #[cfg(windows)]
    let job = win_job::JobGuard::attach(&child);
    #[cfg(not(windows))]
    let job: Option<()> = None;

    // Drain stdout and stderr concurrently to avoid pipe-buffer deadlocks.
    let stdout_handle = child.stdout.take().map(spawn_pipe_reader);
    let stderr_handle = child.stderr.take().map(spawn_pipe_reader);

    let effective_deadline =
        (std::time::Instant::now() + std::time::Duration::from_secs(timeout_s)).min(deadline);

    // Poll try_wait so cancel + deadline stay responsive.
    loop {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            kill_process_tree(&mut child, job.as_ref());
            let stdout = join_pipe(stdout_handle, None);
            let stderr = join_pipe(stderr_handle, None);
            return Ok(ShellRunOutcome {
                stdout,
                stderr,
                exit_code: None,
                cancelled: true,
                timed_out: false,
                wait_error: None,
            });
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                // The child exited, but a descendant (Unix `sleep 300 &`,
                // Windows `Start-Process` child) may still hold the pipe
                // write-ends inherited from it. On Windows, terminate the
                // job BEFORE joining pipes so descendants die, handles
                // close, and join_pipe cannot block forever — the same
                // end-state the JobGuard drop would otherwise produce.
                #[cfg(windows)]
                if let Some(guard) = job.as_ref() {
                    guard.terminate();
                } else {
                    use std::os::windows::process::CommandExt;
                    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                    let _ = std::process::Command::new("taskkill")
                        .args(["/F", "/T", "/PID", &child.id().to_string()])
                        .creation_flags(CREATE_NO_WINDOW)
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .status();
                }
                #[cfg(not(windows))]
                {
                    // The shell has exited but its process group may still
                    // contain background descendants holding the pipes.
                    // Kill that group before joining, just as the Windows
                    // Job Object path does; ESRCH is harmless.
                    unsafe {
                        let _ = libc::killpg(child.id() as i32, libc::SIGKILL);
                    }
                }
                let stdout = join_pipe(stdout_handle, Some(cancel));
                let stderr = join_pipe(stderr_handle, Some(cancel));
                return Ok(ShellRunOutcome {
                    stdout,
                    stderr,
                    exit_code: Some(status.code().unwrap_or(-1)),
                    cancelled: false,
                    timed_out: false,
                    wait_error: None,
                });
            }
            Ok(None) => {
                if std::time::Instant::now() >= effective_deadline {
                    kill_process_tree(&mut child, job.as_ref());
                    let stdout = join_pipe(stdout_handle, Some(cancel));
                    let stderr = join_pipe(stderr_handle, Some(cancel));
                    return Ok(ShellRunOutcome {
                        stdout,
                        stderr,
                        exit_code: None,
                        cancelled: false,
                        timed_out: true,
                        wait_error: None,
                    });
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(e) => {
                kill_process_tree(&mut child, job.as_ref());
                return Ok(ShellRunOutcome {
                    stdout: String::new(),
                    stderr: String::new(),
                    exit_code: None,
                    cancelled: false,
                    timed_out: false,
                    wait_error: Some(e.to_string()),
                });
            }
        }
    }
}

fn combine_streams(stdout: &str, stderr: &str) -> String {
    let mut out = String::new();
    if !stdout.trim().is_empty() {
        out.push_str(stdout.trim_end());
        out.push('\n');
    }
    if !stderr.trim().is_empty() {
        out.push_str("[stderr]\n");
        out.push_str(stderr.trim_end());
        out.push('\n');
    }
    out
}

/// Executes a user-initiated `!!` terminal command on demand using the OS's
/// lightweight built-in shell (Windows PowerShell on Windows, `/bin/sh` on Unix).
/// Strips Utter's sensitive provider/search env vars, bounds output, and kills
/// the entire process tree on exit, timeout, or cancellation.
pub(crate) fn run_terminal_command(
    command: &str,
    cwd: &std::path::Path,
    timeout_s: u64,
    cancel: &std::sync::atomic::AtomicBool,
) -> ToolResult {
    let command = command.trim();
    if command.is_empty() {
        return ToolResult::err("empty command");
    }
    if !cwd.is_dir() {
        return ToolResult::err(format!(
            "working directory does not exist or is not a directory: {}",
            cwd.display()
        ))
        .with_summary("invalid cwd".to_string());
    }
    let timeout = timeout_s.clamp(1, MAX_TIMEOUT_SECS);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout);
    let outcome = match run_shell_process(command, cwd, timeout, deadline, cancel) {
        Ok(outcome) => outcome,
        Err(e) => {
            return ToolResult::err(e.to_string()).with_summary("spawn failed".to_string());
        }
    };
    if let Some(wait_err) = outcome.wait_error {
        return ToolResult::err(format!("wait failed: {wait_err}"))
            .with_summary("wait failed".to_string());
    }
    if outcome.cancelled {
        let partial = combine_streams(&outcome.stdout, &outcome.stderr);
        let content = if partial.trim().is_empty() {
            "Command cancelled by user.".to_string()
        } else {
            format!(
                "{}\n[cancelled by user]",
                truncate_output(partial.trim_end(), MAX_OUTPUT_CHARS / 2)
            )
        };
        return ToolResult::err(content).with_summary("cancelled".to_string());
    }
    if outcome.timed_out {
        let partial = combine_streams(&outcome.stdout, &outcome.stderr);
        let content = if partial.trim().is_empty() {
            format!("Command timed out after {timeout}s.")
        } else {
            format!(
                "{}\n[timed out after {timeout}s]",
                truncate_output(partial.trim_end(), MAX_OUTPUT_CHARS / 2)
            )
        };
        return ToolResult::err(content).with_summary("timed out".to_string());
    }
    let code = outcome.exit_code.unwrap_or(-1);
    let combined = combine_streams(&outcome.stdout, &outcome.stderr);
    let body = if combined.trim().is_empty() {
        String::new()
    } else {
        truncate_output(combined.trim_end(), MAX_OUTPUT_CHARS)
    };
    let summary = format!("exit {code}");
    if code != 0 {
        ToolResult::err(body)
            .with_summary(summary)
            .with_exit_code(code)
    } else {
        ToolResult::ok(body)
            .with_summary(summary)
            .with_exit_code(code)
    }
}

impl Tool for BashTool {
    fn name(&self) -> &'static str {
        "bash"
    }

    fn description(&self) -> &'static str {
        "Run a shell command (PowerShell on Windows, sh on Unix) in the workspace. Returns combined stdout/stderr with the exit code. Commands run non-interactively with a timeout (default 30s, max 300s)."
    }

    fn perm(&self) -> PermLevel {
        PermLevel::Exec
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "command": { "type": "string", "description": "The command line to run" },
                "description": { "type": "string", "description": "Optional short human-readable summary of what this command does (e.g. 'check git status and recent commits')" },
                "cwd": { "type": "string", "description": "Working directory (default: workspace root; must be inside the workspace)" },
                "timeout_s": { "type": "integer", "description": "Timeout in seconds (default 30, max 300)" }
            },
            "required": ["command"]
        })
    }

    fn execute(&self, args: &Value, ctx: &ToolContext) -> anyhow::Result<ToolResult> {
        let command = args
            .get("command")
            .and_then(|v| v.as_str())
            .ok_or_else(|| err("missing command"))?
            .trim()
            .to_string();
        if command.is_empty() {
            return Ok(ToolResult::err("empty command"));
        }
        let timeout = args
            .get("timeout_s")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(ctx.shell_timeout.as_secs())
            .clamp(1, MAX_TIMEOUT_SECS);
        let cwd = match args.get("cwd").and_then(|v| v.as_str()) {
            Some(c) if !c.trim().is_empty() => std::path::PathBuf::from(c.trim()),
            _ => ctx
                .roots
                .first()
                .cloned()
                .ok_or_else(|| err("no workspace root configured"))?,
        };
        let cwd = match verify_existing_path_within_roots(&cwd, &ctx.roots) {
            Ok(cwd) => cwd,
            Err(error) => {
                return Ok(ToolResult::err(format!(
                    "refusing working directory {}: {error}",
                    cwd.display()
                )));
            }
        };
        if !cwd.is_dir() {
            return Ok(ToolResult::err(format!(
                "working directory does not exist or is not a directory: {}",
                cwd.display()
            )));
        }

        let outcome = run_shell_process(&command, &cwd, timeout, ctx.deadline, &ctx.cancel)?;
        if let Some(wait_err) = outcome.wait_error {
            return Ok(ToolResult::err(format!("wait failed: {wait_err}")));
        }
        if outcome.cancelled {
            let mut partial = outcome.stdout;
            if !outcome.stderr.trim().is_empty() {
                if !partial.is_empty() && !partial.ends_with('\n') {
                    partial.push('\n');
                }
                partial.push_str("[stderr]\n");
                partial.push_str(outcome.stderr.trim_end());
            }
            let content = format!(
                "command `{command}` cancelled by user.\nPartial output:\n{}",
                truncate_output(&partial, MAX_OUTPUT_CHARS / 2)
            );
            return Ok(ToolResult::err(content).with_summary("cancelled".to_string()));
        }
        if outcome.timed_out {
            let mut partial = outcome.stdout;
            if !outcome.stderr.trim().is_empty() {
                if !partial.is_empty() && !partial.ends_with('\n') {
                    partial.push('\n');
                }
                partial.push_str("[stderr]\n");
                partial.push_str(outcome.stderr.trim_end());
            }
            let reason = "timed out";
            let content = format!(
                "command `{command}` {reason} after {}s.\nPartial output:\n{}",
                timeout,
                truncate_output(&partial, MAX_OUTPUT_CHARS / 2)
            );
            return Ok(ToolResult::err(content).with_summary(reason.to_string()));
        }
        let code = outcome.exit_code.unwrap_or(-1);
        Ok(format_result(
            &command,
            code,
            &outcome.stdout,
            &outcome.stderr,
        ))
    }
}

fn format_result(command: &str, code: i32, stdout: &str, stderr: &str) -> ToolResult {
    let mut out = combine_streams(stdout, stderr);
    if out.trim().is_empty() {
        out = "(no output)\n".to_string();
    }
    let body = truncate_output(&out, MAX_OUTPUT_CHARS);
    let summary = format!("exit {code}");
    if code != 0 {
        ToolResult::err(format!("$ {command}\nexit code: {code}\n{body}"))
            .with_summary(summary)
            .with_exit_code(code)
    } else {
        ToolResult::ok(format!("$ {command}\nexit code: {code}\n{body}"))
            .with_summary(summary)
            .with_exit_code(code)
    }
}

/// Resolves the system PowerShell by absolute path so a planted PATH shim
/// cannot run instead of the real shell. Falls back to `powershell` (PATH
/// lookup) when `%SystemRoot%` is unset or the file is missing.
#[cfg(windows)]
fn powershell_path() -> &'static str {
    static CACHE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let cached = CACHE.get_or_init(|| {
        if let Some(root) = std::env::var_os("SystemRoot")
            && !root.is_empty()
        {
            let candidate = std::path::PathBuf::from(&root)
                .join("System32")
                .join("WindowsPowerShell")
                .join("v1.0")
                .join("powershell.exe");
            if candidate.is_file() {
                return candidate.to_string_lossy().into_owned();
            }
        }
        "powershell".to_string()
    });
    cached.as_str()
}

/// Prefers `/bin/sh` over a PATH lookup so a planted `sh` shim cannot run.
#[cfg(not(windows))]
fn unix_shell_path() -> &'static str {
    if std::path::Path::new("/bin/sh").exists() {
        "/bin/sh"
    } else {
        "sh"
    }
}

/// Environment variables stripped from spawned child processes (shell commands
/// and stdio MCP servers) so Utter provider/search credentials never leak.
pub(crate) const STRIPPED_CHILD_ENV_VARS: &[&str] = &[
    "API_KEY",
    "ABL_API_KEY",
    "SUBQ_API_KEY",
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "TAVILY_API_KEY",
    "BRAVE_API_KEY",
    "EXA_API_KEY",
    "PERPLEXITY_API_KEY",
    "KAGI_API_KEY",
    "JINA_API_KEY",
    "FIRECRAWL_API_KEY",
    "OLLAMA_API_KEY",
    "UTTER_ENV_FILE",
];

/// Verified shell executable description for the current OS runtime.
pub(crate) fn current_shell_description() -> String {
    #[cfg(windows)]
    {
        format!("Windows PowerShell ({})", powershell_path())
    }
    #[cfg(not(windows))]
    {
        unix_shell_path().to_string()
    }
}

/// Appends standard macOS developer tool directories that are absent when a
/// `.app` bundle launches from Finder/Spotlight (`/usr/bin:/bin:/usr/sbin:/sbin`),
/// preserving existing entries and never prepending ahead of system directories.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn augment_macos_path(
    current: Option<&std::ffi::OsStr>,
    home: Option<&std::path::Path>,
    dir_exists: impl Fn(&std::path::Path) -> bool,
) -> Option<std::ffi::OsString> {
    let mut entries: Vec<std::path::PathBuf> = current
        .map(std::env::split_paths)
        .into_iter()
        .flatten()
        .filter(|p| !p.as_os_str().is_empty())
        .collect();
    let initial_len = entries.len();

    let mut candidates = vec![
        std::path::PathBuf::from("/opt/homebrew/bin"),
        std::path::PathBuf::from("/opt/homebrew/sbin"),
        std::path::PathBuf::from("/usr/local/bin"),
    ];
    if let Some(home) = home {
        candidates.push(home.join(".cargo").join("bin"));
        candidates.push(home.join(".local").join("bin"));
    }
    for dir in candidates {
        if dir_exists(&dir) && !entries.iter().any(|existing| existing == &dir) {
            entries.push(dir);
        }
    }
    if entries.len() == initial_len {
        return None;
    }
    std::env::join_paths(entries).ok()
}

fn isolated_command(command: &str) -> std::process::Command {
    let mut child = build_command(command);
    for key in STRIPPED_CHILD_ENV_VARS {
        child.env_remove(key);
    }
    #[cfg(target_os = "macos")]
    if let Some(augmented) = augment_macos_path(
        std::env::var_os("PATH").as_deref(),
        dirs::home_dir().as_deref(),
        |p| p.is_dir(),
    ) {
        child.env("PATH", augmented);
    }
    child
}

#[cfg(windows)]
fn build_command(command: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // Propagate exact native exit codes (e.g. cargo 101, git 128) instead of
    // letting PowerShell collapse every nonzero native exit code into 1.
    let utf8_cmd = format!(
        "$OutputEncoding = [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)\n$global:LASTEXITCODE = 0\n{command}\nif ($LASTEXITCODE -is [int] -and $LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }}"
    );
    let mut c = std::process::Command::new(powershell_path());
    c.creation_flags(CREATE_NO_WINDOW);
    c.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        &utf8_cmd,
    ]);
    c
}

#[cfg(not(windows))]
fn build_command(command: &str) -> std::process::Command {
    use std::os::unix::process::CommandExt;
    let mut c = std::process::Command::new(unix_shell_path());
    // The child leads its own process group so kill_process_tree can kill
    // the whole tree (descendants included) via killpg without ever
    // signaling this process's group.
    c.process_group(0);
    c.args(["-c", command]);
    c
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    fn ctx_for(root: &std::path::Path) -> ToolContext {
        ToolContext {
            roots: vec![dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())],
            cancel: std::sync::Arc::new(AtomicBool::new(false)),
            deadline: std::time::Instant::now() + Duration::from_secs(60),
            shell_timeout: Duration::from_secs(30),
            web: Default::default(),
        }
    }

    #[test]
    fn runs_echo_and_reports_exit_code() {
        let dir = std::env::temp_dir().join(format!(
            "utter-shell-{}-{}",
            std::process::id(),
            crate::harness::test_unique_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = ctx_for(&dir);
        let script = if cfg!(windows) {
            "Write-Output 'utter-ok'"
        } else {
            "echo utter-ok"
        };
        let res = BashTool.execute(&json!({"command": script}), &ctx).unwrap();
        assert!(!res.is_error, "content: {}", res.content);
        assert!(res.content.contains("utter-ok"));
        assert!(res.summary.as_deref().unwrap().contains("exit 0"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failing_command_is_error_result() {
        let dir = std::env::temp_dir().join(format!(
            "utter-shell-f-{}-{}",
            std::process::id(),
            crate::harness::test_unique_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = ctx_for(&dir);
        let res = BashTool
            .execute(&json!({"command": "exit 3"}), &ctx)
            .unwrap();
        assert!(res.is_error);
        assert!(res.content.contains("exit"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn timeout_kills_runaway_command() {
        let dir = std::env::temp_dir().join(format!(
            "utter-shell-t-{}-{}",
            std::process::id(),
            crate::harness::test_unique_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = ctx_for(&dir);
        let sleep = if cfg!(windows) {
            "Start-Sleep -Seconds 60"
        } else {
            "sleep 60"
        };
        let res = BashTool
            .execute(&json!({"command": sleep, "timeout_s": 1}), &ctx)
            .unwrap();
        assert!(res.is_error);
        assert!(res.content.contains("timed out"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pipe_reader_sends_content_and_cap_note() {
        let rx = spawn_pipe_reader(std::io::Cursor::new(b"utter-pipe".to_vec()));
        let text = join_pipe(Some(rx), None);
        assert!(text.contains("utter-pipe"), "content: {text}");

        let big = vec![b'x'; MAX_PIPE_BYTES + 1024];
        let rx2 = spawn_pipe_reader(std::io::Cursor::new(big));
        let text2 = join_pipe(Some(rx2), None);
        assert!(text2.contains("output capped at 2 MB"), "content: {text2}");
    }

    #[test]
    fn join_pipe_is_bounded_when_stream_never_closes() {
        // A reader thread that never delivers (a descendant holds the pipe
        // write-end open) must not block join_pipe forever, AND must preserve
        // any bytes already buffered before timeout.
        let shared = std::sync::Arc::new((
            std::sync::Mutex::new(PipeBuffer {
                buf: b"partial-before-hang".to_vec(),
                capped: false,
                done: false,
            }),
            std::sync::Condvar::new(),
        ));
        let start = std::time::Instant::now();
        let text = join_pipe(Some(shared), None);
        assert!(
            text.contains("partial-before-hang"),
            "missing partial output: {text}"
        );
        assert!(
            text.contains("timed out waiting for output streams"),
            "content: {text}"
        );
        assert!(
            start.elapsed() < std::time::Duration::from_secs(30),
            "join_pipe blocked for {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn lingering_descendant_does_not_deadlock_execute() {
        // The child exits immediately but backgrounds a long-running
        // descendant that inherits the stdout pipe (Start-Process
        // -NoNewWindow on Windows, `&` on Unix). execute() must return.
        let dir = std::env::temp_dir().join(format!(
            "utter-shell-d-{}-{}",
            std::process::id(),
            crate::harness::test_unique_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = ctx_for(&dir);
        let script = if cfg!(windows) {
            "Start-Process -FilePath \"$PSHOME\\powershell.exe\" -ArgumentList '-NoProfile','-Command','Start-Sleep -Seconds 20' -NoNewWindow; Write-Output utter-done"
        } else {
            "sleep 20 & echo utter-done"
        };
        let start = std::time::Instant::now();
        let res = BashTool
            .execute(&json!({"command": script, "timeout_s": 10}), &ctx)
            .unwrap();
        let elapsed = start.elapsed();
        if cfg!(windows) {
            // The job is terminated before joining pipes, so the descendant
            // dies, the handles close, and the child's output arrives fast
            // (instead of blocking on the pipe until the descendant exits).
            assert!(
                elapsed < std::time::Duration::from_secs(10),
                "execute blocked for {elapsed:?}"
            );
            assert!(
                res.content.contains("utter-done"),
                "missing child output: {}",
                res.content
            );
        } else {
            // The process group is killed after the shell exits, so background
            // descendants cannot hold the pipes open or survive the tool call.
            assert!(
                elapsed < std::time::Duration::from_secs(10),
                "execute blocked for {elapsed:?}"
            );
            assert!(
                res.content.contains("utter-done"),
                "missing child output: {}",
                res.content
            );
            assert!(
                !res.content.contains("timed out waiting for output streams"),
                "unexpected bounded-join note: {}",
                res.content
            );
        }
        assert!(
            res.content.contains("exit code: 0"),
            "content: {}",
            res.content
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn shell_rejects_symlinked_cwd_outside_the_root() {
        let base = std::env::temp_dir().join(format!("utter-shell-link-{}", uuid::Uuid::new_v4()));
        let root = base.join("root");
        let outside = base.join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(outside.join("sub")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        let ctx = ctx_for(&root);
        let result = BashTool
            .execute(
                &json!({"command": "echo should-not-run", "cwd": root.join("link").to_string_lossy()}),
                &ctx,
            )
            .unwrap();
        assert!(result.is_error);
        assert!(!result.content.contains("should-not-run\nexit"));
        let parent_link = BashTool
            .execute(
                &json!({"command": "echo should-not-run", "cwd": root.join("link/sub").to_string_lossy()}),
                &ctx,
            )
            .unwrap();
        assert!(parent_link.is_error);
        let _ = std::fs::remove_dir_all(&base);
    }
}

#[cfg(test)]
#[test]
fn shell_excludes_provider_keys() {
    let child = isolated_command("echo ok");
    for key in ["API_KEY", "ABL_API_KEY", "SUBQ_API_KEY"] {
        assert!(
            child
                .get_envs()
                .any(|(name, value)| name == key && value.is_none())
        );
    }
}

#[cfg(test)]
#[test]
fn augment_macos_path_appends_missing_existing_dirs_without_reordering() {
    let home = std::path::Path::new("/Users/tester");
    let current = std::env::join_paths([
        std::path::Path::new("/usr/bin"),
        std::path::Path::new("/bin"),
        std::path::Path::new("/usr/local/bin"),
    ])
    .unwrap();
    let updated = augment_macos_path(Some(current.as_os_str()), Some(home), |p| {
        matches!(p.to_str(), Some("/opt/homebrew/bin" | "/usr/local/bin"))
            || p == home.join(".cargo").join("bin")
    })
    .expect("missing existing directories should be appended");

    let parts: Vec<std::path::PathBuf> = std::env::split_paths(&updated).collect();
    assert_eq!(parts[0], std::path::PathBuf::from("/usr/bin"));
    assert_eq!(parts[1], std::path::PathBuf::from("/bin"));
    assert_eq!(parts[2], std::path::PathBuf::from("/usr/local/bin"));
    assert_eq!(parts[3], std::path::PathBuf::from("/opt/homebrew/bin"));
    assert_eq!(parts[4], home.join(".cargo").join("bin"));
    assert_eq!(parts.len(), 5);

    // No-op when every existing directory is already present.
    assert!(
        augment_macos_path(Some(updated.as_os_str()), Some(home), |p| {
            matches!(p.to_str(), Some("/opt/homebrew/bin" | "/usr/local/bin"))
                || p == home.join(".cargo").join("bin")
        })
        .is_none()
    );
}

#[cfg(test)]
#[test]
fn parse_terminal_bang_and_pure_cd_cover_edge_cases() {
    assert_eq!(parse_terminal_bang("!! ls -la"), Some("ls -la"));
    assert_eq!(parse_terminal_bang("  !!git status  "), Some("git status"));
    assert_eq!(parse_terminal_bang("!!"), Some(""));
    assert_eq!(parse_terminal_bang("!!   "), Some(""));
    assert_eq!(parse_terminal_bang("! single bang"), None);
    assert_eq!(parse_terminal_bang("hello !! world"), None);

    assert_eq!(parse_pure_cd("cd"), Some(""));
    assert_eq!(parse_pure_cd("cd .."), Some(".."));
    assert_eq!(parse_pure_cd("cd \"my folder\""), Some("my folder"));
    assert_eq!(parse_pure_cd("cd 'sub/dir'"), Some("sub/dir"));
    assert_eq!(parse_pure_cd("cd -"), None);
    assert_eq!(parse_pure_cd("cd foo; ls"), None);
    assert_eq!(parse_pure_cd("cd foo && ls"), None);
    assert_eq!(parse_pure_cd("cd $HOME"), None);
    assert_eq!(parse_pure_cd("echo cd foo"), None);
    if cfg!(windows) {
        assert_eq!(parse_pure_cd("Set-Location src"), Some("src"));
        assert_eq!(parse_pure_cd("CD .."), Some(".."));
    }
}

#[cfg(test)]
#[test]
fn resolve_cd_target_and_run_terminal_command_work() {
    let dir = std::env::temp_dir().join(format!(
        "utter-term-test-{}-{}",
        std::process::id(),
        crate::harness::test_unique_id()
    ));
    let sub = dir.join("sub");
    std::fs::create_dir_all(&sub).unwrap();

    let resolved = resolve_cd_target(&dir, "sub").expect("resolve sub");
    assert_eq!(resolved, dunce::canonicalize(&sub).unwrap());
    let back = resolve_cd_target(&resolved, "..").expect("resolve parent");
    assert_eq!(back, dunce::canonicalize(&dir).unwrap());
    assert!(resolve_cd_target(&dir, "does-not-exist-xyz").is_err());

    let cancel = std::sync::atomic::AtomicBool::new(false);
    let ok_cmd = if cfg!(windows) {
        "Write-Output 'hello-term'"
    } else {
        "echo hello-term"
    };
    let ok = run_terminal_command(ok_cmd, &dir, 15, &cancel);
    assert!(!ok.is_error, "unexpected error: {}", ok.content);
    assert_eq!(ok.summary.as_deref(), Some("exit 0"));
    assert_eq!(ok.exit_code, Some(0));
    assert!(ok.content.contains("hello-term"));

    let fail = run_terminal_command("exit 7", &dir, 15, &cancel);
    assert!(fail.is_error);
    assert_eq!(fail.summary.as_deref(), Some("exit 7"));
    assert_eq!(fail.exit_code, Some(7));

    let pre_cancelled = std::sync::atomic::AtomicBool::new(true);
    let cancelled = run_terminal_command(ok_cmd, &dir, 15, &pre_cancelled);
    assert!(cancelled.is_error);
    assert_eq!(cancelled.summary.as_deref(), Some("cancelled"));

    let missing = run_terminal_command(ok_cmd, &dir.join("missing-dir"), 15, &cancel);
    assert!(missing.is_error);
    assert_eq!(missing.summary.as_deref(), Some("invalid cwd"));

    let _ = std::fs::remove_dir_all(&dir);
}
