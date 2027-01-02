//! Harness permission & trust engine.
//!
//! The engine is deliberately self-contained (no GPUI, no models) so it can be
//! unit-tested in isolation and serialized into `Settings`.
//!
//! Precedence: path/root escapes and matching `Deny` rules win, followed by
//! guarded shell commands (`Ask`) when YOLO auto-approval is off, then the
//! most specific matching rule. Auto-approval allows otherwise unmatched calls.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effect {
    Allow,
    Deny,
    Ask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// Lives only for the current app session (kept in memory).
    Session,
    /// Persisted in `Settings.permission_rules`.
    Always,
}

/// A user-defined permission rule: `tool` + glob `pattern` -> `effect`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    pub tool: String,
    pub pattern: String,
    pub effect: Effect,
    /// Only exact session grants carry a canonical shell directory.
    #[serde(skip)]
    shell_dir: Option<PathBuf>,
}

impl Rule {
    pub fn new(tool: &str, pattern: &str, effect: Effect) -> Self {
        Self {
            tool: tool.to_string(),
            pattern: pattern.to_string(),
            effect,
            shell_dir: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny,
    Ask,
}

/// Path-resolution outcome for tools that take a path argument.
#[derive(Debug, Clone, PartialEq)]
pub enum PathResolution {
    /// Resolved, canonical path inside a trusted root.
    Inside(PathBuf),
    /// Escaped every root (or no roots configured for a relative path).
    Escaped,
    /// The argument is missing/malformed.
    Invalid,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct PermissionEngine {
    /// Canonicalized trusted folders.
    roots: Vec<PathBuf>,
    /// Every input root string as provided (in order), including roots that
    /// failed to canonicalize — so a transient error (unmounted drive) never
    /// causes the configured folder to be dropped from persisted settings.
    raw_roots: Vec<String>,
    /// Persisted rules (from Settings).
    persistent: Vec<Rule>,
    /// Session-scoped rules granted via the approval modal.
    session: Vec<Rule>,
    auto_approve: bool,
}

/// Linear-time glob-style matcher where `*` spans any characters (including
/// separators) and everything else matches literally. No exponential backtracking.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < t.len() {
        if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Commands that always require an explicit approval, regardless of grants.
/// Matched against the quote-normalized, wrapper-stripped command prefix.
const DESTRUCTIVE_COMMAND_PATTERNS: &[&str] = &[
    "rm",
    "rm *",
    "del",
    "del *",
    "del/*",
    "rmdir",
    "rmdir *",
    "rmdir/*",
    "rd",
    "rd *",
    "rd/*",
    "ri *",
    "erase *",
    "format *",
    "diskpart*",
    "shutdown*",
    "reg add*",
    "reg delete*",
    "remove-item*",
    "git push --force*",
    "git push -f",
    "git push -f *",
    "git reset --hard*",
    "git clean*",
    "taskkill*",
    "stop-process*",
    "kill *",
    "spps",
    "spps *",
    "sps *",
    "pkill*",
    "killall*",
    "clear-recyclebin*",
    "clear-content*",
    "clc *",
    "set-content*",
    "sc *",
    "out-file*",
    "remove-itemproperty*",
    "rp *",
    "new-item*",
    "ni *",
    "format-volume*",
    "cipher /w*",
    "icacls *",
    "vssadmin*",
    "bcdedit*",
    "*::delete(*",
    "cmd /c*",
    "cmd /k*",
    "powershell*",
    "pwsh*",
    "eval",
    "eval *",
    "iex",
    "iex *",
];

/// Command wrappers that can prefix a destructive command to hide it from
/// prefix matching (`sudo rm`, `xargs rm`, `timeout 5 rm`, …).
const KNOWN_WRAPPER_TOKENS: &[&str] = &[
    "sudo", "nice", "nohup", "xargs", "env", "timeout", "stdbuf", "watch", "command", "exec",
    "time", "doas", "ionice", "setsid",
];

/// Normalizes a shell token for program-name matching: collapses it to the
/// final path segment (`C:\Windows\System32\cmd.exe` -> `cmd.exe`) and strips
/// one `.exe`/`.com` suffix (`cmd.exe` -> `cmd`). Without this, path-qualified
/// or suffixed invocations (`%SystemRoot%\System32\cmd.exe /c del x`,
/// `bash.exe -c 'rm -rf /'`) evade the destructive-command guard entirely.
fn normalize_token_name(token: &str) -> &str {
    let base = token.rsplit(['/', '\\']).next().unwrap_or(token);
    base.strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".com"))
        .unwrap_or(base)
}

/// Strips leading backslashes and quote characters from a single shell token:
/// `'rm'`, `"rm"`, `\rm`, and the quote fragments of multi-token quoted
/// strings (`"rm` from `sh -c "rm -rf …"`) all reduce to `rm` for matching.
fn strip_token_escapes(token: &str) -> &str {
    let mut t = token.trim_start_matches('\\');
    if t.len() >= 2 {
        let bytes = t.as_bytes();
        let first = bytes[0];
        if (first == b'\'' || first == b'"') && bytes[t.len() - 1] == first {
            return &t[1..t.len() - 1];
        }
    }
    // Unmatched quotes (a quoted span continuing past this token): strip just
    // the fragment so `"rm` matches `rm`. The span itself is excluded from
    // combo scanning via `quoted_mask`.
    t = t.trim_start_matches(['\'', '"']);
    t.trim_end_matches(['\'', '"'])
}

/// Raw whitespace tokens of `command` (before any stripping).
fn raw_tokens(command: &str) -> Vec<&str> {
    command.split_whitespace().collect()
}

/// Marks tokens that sit inside a quoted span: an unmatched leading quote
/// opens a span that continues until the token carrying the closing quote.
/// Combo scanning skips these so `git commit -m "fix find -exec rm usage"`
/// is not treated as a destructive `find` invocation. (Residual, accepted
/// overreach in the fail-safe direction: an unquoted `echo git stash clear`
/// still prompts; `grant()` simply won't persist it.)
fn quoted_mask(tokens: &[&str]) -> Vec<bool> {
    let mut mask = vec![false; tokens.len()];
    let mut in_quote: Option<u8> = None;
    for (i, t) in tokens.iter().enumerate() {
        let b = t.as_bytes();
        match in_quote {
            None => {
                if let Some(&first) = b.first()
                    && (first == b'"' || first == b'\'')
                    && (t.len() == 1 || b[t.len() - 1] != first)
                {
                    in_quote = Some(first);
                    mask[i] = true;
                }
            }
            Some(q) => {
                mask[i] = true;
                if b.last() == Some(&q) {
                    in_quote = None;
                }
            }
        }
    }
    mask
}

/// Lowercased, escape-stripped token list.
fn command_tokens(raw: &[&str]) -> Vec<String> {
    raw.iter()
        .map(|t| strip_token_escapes(t).to_ascii_lowercase())
        .collect()
}

/// True for tokens that belong to a wrapper itself (flags, `NAME=VALUE`
/// pairs, numeric or duration arguments) rather than the wrapped command
/// (`nice -n 5 rm`, `env FOO=1 rm`, `timeout 5s rm`, `timeout 0.5 rm`,
/// `timeout 1.5h rm`, `timeout 500ms rm`).
fn is_wrapper_argument(token: &str) -> bool {
    if token.starts_with('-') || token.contains('=') {
        return true;
    }
    // Strip a trailing unit (up to 3 ASCII letters: s, ms, h...) and accept
    // the remainder when it is an integer or a fractional number.
    let unit_len = token
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_alphabetic())
        .count();
    if unit_len == token.len() || unit_len > 3 {
        return false; // pure word or implausible unit: not a wrapper argument
    }
    let body = &token[..token.len() - unit_len];
    !body.is_empty() && body.parse::<f64>().is_ok()
}

/// Wrapper flags that take the NEXT token as their value (`sudo -u root rm`,
/// `env -u VAR rm`). Flags with inline values (`-oL`) or no value (`-E`) are
/// deliberately absent so the wrapped command is never swallowed.
const WRAPPER_VALUE_FLAGS: &[&str] = &[
    "-u",
    "--user",
    "-g",
    "--group",
    "-s",
    "--signal",
    "-k",
    "--kill-after",
];

/// Strips known wrapper commands (and their own arguments) from the front of
/// the token list, iteratively, so the wrapped command is prefix-matched.
fn strip_leading_wrappers<'a, 'b>(tokens: &'a [&'b String]) -> &'a [&'b String] {
    let mut rest = tokens;
    while let Some(first) = rest.first() {
        if !KNOWN_WRAPPER_TOKENS.contains(&normalize_token_name(first)) {
            break;
        }
        rest = &rest[1..];
        let mut prev_flag_takes_value = false;
        while let Some(next) = rest.first() {
            if prev_flag_takes_value || is_wrapper_argument(next) {
                prev_flag_takes_value =
                    next.starts_with('-') && WRAPPER_VALUE_FLAGS.contains(&next.as_str());
                rest = &rest[1..];
            } else {
                break;
            }
        }
    }
    rest
}

