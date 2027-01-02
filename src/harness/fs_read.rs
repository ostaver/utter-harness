//! Read-only filesystem tools: read_file, list_dir, glob, grep.

use crate::harness::executor::{is_windows_reserved_name, truncate_output};
use crate::harness::permission::{is_reparse_or_symlink, verify_existing_path_within_roots};
use crate::harness::registry::PermLevel;
use crate::harness::registry::{Tool, ToolContext, ToolResult};
use serde_json::Value;
use std::io::Read;

/// Max bytes returned per read_file call slice.
const MAX_READ_BYTES: u64 = 512 * 1024;
/// Max total bytes scanned when seeking to an offset in read_file (64 MB guard).
const MAX_SEEK_BYTES: u64 = 64 * 1024 * 1024;
/// Max bytes buffered per line; longer lines are emitted as a bounded prefix
/// with a truncation note instead of being fully buffered in memory.
const MAX_LINE_BYTES: usize = 1024 * 1024;
/// File read chunk size of the bounded line scanner.
const READ_CHUNK_BYTES: usize = 64 * 1024;
/// Max chars of tool output returned to the model.
const MAX_OUTPUT_CHARS: usize = 24_000;
/// Max entries returned by list_dir / glob.
const MAX_ENTRIES: usize = 500;
/// Max entries collected before sorting in list_dir.
const MAX_LIST_SCAN: usize = 5_000;
/// Max files scanned by grep.
const MAX_GREP_FILES: usize = 2_000;

/// One fully-scanned line handed to [`LineScan::complete_line`].
struct LineInfo<'a> {
    /// Bounded line content (never longer than `MAX_LINE_BYTES`).
    content: &'a [u8],
    /// The full line ran past `MAX_LINE_BYTES` and was truncated.
    over_budget: bool,
    /// The line was terminated by a `\n` (final lines may lack one).
    had_newline: bool,
    /// Full line length in bytes, including the newline (for caps).
    full_len: u64,
    /// Absolute file offset just past the line (for the seek cap).
    abs_end: u64,
}

/// Accumulates one chunk segment into `line_buf` while it stays below
/// `MAX_LINE_BYTES`. Past the cap, nothing is accumulated anymore — the
/// scanner keeps looking for the next newline without using memory.
fn accumulate_segment(seg: &[u8], line_buf: &mut Vec<u8>, over_budget: &mut bool) {
    if *over_budget {
        return;
    }
    let take = MAX_LINE_BYTES.saturating_sub(line_buf.len()).min(seg.len());
    line_buf.extend_from_slice(&seg[..take]);
    if take < seg.len() {
        *over_budget = true;
    }
}

/// Per-run state of the chunked line scanner in `ReadFileTool`.
struct LineScan {
    out: String,
    line_no: usize,
    count: usize,
    scanned_bytes: u64,
    slice_bytes: u64,
    /// The 512 KiB window cap tripped: pageable — the footer points at the
    /// first un-emitted line via `offset + count`.
    slice_truncated: bool,
    /// The 64 MiB scan cap tripped: NOT pageable (the tool always scans from
    /// byte 0, so any offset re-reads the same prefix and re-trips); the
    /// footer must say so instead of suggesting a useless offset.
    seek_truncated: bool,
    more_lines: bool,
}

impl LineScan {
    /// Handles one completed line. Returns false when scanning must stop
    /// (seek cap hit, requested window exhausted, or slice cap hit).
    fn complete_line(&mut self, line: LineInfo<'_>, offset: usize, limit: usize) -> bool {
        // 64 MiB seek guard fires before the line is counted (same semantics
        // as the original `read_until` loop).
        if line.abs_end > MAX_SEEK_BYTES {
            self.seek_truncated = true;
            return false;
        }
        self.line_no += 1;
        if self.line_no < offset {
            return true; // still paging towards the requested window
        }
        if self.count >= limit {
            self.more_lines = true;
            return false;
        }
        self.slice_bytes += line.full_len;
        if self.slice_bytes > MAX_READ_BYTES {
            // The byte cap applies from the very first line: include at most
            // this one line's bounded prefix, then stop.
            self.slice_truncated = true;
            if self.count == 0 {
                self.emit(line.content, line.over_budget, line.had_newline);
                self.count += 1;
            }
            return false;
        }
        self.emit(line.content, line.over_budget, line.had_newline);
        self.count += 1;
        true
    }

    /// Appends the numbered line (plus a truncation note for over-budget
    /// lines) to the output.
    fn emit(&mut self, content: &[u8], over_budget: bool, had_newline: bool) {
        let mut end = content.len();
        if had_newline && end > 0 && content[end - 1] == b'\r' {
            end -= 1;
        }
        let line = String::from_utf8_lossy(&content[..end]);
        self.out
            .push_str(&format!("{:6} | {}\n", self.line_no, line));
        if over_budget {
            self.out
                .push_str(&format!("… [line {} truncated at 1 MiB] …\n", self.line_no));
        }
    }
}

pub struct ReadFileTool;

fn err(msg: &str) -> anyhow::Error {
    anyhow::anyhow!("{msg}")
}

fn resolve_against_roots(raw: &str, ctx: &ToolContext) -> std::path::PathBuf {
    let p = std::path::Path::new(raw.trim());
    if p.is_absolute() {
        p.to_path_buf()
    } else if let Some(root) = ctx.roots.first() {
        root.join(p)
    } else {
        p.to_path_buf()
    }
}

impl Tool for ReadFileTool {
    fn name(&self) -> &'static str {
        "read_file"
    }

    fn description(&self) -> &'static str {
        "Read a text file from the workspace. Returns the file content with line numbers and an optional truncation notice. Use offset/limit to page through large files."
    }

    fn perm(&self) -> PermLevel {
        PermLevel::Read
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Absolute or workspace-relative file path" },
                "offset": { "type": "integer", "description": "1-based line to start from (default 1)" },
                "limit": { "type": "integer", "description": "Maximum number of lines to return (default 2000)" }
            },
            "required": ["path"]
        })
    }

    fn execute(&self, args: &Value, ctx: &ToolContext) -> anyhow::Result<ToolResult> {
        if let Some(result) = ctx.interruption_result("read") {
            return Ok(result);
        }
        let raw_path = args
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| err("missing path"))?;
        let offset = args
            .get("offset")
            .and_then(|v| v.as_u64())
            .unwrap_or(1)
            .max(1) as usize;
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .unwrap_or(2000)
            .clamp(1, 5000) as usize;

        let path = resolve_against_roots(raw_path, ctx);
        // Re-resolve the complete ancestor chain on the worker immediately
        // before opening. Checking only the final component misses a parent
        // swapped to a junction/symlink outside the trusted roots.
        let path = match verify_existing_path_within_roots(&path, &ctx.roots) {
            Ok(path) => path,
            Err(error) => {
                return Ok(ToolResult::err(format!(
                    "refusing to read {raw_path}: {error}"
                )));
            }
        };
        // Reserved device names are Windows-only (`CON`, `CONIN$`, …); on
        // Unix `aux.rs`/`con.txt` are legal files.
        if cfg!(windows)
            && let Some(name) = path.file_name().and_then(|n| n.to_str())
            && is_windows_reserved_name(name)
        {
            return Ok(ToolResult::err(format!(
                "refusing to read reserved device name: {raw_path}"
            )));
        }

        let mut file =
            std::fs::File::open(&path).map_err(|e| err(&format!("cannot read {raw_path}: {e}")))?;
        let meta = file
            .metadata()
            .map_err(|e| err(&format!("cannot stat {raw_path}: {e}")))?;
        if !meta.is_file() {
            return Ok(ToolResult::err(format!(
                "cannot read {raw_path}: not a regular file"
            )));
        }

        // Manual chunked scan: bounded memory even for a newline-free
        // multi-GB file (a single line never buffers more than
        // MAX_LINE_BYTES; the rest is scanned without accumulating).
        let mut scan = LineScan {
            out: String::new(),
            line_no: 0,
            count: 0,
            scanned_bytes: 0,
            slice_bytes: 0,
            slice_truncated: false,
            seek_truncated: false,
            more_lines: false,
        };
        let mut chunk = vec![0u8; READ_CHUNK_BYTES];
        let mut line_buf: Vec<u8> = Vec::new();
        let mut line_over_budget = false;
        let mut line_full_len: u64 = 0;
        loop {
            if let Some(result) = ctx.interruption_result("read") {
                return Ok(result);
            }
            let n = file
                .read(&mut chunk)
                .map_err(|e| err(&format!("cannot read {raw_path}: {e}")))?;
            if n == 0 {
                // EOF: emit a trailing line that has no final newline.
                if line_full_len > 0
                    && !scan.slice_truncated
                    && !scan.seek_truncated
                    && !scan.more_lines
                {
                    scan.complete_line(
                        LineInfo {
                            content: &line_buf,
                            over_budget: line_over_budget,
                            had_newline: false,
                            full_len: line_full_len,
                            abs_end: scan.scanned_bytes,
                        },
                        offset,
                        limit,
                    );
                }
                break;
            }
            let chunk_base = scan.scanned_bytes;
            scan.scanned_bytes += n as u64;
            let mut pos = 0usize;
            let mut stopped = false;
            while pos < n {
                match chunk[pos..n].iter().position(|&b| b == b'\n') {
                    Some(rel) => {
                        let nl = pos + rel;
                        let seg = &chunk[pos..nl];
                        accumulate_segment(seg, &mut line_buf, &mut line_over_budget);
                        line_full_len += seg.len() as u64;
                        let completed = scan.complete_line(
                            LineInfo {
                                content: &line_buf,
                                over_budget: line_over_budget,
                                had_newline: true,
                                full_len: line_full_len + 1,
                                abs_end: chunk_base + nl as u64 + 1,
                            },
                            offset,
                            limit,
                        );
                        if !completed {
                            stopped = true;
                            break;
                        }
                        line_buf.clear();
                        line_over_budget = false;
                        line_full_len = 0;
                        pos = nl + 1;
                    }
                    None => {
                        let seg = &chunk[pos..n];
                        accumulate_segment(seg, &mut line_buf, &mut line_over_budget);
                        line_full_len += seg.len() as u64;
                        pos = n;
                    }
                }
            }
            if stopped {
                break;
            }
            // A single line already ran past the 64 MiB seek cap mid-line
            // (e.g. one giant newline-free line): stop scanning it.
            if line_full_len > 0 && scan.scanned_bytes > MAX_SEEK_BYTES {
                scan.seek_truncated = true;
                break;
            }
        }

        let mut out = scan.out;
        if scan.more_lines {
            let shown_until = offset + scan.count - 1;
            out.push_str(&format!(
                "\n… showing lines {offset}..={shown_until} of more — increase offset/limit …\n"
            ));
        } else if scan.slice_truncated {
            // Pageable truncation: `offset + count` is always the first
            // un-emitted line (when the very first window line tripped the
            // cap it was emitted, so count is already 1; otherwise the
            // capped line itself is the first un-emitted one). Never use
            // `line_no + 1` here: when the cap fires mid-window `line_no` is
            // the un-emitted line and that hint would skip it forever.
            let next = offset + scan.count;
            out.push_str(&format!(
                "\n… [file slice truncated at the byte limit near line {}; pass offset={next} to continue] …\n",
                scan.line_no
            ));
        } else if scan.seek_truncated {
            // The scan cap cannot be paged past with `offset` (scanning always
            // restarts at byte 0), so suggest the tool that can target content
            // instead of a dead-end offset hint.
            out.push_str(
                "\n… [file exceeds the 64 MiB scan cap before the next line boundary; offset paging cannot get past it — use grep with a path instead] …\n",
            );
        }
        if out.is_empty() {
            out = "(empty file or no lines in range)\n".to_string();
        }
        let summary = if scan.slice_truncated || scan.seek_truncated {
            format!("{} lines (truncated)", scan.count)
        } else {
            format!("{} lines", scan.count)
        };
        let mut result =
            ToolResult::ok(truncate_output(&out, MAX_OUTPUT_CHARS)).with_summary(summary);
        if scan.count > 0 {
            result = result.with_line_range(offset, offset + scan.count - 1);
        }
        Ok(result)
    }
}