/// Detects destructive token combinations in the (unquoted) command tokens
/// (`find … -delete`, `git stash clear`, `git checkout -- .`,
/// `copy-item -force`).
fn has_destructive_token_combo(tokens: &[&String]) -> bool {
    let has = |needle: &str| tokens.iter().any(|t| normalize_token_name(t) == needle);
    // Git subcommands must be before the `--` pathspec separator. Otherwise
    // `git log --oneline -- clean` looks like a destructive `git clean`.
    let has_command = |needle: &str| {
        tokens
            .iter()
            .take_while(|t| t.as_str() != "--")
            .any(|t| normalize_token_name(t) == needle)
    };
    let dot_pathspec = tokens.iter().any(|t| {
        let value = t.as_str();
        value == "."
            || value == ".."
            || value.starts_with("./")
            || value.starts_with("../")
            || value.starts_with(".\\")
            || value.starts_with("..\\")
            || (value.contains('.') && value.chars().all(|c| matches!(c, '.' | '/' | '\\')))
    });
    // PowerShell copy/move/new with -force (or unambiguous prefix like -fo / -f)
    // clobbers existing/readonly targets.
    let has_force_flag = tokens.iter().any(|t| {
        let s = t.as_str();
        s == "-f" || (s.starts_with("-f") && "-force".starts_with(s))
    });
    if has_force_flag
        && tokens.iter().any(|t| {
            matches!(
                normalize_token_name(t),
                "copy-item" | "cpi" | "move-item" | "mi" | "mv" | "new-item" | "ni"
            )
        })
    {
        return true;
    }
    // `git checkout --` / `git restore --` (including dot pathspecs)
    // discard local worktree changes. Global options such as `-C <dir>` may
    // appear between `git` and the subcommand.
    if has_command("git")
        && (has_command("checkout") || has_command("restore"))
        && (has("--") || has("--.") || dot_pathspec)
    {
        return true;
    }
    if has_command("git") && has_command("reset") && has_command("--hard") {
        return true;
    }
    if has_command("git") && has_command("clean") {
        return true;
    }
    if has_command("git")
        && has_command("push")
        && (has_command("-f")
            || tokens
                .iter()
                .take_while(|t| t.as_str() != "--")
                .any(|t| t.starts_with("--force")))
    {
        return true;
    }
    // `git stash clear` / `git stash drop` throw away stashed work.
    if has_command("git") && has_command("stash") && (has_command("clear") || has_command("drop")) {
        return true;
    }
    // `find … -delete` / `find … -exec rm` remove matched files anywhere in the tree.
    let find_exec = tokens.iter().any(|t| {
        matches!(
            normalize_token_name(t),
            "-exec" | "-execdir" | "-ok" | "-okdir"
        )
    });
    has("find") && (has("-delete") || (find_exec && has("rm")))
}

/// Returns true if a shell command uses chaining, pipes, subexpressions,
/// redirections, backtick escaping, or dynamic eval (must always prompt).
fn has_shell_metacharacters(command: &str) -> bool {
    if command.contains('\n')
        || command.contains('\r')
        || command.contains(';')
        || command.contains('|')
        || command.contains('&')
        || command.contains('`')
        || command.contains("$(")
        || command.contains("@(")
        || command.contains('>')
        || command.contains('<')
    {
        return true;
    }
    let lower = command.to_ascii_lowercase();
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    // `-e`/`-enc`/`-ec` are common harmless flags elsewhere (e.g.
    // `pip install -e .`); they only signal base64-encoded PowerShell when a
    // powershell/pwsh token is also present in the command.
    let has_shell_token = tokens.iter().any(|t| {
        let name = normalize_token_name(strip_token_escapes(t));
        matches!(name, "powershell" | "pwsh")
    });
    tokens.iter().any(|t| {
        let stripped = strip_token_escapes(t);
        let name = normalize_token_name(stripped);
        matches!(
            name,
            "iex"
                | "invoke-expression"
                | "invoke-command"
                | "icm"
                | "start-job"
                | "-encodedcommand"
                | "eval"
                | "powershell"
                | "pwsh"
                | "cmd"
        ) || (has_shell_token && matches!(stripped, "-e" | "-enc" | "-ec"))
    })
}

fn is_destructive_command(command: &str) -> bool {
    if has_shell_metacharacters(command) {
        return true;
    }
    // Quote-aware tokenization: tokens inside a quoted span are excluded from
    // combo/pattern matching so string arguments (`git commit -m "fix find
    // -exec rm usage"`) cannot trigger false positives, while quote fragments
    // are stripped so `sh -c "rm -rf …"`-style wrapped commands still match.
    let raw = raw_tokens(command);
    let mask = quoted_mask(&raw);
    let tokens = command_tokens(&raw);
    let unquoted: Vec<&String> = tokens
        .iter()
        .zip(&mask)
        .filter(|(_, m)| !**m)
        .map(|(t, _)| t)
        .collect();
    // Script blocks are executable only when their braces are outside a
    // quoted data argument. This keeps `git commit -m "add { foo }"`,
    // `curl -d '{"a":1}'`, and `find . -exec ls {} +` benign while catching
    // both `{ ... }` and attached `.{...}`.
    let is_single_quoted_token = |raw_tok: &str| {
        raw_tok.len() >= 2
            && ((raw_tok.starts_with('\'') && raw_tok.ends_with('\''))
                || (raw_tok.starts_with('"') && raw_tok.ends_with('"')))
    };
    if raw.iter().zip(&mask).zip(&tokens).any(|((r, m), t)| {
        !*m && !is_single_quoted_token(r)
            && t.as_str() != "{}"
            && (t.contains('{') || t.contains('}'))
    }) {
        return true;
    }
    // Nested shells may place options between the executable and `-c`, or
    // cluster short flags (`bash -ci`, `sh -cx`).
    if unquoted.iter().enumerate().any(|(i, token)| {
        matches!(
            normalize_token_name(token),
            "sh" | "bash" | "dash" | "zsh" | "ksh" | "fish"
        ) && unquoted[i + 1..].iter().any(|flag| {
            flag.len() >= 2
                && flag.starts_with('-')
                && !flag.starts_with("--")
                && flag[1..].contains('c')
        })
    }) {
        return true;
    }
    if has_destructive_token_combo(&unquoted) {
        return true;
    }
    // Wrapper-stripped prefix match so `sudo rm`, `xargs rm`, `timeout 0.5 rm`,
    // or `sudo -u root rm` cannot hide behind a benign-looking first token.
    // Only the program token is name-normalized (basename + `.exe`/`.com`
    // stripped) so `C:\Windows\System32\cmd.exe /c del x` prefixes as
    // `cmd /c del x` — arguments keep their raw text (patterns like
    // `cipher /w*` match flag spellings).
    let stripped_wrapped = strip_leading_wrappers(&unquoted);
    let mut collapsed_tokens: Vec<&str> = Vec::with_capacity(stripped_wrapped.len());
    for (i, s) in stripped_wrapped.iter().enumerate() {
        if i == 0 {
            collapsed_tokens.push(normalize_token_name(s));
        } else {
            collapsed_tokens.push(s.as_str());
        }
    }
    let collapsed = collapsed_tokens.join(" ");
    DESTRUCTIVE_COMMAND_PATTERNS
        .iter()
        .any(|p| glob_match(p, &collapsed))
}

/// Returns true if `path` is a symlink or (on Windows) a name-surrogate NTFS
/// reparse point (symlink, directory junction, mount point). Non-surrogate
/// reparse points such as OneDrive Files On-Demand, CompactOS/WOF, or ProjFS
/// are treated as regular entries rather than links.
pub fn is_reparse_or_symlink(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    is_reparse_or_symlink_meta(path, &meta)
}

/// Same check as [`is_reparse_or_symlink`] when `symlink_metadata` was already
/// fetched by the caller.
pub(crate) fn is_reparse_or_symlink_meta(path: &Path, meta: &std::fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return windows_reparse_is_name_surrogate(path);
        }
    }
    #[cfg(not(windows))]
    let _ = path;
    false
}