pub struct ListDirTool;

impl Tool for ListDirTool {
    fn name(&self) -> &'static str {
        "list_dir"
    }

    fn description(&self) -> &'static str {
        "List the direct children of a directory with type markers (d/file) and sizes. Returns at most 500 entries."
    }

    fn perm(&self) -> PermLevel {
        PermLevel::Read
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Directory path (default: workspace root)" }
            },
            "required": []
        })
    }

    fn execute(&self, args: &Value, ctx: &ToolContext) -> anyhow::Result<ToolResult> {
        if let Some(result) = ctx.interruption_result("list_dir") {
            return Ok(result);
        }
        let raw = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
        let dir = if raw.trim().is_empty() {
            ctx_default_root(ctx)?
        } else {
            resolve_against_roots(raw, ctx)
        };
        let dir = match verify_existing_path_within_roots(&dir, &ctx.roots) {
            Ok(dir) => dir,
            Err(error) => {
                return Ok(ToolResult::err(format!(
                    "refusing to list {}: {error}",
                    dir.display()
                )));
            }
        };
        let mut entries: Vec<(String, u64, bool, bool)> = Vec::new();
        let rd = std::fs::read_dir(&dir)
            .map_err(|e| err(&format!("cannot list {}: {e}", dir.display())))?;
        let mut total_seen = 0usize;
        let mut scan_capped = false;
        for entry in rd.flatten() {
            if let Some(result) = ctx.interruption_result("list_dir") {
                return Ok(result);
            }
            if entries.len() >= MAX_LIST_SCAN {
                scan_capped = true;
                break;
            }
            total_seen += 1;
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path);
            let is_link = meta
                .as_ref()
                .map(|m| crate::harness::permission::is_reparse_or_symlink_meta(&path, m))
                .unwrap_or(false);
            let is_dir = !is_link && meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
            let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            entries.push((name, size, is_dir, is_link));
        }
        entries.sort_by_key(|(name, _, _, _)| name.to_ascii_lowercase());
        let truncated = entries.len() > MAX_ENTRIES || scan_capped;
        if entries.len() > MAX_ENTRIES {
            entries.truncate(MAX_ENTRIES);
        }
        let shown = entries.len();
        let mut out = String::new();
        for (name, size, is_dir, is_link) in &entries {
            if *is_link {
                out.push_str(&format!("l    {name}\n"));
            } else if *is_dir {
                out.push_str(&format!("d    {name}/\n"));
            } else {
                out.push_str(&format!("-    {name}  ({size} B)\n"));
            }
        }
        if truncated {
            out.push_str(&format!(
                "… (showing first {shown} of {total_seen}{} entries)\n",
                if scan_capped { "+" } else { "" }
            ));
        }
        if out.is_empty() {
            out = "(empty directory)\n".to_string();
        }
        let summary = if truncated {
            format!("{shown} entries (truncated)")
        } else {
            format!("{shown} entries")
        };
        Ok(ToolResult::ok(truncate_output(&out, MAX_OUTPUT_CHARS)).with_summary(summary))
    }
}

fn ctx_default_root(ctx: &ToolContext) -> anyhow::Result<std::path::PathBuf> {
    ctx.roots
        .first()
        .cloned()
        .ok_or_else(|| err("no workspace root configured"))
}

pub struct GlobTool;

impl Tool for GlobTool {
    fn name(&self) -> &'static str {
        "glob"
    }

    fn description(&self) -> &'static str {
        "Find files by glob pattern (e.g. `src/**/*.rs`), recursively from the workspace root or a given base path. Returns up to 500 matches."
    }

    fn perm(&self) -> PermLevel {
        PermLevel::Read
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "pattern": { "type": "string", "description": "Glob pattern (*, **, ?)" },
                "path": { "type": "string", "description": "Base directory (default: workspace root)" }
            },
            "required": ["pattern"]
        })
    }

    fn execute(&self, args: &Value, ctx: &ToolContext) -> anyhow::Result<ToolResult> {
        if let Some(result) = ctx.interruption_result("glob") {
            return Ok(result);
        }
        let pattern = args
            .get("pattern")
            .and_then(|v| v.as_str())
            .ok_or_else(|| err("missing pattern"))?;
        let base = match args.get("path").and_then(|v| v.as_str()) {
            Some(p) if !p.trim().is_empty() => resolve_against_roots(p, ctx),
            _ => ctx_default_root(ctx)?,
        };
        let base = match verify_existing_path_within_roots(&base, &ctx.roots) {
            Ok(base) => base,
            Err(error) => {
                return Ok(ToolResult::err(format!(
                    "refusing to glob {}: {error}",
                    base.display()
                )));
            }
        };
        let regex = glob_to_regex(pattern)?;
        let prefix_segments = literal_glob_prefix(pattern);
        let mut matches: Vec<String> = Vec::new();
        walk(&base, &base, &regex, &prefix_segments, &mut matches, 0, ctx);
        if let Some(result) = ctx.interruption_result("glob") {
            return Ok(result);
        }
        matches.sort();
        let n = matches.len();
        let out = if matches.is_empty() {
            "no matches\n".to_string()
        } else {
            let mut s = matches.iter().map(|m| format!("{m}\n")).collect::<String>();
            if n >= MAX_ENTRIES {
                s.push_str(&format!("… (limit of {MAX_ENTRIES} matches reached)\n"));
            }
            s
        };
        Ok(ToolResult::ok(truncate_output(&out, MAX_OUTPUT_CHARS))
            .with_summary(format!("{n} matches")))
    }
}

/// Converts a standard glob (`**`, `*`, `?`) into a regex. Normalizes `\` to `/`.
pub fn glob_to_regex(pattern: &str) -> anyhow::Result<regex::Regex> {
    let norm = pattern.replace('\\', "/");
    let mut re = String::from("^");
    let mut chars = norm.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' => {
                if chars.peek() == Some(&'*') {
                    chars.next();
                    if chars.peek() == Some(&'/') {
                        chars.next();
                        re.push_str("(.*/)?");
                    } else {
                        re.push_str(".*");
                    }
                } else {
                    re.push_str("[^/]*");
                }
            }
            '?' => re.push_str("[^/]"),
            '.' | '+' | '(' | ')' | '[' | ']' | '{' | '}' | '^' | '$' | '|' | '\\' => {
                re.push('\\');
                re.push(c);
            }
            other => re.push(other),
        }
    }
    re.push('$');
    regex::Regex::new(&re).map_err(|e| err(&format!("bad pattern: {e}")))
}

fn is_ignored_dir(name: &str) -> bool {
    matches!(
        name,
        "target"
            | "node_modules"
            | ".git"
            | ".svn"
            | ".hg"
            | ".venv"
            | "venv"
            | "__pycache__"
            | "dist"
            | "build"
            | ".next"
            | ".nuxt"
            | "vendor"
            | ".gradle"
            | ".cache"
            | "coverage"
    )
}

/// Leading literal directory segments before the first wildcard (`src/ui/**/*.rs` -> `["src", "ui"]`).
fn literal_glob_prefix(pattern: &str) -> Vec<String> {
    let norm = pattern.replace('\\', "/");
    let parts: Vec<&str> = norm.split('/').collect();
    if parts.len() <= 1 {
        return Vec::new();
    }
    let mut prefix = Vec::new();
    for seg in &parts[..parts.len() - 1] {
        if seg.is_empty() || seg.contains(['*', '?']) {
            break;
        }
        prefix.push((*seg).to_string());
    }
    prefix
}