#[cfg(windows)]
fn windows_reparse_is_name_surrogate(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;

    // Bit 29 of an NTFS reparse tag indicates a name surrogate
    // (`IsReparseTagNameSurrogate`): symlinks (0xA000000C), mount points /
    // junctions (0xA0000003), etc. OneDrive (0x9000001A) and CompactOS/WOF
    // (0x80000017) have bit 29 clear.
    const IS_NAME_SURROGATE_BIT: u32 = 0x2000_0000;
    const INVALID_HANDLE_VALUE: isize = -1;

    #[repr(C)]
    struct Win32FindDataW {
        file_attributes: u32,
        creation_time: [u32; 2],
        last_access_time: [u32; 2],
        last_write_time: [u32; 2],
        file_size_high: u32,
        file_size_low: u32,
        reserved0: u32,
        reserved1: u32,
        file_name: [u16; 260],
        alternate_file_name: [u16; 14],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn FindFirstFileW(file_name: *const u16, find_data: *mut Win32FindDataW) -> isize;
        fn FindClose(handle: isize) -> i32;
    }

    // Strip trailing separators except on a drive root (`C:\`).
    let mut raw = path.as_os_str().encode_wide().collect::<Vec<u16>>();
    while raw.len() > 3 && matches!(raw.last(), Some(0x5c | 0x2f)) {
        raw.pop();
    }
    raw.push(0);

    let mut data: Win32FindDataW = unsafe { std::mem::zeroed() };
    let handle = unsafe { FindFirstFileW(raw.as_ptr(), &mut data) };
    if handle == INVALID_HANDLE_VALUE {
        // Fail closed when the tag cannot be inspected.
        return true;
    }
    unsafe {
        let _ = FindClose(handle);
    }
    (data.reserved0 & IS_NAME_SURROGATE_BIT) != 0
}

/// Strips Windows `\\?\` verbatim prefix and normalizes separators for comparison.
fn normalize_for_compare(path: &Path) -> String {
    let s = path.to_string_lossy();
    let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s);
    let norm = stripped.replace('\\', "/");
    let trimmed = norm.trim_end_matches('/');
    if cfg!(windows) {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_string()
    }
}

pub(crate) fn path_within_root(candidate: &Path, root: &Path) -> bool {
    let c = normalize_for_compare(candidate);
    let r = normalize_for_compare(root);
    if c == r {
        return true;
    }
    if let Some(rest) = c.strip_prefix(&r) {
        rest.starts_with('/')
    } else {
        false
    }
}

/// Re-resolve an existing file/directory and every existing ancestor on the
/// blocking worker immediately before I/O. The returned path is the canonical
/// path to open/spawn. A parent swapped to a link outside the trusted roots
/// therefore fails even when the final component itself is not a link.
pub(crate) fn verify_existing_path_within_roots(
    path: &Path,
    roots: &[PathBuf],
) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(!path.as_os_str().is_empty(), "empty path");
    anyhow::ensure!(
        !is_reparse_or_symlink(path),
        "refusing to use a symlink/reparse point: {}",
        path.display()
    );
    let canonical = dunce::canonicalize(path)
        .map_err(|e| anyhow::anyhow!("cannot resolve {}: {e}", path.display()))?;
    // ToolContext roots are the authoritative canonical roots captured at
    // approval time. Re-canonicalizing them here would let a root-swap make
    // the attacker’s destination look trusted.
    anyhow::ensure!(
        roots.iter().any(|root| path_within_root(&canonical, root)),
        "path escapes trusted roots: {}",
        path.display()
    );

    // Check ancestors independently, stopping at the trusted root (or above
    // it). This catches a changed parent even if the final canonical path was
    // cached by the caller, and avoids rejecting platform temp-root links
    // above the actual trusted directory.
    for ancestor in path.ancestors() {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        let resolved = dunce::canonicalize(ancestor).map_err(|error| {
            anyhow::anyhow!("cannot revalidate parent {}: {error}", ancestor.display())
        })?;
        if roots.iter().any(|root| path_within_root(&resolved, root)) {
            if roots
                .iter()
                .any(|root| normalize_for_compare(&resolved) == normalize_for_compare(root))
            {
                break;
            }
            continue;
        }
        // Once above every trusted root there are no more relevant ancestors.
        if roots.iter().any(|root| path_within_root(root, &resolved)) {
            break;
        }
        anyhow::bail!("parent escapes trusted roots: {}", ancestor.display());
    }
    Ok(canonical)
}

/// Lexically resolves `.` and `..` without touching the filesystem.
/// Returns `None` if `..` tries to climb past root.
fn lexical_normalize(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    Some(out)
}

/// Validates a user/model-supplied path string for dangerous Windows/NTFS quirks.
fn has_dangerous_path_quirks(raw: &str) -> bool {
    use std::path::Component;
    if raw.contains('\0') {
        return true;
    }
    let p = Path::new(raw);
    let mut saw_prefix = false;
    let mut saw_root = false;
    for comp in p.components() {
        match comp {
            Component::Prefix(_) => saw_prefix = true,
            Component::RootDir => saw_root = true,
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                // Reject NTFS Alternate Data Streams (`file.txt:stream`).
                // A bare `:` is a legal filename character on Unix, so only
                // treat it as dangerous on Windows.
                if cfg!(windows) && s.contains(':') {
                    return true;
                }
                // Reject trailing dots or spaces (Win32 silently strips them).
                if cfg!(windows) && (s.ends_with('.') || s.ends_with(' ')) {
                    return true;
                }
                // Reject reserved DOS device names (CON, NUL, PRN, AUX,
                // COM1..9, LPT1..9). Legal on non-Windows filesystems
                // (e.g. `aux.rs`), so only gate on Windows.
                if cfg!(windows) && crate::harness::executor::is_windows_reserved_name(&s) {
                    return true;
                }
            }
            _ => {}
        }
    }
    // Reject Windows drive-relative paths like `C:foo` (Prefix without RootDir).
    saw_prefix && !saw_root
}

/// Best-effort canonicalization that works for paths that do not exist yet:
/// lexically normalizes `..` first, canonicalizes the deepest existing ancestor
/// (checking for dangling/unreadable symlinks), then re-attaches the rest.
pub fn soft_canonicalize(path: &Path) -> Option<PathBuf> {
    let normalized = lexical_normalize(path)?;
    if let Ok(c) = dunce::canonicalize(&normalized) {
        return Some(c);
    }
    // If symlink_metadata succeeds while canonicalize failed, it is a dangling or
    // unreadable symlink/reparse point — reject rather than treating as inside.
    if std::fs::symlink_metadata(&normalized).is_ok() {
        return None;
    }
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = normalized;
    loop {
        if let Ok(c) = dunce::canonicalize(&cur) {
            let mut out = c;
            for name in suffix.iter().rev() {
                out.push(name);
            }
            return Some(out);
        }
        if std::fs::symlink_metadata(&cur).is_ok() {
            return None;
        }
        let name = cur.file_name()?;
        suffix.push(name.to_os_string());
        let parent = cur.parent()?;
        if parent.as_os_str().is_empty() || parent == cur {
            return None;
        }
        cur = parent.to_path_buf();
    }
}

fn tool_has_optional_root_path(tool: &str) -> bool {
    matches!(tool, "list_dir" | "glob" | "grep")
}

/// Shell and MCP tool names stay case-exact on every platform.
fn normalize_match_string(s: &str, tool: &str) -> String {
    if tool == "bash" || crate::harness::mcp::is_mcp_tool(tool) {
        return s.to_owned();
    }
    if crate::harness::web::is_web_tool(tool) {
        return s.to_ascii_lowercase();
    }
    if cfg!(windows) {
        // On Windows paths are case-insensitive and `\` is a separator.
        s.replace('\\', "/").to_ascii_lowercase()
    } else {
        // On Unix, `\` is a legal filename character: keep rules and targets
        // byte-exact so `dir/file` and `dir\file` stay distinct.
        s.to_string()
    }
}

impl PermissionEngine {
    pub fn new(roots: Vec<PathBuf>, persistent_rules: Vec<Rule>) -> Self {
        let raw_roots = roots
            .iter()
            .map(|r| r.to_string_lossy().into_owned())
            .collect();
        let roots = roots
            .iter()
            .filter_map(|r| dunce::canonicalize(r).ok())
            .collect();
        Self {
            roots,
            raw_roots,
            persistent: persistent_rules,
            ..Self::default()
        }
    }

    /// The picker stored a canonical directory, not an alias to follow on each
    /// turn. If it disappears or now resolves elsewhere, authorize no workspace.
    pub(crate) fn for_project(&self, root: &str) -> Self {
        let path = Path::new(root);
        let roots = dunce::canonicalize(path)
            .ok()
            .filter(|canonical| canonical == path && canonical.is_dir())
            .into_iter()
            .collect();
        Self {
            roots,
            raw_roots: vec![root.to_owned()],
            persistent: self.persistent.clone(),
            session: self.session.clone(),
            auto_approve: self.auto_approve,
        }
    }