fn walk(
    root: &std::path::Path,
    dir: &std::path::Path,
    re: &regex::Regex,
    prefix_segments: &[String],
    out: &mut Vec<String>,
    depth: usize,
    ctx: &ToolContext,
) {
    if depth > 12 || out.len() >= MAX_ENTRIES || ctx.cancelled() {
        return;
    }
    let canonical_dir = match verify_existing_path_within_roots(dir, &ctx.roots) {
        Ok(dir) => dir,
        Err(_) => return,
    };
    let dir = canonical_dir.as_path();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        if out.len() >= MAX_ENTRIES || ctx.cancelled() {
            return;
        }
        let path = entry.path();
        // Never follow symlinks or Windows NTFS directory junctions out of the workspace.
        if is_reparse_or_symlink(&path) {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if re.is_match(&rel) {
            out.push(rel);
        }
        if is_dir {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(expected) = prefix_segments.get(depth)
                && name != *expected
            {
                continue;
            }
            if is_ignored_dir(&name)
                && prefix_segments.get(depth).map(String::as_str) != Some(name.as_str())
            {
                continue;
            }
            walk(root, &path, re, prefix_segments, out, depth + 1, ctx);
        }
    }
}

pub struct GrepTool;

impl Tool for GrepTool {
    fn name(&self) -> &'static str {
        "grep"
    }

    fn description(&self) -> &'static str {
        "Search file contents with a regular expression across the workspace (or a base path). Returns matching lines as `path:line: text`, up to 100 matches. Supports ignore_case."
    }

    fn perm(&self) -> PermLevel {
        PermLevel::Read
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "pattern": { "type": "string", "description": "Rust regular expression" },
                "path": { "type": "string", "description": "Base directory or single file (default: workspace root)" },
                "ignore_case": { "type": "boolean", "description": "Case-insensitive match (default false)" },
                "max_results": { "type": "integer", "description": "Max matches (default 100, cap 500)" }
            },
            "required": ["pattern"]
        })
    }

    fn execute(&self, args: &Value, ctx: &ToolContext) -> anyhow::Result<ToolResult> {
        if let Some(result) = ctx.interruption_result("grep") {
            return Ok(result);
        }
        let pattern = args
            .get("pattern")
            .and_then(|v| v.as_str())
            .ok_or_else(|| err("missing pattern"))?;
        let ignore_case = args
            .get("ignore_case")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let max = args
            .get("max_results")
            .and_then(|v| v.as_u64())
            .unwrap_or(100)
            .clamp(1, 500) as usize;
        let base = match args.get("path").and_then(|v| v.as_str()) {
            Some(p) if !p.trim().is_empty() => resolve_against_roots(p, ctx),
            _ => ctx_default_root(ctx)?,
        };
        let base = match verify_existing_path_within_roots(&base, &ctx.roots) {
            Ok(base) => base,
            Err(error) => {
                return Ok(ToolResult::err(format!(
                    "refusing to grep {}: {error}",
                    base.display()
                )));
            }
        };
        let mut re_builder = regex::RegexBuilder::new(pattern);
        re_builder.case_insensitive(ignore_case);
        let re = re_builder
            .build()
            .map_err(|e| err(&format!("bad regex: {e}")))?;

        let mut state = GrepState {
            base: &base,
            single_file: base.is_file(),
            re: &re,
            max,
            out: String::new(),
            count: 0,
            files_visited: 0,
            file_limit_hit: false,
        };
        if state.single_file {
            if !is_reparse_or_symlink(&base) {
                grep_file(&base, &mut state, ctx);
            }
        } else {
            grep_dir(&base, 0, &mut state, ctx);
        }
        if let Some(result) = ctx.interruption_result("grep") {
            return Ok(result);
        }
        if state.file_limit_hit {
            state.out.push_str(&format!(
                "… (search capped at {MAX_GREP_FILES} files; narrow `path` to search specific subdirectories)\n"
            ));
        }
        if state.out.is_empty() {
            state.out = "no matches\n".to_string();
        }
        Ok(
            ToolResult::ok(truncate_output(&state.out, MAX_OUTPUT_CHARS))
                .with_summary(format!("{} matches", state.count)),
        )
    }
}

const MAX_GREP_LINE_CHARS: usize = 400;

struct GrepState<'a> {
    base: &'a std::path::Path,
    single_file: bool,
    re: &'a regex::Regex,
    max: usize,
    out: String,
    count: usize,
    files_visited: usize,
    file_limit_hit: bool,
}

fn format_grep_line(line: &str, m: regex::Match<'_>) -> String {
    let trimmed = line.trim();
    if trimmed.chars().count() <= MAX_GREP_LINE_CHARS {
        return trimmed.to_string();
    }
    // Center a bounded window around the match so minified lines cannot blow the
    // 24,000-character output budget.
    let leading_ws = line.len() - line.trim_start().len();
    let match_start = m.start().saturating_sub(leading_ws).min(trimmed.len());
    let char_offsets: Vec<usize> = trimmed.char_indices().map(|(i, _)| i).collect();
    let match_char = char_offsets.partition_point(|&i| i < match_start);
    let half = MAX_GREP_LINE_CHARS / 2;
    let start_char = match_char.saturating_sub(half);
    let end_char = (start_char + MAX_GREP_LINE_CHARS).min(char_offsets.len());
    let start_byte = char_offsets.get(start_char).copied().unwrap_or(0);
    let end_byte = char_offsets.get(end_char).copied().unwrap_or(trimmed.len());
    let mut s = String::new();
    if start_char > 0 {
        s.push('…');
    }
    s.push_str(&trimmed[start_byte..end_byte]);
    if end_char < char_offsets.len() {
        s.push('…');
    }
    s
}