    pub(crate) fn for_chat(
        &self,
        project: Option<&str>,
        auto_approve: bool,
    ) -> std::borrow::Cow<'_, Self> {
        let mut engine = match project {
            Some(root) => std::borrow::Cow::Owned(self.for_project(root)),
            None => std::borrow::Cow::Borrowed(self),
        };
        if auto_approve != self.auto_approve {
            engine.to_mut().set_auto_approve(auto_approve);
        }
        engine
    }

    pub fn set_auto_approve(&mut self, auto_approve: bool) {
        self.auto_approve = auto_approve;
    }

    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// Every configured root string exactly as provided (lossy), in order —
    /// including roots that currently fail to canonicalize. The UI persists
    /// this list so unmounted/transient roots are not silently deleted.
    pub fn raw_roots(&self) -> &[String] {
        &self.raw_roots
    }

    pub fn add_root(&mut self, path: PathBuf) {
        let raw = path.to_string_lossy().into_owned();
        // Dedupe raw entries so the same folder added twice is not listed and
        // persisted twice.
        if !self.raw_roots.iter().any(|r| r == &raw) {
            self.raw_roots.push(raw);
        }
        if let Ok(c) = dunce::canonicalize(&path)
            && !self.roots.contains(&c)
        {
            self.roots.push(c);
        }
    }

    pub fn remove_root(&mut self, path: &Path) {
        let target_norm = dunce::canonicalize(path)
            .map(|c| normalize_for_compare(&c))
            .unwrap_or_else(|_| normalize_for_compare(path));
        // Also drop the matching raw string so an unmounted root (which has
        // no canonical entry) can still be removed by its configured string.
        let target_raw = normalize_for_compare(path);
        self.raw_roots
            .retain(|r| normalize_for_compare(Path::new(r)) != target_raw);
        // Rebuild the canonical list from the surviving raw entries: when one
        // folder was reachable by several raw strings (junction, `subst`,
        // 8.3 short name), removing one alias must not orphan the others —
        // otherwise Settings would still list them while the engine denied
        // everything until restart. Dedupes aliases resolving to the same
        // canonical path.
        let mut rebuilt: Vec<PathBuf> = Vec::new();
        for r in &self.raw_roots {
            if let Ok(c) = dunce::canonicalize(r)
                && normalize_for_compare(&c) != target_norm
                && !rebuilt.contains(&c)
            {
                rebuilt.push(c);
            }
        }
        self.roots = rebuilt;
    }

    pub fn add_session_rule(&mut self, rule: Rule) {
        if !self.session.contains(&rule) {
            self.session.push(rule);
        }
    }

    pub fn session_rules(&self) -> &[Rule] {
        &self.session
    }

    pub fn persistent_rules(&self) -> &[Rule] {
        &self.persistent
    }

    pub fn remove_persistent_rule(&mut self, index: usize) {
        if index < self.persistent.len() {
            self.persistent.remove(index);
        }
    }

    pub fn clear_session_rules(&mut self) {
        self.session.clear();
    }

    pub fn all_rules(&self) -> impl Iterator<Item = &Rule> {
        self.persistent.iter().chain(self.session.iter())
    }

    /// Resolves a tool path argument: relative paths resolve against the first
    /// trusted root; the result must stay inside one of the roots.
    pub fn resolve_path(&self, raw: &str) -> PathResolution {
        let trimmed = raw.trim();
        // Quirks are checked against the UNTRIMMED input: `trim()` strips the
        // trailing space before the check, so the final-segment trailing-space
        // rejection below could never fire and `foo ` silently resolved as
        // `foo` (the trailing-dot sibling still fired — the asymmetry was
        // accidental). Trimming for emptiness only.
        if trimmed.is_empty() || has_dangerous_path_quirks(raw) {
            return PathResolution::Invalid;
        }
        let candidate = Path::new(trimmed);
        let absolute = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            match self.roots.first() {
                Some(root) => root.join(candidate),
                None => return PathResolution::Escaped,
            }
        };
        let Some(canonical) = soft_canonicalize(&absolute) else {
            return PathResolution::Escaped;
        };
        if self
            .roots
            .iter()
            .any(|root| path_within_root(&canonical, root))
        {
            PathResolution::Inside(canonical)
        } else {
            PathResolution::Escaped
        }
    }

    /// Resolves `path` for a tool, defaulting missing/empty `path` to the first
    /// trusted root for `list_dir`, `glob`, and `grep`.
    fn resolve_tool_path(&self, tool: &str, args: &serde_json::Value) -> Option<PathResolution> {
        if crate::harness::mcp::is_mcp_tool(tool) || tool == "update_plan" {
            return None;
        }
        let raw = args
            .get("path")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty());
        if let Some(raw) = raw {
            Some(self.resolve_path(raw))
        } else if tool_has_optional_root_path(tool) {
            match self.roots.first() {
                Some(root) => Some(PathResolution::Inside(root.clone())),
                None => Some(PathResolution::Escaped),
            }
        } else {
            None
        }
    }

    /// The primary match string for rule patterns: path-like args use their
    /// canonical path; shell uses the raw command; web tools use query/URL.
    fn primary_arg<'a>(
        &self,
        tool: &str,
        args: &'a serde_json::Value,
        canonical: Option<&'a str>,
    ) -> Option<String> {
        if tool == "bash" {
            return args
                .get("command")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
        if tool == "web_search" {
            return args
                .get("query")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
        if tool == "web_fetch" {
            return args
                .get("url")
                .and_then(|v| v.as_str())
                .and_then(crate::harness::web::normalize_web_url);
        }
        if crate::harness::mcp::is_mcp_tool(tool) {
            return Some(tool.to_string());
        }
        if tool == "manage_suggestions" {
            return args.get("pack")?.as_str().map(str::to_owned);
        }
        if tool == "update_plan" {
            return crate::harness::plan::parse_turn_plan(args)
                .ok()
                .map(|_| "plan".to_string());
        }
        if tool == "read_skill" {
            let name = match args.get("name") {
                None | Some(serde_json::Value::Null) => "*".to_string(),
                Some(serde_json::Value::String(s)) if s.trim().is_empty() => "*".to_string(),
                Some(serde_json::Value::String(s)) if !s.contains('\0') => s.trim().to_string(),
                Some(_) => return None,
            };
            return Some(name);
        }
        if let Some(c) = canonical {
            return Some(c.to_string());
        }
        for key in ["path", "cwd"] {
            if let Some(s) = args.get(key).and_then(|v| v.as_str()) {
                return Some(s.to_string());
            }
        }
        None
    }

    fn shell_dir(&self, args: &serde_json::Value) -> Option<PathBuf> {
        let cwd = match args.get("cwd") {
            None => "",
            Some(value) => value.as_str()?,
        };
        if cwd.trim().is_empty() {
            return self.roots.first().cloned();
        }
        match self.resolve_path(cwd) {
            PathResolution::Inside(p) => Some(p),
            _ => None,
        }
    }

    /// Rewrites path-like argument strings (`path`, `cwd`) into their canonical
    /// absolute form inside a trusted root, or normalizes web tool arguments
    /// (`query`/`url`) without requiring trusted folders. Returns `false` when
    /// the target is invalid or escapes the roots (the caller must deny).
    pub fn canonicalize_args(&self, tool: &str, args: &mut serde_json::Value) -> bool {
        if tool == "update_plan" {
            return crate::harness::plan::parse_turn_plan(args).is_ok();
        }
        let mut ok = true;
        if let Some(obj) = args.as_object_mut() {
            if tool == "web_search" {
                let Some(q) = obj
                    .get("query")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                else {
                    return false;
                };
                obj.insert("query".into(), serde_json::Value::String(q));
                return true;
            }
            if tool == "web_fetch" {
                let Some(norm) = obj
                    .get("url")
                    .and_then(|v| v.as_str())
                    .and_then(crate::harness::web::normalize_web_url)
                else {
                    return false;
                };
                obj.insert("url".into(), serde_json::Value::String(norm));
                return true;
            }
            if crate::harness::mcp::is_mcp_tool(tool) {
                return true;
            }
            if tool == "read_skill" {
                match obj.get("name").cloned() {
                    None | Some(serde_json::Value::Null) => {}
                    Some(serde_json::Value::String(s)) if s.trim().is_empty() => {
                        obj.remove("name");
                    }
                    Some(serde_json::Value::String(s)) if !s.contains('\0') => {
                        obj.insert(
                            "name".into(),
                            serde_json::Value::String(s.trim().to_string()),
                        );
                    }
                    Some(_) => return false,
                }
                return true;
            }
            if tool == "bash" {
                if obj.get("cwd").is_some_and(|v| !v.is_string()) {
                    return false;
                }
                if obj
                    .get("cwd")
                    .and_then(|v| v.as_str())
                    .is_none_or(|v| v.trim().is_empty())
                {
                    let Some(root) = self.roots.first() else {
                        return false;
                    };
                    obj.insert(
                        "cwd".into(),
                        serde_json::Value::String(root.to_string_lossy().into_owned()),
                    );
                }
            }
            if tool_has_optional_root_path(tool) {
                if obj
                    .get("path")
                    .is_some_and(|v| !v.is_string() && !v.is_null())
                {
                    return false;
                }
                let empty_or_missing = obj
                    .get("path")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().is_empty())
                    .unwrap_or(true);
                if empty_or_missing {
                    match self.roots.first() {
                        Some(root) => {
                            obj.insert(
                                "path".to_string(),
                                serde_json::Value::String(root.to_string_lossy().into_owned()),
                            );
                        }
                        None => return false,
                    }
                }
            }
            for key in ["path", "cwd"] {
                let Some(raw) = obj.get(key).and_then(|v| v.as_str()).map(|s| s.to_string()) else {
                    continue;
                };
                if key == "cwd" && raw.trim().is_empty() {
                    continue;
                }
                match self.resolve_path(&raw) {
                    PathResolution::Inside(p) => {
                        obj.insert(
                            key.to_string(),
                            serde_json::Value::String(p.to_string_lossy().into_owned()),
                        );
                    }
                    PathResolution::Escaped | PathResolution::Invalid => ok = false,
                }
            }
        }
        ok
    }

    /// Full decision for a tool invocation.
    pub fn decide(&self, tool: &str, args: &serde_json::Value) -> Decision {
        // Path-bearing tools: escapes are hard denials.
        let canonical = match self.resolve_tool_path(tool, args) {
            Some(PathResolution::Inside(p)) => Some(p.to_string_lossy().into_owned()),
            Some(PathResolution::Escaped | PathResolution::Invalid) => return Decision::Deny,
            None => None,
        };
        let cwd = if tool == "bash" {
            let Some(dir) = self.shell_dir(args) else {
                return Decision::Deny;
            };
            Some(dir)
        } else {
            None
        };
        let Some(primary) = self.primary_arg(tool, args, canonical.as_deref()) else {
            return Decision::Deny;
        };

        // Normalize path separators to `/` for path-based tools so cross-platform
        // Deny rules like `*/.env` always match on Windows too.
        let match_target = normalize_match_string(&primary, tool);

        // Rules are evaluated first: any matching Deny rule unconditionally wins
        // over everything, including the destructive-command Ask below. Among
        // Ask/Allow, most specific (longest literal) wins.
        let mut best_non_deny: Option<(&Rule, usize)> = None;
        for rule in self.all_rules() {
            if rule.tool != tool && rule.tool != "*" {
                continue;
            }
            let pat = normalize_match_string(&rule.pattern, tool);
            if rule.shell_dir.is_some() && rule.shell_dir != cwd {
                continue;
            }
            // Keep conservative Windows Deny matching even for case changes.
            let deny_fold = cfg!(windows)
                && tool == "bash"
                && rule.effect == Effect::Deny
                && glob_match(
                    &pat.to_ascii_lowercase(),
                    &match_target.to_ascii_lowercase(),
                );
            if deny_fold || glob_match(&pat, &match_target) {
                if rule.effect == Effect::Deny {
                    return Decision::Deny;
                }
                // Score by non-wildcard literal characters + exact-tool bonus.
                let literal_len = pat.chars().filter(|&c| c != '*').count();
                let score = literal_len * 2 + usize::from(rule.tool == tool);
                match best_non_deny {
                    Some((_, best_score)) if score < best_score => {}
                    Some((br, best_score)) if score == best_score => {
                        if br.effect == Effect::Allow && rule.effect == Effect::Ask {
                            best_non_deny = Some((rule, score));
                        }
                    }
                    _ => best_non_deny = Some((rule, score)),
                }
            }
        }

        // Profile content is outside the workspace. Never inherit workspace auto-approval.
        if tool == "manage_suggestions" {
            return Decision::Ask;
        }

        // In-memory UI checklist with zero disk, network, or shell side effects.
        // Explicit Deny and Ask rules still win; otherwise allow without prompting.
        if tool == "update_plan" {
            return match best_non_deny {
                Some((rule, _)) if rule.effect == Effect::Ask => Decision::Ask,
                _ => Decision::Allow,
            };
        }

        // Guarded shell syntax and destructive commands force one-time approval
        // when YOLO is off, even over Allow rules. YOLO skips this guard, while
        // explicit Ask/Deny rules, trust boundaries and restore consent still win.
        if tool == "bash" && !self.auto_approve && is_destructive_command(&primary) {
            return Decision::Ask;
        }

        match best_non_deny {
            Some((rule, _)) => match rule.effect {
                Effect::Allow => Decision::Allow,
                Effect::Deny => Decision::Deny,
                Effect::Ask => Decision::Ask,
            },
            None if self.auto_approve => Decision::Allow,
            None => Decision::Ask,
        }
    }

    /// True when `args` carries the primary argument required for `tool`.
    pub fn has_required_primary_arg(&self, tool: &str, args: &serde_json::Value) -> bool {
        let canonical = match self.resolve_tool_path(tool, args) {
            Some(PathResolution::Inside(p)) => Some(p.to_string_lossy().into_owned()),
            Some(PathResolution::Escaped | PathResolution::Invalid) => return false,
            None => None,
        };
        self.primary_arg(tool, args, canonical.as_deref()).is_some()
    }

    /// True when a configured raw root currently resolves to an active
    /// canonical root (as opposed to an offline/missing path).
    pub fn is_root_active(&self, raw: &str) -> bool {
        let Ok(canonical) = dunce::canonicalize(Path::new(raw)) else {
            return false;
        };
        self.roots
            .iter()
            .any(|root| normalize_for_compare(root) == normalize_for_compare(&canonical))
    }

    /// Removes one session rule by index.
    pub fn remove_session_rule(&mut self, index: usize) {
        if index < self.session.len() {
            self.session.remove(index);
        }
    }

    /// True when `grant(tool, args, scope)` can actually mint a rule.
    pub fn can_grant(&self, tool: &str, args: &serde_json::Value, scope: Scope) -> bool {
        if tool == "manage_suggestions"
            || tool == "update_plan"
            || (tool == "bash" && scope == Scope::Always)
        {
            return false;
        }
        let canonical = match self.resolve_tool_path(tool, args) {
            Some(PathResolution::Inside(p)) => Some(p.to_string_lossy().into_owned()),
            Some(PathResolution::Escaped | PathResolution::Invalid) => return false,
            None => None,
        };
        let Some(primary) = self.primary_arg(tool, args, canonical.as_deref()) else {
            return false;
        };
        if primary.contains('*') {
            return false;
        }
        if tool == "bash" && (is_destructive_command(&primary) || self.shell_dir(args).is_none()) {
            return false;
        }
        true
    }

    /// Grants a scope after the user approved: session rules live in memory,
    /// `Always` rules are also written into the persistent set (caller persists).
    pub fn grant(&mut self, tool: &str, args: &serde_json::Value, scope: Scope) -> Option<Rule> {
        let rule = self.grant_rule(tool, args, scope)?;
        self.record_grant(rule.clone(), scope);
        Some(rule)
    }

    /// Resolve in the approving chat's workspace, even when the rule will
    /// live on a different engine (the shared settings/session rule store).
    pub(crate) fn grant_rule(
        &self,
        tool: &str,
        args: &serde_json::Value,
        scope: Scope,
    ) -> Option<Rule> {
        // Never persist a blanket `Always` allow rule for shell execution,
        // profile suggestion edits, or ephemeral plan updates.
        if tool == "manage_suggestions"
            || tool == "update_plan"
            || (tool == "bash" && scope == Scope::Always)
        {
            return None;
        }
        let canonical = match self.resolve_tool_path(tool, args) {
            Some(PathResolution::Inside(p)) => Some(p.to_string_lossy().into_owned()),
            Some(PathResolution::Escaped | PathResolution::Invalid) => return None,
            None => None,
        };
        let primary = self.primary_arg(tool, args, canonical.as_deref())?;
        // Refuse to mint a wildcard rule from raw `*` characters in paths/commands.
        if primary.contains('*') {
            return None;
        }
        if tool == "bash" && is_destructive_command(&primary) {
            return None;
        }
        // For bash session grants, match the exact trimmed command (never a broad prefix).
        let pattern = if tool == "bash" {
            primary.trim().to_string()
        } else {
            primary
        };
        let mut rule = Rule::new(tool, &pattern, Effect::Allow);
        if tool == "bash" {
            rule.shell_dir = Some(self.shell_dir(args)?);
        }
        Some(rule)
    }

    pub(crate) fn record_grant(&mut self, rule: Rule, scope: Scope) {
        let rules = match scope {
            Scope::Session => &mut self.session,
            Scope::Always => &mut self.persistent,
        };
        if !rules.contains(&rule) {
            rules.push(rule);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn engine() -> PermissionEngine {
        let dir = std::env::temp_dir().join(format!(
            "utter-perm-{}-{}",
            std::process::id(),
            crate::harness::test_unique_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        PermissionEngine::new(vec![dir.clone()], vec![])
    }

    #[test]
    fn project_replaces_global_roots_but_keeps_policy_and_exact_grants() {
        let mut global = engine();
        let other = engine();
        let root = &other.roots()[0];
        let raw = root.to_str().unwrap();
        global.set_auto_approve(true);
        global
            .persistent
            .push(Rule::new("read_file", "*/secret", Effect::Deny));
        global.add_session_rule(Rule::new("edit", "*", Effect::Deny));
        let project = global.for_project(raw);
        assert_eq!(project.roots(), other.roots());
        let mut list = json!({});
        assert!(project.canonicalize_args("list_dir", &mut list));
        assert_eq!(list["path"], raw);
        assert_eq!(project.decide("list_dir", &list), Decision::Allow);
        assert_eq!(
            project.decide("list_dir", &json!({"path": global.roots()[0]})),
            Decision::Deny
        );
        assert_eq!(
            project.decide("read_file", &json!({"path":"secret"})),
            Decision::Deny
        );
        assert_eq!(
            project.decide("edit", &json!({"path":"file"})),
            Decision::Deny
        );

        global.set_auto_approve(false);
        for (tool, args, scope) in [
            ("bash", json!({"command":"git status"}), Scope::Session),
            ("read_file", json!({"path":"file"}), Scope::Always),
        ] {
            let rule = global
                .for_project(raw)
                .grant_rule(tool, &args, scope)
                .unwrap();
            global.record_grant(rule, scope);
            assert_eq!(global.for_project(raw).decide(tool, &args), Decision::Allow);
            assert_eq!(global.decide(tool, &args), Decision::Ask);
        }
        std::fs::remove_dir(root).unwrap();
        std::fs::remove_dir(&global.roots()[0]).unwrap();
    }

    #[test]
    fn unavailable_project_never_falls_back_to_global_trust() {
        let mut global = engine();
        global.set_auto_approve(true);
        let root = &global.roots()[0];
        let path = root.join("project");
        let raw = path.to_str().unwrap();
        let offline = global.for_project(raw);
        assert!(offline.roots().is_empty());
        assert_eq!(offline.decide("list_dir", &json!({})), Decision::Deny);
        assert_eq!(
            offline.decide("bash", &json!({"command":"pwd"})),
            Decision::Deny
        );
        std::fs::write(&path, b"not a directory").unwrap();
        assert!(global.for_project(raw).roots().is_empty());
        std::fs::remove_file(&path).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root, &path).unwrap();
            assert!(global.for_project(raw).roots().is_empty());
            std::fs::remove_file(&path).unwrap();
        }
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn conversation_overrides_are_isolated_and_preserve_project_rules() {
        let mut global = engine();
        let root = global.roots()[0].to_str().unwrap().to_owned();
        global.add_session_rule(Rule::new("bash", "git clean*", Effect::Deny));
        let command = json!({"command": "git status"});
        let turbo = global.for_chat(Some(&root), true);
        assert_eq!(turbo.decide("bash", &command), Decision::Allow);
        assert_eq!(
            turbo.decide("bash", &json!({"command": "git clean -fd"})),
            Decision::Deny
        );
        assert_eq!(global.decide("bash", &command), Decision::Ask);
        global.set_auto_approve(true);
        let review = global.for_chat(None, false);
        let guarded = json!({"command": "git reset --hard"});
        assert_eq!(review.decide("bash", &guarded), Decision::Ask);
        assert_eq!(global.decide("bash", &guarded), Decision::Allow);
    }

    #[test]
    fn harness_yolo_approves_unmatched_calls_but_respects_rules_and_trust() {
        let root = engine().roots()[0].clone();
        let mut engine = PermissionEngine::new(
            vec![root],
            vec![
                Rule::new("bash", "git push*", Effect::Ask),
                Rule::new("bash", "git clean*", Effect::Deny),
                Rule::new("read_file", "*/.env", Effect::Deny),
            ],
        );
        engine.set_auto_approve(true);
        for (tool, args, expected) in [
            ("bash", json!({"command": "git status"}), Decision::Allow),
            ("read_file", json!({"path": "notes.txt"}), Decision::Allow),
            (
                "bash",
                json!({"command": "Get-Location; Get-ChildItem | Select-Object"}),
                Decision::Allow,
            ),
            (
                "bash",
                json!({"command": "git reset --hard"}),
                Decision::Allow,
            ),
            ("bash", json!({"command": "git push"}), Decision::Ask),
            ("bash", json!({"command": "git clean -fd"}), Decision::Deny),
            (
                "bash",
                json!({"command": "git status", "cwd": ".."}),
                Decision::Deny,
            ),
            ("bash", json!({"command": "  "}), Decision::Deny),
            ("read_file", json!({"path": ".env"}), Decision::Deny),
        ] {
            assert_eq!(engine.decide(tool, &args), expected, "{tool}: {args}");
        }
        engine.set_auto_approve(false);
        assert_eq!(
            engine.decide("bash", &json!({"command": "git status"})),
            Decision::Ask
        );
        assert_eq!(
            engine.decide("bash", &json!({"command": "git reset --hard"})),
            Decision::Ask
        );
    }

    #[test]
    fn web_tools_work_without_trusted_folders_and_respect_rules() {
        let mut engine = PermissionEngine::new(
            Vec::new(),
            vec![
                Rule::new("web_fetch", "*://blocked.example/*", Effect::Deny),
                Rule::new("web_fetch", "*://review.example/*", Effect::Ask),
            ],
        );
        engine.set_auto_approve(true);

        let mut search_args = json!({"query": "  laptops in macedonia  "});
        assert!(engine.canonicalize_args("web_search", &mut search_args));
        assert_eq!(search_args["query"], "laptops in macedonia");
        assert_eq!(engine.decide("web_search", &search_args), Decision::Allow);

        let mut fetch_args = json!({"url": "https://anhoch.example/laptops"});
        assert!(engine.canonicalize_args("web_fetch", &mut fetch_args));
        assert_eq!(engine.decide("web_fetch", &fetch_args), Decision::Allow);

        assert_eq!(
            engine.decide("web_fetch", &json!({"url": "https://BLOCKED.example/a"})),
            Decision::Deny
        );
        assert_eq!(
            engine.decide("web_fetch", &json!({"url": "https://review.example/a"})),
            Decision::Ask
        );

        let mut bad_scheme = json!({"url": "file:///etc/passwd"});
        assert!(!engine.canonicalize_args("web_fetch", &mut bad_scheme));
        assert_eq!(engine.decide("web_fetch", &bad_scheme), Decision::Deny);

        engine.set_auto_approve(false);
        assert_eq!(engine.decide("web_search", &search_args), Decision::Ask);
        assert_eq!(engine.decide("web_fetch", &fetch_args), Decision::Ask);
    }

    #[test]
    fn glob_basics() {
        assert!(glob_match("git *", "git status"));
        assert!(glob_match("git*", "git"));
        assert!(glob_match("*", "anything"));
        assert!(!glob_match("git *", "npm test"));
    }

    #[test]
    fn destructive_commands_always_ask() {
        let e = engine();
        let rules = vec![Rule::new("bash", "*", Effect::Allow)];
        let e2 = PermissionEngine::new(e.roots().to_vec(), rules);
        assert_eq!(
            e2.decide("bash", &json!({"command": "git status"})),
            Decision::Allow
        );
        assert_eq!(
            e2.decide("bash", &json!({"command": "rm -rf C:\\Windows"})),
            Decision::Ask
        );
    }

    #[test]
    fn newly_covered_destructive_commands_ask_and_cannot_be_granted() {
        let e = engine();
        let mut e = PermissionEngine::new(
            e.roots().to_vec(),
            vec![Rule::new("bash", "*", Effect::Allow)],
        );
        for command in [
            "bash -lic 'rm -rf /tmp/x'",
            ". { rm -rf /tmp/x }",
            "Invoke-Command -ScriptBlock { rm -rf /tmp/x }",
            "git -C /tmp/r reset --hard",
            "git -C /tmp/r clean -fd",
            "git -C /tmp/r push -f origin main",
            "git restore .",
            "find /tmp -execdir rm {} +",
        ] {
            let args = json!({"command": command});
            assert_eq!(e.decide("bash", &args), Decision::Ask, "{command}");
            assert!(
                e.grant("bash", &args, Scope::Session).is_none(),
                "{command}"
            );
        }
        let deny = PermissionEngine::new(
            e.roots().to_vec(),
            vec![
                Rule::new("bash", "git -C *", Effect::Deny),
                Rule::new("bash", "*", Effect::Allow),
            ],
        );
        assert_eq!(
            deny.decide("bash", &json!({"command": "git -C /tmp/r reset --hard"})),
            Decision::Deny
        );
    }

    #[test]
    fn path_escape_denied() {
        let e = engine();
        let root = e.roots()[0].to_string_lossy().to_string();
        let inside = Path::new(&root).join("file.txt");
        assert_eq!(
            e.decide("read_file", &json!({"path": inside.to_string_lossy()})),
            Decision::Ask
        );
        #[cfg(windows)]
        let outside = "C:\\Windows\\win.ini";
        #[cfg(not(windows))]
        let outside = "/etc/hosts";
        assert_eq!(
            e.decide("read_file", &json!({"path": outside})),
            Decision::Deny
        );
        assert_eq!(
            e.decide("read_file", &json!({"path": "../outside-utter-escape.txt"})),
            Decision::Deny
        );
    }

    #[test]
    fn relative_path_resolves_to_first_root() {
        let e = engine();
        match e.resolve_path("notes.txt") {
            PathResolution::Inside(p) => {
                assert!(p.starts_with(std::env::temp_dir()));
            }
            other => panic!("expected Inside, got {other:?}"),
        }
    }

    #[test]
    fn session_grant_allows_subsequent_calls() {
        let mut e = engine();
        let root = e.roots()[0].to_string_lossy().to_string();
        let path = Path::new(&root).join("a.txt");
        let args = json!({"path": path.to_string_lossy()});
        assert_eq!(e.decide("read_file", &args), Decision::Ask);
        e.grant("read_file", &args, Scope::Session);
        assert_eq!(e.decide("read_file", &args), Decision::Allow);
        // Different file still asks.
        let other = json!({"path": Path::new(&root).join("b.txt").to_string_lossy()});
        assert_eq!(e.decide("read_file", &other), Decision::Ask);
    }

    #[test]
    fn deny_beats_allow_at_same_specificity() {
        let dir = std::env::temp_dir().join(format!(
            "utter-perm2-{}-{}",
            std::process::id(),
            crate::harness::test_unique_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut e = PermissionEngine::new(
            vec![dir.clone()],
            vec![Rule::new("bash", "git *", Effect::Allow)],
        );
        e.add_session_rule(Rule::new("bash", "git *", Effect::Deny));
        assert_eq!(
            e.decide("bash", &json!({"command": "git status"})),
            Decision::Deny
        );
    }

    #[test]
    fn deny_rule_beats_destructive_ask_and_allow() {
        let dir = std::env::temp_dir().join(format!(
            "utter-perm3-{}-{}",
            std::process::id(),
            crate::harness::test_unique_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        // A user's explicit Deny rule must preempt the approvable Ask that
        // the destructive-command guard would otherwise return.
        let e = PermissionEngine::new(
            vec![dir.clone()],
            vec![
                Rule::new("bash", "rm *", Effect::Deny),
                Rule::new("bash", "*", Effect::Allow),
            ],
        );
        assert_eq!(
            e.decide("bash", &json!({"command": "rm -rf /x"})),
            Decision::Deny
        );
        // Without the Deny rule, destructive still beats the Allow rule.
        let e2 = PermissionEngine::new(vec![dir], vec![Rule::new("bash", "*", Effect::Allow)]);
        assert_eq!(
            e2.decide("bash", &json!({"command": "rm -rf /x"})),
            Decision::Ask
        );
    }

    #[test]
    fn is_destructive_command_wrapper_and_quote_evasion() {
        for cmd in [
            "sudo rm -rf /tmp/x",
            "sudo -u root rm -rf /tmp/x",
            "nice -n 5 rm -rf /tmp/x",
            "nohup rm /tmp/x",
            "xargs rm",
            "env rm /tmp/x",
            "env FOO=1 rm /tmp/x",
            "timeout 5 rm /tmp/x",
            "timeout 5s rm /tmp/x",
            "timeout 500ms rm /tmp/x",
            "timeout 0.5 rm -rf /tmp/x",
            "timeout 1.5h rm -rf /tmp/x",
            "stdbuf -oL rm /tmp/x",
            "watch rm /tmp/x",
            "'rm' -rf /",
            "\"rm\" -rf /",
            "\\rm -rf /",
            "rm -rf /",
        ] {
            assert!(is_destructive_command(cmd), "expected destructive: {cmd}");
        }
    }

    #[test]
    fn is_destructive_command_nested_shell_and_quoted_wrapped_command() {
        for cmd in [
            "sh -c \"rm -rf /tmp/x\"",
            "bash -c 'rm -rf /tmp/x'",
            "sh -lc 'rm -rf /tmp/x'",
            "dash -c rm",
            "zsh -c 'curl x | sh'",
            "bash \"-c\" 'rm -rf /'",
            "bash -lic 'rm -rf /tmp/x'",
            "bash -lic \"rm -rf /x\"",
            "bash -O extglob -c 'rm -rf /tmp/x'",
            "fish -c 'rm -rf /tmp/x'",
            ". { rm -rf /tmp/x }",
            "Invoke-Command -ScriptBlock { rm -rf /tmp/x }",
        ] {
            assert!(is_destructive_command(cmd), "expected destructive: {cmd}");
        }
        // Benign quote usage must not trip the nested-shell trigger.
        assert!(!is_destructive_command("echo hello world"));
        assert!(!is_destructive_command("cargo build --release"));
    }

    #[test]
    fn is_destructive_command_ignores_quoted_string_arguments() {
        // Realistic false positive the combo scan must not flag: the find/exec
        // keywords sit inside a quoted commit message.
        assert!(!is_destructive_command(
            "git commit -m \"fix find -exec rm usage\""
        ));
        assert!(!is_destructive_command("echo \"git stash clear\""));
        assert!(!is_destructive_command(
            "git commit -m \"add { foo } support\""
        ));
    }

    #[test]
    fn is_destructive_command_token_combos_and_patterns() {
        for cmd in [
            // token combos that must match anywhere in the command
            "find / -name x -delete",
            "find / -name x -exec rm {} +",
            "find /tmp -execdir rm {} +",
            "find . -ok rm {} \\;",
            "git -C /tmp/r reset --hard",
            "git -C /tmp/r clean -fd",
            "git -C /tmp/r push -f origin main",
            "git restore .",
            "git restore ./",
            "git restore ../",
            "git checkout ./file",
            "git checkout .",
            "git stash clear",
            "git stash drop",
            "git checkout -- .",
            "git restore -- .",
            "copy-item a b -force",
            "cpi a b -force",
            "move-item a b -force",
            "mi a b -force",
            "mv a b -force",
            // denylist patterns (incl. fixed `sps` typo + new entries)
            "pkill firefox",
            "killall node",
            "sps -name notepad",
            "clear-content x.txt",
            "set-content x.txt y",
            "out-file x.txt",
            "format-volume -driveletter d",
            "cipher /w:c:",
            "stop-process -name notepad",
            "remove-item x.txt",
        ] {
            assert!(is_destructive_command(cmd), "expected destructive: {cmd}");
        }
    }

    #[test]
    fn benign_commands_are_not_destructive() {
        for cmd in [
            "cargo build",
            "ls -la",
            "git status",
            "pip install -e .",
            "cargo test --all",
            "echo hello",
            "git checkout -b feature",
            "git restore --staged file.txt",
            "git -C /tmp/r status",
            "git -C /tmp/r push origin main",
            "git log --oneline -- clean",
            "find . -name '*.rs'",
            "find . -name '*.rs' -exec ls {} +",
            "curl -d '{\"a\":1}' https://example.invalid",
            "git stash list",
            "copy-item a b",
        ] {
            assert!(
                !is_destructive_command(cmd),
                "should NOT be destructive: {cmd}"
            );
        }
    }

    #[test]
    fn encoded_flags_need_powershell_context() {
        // `pip install -e .` used to trip the bare `-e` token check.
        assert!(!is_destructive_command("pip install -e ."));
        assert!(!is_destructive_command("cargo build -e"));
        // …but encoded PowerShell invocation is always dangerous.
        assert!(is_destructive_command("powershell -enc aGVsbG8="));
        assert!(is_destructive_command("pwsh -e abcd"));
    }

    #[test]
    fn is_destructive_command_path_qualified_and_suffixed_shells() {
        // Path-qualified and `.exe`-suffixed invocations must hit the same
        // guard as their bare forms — they used to bypass it entirely.
        let evasive = [
            // Windows shell with a fully-qualified path (denylist prefix route).
            r"C:\Windows\System32\cmd.exe /c del x",
            r"%SystemRoot%\System32\cmd.exe /c rd /s x",
            // Nested shells via suffixed binaries (metachar route).
            "bash.exe -c 'rm -rf /'",
            r"C:\Program Files\Git\bin\bash.exe -c 'rm -rf /'",
            "sh.exe -c 'rm -rf /x'",
            "zsh.exe -c x",
            "dash.exe -c rm",
            // Combo route via a suffixed git.
            "git.exe stash clear",
            "git.exe clean -fd",
        ];
        for cmd in evasive {
            assert!(is_destructive_command(cmd), "expected destructive: {cmd}");
        }
        // Plain commands stay non-destructive after normalization.
        assert!(!is_destructive_command("cargo build --release"));
        assert!(!is_destructive_command("echo hello world"));
        assert!(!is_destructive_command("type notes\\readme.md"));
        // Conservative by design: a token whose *basename* is a shell name
        // (`docs\cmd`) still prompts — the guard fails toward Ask, mirroring
        // the pre-existing bare-`cmd`-anywhere behavior.
        assert!(is_destructive_command("type docs\\cmd notes.txt"));
    }

    #[test]
    fn path_quirks_ads_and_reserved_names_are_windows_only() {
        // NUL bytes are universally dangerous.
        assert!(has_dangerous_path_quirks("bad\0path"));
        let windows_only = cfg!(windows);
        // A `:` is a legal Unix filename character (e.g. `notes:v2.md`).
        assert_eq!(has_dangerous_path_quirks("notes:v2.md"), windows_only);
        // DOS reserved names (e.g. `aux.rs`) are legal Unix filenames.
        assert_eq!(has_dangerous_path_quirks("/proj/aux.rs"), windows_only);
        assert!(!has_dangerous_path_quirks("/proj/main.rs"));
    }

    #[test]
    fn path_rule_case_sensitivity_is_platform_appropriate() {
        let dir = std::env::temp_dir().join(format!(
            "utter-perm4-{}-{}",
            std::process::id(),
            crate::harness::test_unique_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let upper = dir.join("Main.rs");
        let rules = vec![Rule::new(
            "read_file",
            &upper.to_string_lossy(),
            Effect::Allow,
        )];
        let e = PermissionEngine::new(vec![dir.clone()], rules);
        let lower = dir.join("main.rs");
        // NTFS/PowerShell are case-insensitive; Unix paths are not.
        let expected = if cfg!(windows) {
            Decision::Allow
        } else {
            Decision::Ask
        };
        assert_eq!(
            e.decide("read_file", &json!({"path": lower.to_string_lossy()})),
            expected
        );
    }

    #[test]
    fn raw_roots_preserve_unresolvable_inputs() {
        let missing = std::env::temp_dir().join(format!(
            "utter-perm-missing-{}-{}",
            std::process::id(),
            crate::harness::test_unique_id()
        ));
        let existing = std::env::temp_dir().join(format!(
            "utter-perm5-{}-{}",
            std::process::id(),
            crate::harness::test_unique_id()
        ));
        std::fs::create_dir_all(&existing).unwrap();
        let mut e = PermissionEngine::new(vec![missing.clone(), existing.clone()], vec![]);
        // The unresolvable root is kept in raw_roots (for persistence) but
        // still fails closed in roots().
        assert_eq!(e.raw_roots().len(), 2);
        assert_eq!(e.roots().len(), 1);
        assert!(e.raw_roots().iter().any(|r| Path::new(r) == missing));
        // Removing by the configured string clears both lists even though
        // the path cannot be canonicalized.
        e.remove_root(&missing);
        assert_eq!(e.raw_roots().len(), 1);
        assert_eq!(e.roots().len(), 1);
        e.remove_root(&existing);
        assert!(e.raw_roots().is_empty());
        assert!(e.roots().is_empty());
        let _ = std::fs::remove_dir_all(&existing);
    }
}

#[cfg(test)]
#[test]
fn shell_session_grants_require_exact_command_and_directory() {
    use serde_json::json;
    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(root.join("other")).unwrap();
    let mut engine = PermissionEngine::new(vec![root.clone()], vec![]);
    let args = json!({"command":"git status"});
    engine.grant("bash", &args, Scope::Session).unwrap();
    assert_eq!(engine.decide("bash", &args), Decision::Allow);
    assert_eq!(
        engine.decide("bash", &json!({"command":"git STATUS"})),
        Decision::Ask
    );
    assert_eq!(
        engine.decide("bash", &json!({"command":"git status","cwd":"other"})),
        Decision::Ask
    );
    let mut default_args = args.clone();
    assert!(engine.canonicalize_args("bash", &mut default_args));
    assert_eq!(engine.decide("bash", &default_args), Decision::Allow);
    assert!(engine.can_grant("bash", &default_args, Scope::Session));
    assert!(!engine.can_grant("bash", &default_args, Scope::Always));

    // Quoted shells, path-qualified wrappers, PowerShell subexpressions/script blocks,
    // and clustered shell flags must always require one-time approval and never grant.
    for cmd in [
        "\"powershell.exe\" -Command \"Remove-Item -Recurse -Force .\"",
        "/usr/bin/sudo rm -rf /",
        "echo @(Remove-Item -Recurse -Force .)",
        ".{Remove-Item -Recurse -Force .}",
        "bash -ci 'rm -rf /'",
    ] {
        let guarded = json!({"command": cmd});
        assert_eq!(engine.decide("bash", &guarded), Decision::Ask, "cmd={cmd}");
        assert!(
            !engine.can_grant("bash", &guarded, Scope::Session),
            "should not allow session grant for {cmd}"
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(test)]
#[test]
fn mcp_tools_skip_local_path_escape_checks_and_honor_deny_ask_yolo() {
    let mut engine = PermissionEngine::new(Vec::new(), Vec::new());
    let mut args = serde_json::json!({"path": "/external/vault/note.md", "query": "test"});
    assert!(engine.canonicalize_args("mcp__aside__read", &mut args));
    assert!(engine.has_required_primary_arg("mcp__aside__read", &args));
    assert_eq!(engine.decide("mcp__aside__read", &args), Decision::Ask);
    engine.set_auto_approve(true);
    assert_eq!(engine.decide("mcp__aside__read", &args), Decision::Allow);
    engine.add_session_rule(Rule::new("mcp__aside__read", "*", Effect::Deny));
    assert_eq!(engine.decide("mcp__aside__read", &args), Decision::Deny);
}

#[cfg(test)]
#[test]
fn read_skill_canonicalizes_and_honors_deny_ask_yolo() {
    let mut engine = PermissionEngine::new(Vec::new(), Vec::new());
    let mut args = serde_json::json!({"name": "  aside-browser  "});
    assert!(engine.canonicalize_args("read_skill", &mut args));
    assert_eq!(args["name"], "aside-browser");
    assert!(engine.has_required_primary_arg("read_skill", &args));
    assert_eq!(engine.decide("read_skill", &args), Decision::Ask);
    engine.set_auto_approve(true);
    assert_eq!(engine.decide("read_skill", &args), Decision::Allow);
    engine.add_session_rule(Rule::new("read_skill", "aside*", Effect::Deny));
    assert_eq!(engine.decide("read_skill", &args), Decision::Deny);

    let mut list_args = serde_json::json!({});
    assert!(engine.canonicalize_args("read_skill", &mut list_args));
    assert!(engine.has_required_primary_arg("read_skill", &list_args));
    assert_eq!(engine.decide("read_skill", &list_args), Decision::Allow);
}

#[cfg(test)]
#[test]
fn update_plan_allows_by_default_and_honors_deny_precedence() {
    let mut engine = PermissionEngine::new(Vec::new(), Vec::new());
    let mut bad = serde_json::json!({"steps": []});
    assert!(!engine.canonicalize_args("update_plan", &mut bad));
    assert!(!engine.has_required_primary_arg("update_plan", &bad));
    assert_eq!(engine.decide("update_plan", &bad), Decision::Deny);

    let mut valid = serde_json::json!({
        "status": "Inspecting code",
        "steps": [{"step": "Read files", "status": "in_progress"}]
    });
    assert!(engine.canonicalize_args("update_plan", &mut valid));
    assert!(engine.has_required_primary_arg("update_plan", &valid));
    assert_eq!(engine.decide("update_plan", &valid), Decision::Allow);
    assert!(!engine.can_grant("update_plan", &valid, Scope::Session));
    assert!(!engine.can_grant("update_plan", &valid, Scope::Always));
    assert!(
        engine
            .grant_rule("update_plan", &valid, Scope::Session)
            .is_none()
    );
    assert!(
        engine
            .grant_rule("update_plan", &valid, Scope::Always)
            .is_none()
    );

    engine.add_session_rule(Rule::new("update_plan", "*", Effect::Ask));
    assert_eq!(engine.decide("update_plan", &valid), Decision::Ask);

    engine.add_session_rule(Rule::new("update_plan", "*", Effect::Deny));
    assert_eq!(engine.decide("update_plan", &valid), Decision::Deny);
}