/// Single-open bounded read that rejects binary files (NUL in first 4 KiB).
fn read_bounded_non_binary(
    path: &std::path::Path,
    max_bytes: usize,
) -> std::io::Result<Option<(String, bool)>> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut buf)?;
    let probe_len = buf.len().min(4096);
    if buf[..probe_len].contains(&0) {
        return Ok(None);
    }
    let truncated = buf.len() > max_bytes;
    if truncated {
        buf.truncate(max_bytes);
    }
    Ok(Some((
        String::from_utf8_lossy(&buf).into_owned(),
        truncated,
    )))
}

fn grep_file(file: &std::path::Path, state: &mut GrepState<'_>, ctx: &ToolContext) {
    if state.count >= state.max || ctx.cancelled() {
        return;
    }
    if state.files_visited >= MAX_GREP_FILES {
        state.file_limit_hit = true;
        return;
    }
    state.files_visited += 1;
    let Ok(file) = verify_existing_path_within_roots(file, &ctx.roots) else {
        return;
    };
    let Ok(Some((text, trunc))) = read_bounded_non_binary(&file, 256 * 1024) else {
        return;
    };
    let display_path = if state.single_file {
        file.to_string_lossy().replace('\\', "/")
    } else {
        file.strip_prefix(state.base)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/")
    };
    for (i, line) in text.lines().enumerate() {
        if let Some(m) = state.re.find(line) {
            let excerpt = format_grep_line(line, m);
            state
                .out
                .push_str(&format!("{}:{}: {}\n", display_path, i + 1, excerpt));
            state.count += 1;
            if state.count >= state.max {
                state.out.push_str("… (max results reached)\n");
                break;
            }
        }
    }
    if trunc {
        state
            .out
            .push_str(&format!("{display_path}: (searched first 256 KiB only)\n"));
    }
}

fn grep_dir(dir: &std::path::Path, depth: usize, state: &mut GrepState<'_>, ctx: &ToolContext) {
    if depth > 12 || state.count >= state.max || ctx.cancelled() {
        return;
    }
    if state.files_visited >= MAX_GREP_FILES {
        state.file_limit_hit = true;
        return;
    }
    let canonical_dir = match verify_existing_path_within_roots(dir, &ctx.roots) {
        Ok(dir) => dir,
        Err(_) => return,
    };
    let dir = canonical_dir.as_path();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        if state.count >= state.max || ctx.cancelled() {
            return;
        }
        if state.files_visited >= MAX_GREP_FILES {
            state.file_limit_hit = true;
            return;
        }
        let path = entry.path();
        if is_reparse_or_symlink(&path) {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_ignored_dir(&name) {
                continue;
            }
            grep_dir(&path, depth + 1, state, ctx);
        } else if ft.is_file() {
            grep_file(&path, state, ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::test_unique_id;
    use serde_json::json;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    fn ctx_for(root: &std::path::Path) -> ToolContext {
        ToolContext {
            roots: vec![dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())],
            cancel: std::sync::Arc::new(AtomicBool::new(false)),
            deadline: std::time::Instant::now() + Duration::from_secs(10),
            shell_timeout: Duration::from_secs(10),
            web: Default::default(),
        }
    }

    fn setup_tree() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "utter-fsread-{}-{}",
            std::process::id(),
            crate::harness::test_unique_id()
        ));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("target")).unwrap();
        std::fs::write(
            dir.join("src/main.rs"),
            "fn main() {\n    println!(\"hello\");\n}\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/lib.rs"), "pub fn greet() {}\n").unwrap();
        std::fs::write(dir.join("target/junk.rs"), "// ignored\n").unwrap();
        std::fs::write(dir.join("readme.md"), "# Title\n").unwrap();
        dir
    }

    #[test]
    fn read_file_with_line_numbers() {
        let dir = setup_tree();
        let ctx = ctx_for(&dir);
        let res = ReadFileTool
            .execute(
                &json!({"path": dir.join("src/main.rs").to_string_lossy()}),
                &ctx,
            )
            .unwrap();
        assert!(res.content.contains("1 |") || res.content.contains("     1 |"));
        assert!(res.content.contains("hello"));
        assert!(!res.is_error);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_file_offset_limit() {
        let dir = setup_tree();
        let ctx = ctx_for(&dir);
        let res = ReadFileTool
            .execute(&json!({"path": dir.join("src/main.rs").to_string_lossy(), "offset": 2, "limit": 1}), &ctx)
            .unwrap();
        assert!(res.content.contains("println"));
        assert!(!res.content.contains("fn main"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_file_bounds_huge_newline_free_line() {
        // One 3 MiB newline-free line: must return quickly, with bounded
        // output and a per-line truncation note (no multi-MB buffering).
        let dir = setup_tree();
        let big = dir.join("huge.txt");
        std::fs::write(&big, vec![b'x'; 3 * 1024 * 1024]).unwrap();
        let ctx = ctx_for(&dir);
        let start = std::time::Instant::now();
        let res = ReadFileTool
            .execute(&json!({"path": big.to_string_lossy()}), &ctx)
            .unwrap();
        let elapsed = start.elapsed();
        assert!(!res.is_error, "content: {}", res.content);
        assert!(
            res.content.contains("… [line 1 truncated at 1 MiB] …"),
            "missing line truncation note"
        );
        assert!(
            res.content
                .contains("file slice truncated at the byte limit"),
            "missing slice truncation note"
        );
        assert!(
            res.content.chars().count() < 30_000,
            "output not bounded: {} chars",
            res.content.chars().count()
        );
        assert!(elapsed.as_secs() < 10, "took {elapsed:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_file_huge_line_respects_offset_limit() {
        // A 2 MiB first line followed by normal lines: offset/limit paging
        // must keep working exactly as before, and out-of-window huge lines
        // must not produce truncation noise in the output.
        let dir = setup_tree();
        let big = dir.join("mix.txt");
        let mut content = vec![b'a'; 2 * 1024 * 1024];
        content.extend_from_slice(b"\nsecond\nthird\nfourth\nfifth\n");
        std::fs::write(&big, &content).unwrap();
        let ctx = ctx_for(&dir);

        // Page past the huge line: only line 2 requested.
        let res = ReadFileTool
            .execute(
                &json!({"path": big.to_string_lossy(), "offset": 2, "limit": 1}),
                &ctx,
            )
            .unwrap();
        assert!(
            res.content.contains("2 | second"),
            "content: {}",
            res.content
        );
        assert!(!res.content.contains("third"));
        assert!(!res.content.contains("truncated at 1 MiB"));
        assert!(res.content.contains("showing lines 2..=2 of more"));

        // Limit window starting at the huge line: the bounded prefix of the
        // first line is included, then the byte cap stops the scan.
        let res2 = ReadFileTool
            .execute(
                &json!({"path": big.to_string_lossy(), "offset": 1, "limit": 5}),
                &ctx,
            )
            .unwrap();
        assert!(res2.content.contains("1 | "), "content: {}", res2.content);
        assert!(res2.content.contains("… [line 1 truncated at 1 MiB] …"));
        assert!(
            res2.content
                .contains("file slice truncated at the byte limit near line 1")
        );
        assert!(res2.content.contains("pass offset=2 to continue"));
        assert!(!res2.content.contains("second"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_file_slice_cap_continuation_hint_never_skips_lines() {
        // Regression: when the slice cap fires mid-window the continuation
        // hint must point at the first un-emitted line (`offset + count`),
        // not `line_no + 1` — following the old hint skipped a line forever.
        let dir = std::env::temp_dir().join(format!("utter-hint-{}", test_unique_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let big = dir.join("lines.txt");
        let line1 = "a".repeat(400 * 1024);
        let line2 = "b".repeat(400 * 1024);
        std::fs::write(&big, format!("{line1}\n{line2}\nthird\n")).unwrap();
        let ctx = ctx_for(&dir);
        let res1 = ReadFileTool
            .execute(
                &json!({"path": big.to_string_lossy(), "offset": 1, "limit": 100}),
                &ctx,
            )
            .unwrap();
        assert!(
            res1.content.contains("pass offset=2 to continue"),
            "content: {}",
            res1.content
        );
        assert!(!res1.content.contains("third"));
        // Following the hint must surface line 2 (never skipped).
        let res2 = ReadFileTool
            .execute(
                &json!({"path": big.to_string_lossy(), "offset": 2, "limit": 100}),
                &ctx,
            )
            .unwrap();
        assert!(res2.content.contains("2 | "), "content: {}", res2.content);
        assert!(res2.content.contains("third"), "content: {}", res2.content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_file_crlf_and_no_trailing_newline() {
        let dir = setup_tree();
        let f = dir.join("crlf.txt");
        std::fs::write(&f, "one\r\ntwo\r\nthree").unwrap(); // no trailing \n
        let ctx = ctx_for(&dir);
        let res = ReadFileTool
            .execute(&json!({"path": f.to_string_lossy()}), &ctx)
            .unwrap();
        assert!(res.content.contains("1 | one"), "content: {}", res.content);
        assert!(res.content.contains("2 | two"));
        assert!(res.content.contains("3 | three"));
        assert!(!res.content.contains("one\r"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn grep_notes_truncated_file_scan() {
        // Files larger than 256 KiB are only partially searched; the tool
        // must say so instead of silently reporting no matches beyond it.
        let dir = setup_tree();
        let big = dir.join("big.txt");
        let mut content = String::from("needle early\n");
        content.push_str(&"padding line\n".repeat(40_000)); // ~480 KB
        std::fs::write(&big, content).unwrap();
        let ctx = ctx_for(&dir);
        let res = GrepTool
            .execute(&json!({"pattern": "needle"}), &ctx)
            .unwrap();
        assert!(res.content.contains("big.txt:1: needle early"));
        assert!(
            res.content
                .contains("big.txt: (searched first 256 KiB only)"),
            "missing truncation note: {}",
            res.content
        );
        // Small files must not carry the note: search only the small src tree.
        let res2 = GrepTool
            .execute(
                &json!({"pattern": "println", "path": dir.join("src").to_string_lossy()}),
                &ctx,
            )
            .unwrap();
        assert!(res2.content.contains("main.rs:2:"));
        assert!(!res2.content.contains("searched first 256 KiB"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_dir_marks_directories() {
        let dir = setup_tree();
        let ctx = ctx_for(&dir);
        let res = ListDirTool.execute(&json!({}), &ctx).unwrap();
        assert!(res.content.contains("d    src/"));
        assert!(res.content.contains("readme.md"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn glob_finds_and_skips_target() {
        let dir = setup_tree();
        let ctx = ctx_for(&dir);
        let res = GlobTool
            .execute(&json!({"pattern": "**/*.rs"}), &ctx)
            .unwrap();
        assert!(res.content.contains("src/main.rs"));
        assert!(res.content.contains("src/lib.rs"));
        assert!(!res.content.contains("target/junk.rs"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn grep_matches_and_case() {
        let dir = setup_tree();
        let ctx = ctx_for(&dir);
        let res = GrepTool
            .execute(&json!({"pattern": "println"}), &ctx)
            .unwrap();
        assert!(res.content.contains("src/main.rs:2:"));
        let res2 = GrepTool
            .execute(&json!({"pattern": "TITLE", "ignore_case": true}), &ctx)
            .unwrap();
        assert!(res2.content.contains("readme.md:1:"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn execution_recheck_does_not_retrust_a_swapped_root() {
        let base = std::env::temp_dir().join(format!("utter-root-swap-{}", uuid::Uuid::new_v4()));
        let root = base.join("root");
        let moved = base.join("moved");
        let outside = base.join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "secret").unwrap();
        let ctx = ctx_for(&root);
        std::fs::rename(&root, &moved).unwrap();
        std::os::unix::fs::symlink(&outside, &root).unwrap();
        let result = ReadFileTool
            .execute(
                &json!({"path": root.join("secret.txt").to_string_lossy()}),
                &ctx,
            )
            .unwrap();
        assert!(result.is_error);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn read_tools_reject_a_symlinked_parent_outside_the_root() {
        let base = std::env::temp_dir().join(format!("utter-read-link-{}", uuid::Uuid::new_v4()));
        let root = base.join("root");
        let outside = base.join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "secret").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        let ctx = ctx_for(&root);
        let file = root.join("link/secret.txt");
        let read = ReadFileTool
            .execute(&json!({"path": file.to_string_lossy()}), &ctx)
            .unwrap();
        assert!(read.is_error);
        let list = ListDirTool
            .execute(&json!({"path": root.join("link").to_string_lossy()}), &ctx)
            .unwrap();
        assert!(list.is_error);
        let glob = GlobTool
            .execute(
                &json!({"pattern": "**/*", "path": root.join("link").to_string_lossy()}),
                &ctx,
            )
            .unwrap();
        assert!(glob.is_error);
        let grep = GrepTool
            .execute(
                &json!({"pattern": "secret", "path": root.join("link").to_string_lossy()}),
                &ctx,
            )
            .unwrap();
        assert!(grep.is_error);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn expired_deadline_returns_timeout_instead_of_partial_results() {
        let dir = setup_tree();
        let mut ctx = ctx_for(&dir);
        ctx.deadline = std::time::Instant::now() - Duration::from_millis(1);
        let result = ListDirTool.execute(&json!({}), &ctx).unwrap();
        assert!(result.is_error);
        assert_eq!(result.summary.as_deref(), Some("timed out"));
        assert!(result.content.contains("list_dir timed out"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_file_reports_exact_inclusive_line_range_and_omits_empty() {
        let dir = setup_tree();
        std::fs::write(dir.join("five.txt"), "l1\nl2\nl3\nl4\nl5\n").unwrap();
        std::fs::write(dir.join("empty.txt"), "").unwrap();
        let ctx = ctx_for(&dir);

        let full = ReadFileTool
            .execute(&json!({"path": "five.txt"}), &ctx)
            .unwrap();
        assert!(!full.is_error);
        assert_eq!(full.line_range, Some((1, 5)));

        let slice = ReadFileTool
            .execute(&json!({"path": "five.txt", "offset": 2, "limit": 3}), &ctx)
            .unwrap();
        assert!(!slice.is_error);
        assert_eq!(slice.line_range, Some((2, 4)));

        let empty = ReadFileTool
            .execute(&json!({"path": "empty.txt"}), &ctx)
            .unwrap();
        assert!(!empty.is_error);
        assert_eq!(empty.line_range, None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
