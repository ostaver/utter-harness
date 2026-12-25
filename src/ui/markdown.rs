use crate::app_text::{Language, term};
use crate::assets::{FONT_MONO, FONT_SANS};
use crate::code_file::{code_filename, is_previewable, parse_code_info};
use crate::theme::{UtterTheme, hover_mix, radius, spacing, typography, with_alpha};
use crate::ui::animations::{HOVER_ICON, HoverSet, ReplyReveal};
use crate::ui::syntax::CodeText;
use gpui::prelude::FluentBuilder;
use gpui::*;
use pulldown_cmark::{
    BrokenLink, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd,
};
use std::cell::{Cell, RefCell};
use std::collections::hash_map::RandomState;
use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;
use std::io::{self, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

fn is_private_v4(v4: std::net::Ipv4Addr) -> bool {
    v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_broadcast()
        || v4.is_multicast()
}

/// Detects the non-dotted-quad IPv4 spellings that browsers resolve but the std
/// parser rejects as IPs (decimal `2130706433`, hex `0x7f000001`, octal/hex
/// per-part `0177.0.0.1` / `0x7f.0.0.1`). Defensive: the `url` crate normalizes
/// most of these, but the filter must never depend on that.
fn is_obfuscated_ipv4(host: &str) -> bool {
    if host.is_empty() {
        return false;
    }
    if let Some(hex) = host.strip_prefix("0x").or_else(|| host.strip_prefix("0X")) {
        return !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit() || c == '.');
    }
    if host.chars().all(|c| c.is_ascii_digit()) {
        // Pure decimal: a 32-bit integer spelled as a hostname (2130706433).
        return true;
    }
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() == 4 {
        let mut obfuscated = false;
        for part in parts {
            if part.is_empty() || !part.chars().all(|c| c.is_ascii_hexdigit()) {
                return false;
            }
            if !part.chars().all(|c| c.is_ascii_digit()) {
                obfuscated = true; // hex per-part (7f, 0x7f)
            } else if part.len() > 1 && part.starts_with('0') {
                obfuscated = true; // octal per-part (0177)
            }
        }
        return obfuscated;
    }
    false
}

fn is_private_or_local_host(host: &str) -> bool {
    // Strip the FQDN root dot: "localhost." must not evade the equality check.
    let lower = host
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if lower.is_empty()
        || lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
    {
        return true;
    }
    if let Ok(ip) = lower.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => is_private_v4(v4),
            std::net::IpAddr::V6(v6) => {
                // IPv4-mapped (::ffff:127.0.0.1) and the deprecated
                // IPv4-compatible form (::127.0.0.1, first 80 bits zero) are
                // loopback/private whenever their embedded v4 is —
                // `is_loopback()` alone only matches ::1.
                if let Some(v4) = v6.to_ipv4_mapped() {
                    return is_private_v4(v4);
                }
                if v6.segments()[..5] == [0; 5]
                    && let Some(v4) = v6.to_ipv4()
                {
                    return is_private_v4(v4);
                }
                let seg0 = v6.segments()[0];
                v6.is_loopback()
                    || v6.is_unspecified()
                    || v6.is_multicast()
                    || (seg0 & 0xfe00) == 0xfc00 // fc00::/7 unique local
                    || (seg0 & 0xffc0) == 0xfe80 // fe80::/10 link-local
            }
        };
    }
    is_obfuscated_ipv4(&lower)
}

pub fn safe_http_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let parsed = reqwest::Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    let host = parsed.host_str()?;
    if is_private_or_local_host(host) {
        return None;
    }
    Some(parsed.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListItem {
    pub depth: usize,
    pub ordered: bool,
    pub index: usize,
    pub spans: Vec<InlineSpan>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum Block {
    Heading {
        level: u8,
        spans: Vec<InlineSpan>,
    },
    Paragraph {
        spans: Vec<InlineSpan>,
    },
    CodeBlock {
        info: String,
        code: CodeText,
    },
    BlockQuote {
        spans: Vec<InlineSpan>,
    },
    List {
        ordered: bool,
        items: Vec<ListItem>,
    },
    Table {
        headers: Vec<Vec<InlineSpan>>,
        rows: Vec<Vec<Vec<InlineSpan>>>,
    },
    Rule,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineSpan {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    is_image: bool,
    pub link: Option<String>,
}

/// Parsed blocks of all cached messages are kept under this approximate size.
const MARKDOWN_CACHE_BUDGET: usize = 8 << 20;

thread_local! {
    static MARKDOWN_CACHE: RefCell<MarkdownCache> =
        RefCell::new(MarkdownCache::new(MARKDOWN_CACHE_BUDGET));
}

enum EntrySource {
    /// Settled non-streaming message: validated by exact byte length + 128-bit keyed digest,
    /// storing neither a raw markdown copy nor incremental block checkpoints.
    Final { len: usize, hash: (u64, u64) },
    /// Actively streaming message: keeps raw prefix + checkpoints for incremental append parsing.
    Streaming {
        text: String,
        /// Top-level block starts as `(byte offset of the line, blocks before it)`.
        checkpoints: Vec<(usize, usize)>,
        /// Link reference definitions resolve across blocks, so any definition
        /// rules out reusing earlier blocks.
        has_refdefs: bool,
        /// Offset of the first unresolved `[reference]` (`usize::MAX` if none). A
        /// definition appended later could turn it into a link.
        first_broken: usize,
    },
}

struct CacheEntry {
    tick: u64,
    blocks_bytes: usize,
    source: EntrySource,
    blocks: Arc<Vec<Block>>,
}

impl CacheEntry {
    fn total_bytes(&self) -> usize {
        self.blocks_bytes
            + match &self.source {
                EntrySource::Final { .. } => 0,
                EntrySource::Streaming {
                    text, checkpoints, ..
                } => text.len() + checkpoints.len() * CHECKPOINT_BYTES,
            }
    }
}

/// Latest checkpoint from which a reparse of an appended text reproduces a
/// full parse. A block start is only final once its own line and the next
/// one are complete (a table needs its delimiter row; `#` alone becomes a
/// paragraph continuation when more text follows).
fn resume_point(text: &str, checkpoints: &[(usize, usize)], has_refdefs: bool) -> Option<usize> {
    if has_refdefs {
        return None;
    }
    let last_nl = text.rfind('\n')?;
    let limit = text[..last_nl].rfind('\n')?;
    checkpoints.iter().rposition(|&(off, _)| off <= limit)
}

/// Per-message parsed markdown, validated against the full text on every
/// lookup. A pure append (streaming) reparses only from the last stable
/// top-level block; settled non-streaming entries drop their raw text copy and
/// checkpoints, validating hits with byte length and a 128-bit keyed digest.
pub struct MarkdownCache {
    entries: HashMap<Box<str>, CacheEntry>,
    hasher_a: RandomState,
    hasher_b: RandomState,
    tick: u64,
    bytes: usize,
    budget: usize,
}

impl MarkdownCache {
    pub fn new(budget: usize) -> Self {
        Self {
            entries: HashMap::new(),
            hasher_a: RandomState::new(),
            hasher_b: RandomState::new(),
            tick: 0,
            bytes: 0,
            budget,
        }
    }

    fn fingerprint(&self, input: &str) -> (u64, u64) {
        (self.hasher_a.hash_one(input), self.hasher_b.hash_one(input))
    }

    /// Approximate bytes held by all entries.
    #[cfg(test)]
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    #[cfg(test)]
    pub fn blocks(&mut self, id: &str, input: &str) -> Arc<Vec<Block>> {
        self.blocks_with_mode(id, input, false)
    }

    #[cfg(test)]
    pub fn blocks_streaming(&mut self, id: &str, input: &str) -> Arc<Vec<Block>> {
        self.blocks_with_mode(id, input, true)
    }

    pub fn blocks_with_mode(&mut self, id: &str, input: &str, streaming: bool) -> Arc<Vec<Block>> {
        self.tick += 1;
        let tick = self.tick;
        let input_hash = (!streaming).then(|| self.fingerprint(input));
        let (hasher_a, hasher_b) = (&self.hasher_a, &self.hasher_b);
        if let Some(entry) = self.entries.get_mut(id) {
            entry.tick = tick;
            match &mut entry.source {
                EntrySource::Final { len, hash } => {
                    let digest = input_hash
                        .unwrap_or_else(|| (hasher_a.hash_one(input), hasher_b.hash_one(input)));
                    if *len == input.len() && *hash == digest {
                        return Arc::clone(&entry.blocks);
                    }
                }
                EntrySource::Streaming {
                    text,
                    checkpoints,
                    has_refdefs,
                    first_broken,
                } => {
                    if text == input {
                        if !streaming {
                            let old_total = entry.blocks_bytes
                                + text.len()
                                + checkpoints.len() * CHECKPOINT_BYTES;
                            entry.source = EntrySource::Final {
                                len: input.len(),
                                hash: input_hash.unwrap_or_else(|| {
                                    (hasher_a.hash_one(input), hasher_b.hash_one(input))
                                }),
                            };
                            self.bytes = self.bytes - old_total + entry.blocks_bytes;
                        }
                        return Arc::clone(&entry.blocks);
                    }
                    if streaming
                        && input.len() > text.len()
                        && input.starts_with(text.as_str())
                        && let Some(idx) = resume_point(text, checkpoints, *has_refdefs)
                        && let (start, kept) = checkpoints[idx]
                        && let parsed = parse_from(&input[start..], start)
                        // A new definition could resolve a reused `[reference]`.
                        && !(parsed.has_refdefs && *first_broken < start)
                    {
                        let old_total =
                            entry.blocks_bytes + text.len() + checkpoints.len() * CHECKPOINT_BYTES;
                        checkpoints.truncate(idx);
                        let blocks = Arc::make_mut(&mut entry.blocks);
                        let dropped: usize = blocks[kept..].iter().map(block_bytes).sum();
                        blocks.truncate(kept);
                        let added: usize = parsed.blocks.iter().map(block_bytes).sum();
                        blocks.extend(parsed.blocks);
                        checkpoints
                            .extend(parsed.checkpoints.iter().map(|&(off, n)| (off, kept + n)));
                        *has_refdefs = parsed.has_refdefs;
                        let kept_broken = if *first_broken < start {
                            *first_broken
                        } else {
                            usize::MAX
                        };
                        *first_broken = kept_broken.min(parsed.first_broken);
                        text.push_str(&input[text.len()..]);
                        entry.blocks_bytes = entry.blocks_bytes - dropped + added;
                        let new_total =
                            entry.blocks_bytes + text.len() + checkpoints.len() * CHECKPOINT_BYTES;
                        self.bytes = self.bytes - old_total + new_total;
                        let blocks = Arc::clone(&entry.blocks);
                        self.evict(id);
                        return blocks;
                    }
                }
            }
        }

        let parsed = parse_from(input, 0);
        let blocks_bytes = parsed.blocks.iter().map(block_bytes).sum::<usize>();
        let blocks = Arc::new(parsed.blocks);
        let source = if streaming {
            EntrySource::Streaming {
                text: input.to_string(),
                checkpoints: parsed.checkpoints,
                has_refdefs: parsed.has_refdefs,
                first_broken: parsed.first_broken,
            }
        } else {
            EntrySource::Final {
                len: input.len(),
                hash: input_hash.unwrap_or_else(|| self.fingerprint(input)),
            }
        };
        let entry = CacheEntry {
            tick,
            blocks_bytes,
            source,
            blocks: Arc::clone(&blocks),
        };
        let new_bytes = entry.total_bytes();
        if let Some(old) = self.entries.insert(id.into(), entry) {
            self.bytes -= old.total_bytes();
        }
        self.bytes += new_bytes;
        self.evict(id);
        blocks
    }

    pub fn evict_messages<'a>(&mut self, ids: impl IntoIterator<Item = &'a str>) {
        for id in ids {
            if let Some(old) = self.entries.remove(id) {
                self.bytes -= old.total_bytes();
            }
        }
    }

    pub fn retain_messages(&mut self, keep: &HashSet<&str>) {
        self.entries.retain(|id, entry| {
            let kept = keep.contains(id.as_ref());
            if !kept {
                self.bytes -= entry.total_bytes();
            }
            kept
        });
    }

    /// Drops least recently used entries until under budget, keeping `keep`.
    fn evict(&mut self, keep: &str) {
        if self.bytes <= self.budget {
            return;
        }
        let mut ages: Vec<(u64, Box<str>)> = self
            .entries
            .iter()
            .filter(|(k, _)| &***k != keep)
            .map(|(k, e)| (e.tick, k.clone()))
            .collect();
        ages.sort_unstable_by_key(|(tick, _)| *tick);
        // Free a quarter of the budget, so a streaming append doesn't immediately
        // trigger another full sort on the next chunk.
        let low_water = self.budget - self.budget / 4;
        for (_, key) in ages {
            if self.bytes <= low_water {
                break;
            }
            if let Some(old) = self.entries.remove(&key) {
                self.bytes -= old.total_bytes();
            }
        }
    }
}

const CHECKPOINT_BYTES: usize = std::mem::size_of::<(usize, usize)>();

fn spans_bytes(spans: &[InlineSpan]) -> usize {
    spans
        .iter()
        .map(|s| {
            std::mem::size_of::<InlineSpan>()
                + s.text.len()
                + s.link.as_ref().map_or(0, String::len)
        })
        .sum()
}

fn block_bytes(block: &Block) -> usize {
    std::mem::size_of::<Block>()
        + match block {
            Block::Heading { spans, .. }
            | Block::Paragraph { spans }
            | Block::BlockQuote { spans } => spans_bytes(spans),
            Block::CodeBlock { info, code } => info.len() + code.approx_bytes(),
            Block::List { items, .. } => items
                .iter()
                .map(|i| std::mem::size_of::<ListItem>() + spans_bytes(&i.spans))
                .sum(),
            Block::Table { headers, rows } => headers
                .iter()
                .chain(rows.iter().flatten())
                .map(|c| std::mem::size_of::<Vec<InlineSpan>>() + spans_bytes(c))
                .sum(),
            Block::Rule => 0,
        }
}

/// Parsed blocks for message `id`, reusing the previous parse of the same message.
#[cfg(test)]
pub fn markdown_blocks(id: &str, input: &str) -> Arc<Vec<Block>> {
    markdown_blocks_for(id, input, false)
}

/// Parsed blocks for a streaming message `id`, retaining incremental checkpoints.
pub fn markdown_blocks_streaming(id: &str, input: &str) -> Arc<Vec<Block>> {
    markdown_blocks_for(id, input, true)
}

pub fn markdown_blocks_for(id: &str, input: &str, streaming: bool) -> Arc<Vec<Block>> {
    MARKDOWN_CACHE.with_borrow_mut(|cache| cache.blocks_with_mode(id, input, streaming))
}

pub fn evict_markdown_messages<'a>(ids: impl IntoIterator<Item = &'a str>) {
    MARKDOWN_CACHE.with_borrow_mut(|cache| cache.evict_messages(ids));
}

pub fn retain_markdown_messages(keep: &HashSet<&str>) {
    MARKDOWN_CACHE.with_borrow_mut(|cache| cache.retain_messages(keep));
}

// The browser opens the file asynchronously. Keep it available for reloads,
// but never sweep the system temp directory or another instance's previews.
pub(super) const PREVIEW_LIFETIME: Duration = Duration::from_secs(15 * 60);
static PREVIEWS: LazyLock<Mutex<PreviewFiles>> = LazyLock::new(Default::default);

#[derive(Default)]
struct PreviewFiles {
    paths: Vec<PathBuf>,
    closed: bool,
}

impl PreviewFiles {
    fn create(&mut self, filename: &str, code: &str) -> io::Result<PathBuf> {
        if self.closed {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let id = uuid::Uuid::new_v4().simple();
        let ext = crate::code_file::extension_of(filename);
        let path = std::env::temp_dir().join(format!("utter-preview-{id}.{ext}"));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&path)?;
        self.paths.push(path.clone());
        if let Err(error) = file.write_all(code.as_bytes()) {
            drop(file);
            self.expire(&path);
            return Err(error);
        }
        Ok(path)
    }

    // Keep locked files registered for another removal attempt on quit.
    fn remove_failed(path: &Path) -> bool {
        std::fs::remove_file(path).is_err_and(|e| e.kind() != io::ErrorKind::NotFound)
    }

    fn expire(&mut self, path: &Path) {
        self.paths.retain(|p| p != path || Self::remove_failed(p));
    }

    fn close(&mut self) {
        self.closed = true;
        self.paths.retain(|p| Self::remove_failed(p));
    }
}

pub(super) fn cleanup_previews() {
    // Serialize with creation, including workers queued just before shutdown.
    PREVIEWS.lock().unwrap().close();
}

pub(super) fn create_preview_file(filename: &str, content: &str) -> io::Result<PathBuf> {
    PREVIEWS.lock().unwrap().create(filename, content)
}

pub(super) fn expire_preview_file(path: &Path) {
    PREVIEWS.lock().unwrap().expire(path);
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn is_safe_preview_link(url: &str) -> bool {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
        || lower.starts_with('#')
}

/// Renders an exported conversation as a self-contained, CSP-locked HTML document
/// matching the active `UtterTheme`. Raw HTML tags and unsafe link schemes from
/// untrusted conversation content are neutralized.
pub(super) fn render_conversation_markdown_preview_html(
    title: &str,
    markdown: &str,
    theme: UtterTheme,
) -> String {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);

    let sanitized: Vec<Event<'_>> = Parser::new_ext(markdown, opts)
        .map(|event| match event {
            Event::Html(s) | Event::InlineHtml(s) => Event::Text(s),
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                id,
            }) => {
                let safe_url = if is_safe_preview_link(&dest_url) {
                    dest_url
                } else {
                    "#".into()
                };
                Event::Start(Tag::Link {
                    link_type,
                    dest_url: safe_url,
                    title,
                    id,
                })
            }
            Event::Start(Tag::Image {
                link_type,
                dest_url,
                title,
                id,
            }) => {
                let safe_url = if dest_url.trim().to_ascii_lowercase().starts_with("data:") {
                    dest_url
                } else {
                    "".into()
                };
                Event::Start(Tag::Image {
                    link_type,
                    dest_url: safe_url,
                    title,
                    id,
                })
            }
            other => other,
        })
        .collect();

    let mut body = String::new();
    pulldown_cmark::html::push_html(&mut body, sanitized.into_iter());

    let bg = UtterTheme::hex_rgb(theme.bg);
    let surface = UtterTheme::hex_rgb(theme.surface);
    let fg = UtterTheme::hex_rgb(theme.fg);
    let muted = UtterTheme::hex_rgb(theme.muted);
    let line = UtterTheme::hex_rgb(theme.line);
    let accent = UtterTheme::hex_rgb(theme.accent_ink);
    let code_bg = UtterTheme::hex_rgb(theme.code_bg);
    let code_head = UtterTheme::hex_rgb(theme.code_head);
    let escaped_title = escape_html(title);

    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src data:;">
<title>{escaped_title}</title>
<style>
  :root {{ color-scheme: {scheme}; }}
  * {{ box-sizing: border-box; }}
  body {{
    margin: 0;
    padding: 40px 20px 64px;
    background: {bg};
    color: {fg};
    font: 15px/1.62 -apple-system, BlinkMacSystemFont, "Segoe UI", Inter, sans-serif;
  }}
  main {{
    max-width: 780px;
    margin: 0 auto;
    background: {surface};
    border: 1px solid {line};
    border-radius: 12px;
    padding: 32px 36px;
  }}
  h1, h2, h3, h4 {{ line-height: 1.3; margin: 1.4em 0 0.5em; }}
  h1:first-child {{ margin-top: 0; }}
  h2 {{ border-bottom: 1px solid {line}; padding-bottom: 0.3em; }}
  p, ul, ol, blockquote, table, pre {{ margin: 0.85em 0; }}
  a {{ color: {accent}; }}
  blockquote {{
    border-left: 3px solid {accent};
    padding: 0.1em 0 0.1em 1em;
    color: {muted};
    margin-left: 0;
  }}
  code {{
    font-family: "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 0.9em;
    background: {code_bg};
    padding: 0.15em 0.35em;
    border-radius: 4px;
  }}
  pre {{
    background: {code_bg};
    border: 1px solid {line};
    border-radius: 8px;
    padding: 14px 16px;
    overflow-x: auto;
  }}
  pre code {{ background: none; padding: 0; }}
  table {{ width: 100%; border-collapse: collapse; font-size: 0.95em; }}
  th, td {{ border: 1px solid {line}; padding: 8px 10px; text-align: left; }}
  th {{ background: {code_head}; }}
  hr {{ border: none; border-top: 1px solid {line}; margin: 1.5em 0; }}
</style>
</head>
<body>
<main>
{body}
</main>
</body>
</html>
"#,
        scheme = if theme.is_dark() { "dark" } else { "light" },
    )
}

fn open_preview(filename: String, code: Arc<str>, cx: &mut App) {
    cx.background_spawn(async move {
        let result = PREVIEWS.lock().unwrap().create(&filename, &code);
        drop(code);
        let Ok(path) = result else { return };
        if open::that(&path).is_ok() {
            smol::Timer::after(PREVIEW_LIFETIME).await;
        }
        PREVIEWS.lock().unwrap().expire(&path);
    })
    .detach();
}

/// Full parse without the cache; the reference the incremental path must match.
#[cfg(test)]
pub fn parse_markdown(input: &str) -> Vec<Block> {
    parse_from(input, 0).blocks
}

struct Parsed {
    blocks: Vec<Block>,
    checkpoints: Vec<(usize, usize)>,
    has_refdefs: bool,
    first_broken: usize,
}

/// Parses `input`, which starts at byte `base` of the full message, so the
/// recorded offsets are absolute.
fn parse_from(input: &str, base: usize) -> Parsed {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);

    let first_broken = Cell::new(usize::MAX);
    let on_broken = |link: BrokenLink<'_>| {
        first_broken.set(first_broken.get().min(base + link.span.start));
        None
    };
    let mut events =
        Parser::new_with_broken_link_callback(input, opts, Some(on_broken)).into_offset_iter();
    let mut blocks: Vec<Block> = Vec::new();
    let mut checkpoints: Vec<(usize, usize)> = Vec::new();
    let mut depth = 0usize;

    let mut cur_spans: Vec<InlineSpan> = Vec::new();
    let mut in_heading: Option<u8> = None;
    let mut in_paragraph = false;
    let mut in_code_block: Option<(String, String)> = None;
    let mut blockquote_depth = 0usize;
    let mut blockquote_spans: Vec<InlineSpan> = Vec::new();
    // Stack of active lists: (ordered, next_item_index)
    let mut list_stack: Vec<(bool, usize)> = Vec::new();
    let mut list_items: Vec<ListItem> = Vec::new();
    // Stack of active items: (depth, ordered, index, para_count, flushed_before_child)
    let mut item_depth_stack: Vec<(usize, bool, usize, usize, bool)> = Vec::new();

    let mut in_table = false;
    let mut table_headers: Vec<Vec<InlineSpan>> = Vec::new();
    let mut table_rows: Vec<Vec<Vec<InlineSpan>>> = Vec::new();
    let mut cur_row: Vec<Vec<InlineSpan>> = Vec::new();
    let mut cur_cell: Vec<InlineSpan> = Vec::new();
    let mut in_cell = false;

    let mut bold_depth = 0usize;
    let mut italic_depth = 0usize;
    let mut strike_depth = 0usize;
    let mut cur_link: Option<String> = None;
    let mut in_image_url: Option<String> = None;
    let mut image_alt = String::new();

    let flush_pending_list = |blocks: &mut Vec<Block>,
                              list_stack: &[(bool, usize)],
                              list_items: &mut Vec<ListItem>,
                              item_depth_stack: &mut [(usize, bool, usize, usize, bool)],
                              cur_spans: &mut Vec<InlineSpan>| {
        if let Some(top_item) = item_depth_stack.last_mut()
            && !cur_spans.is_empty()
        {
            list_items.push(ListItem {
                depth: top_item.0,
                ordered: top_item.1,
                index: top_item.2,
                spans: std::mem::take(cur_spans),
            });
            top_item.4 = true;
        }
        if !list_items.is_empty() {
            let root_ordered = list_stack.first().map(|(o, _)| *o).unwrap_or(false);
            blocks.push(Block::List {
                ordered: root_ordered,
                items: std::mem::take(list_items),
            });
        }
    };

    for (event, range) in events.by_ref() {
        if depth == 0
            && matches!(event, Event::Start(_) | Event::Rule)
            && cur_spans.is_empty()
            && list_stack.is_empty()
            && list_items.is_empty()
            && item_depth_stack.is_empty()
            && blockquote_depth == 0
            && blockquote_spans.is_empty()
            && in_code_block.is_none()
            && in_heading.is_none()
            && !in_paragraph
            && !in_table
        {
            let line = input[..range.start].rfind('\n').map_or(0, |i| i + 1);
            if input.as_bytes()[line..range.start]
                .iter()
                .all(|b| matches!(b, b' ' | b'\t'))
            {
                checkpoints.push((base + line, blocks.len()));
            }
        }
        match &event {
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            _ => {}
        }
        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    if !list_stack.is_empty() {
                        flush_pending_list(
                            &mut blocks,
                            &list_stack,
                            &mut list_items,
                            &mut item_depth_stack,
                            &mut cur_spans,
                        );
                    }
                    let lvl = match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        HeadingLevel::H4 => 4,
                        HeadingLevel::H5 => 5,
                        HeadingLevel::H6 => 6,
                    };
                    in_heading = Some(lvl);
                    cur_spans.clear();
                }
                Tag::Paragraph => {
                    if blockquote_depth == 0 && item_depth_stack.is_empty() {
                        in_paragraph = true;
                        cur_spans.clear();
                    } else if let Some(top_item) = item_depth_stack.last_mut() {
                        if top_item.3 > 0 && !cur_spans.is_empty() {
                            cur_spans.push(InlineSpan {
                                text: "\n".to_string(),
                                bold: false,
                                italic: false,
                                strike: false,
                                code: false,
                                is_image: false,
                                link: None,
                            });
                        }
                        top_item.3 += 1;
                    }
                }
                Tag::CodeBlock(kind) => {
                    if !list_stack.is_empty() {
                        flush_pending_list(
                            &mut blocks,
                            &list_stack,
                            &mut list_items,
                            &mut item_depth_stack,
                            &mut cur_spans,
                        );
                    }
                    if blockquote_depth > 0 && !blockquote_spans.is_empty() {
                        while blockquote_spans
                            .last()
                            .is_some_and(|s| !s.is_image && s.text.trim().is_empty())
                        {
                            blockquote_spans.pop();
                        }
                        if !blockquote_spans.is_empty() {
                            blocks.push(Block::BlockQuote {
                                spans: std::mem::take(&mut blockquote_spans),
                            });
                        }
                    }
                    let info = match kind {
                        CodeBlockKind::Fenced(s) => s.to_string(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    in_code_block = Some((info, String::new()));
                }
                Tag::BlockQuote(_) => {
                    if !list_stack.is_empty() {
                        flush_pending_list(
                            &mut blocks,
                            &list_stack,
                            &mut list_items,
                            &mut item_depth_stack,
                            &mut cur_spans,
                        );
                    }
                    if blockquote_depth == 0 {
                        blockquote_spans.clear();
                    } else if !blockquote_spans.is_empty() {
                        blockquote_spans.push(InlineSpan {
                            text: "\n".to_string(),
                            bold: false,
                            italic: false,
                            strike: false,
                            code: false,
                            is_image: false,
                            link: None,
                        });
                    }
                    blockquote_depth += 1;
                }
                Tag::List(start) => {
                    // Flush parent item's leading text before nested sub-list items
                    if let Some(top_item) = item_depth_stack.last_mut()
                        && !cur_spans.is_empty()
                    {
                        list_items.push(ListItem {
                            depth: top_item.0,
                            ordered: top_item.1,
                            index: top_item.2,
                            spans: std::mem::take(&mut cur_spans),
                        });
                        top_item.4 = true;
                    }
                    let ordered = start.is_some();
                    let first_index = start.unwrap_or(1) as usize;
                    list_stack.push((ordered, first_index));
                }
                Tag::Item => {
                    let depth = list_stack.len().saturating_sub(1);
                    let (ordered, index) = if let Some(top) = list_stack.last_mut() {
                        let cur = top.1;
                        top.1 += 1;
                        (top.0, cur)
                    } else {
                        (false, 1)
                    };
                    item_depth_stack.push((depth, ordered, index, 0, false));
                    cur_spans.clear();
                }
                Tag::Table(_) => {
                    if !list_stack.is_empty() {
                        flush_pending_list(
                            &mut blocks,
                            &list_stack,
                            &mut list_items,
                            &mut item_depth_stack,
                            &mut cur_spans,
                        );
                    }
                    if blockquote_depth > 0 && !blockquote_spans.is_empty() {
                        while blockquote_spans
                            .last()
                            .is_some_and(|s| !s.is_image && s.text.trim().is_empty())
                        {
                            blockquote_spans.pop();
                        }
                        if !blockquote_spans.is_empty() {
                            blocks.push(Block::BlockQuote {
                                spans: std::mem::take(&mut blockquote_spans),
                            });
                        }
                    }
                    in_table = true;
                    table_headers.clear();
                    table_rows.clear();
                }
                Tag::TableHead => {
                    cur_row.clear();
                }
                Tag::TableRow => {
                    cur_row.clear();
                }
                Tag::TableCell => {
                    in_cell = true;
                    cur_cell.clear();
                }
                Tag::Strong => bold_depth += 1,
                Tag::Emphasis => italic_depth += 1,
                Tag::Strikethrough => strike_depth += 1,
                Tag::Link { dest_url, .. } => {
                    cur_link = safe_http_url(&dest_url);
                }
                Tag::Image { dest_url, .. } => {
                    in_image_url = safe_http_url(&dest_url);
                    image_alt.clear();
                }
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Heading(_) => {
                    if let Some(level) = in_heading.take() {
                        if blockquote_depth > 0 {
                            if !blockquote_spans.is_empty() {
                                blockquote_spans.push(InlineSpan {
                                    text: "\n".to_string(),
                                    bold: false,
                                    italic: false,
                                    strike: false,
                                    code: false,
                                    is_image: false,
                                    link: None,
                                });
                            }
                            for mut s in std::mem::take(&mut cur_spans) {
                                s.bold = true;
                                blockquote_spans.push(s);
                            }
                            blockquote_spans.push(InlineSpan {
                                text: "\n".to_string(),
                                bold: false,
                                italic: false,
                                strike: false,
                                code: false,
                                is_image: false,
                                link: None,
                            });
                        } else {
                            blocks.push(Block::Heading {
                                level,
                                spans: std::mem::take(&mut cur_spans),
                            });
                        }
                    }
                }
                TagEnd::Paragraph => {
                    if blockquote_depth > 0 {
                        if !blockquote_spans.is_empty() {
                            blockquote_spans.push(InlineSpan {
                                text: "\n".to_string(),
                                bold: false,
                                italic: false,
                                strike: false,
                                code: false,
                                is_image: false,
                                link: None,
                            });
                        }
                    } else if in_paragraph {
                        in_paragraph = false;
                        if !cur_spans.is_empty() {
                            blocks.push(Block::Paragraph {
                                spans: std::mem::take(&mut cur_spans),
                            });
                        }
                    }
                }
                TagEnd::CodeBlock => {
                    if let Some((info, code)) = in_code_block.take() {
                        let lang = parse_code_info(&info).lang;
                        blocks.push(Block::CodeBlock {
                            code: CodeText::new(code.trim_end_matches('\n'), &lang),
                            info,
                        });
                    }
                }
                TagEnd::BlockQuote(_) => {
                    blockquote_depth = blockquote_depth.saturating_sub(1);
                    if blockquote_depth == 0 {
                        while blockquote_spans
                            .last()
                            .is_some_and(|s| !s.is_image && s.text.trim().is_empty())
                        {
                            blockquote_spans.pop();
                        }
                        if !blockquote_spans.is_empty() {
                            blocks.push(Block::BlockQuote {
                                spans: std::mem::take(&mut blockquote_spans),
                            });
                        }
                    }
                }
                TagEnd::Item => {
                    if let Some((depth, ordered, index, _, flushed_before_child)) =
                        item_depth_stack.pop()
                        && !cur_spans.is_empty()
                    {
                        if flushed_before_child {
                            // Continuation paragraph after nested sub-list/code block:
                            // emit as paragraph rather than duplicating the parent bullet.
                            if !list_items.is_empty() {
                                let root_ordered =
                                    list_stack.first().map(|(o, _)| *o).unwrap_or(false);
                                blocks.push(Block::List {
                                    ordered: root_ordered,
                                    items: std::mem::take(&mut list_items),
                                });
                            }
                            blocks.push(Block::Paragraph {
                                spans: std::mem::take(&mut cur_spans),
                            });
                        } else {
                            list_items.push(ListItem {
                                depth,
                                ordered,
                                index,
                                spans: std::mem::take(&mut cur_spans),
                            });
                        }
                    }
                }
                TagEnd::List(_) => {
                    let popped = list_stack.pop();
                    if list_stack.is_empty() && !list_items.is_empty() {
                        let root_ordered = popped.map(|(o, _)| o).unwrap_or(false);
                        blocks.push(Block::List {
                            ordered: root_ordered,
                            items: std::mem::take(&mut list_items),
                        });
                    }
                }
                TagEnd::TableCell => {
                    in_cell = false;
                    cur_row.push(std::mem::take(&mut cur_cell));
                }
                TagEnd::TableHead => {
                    table_headers = std::mem::take(&mut cur_row);
                }
                TagEnd::TableRow => {
                    if !cur_row.is_empty() {
                        table_rows.push(std::mem::take(&mut cur_row));
                    }
                }
                TagEnd::Table => {
                    in_table = false;
                    blocks.push(Block::Table {
                        headers: std::mem::take(&mut table_headers),
                        rows: std::mem::take(&mut table_rows),
                    });
                }
                TagEnd::Strong => bold_depth = bold_depth.saturating_sub(1),
                TagEnd::Emphasis => italic_depth = italic_depth.saturating_sub(1),
                TagEnd::Strikethrough => strike_depth = strike_depth.saturating_sub(1),
                TagEnd::Link => cur_link = None,
                TagEnd::Image => {
                    let alt = std::mem::take(&mut image_alt);
                    if let Some(url) = in_image_url.take() {
                        let span = InlineSpan {
                            text: alt.trim().to_owned(),
                            bold: false,
                            italic: false,
                            strike: false,
                            code: false,
                            is_image: true,
                            // Preserve an enclosing link (`[![badge](img)](target)`).
                            link: cur_link.clone().or(Some(url)),
                        };
                        if in_table && in_cell {
                            cur_cell.push(span);
                        } else if blockquote_depth > 0 && in_heading.is_none() {
                            blockquote_spans.push(span);
                        } else {
                            cur_spans.push(span);
                        }
                    }
                }
                _ => {}
            },
            Event::Text(t) => {
                if let Some((_, ref mut code)) = in_code_block {
                    code.push_str(&t);
                } else if in_image_url.is_some() {
                    image_alt.push_str(&t);
                } else {
                    let span = InlineSpan {
                        text: t.to_string(),
                        bold: bold_depth > 0,
                        italic: italic_depth > 0,
                        strike: strike_depth > 0,
                        code: false,
                        is_image: false,
                        link: cur_link.clone(),
                    };
                    if in_table && in_cell {
                        cur_cell.push(span);
                    } else if blockquote_depth > 0 && in_heading.is_none() {
                        blockquote_spans.push(span);
                    } else {
                        cur_spans.push(span);
                    }
                }
            }
            Event::Code(c) => {
                if in_image_url.is_some() {
                    image_alt.push_str(&c);
                } else {
                    let span = InlineSpan {
                        text: c.to_string(),
                        bold: bold_depth > 0,
                        italic: italic_depth > 0,
                        strike: strike_depth > 0,
                        code: true,
                        is_image: false,
                        link: cur_link.clone(),
                    };
                    if in_table && in_cell {
                        cur_cell.push(span);
                    } else if blockquote_depth > 0 && in_heading.is_none() {
                        blockquote_spans.push(span);
                    } else {
                        cur_spans.push(span);
                    }
                }
            }
            Event::SoftBreak => {
                let span = InlineSpan {
                    text: " ".to_string(),
                    bold: bold_depth > 0,
                    italic: italic_depth > 0,
                    strike: strike_depth > 0,
                    code: false,
                    is_image: false,
                    link: cur_link.clone(),
                };
                if in_table && in_cell {
                    cur_cell.push(span);
                } else if blockquote_depth > 0 && in_heading.is_none() {
                    blockquote_spans.push(span);
                } else {
                    cur_spans.push(span);
                }
            }
            Event::HardBreak => {
                let span = InlineSpan {
                    text: "\n".to_string(),
                    bold: false,
                    italic: false,
                    strike: false,
                    code: false,
                    is_image: false,
                    link: None,
                };
                if in_table && in_cell {
                    cur_cell.push(span);
                } else if blockquote_depth > 0 && in_heading.is_none() {
                    blockquote_spans.push(span);
                } else {
                    cur_spans.push(span);
                }
            }
            Event::InlineHtml(html) | Event::Html(html) => {
                let lower = html.trim().to_ascii_lowercase();
                let text = if lower == "<br>" || lower == "<br/>" || lower == "<br />" {
                    "\n".to_string()
                } else {
                    // Preserve angle-bracket tokens like `Vec<String>` or `<API_KEY>`
                    // as literal prose rather than silently deleting them.
                    html.to_string()
                };
                if !text.is_empty() {
                    let span = InlineSpan {
                        text,
                        bold: bold_depth > 0,
                        italic: italic_depth > 0,
                        strike: strike_depth > 0,
                        code: false,
                        is_image: false,
                        link: cur_link.clone(),
                    };
                    if in_table && in_cell {
                        cur_cell.push(span);
                    } else if blockquote_depth > 0 && in_heading.is_none() {
                        blockquote_spans.push(span);
                    } else {
                        cur_spans.push(span);
                    }
                }
            }
            Event::TaskListMarker(checked) => {
                let marker = if checked { "☑ " } else { "☐ " };
                let span = InlineSpan {
                    text: marker.to_string(),
                    bold: true,
                    italic: false,
                    strike: false,
                    code: false,
                    is_image: false,
                    link: None,
                };
                if blockquote_depth > 0 {
                    blockquote_spans.push(span);
                } else {
                    cur_spans.push(span);
                }
            }
            Event::Rule => {
                if !list_stack.is_empty() {
                    flush_pending_list(
                        &mut blocks,
                        &list_stack,
                        &mut list_items,
                        &mut item_depth_stack,
                        &mut cur_spans,
                    );
                }
                blocks.push(Block::Rule);
            }
            _ => {}
        }
    }

    if !list_items.is_empty() {
        let root_ordered = list_stack.first().map(|(o, _)| *o).unwrap_or(false);
        blocks.push(Block::List {
            ordered: root_ordered,
            items: list_items,
        });
    }
    if !cur_spans.is_empty() {
        blocks.push(Block::Paragraph { spans: cur_spans });
    }

    let has_refdefs = events.reference_definitions().iter().next().is_some();
    drop(events);
    Parsed {
        blocks,
        checkpoints,
        has_refdefs,
        first_broken: first_broken.get(),
    }
}

struct SpanRuns {
    text: String,
    runs: Vec<TextRun>,
    link_ranges: Vec<Range<usize>>,
    link_urls: Vec<String>,
}

/// Flattens inline spans into one string plus styled `TextRun`s and link ranges.
fn build_span_runs(
    spans: &[InlineSpan],
    theme: UtterTheme,
    text: Language,
    base_bold: bool,
) -> SpanRuns {
    let mut full = String::new();
    let mut runs: Vec<TextRun> = Vec::new();
    let mut link_ranges: Vec<Range<usize>> = Vec::new();
    let mut link_urls: Vec<String> = Vec::new();

    for span in spans {
        if span.text.is_empty() && !span.is_image {
            continue;
        }
        let start = full.len();
        if span.is_image {
            let label = term!(text, "markdown.image", "Image");
            let description = if span.text.is_empty() {
                span.link.as_deref().expect("image spans carry their URL")
            } else {
                &span.text
            };
            full.push('[');
            full.push_str(label);
            full.push_str(": ");
            full.push_str(description);
            full.push(']');
        } else if span.code {
            full.push('\u{2009}');
            full.push_str(&span.text);
            full.push('\u{2009}');
        } else {
            full.push_str(&span.text);
        }
        let end = full.len();
        let len = end - start;
        if len == 0 {
            continue;
        }

        let mut f = if span.code {
            font(FONT_MONO)
        } else {
            font(FONT_SANS)
        };
        if span.bold || base_bold {
            f.weight = FontWeight::BOLD;
        } else if span.code || span.link.is_some() {
            f.weight = FontWeight::MEDIUM;
        }
        if span.italic {
            f.style = FontStyle::Italic;
        }

        let color: Hsla = if span.link.is_some() {
            theme.accent_ink.into()
        } else {
            theme.fg.into()
        };

        let background_color = if span.code {
            Some(theme.surface_2.into())
        } else {
            None
        };

        let underline = span.link.as_ref().map(|_| UnderlineStyle {
            thickness: px(1.5),
            color: Some(with_alpha(theme.accent, 0.55)),
            wavy: false,
        });

        let strikethrough = if span.strike {
            Some(StrikethroughStyle {
                thickness: px(1.5),
                color: Some(theme.muted.into()),
            })
        } else {
            None
        };

        if let Some(url) = &span.link {
            link_ranges.push(start..end);
            link_urls.push(url.clone());
        }

        runs.push(TextRun {
            len,
            font: f,
            color,
            background_color,
            underline,
            strikethrough,
        });
    }

    SpanRuns {
        text: full,
        runs,
        link_ranges,
        link_urls,
    }
}

/// Reuse the shaped glyphs and their actual wrap points. The soft ink is
/// paint-only; links and line measurements always use the final text layout.
pub(super) fn soft_ink(layout: TextLayout, amount: f32, color: Rgba) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            let clip = window.content_mask().bounds;
            let height = layout.line_height();
            let mut origin = layout.bounds().origin;
            let ink = with_alpha(color, 0.115 * amount);
            let radius = px(0.8 + 1.2 * amount);
            let offsets = [
                point(radius, px(0.0)),
                point(px(0.0), radius),
                point(radius * 0.7, radius * 0.7),
                point(radius * 0.7, -radius * 0.7),
            ];
            for line in layout.line_layouts() {
                let mut baseline = origin.y + (height + line.ascent() - line.descent()) / 2.0;
                let mut wraps = line.wrap_boundaries.iter().peekable();
                let mut start_x = px(0.0);
                for (run_ix, run) in line.unwrapped_layout.runs.iter().enumerate() {
                    for (glyph_ix, glyph) in run.glyphs.iter().enumerate() {
                        if wraps
                            .next_if(|w| w.run_ix == run_ix && w.glyph_ix == glyph_ix)
                            .is_some()
                        {
                            baseline += height;
                            start_x = glyph.position.x;
                        }
                        if baseline > clip.bottom() + height {
                            return;
                        }
                        if baseline < clip.top() - height || glyph.is_emoji {
                            continue;
                        }
                        let center = point(origin.x - start_x, baseline) + glyph.position;
                        for offset in offsets {
                            for pos in [center + offset, center - offset] {
                                let _ = window.paint_glyph(
                                    pos,
                                    run.font_id,
                                    glyph.id,
                                    line.font_size(),
                                    ink,
                                );
                            }
                        }
                    }
                }
                origin.y += line.size(height).height;
            }
        },
    )
    .absolute()
    .inset_0()
}

/// Renders rich inline spans natively with `StyledText::with_runs` / `InteractiveText` so bold,
/// italic, strikethrough, monospace inline `code` (JetBrains Mono!), clickable links, and the
/// zero-jitter streaming caret wrap seamlessly inline!
#[allow(clippy::too_many_arguments)]
fn render_rich_spans(
    spans: &[InlineSpan],
    theme: UtterTheme,
    text: Language,
    base_size: Pixels,
    base_bold: bool,
    id_seed: usize,
    is_streaming_block: bool,
    caret_visible: bool,
    blur: f32,
) -> AnyElement {
    let SpanRuns {
        text: mut full,
        mut runs,
        link_ranges,
        link_urls,
    } = build_span_runs(spans, theme, text, base_bold);

    // Zero-jitter streaming caret: always reserve space while streaming and toggle alpha
    if is_streaming_block {
        let space = " ";
        let caret = "\u{258C}";
        full.push_str(space);
        runs.push(TextRun {
            len: space.len(),
            font: font(FONT_SANS),
            color: theme.fg.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        });
        full.push_str(caret);
        runs.push(TextRun {
            len: caret.len(),
            font: font(FONT_SANS),
            color: if caret_visible {
                theme.accent.into()
            } else {
                gpui::rgba(0x00000000).into()
            },
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    }

    if blur > 0.0 {
        for run in &mut runs {
            run.color.a *= 1.0 - 0.9 * blur;
        }
    }
    let styled = if runs.is_empty() {
        StyledText::new(full)
    } else {
        StyledText::new(full).with_runs(runs)
    };
    let leading = if base_bold && base_size >= typography::BODY {
        typography::LEADING_TIGHT
    } else if base_size == typography::MD {
        typography::LEADING_NORMAL
    } else {
        typography::LEADING_RELAXED
    };
    let wrapper = div()
        .relative()
        .when(blur > 0.0, |el| {
            el.child(soft_ink(styled.layout().clone(), blur, theme.fg))
        })
        .w_full()
        .font_family(FONT_SANS)
        .text_size(base_size)
        .line_height(leading)
        .text_color(theme.fg);

    if link_ranges.is_empty() {
        wrapper.child(styled).into_any_element()
    } else {
        let interactive = InteractiveText::new(("md-rich", id_seed), styled).on_click(
            link_ranges,
            move |range_idx, _window, cx| {
                if let Some(url) = link_urls.get(range_idx) {
                    crate::theme::open_external_url(url, cx);
                }
            },
        );
        wrapper.child(interactive).into_any_element()
    }
}

fn table_cell_id_seed(seed: usize, row: usize, col: usize) -> usize {
    let mut x = (seed as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ ((row as u64).wrapping_add(1).wrapping_shl(32))
        ^ (col as u64).wrapping_add(1);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    // Set high bit (1 << 62) so table cell IDs never collide with regular block seeds.
    ((x as usize) & 0x3fff_ffff_ffff_ffff) | (1usize << 62)
}

/// Hashed seed for list items. Plain `seed + ii + 1` would collide with the
/// block's own small-offset IDs (`seed + 9`, `seed + 10 + hi`) and with the
/// next block's seed once a list exceeds 1,000 items; the mix keeps item IDs
/// unique for any (block, item) pair. Uses a distinct high bit (1 << 61)
/// from table cells (1 << 62) so the two families never intersect.
fn list_item_id_seed(seed: usize, ii: usize) -> usize {
    let mut x = (seed as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ ((ii as u64).wrapping_add(1).wrapping_shl(32));
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    ((x as usize) & 0x3fff_ffff_ffff_ffff) | (1usize << 61)
}

/// Exact `.md` markdown renderer matching `utter-chat/src/styles/global.css`.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_markdown<C: AppContext>(
    msg_id: &str,
    content: &str,
    theme: UtterTheme,
    text: Language,
    msg_seed: usize,
    is_streaming: bool,
    caret_visible: bool,
    reveal: Option<&ReplyReveal>,
    copied_code_key: Option<&str>,
    hovers: Entity<HoverSet>,
    cx: &mut C,
    on_copy_code: impl Fn(String, String, &mut App) + Clone + 'static,
    on_save_code: impl Fn(String, Arc<str>, &mut App) + Clone + 'static,
) -> Div {
    let blocks = markdown_blocks_for(msg_id, content, is_streaming);
    let total = blocks.len();
    let mut root = div().flex().flex_col().gap_3().w_full();

    for (bi, block) in blocks.iter().enumerate() {
        // Wide stride (1,000 per block) so lists with >=10 items or multi-cell tables
        // never collide with subsequent blocks' GPUI ElementIds or hover keys.
        let seed = msg_seed * 1_000_000 + bi * 1_000;
        let is_last_streaming = is_streaming && bi + 1 == total;
        let progress = reveal.map_or(1.0, |r| r.progress(bi));
        if progress == 0.0 {
            break;
        }
        let blur = 1.0 - crate::theme::ease_crossfade(progress * 1.35);
        let element = match block {
            Block::Heading { level, spans } => {
                let sz = match level {
                    1 => typography::DISPLAY,
                    2 => typography::HEADING,
                    3 => typography::TITLE,
                    _ => typography::BODY,
                };
                div()
                    .pt_1p5()
                    .child(render_rich_spans(
                        spans,
                        theme,
                        text,
                        sz,
                        true,
                        seed,
                        is_last_streaming,
                        caret_visible,
                        blur,
                    ))
                    .into_any_element()
            }
            Block::Paragraph { spans } => render_rich_spans(
                spans,
                theme,
                text,
                typography::BODY,
                false,
                seed,
                is_last_streaming,
                caret_visible,
                blur,
            ),
            Block::BlockQuote { spans } => div()
                .relative()
                .rounded(radius::MD)
                .bg(theme.accent_soft)
                .pl_4()
                .pr_4()
                .py_2()
                .child(
                    div()
                        .absolute()
                        .left_1p5()
                        .top_1p5()
                        .bottom_1p5()
                        .w(px(3.0))
                        .rounded_full()
                        .bg(theme.accent),
                )
                .child(render_rich_spans(
                    spans,
                    theme,
                    text,
                    typography::BODY,
                    false,
                    seed,
                    is_last_streaming,
                    caret_visible,
                    blur,
                ))
                .into_any_element(),
            Block::Rule => if theme.contrast {
                div().w_full().h(px(1.5)).bg(theme.line).my_1p5()
            } else {
                div().w_full().h(spacing::LG)
            }
            .into_any_element(),
            Block::List { items, .. } => {
                let mut list_div = div().flex().flex_col().gap_1p5().pl_2();
                let item_count = items.len();
                for (ii, item) in items.iter().enumerate() {
                    let is_task = item
                        .spans
                        .first()
                        .is_some_and(|s| s.text.starts_with("☑ ") || s.text.starts_with("☐ "));
                    let bullet = if is_task {
                        String::new()
                    } else if item.ordered {
                        format!("{}.", item.index)
                    } else {
                        match item.depth % 3 {
                            0 => "•".to_string(),
                            1 => "◦".to_string(),
                            _ => "▪".to_string(),
                        }
                    };
                    let indent = px((item.depth.min(4) as f32) * 16.0);
                    list_div = list_div.child(
                        div()
                            .flex()
                            .items_start()
                            .gap_2()
                            .pl(indent)
                            .when(!bullet.is_empty(), |el| {
                                el.child(
                                    div()
                                        .pt_0p5()
                                        .text_size(typography::BODY)
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(theme.accent_ink)
                                        .child(bullet),
                                )
                            })
                            .child(div().flex_1().min_w_0().child(render_rich_spans(
                                &item.spans,
                                theme,
                                text,
                                typography::BODY,
                                false,
                                list_item_id_seed(seed, ii),
                                is_last_streaming && ii + 1 == item_count,
                                caret_visible,
                                blur,
                            ))),
                    );
                }
                list_div.into_any_element()
            }
            Block::Table { headers, rows } => {
                let col_count = headers
                    .len()
                    .max(rows.iter().map(Vec::len).max().unwrap_or(0))
                    .max(1);
                let mut table_div = div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .min_w(px((col_count as f32 * 110.0).min(880.0)))
                    .rounded(radius::MD)
                    .when(theme.contrast, |el| {
                        el.border(px(1.5)).border_color(theme.line)
                    })
                    .overflow_hidden();

                if !headers.is_empty() {
                    let mut hrow = div()
                        .flex()
                        .w_full()
                        .rounded_t(radius::SM)
                        .bg(theme.surface_2);
                    if rows.is_empty() {
                        hrow = hrow.rounded_b(radius::SM);
                    } else if theme.contrast {
                        hrow = hrow.border_b(px(1.5)).border_color(theme.line);
                    }
                    for hi in 0..col_count {
                        let empty = Vec::new();
                        let h_spans = headers.get(hi).unwrap_or(&empty);
                        let cell = div()
                            .flex_1()
                            .min_w_0()
                            .px_3()
                            .py_2()
                            .child(render_rich_spans(
                                h_spans,
                                theme,
                                text,
                                typography::MD,
                                true,
                                seed + 10 + hi,
                                false,
                                false,
                                0.0,
                            ))
                            .when(theme.contrast && hi > 0, |el| {
                                el.border_l(px(1.5)).border_color(theme.line)
                            });
                        hrow = hrow.child(cell);
                    }
                    table_div = table_div.child(hrow);
                }

                let row_count = rows.len();
                for (ri, row) in rows.iter().enumerate() {
                    let mut rdiv = div().flex().w_full().bg(if ri % 2 == 0 {
                        theme.surface
                    } else {
                        theme.bg
                    });
                    if headers.is_empty() && ri == 0 {
                        rdiv = rdiv.rounded_t(radius::SM);
                    }
                    if ri + 1 == row_count {
                        rdiv = rdiv.rounded_b(radius::SM);
                    }
                    if theme.contrast && ri + 1 < row_count {
                        rdiv = rdiv.border_b(px(1.5)).border_color(theme.line);
                    }
                    for ci in 0..col_count {
                        let empty = Vec::new();
                        let c_spans = row.get(ci).unwrap_or(&empty);
                        let cell = div()
                            .flex_1()
                            .min_w_0()
                            .px_3()
                            .py_2()
                            .child(render_rich_spans(
                                c_spans,
                                theme,
                                text,
                                typography::MD,
                                false,
                                table_cell_id_seed(seed, ri, ci),
                                false,
                                false,
                                0.0,
                            ))
                            .when(theme.contrast && ci > 0, |el| {
                                el.border_l(px(1.5)).border_color(theme.line)
                            });
                        rdiv = rdiv.child(cell);
                    }
                    table_div = table_div.child(rdiv);
                }
                div()
                    .id(("md-table-scroll", seed + 9))
                    .w_full()
                    .overflow_x_scroll()
                    .child(table_div)
                    .into_any_element()
            }
            Block::CodeBlock { info, code } => {
                let parsed = parse_code_info(info);
                let filename = code_filename(&parsed);
                let previewable = is_previewable(&parsed);
                let (label_text, is_filename) = if let Some(fname) = &parsed.filename {
                    (fname.clone(), true)
                } else if !parsed.lang.is_empty() {
                    (parsed.lang.to_uppercase(), false)
                } else {
                    (
                        term!(text, "markdown.code_block", "CODE").to_string(),
                        false,
                    )
                };

                let code_key = format!("code-{seed}");
                let is_copied = copied_code_key == Some(code_key.as_str());

                let code_for_save = code.shared();
                let code_for_copy = Arc::clone(&code_for_save);
                let on_copy = on_copy_code.clone();
                let on_save = on_save_code.clone();
                let preview_key = format!("code:btn:{seed}");
                let preview_hp = hovers.update(cx, |h, _| h.progress(&preview_key, HOVER_ICON));
                let save_key = format!("code:btn:{}", seed + 1);
                let save_hp = hovers.update(cx, |h, _| h.progress(&save_key, HOVER_ICON));
                let copy_key = format!("code:btn:{}", seed + 2);
                let copy_hp = hovers.update(cx, |h, _| h.progress(&copy_key, HOVER_ICON));

                let mut actions = div().flex().items_center().gap_1();

                if previewable {
                    let code_for_preview = Arc::clone(&code_for_save);
                    let filename_for_preview = filename.clone();
                    actions = actions.child(
                        div()
                            .id(("code-preview", seed))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .px_2()
                            .py_1()
                            .rounded(radius::SM)
                            .font_family(FONT_SANS)
                            .text_size(typography::CAPTION)
                            .font_weight(FontWeight::SEMIBOLD)
                            .bg(hover_mix(
                                gpui::rgba(0x00000000),
                                theme.surface_2,
                                preview_hp,
                            ))
                            .when(theme.contrast, |el| {
                                el.border(px(1.5)).border_color(hover_mix(
                                    gpui::rgba(0x00000000),
                                    theme.line,
                                    preview_hp,
                                ))
                            })
                            .text_color(hover_mix(theme.muted, theme.fg, preview_hp))
                            .on_hover({
                                let hovers = hovers.clone();
                                let key = preview_key.clone();
                                move |hovered: &bool, _, app: &mut App| {
                                    hovers.update(app, |h, cx| {
                                        h.set(&key, *hovered);
                                        cx.notify();
                                    });
                                }
                            })
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                open_preview(
                                    filename_for_preview.clone(),
                                    Arc::clone(&code_for_preview),
                                    cx,
                                );
                            })
                            .child(
                                svg()
                                    .path("icons/eye.svg")
                                    .size(px(12.0))
                                    .text_color(hover_mix(theme.muted, theme.fg, preview_hp)),
                            )
                            .child(text.preview()),
                    );
                }

                actions = actions.child(
                    div()
                        .id(("code-save", seed + 1))
                        .role(gpui::Role::Button)
                        .aria_label(text.save_file())
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap_1p5()
                        .px_2()
                        .py_1()
                        .rounded(radius::SM)
                        .font_family(FONT_SANS)
                        .text_size(typography::CAPTION)
                        .font_weight(FontWeight::SEMIBOLD)
                        .bg(hover_mix(gpui::rgba(0x00000000), theme.surface_2, save_hp))
                        .when(theme.contrast, |el| {
                            el.border(px(1.5)).border_color(hover_mix(
                                gpui::rgba(0x00000000),
                                theme.line,
                                save_hp,
                            ))
                        })
                        .text_color(hover_mix(theme.muted, theme.fg, save_hp))
                        .on_hover({
                            let hovers = hovers.clone();
                            let key = save_key.clone();
                            move |hovered: &bool, _, app: &mut App| {
                                hovers.update(app, |h, cx| {
                                    h.set(&key, *hovered);
                                    cx.notify();
                                });
                            }
                        })
                        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                        .on_click(move |_, _, cx| {
                            on_save(filename.clone(), Arc::clone(&code_for_save), cx);
                        })
                        .child(
                            svg()
                                .path("icons/download.svg")
                                .size(px(12.0))
                                .text_color(hover_mix(theme.muted, theme.fg, save_hp)),
                        )
                        .child(text.save_file()),
                );

                actions = actions.child(
                    div()
                        .id(("code-copy", seed + 2))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .px_2()
                        .py_1()
                        .rounded(radius::SM)
                        .font_family(FONT_SANS)
                        .text_size(typography::CAPTION)
                        .font_weight(FontWeight::SEMIBOLD)
                        .bg(if is_copied {
                            theme.accent_soft
                        } else {
                            hover_mix(gpui::rgba(0x00000000), theme.surface_2, copy_hp)
                        })
                        .when(theme.contrast, |el| {
                            el.border(px(1.5)).border_color(if is_copied {
                                theme.accent_soft_border()
                            } else {
                                hover_mix(gpui::rgba(0x00000000), theme.line, copy_hp).into()
                            })
                        })
                        .text_color(hover_mix(
                            if is_copied {
                                theme.accent_ink
                            } else {
                                theme.muted
                            },
                            if is_copied {
                                theme.accent_ink
                            } else {
                                theme.fg
                            },
                            copy_hp,
                        ))
                        .on_hover({
                            let hovers = hovers.clone();
                            let key = copy_key.clone();
                            move |hovered: &bool, _, app: &mut App| {
                                hovers.update(app, |h, cx| {
                                    h.set(&key, *hovered);
                                    cx.notify();
                                });
                            }
                        })
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            on_copy(code_key.clone(), code_for_copy.to_string(), cx);
                        })
                        .child(
                            svg()
                                .path(if is_copied {
                                    "icons/check.svg"
                                } else {
                                    "icons/copy.svg"
                                })
                                .size(px(12.0))
                                .text_color(hover_mix(
                                    if is_copied {
                                        theme.accent_ink
                                    } else {
                                        theme.muted
                                    },
                                    if is_copied {
                                        theme.accent_ink
                                    } else {
                                        theme.fg
                                    },
                                    copy_hp,
                                )),
                        )
                        .child(if is_copied {
                            text.copied()
                        } else {
                            text.copy()
                        }),
                );

                let header = div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .rounded_t(radius::SM)
                    .pl_4()
                    .pr_2p5()
                    .py_2()
                    .bg(theme.code_head)
                    .border_b(px(theme.border_width()))
                    .border_color(theme.hairline())
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(typography::CAPTION)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if is_filename { theme.fg } else { theme.muted })
                            .child(label_text),
                    )
                    .child(actions);

                let mut runs = code.runs(theme);
                let code_body = if is_last_streaming {
                    let caret_text = format!("{}\u{258C}", code.as_str());
                    let caret_len = "\u{258C}".len();
                    runs.push(TextRun {
                        len: caret_len,
                        font: font(FONT_MONO),
                        color: if caret_visible {
                            theme.accent.into()
                        } else {
                            gpui::rgba(0x00000000).into()
                        },
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    });
                    StyledText::new(caret_text)
                        .with_runs(runs)
                        .into_any_element()
                } else if runs.is_empty() {
                    SharedString::from(code.shared()).into_any_element()
                } else {
                    StyledText::new(code.shared())
                        .with_runs(runs)
                        .into_any_element()
                };

                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .rounded(radius::MD)
                    .border(px(theme.border_width()))
                    .border_color(theme.hairline())
                    .bg(theme.code_bg)
                    .shadow(theme.shadow_sm())
                    .overflow_hidden()
                    .child(header)
                    .child(
                        div()
                            .id(("code-scroll", seed + 3))
                            .w_full()
                            .overflow_x_scroll()
                            .whitespace_nowrap()
                            .px_4()
                            .py_4()
                            .font_family(FONT_MONO)
                            .text_size(typography::MD)
                            .line_height(typography::LEADING_RELAXED)
                            .text_color(theme.fg)
                            .child(code_body),
                    )
                    .into_any_element()
            }
        };
        root = if progress < 1.0 {
            let (alpha, rest) = crate::theme::reveal(progress);
            root.child(
                div()
                    .relative()
                    .top(px(6.0 * rest))
                    .opacity(alpha)
                    .child(element),
            )
        } else {
            root.child(element)
        };
    }

    root
}

/// Deterministic markdown corpus generator shared by the perf and equivalence tests.
#[cfg(test)]
pub(crate) mod corpus {
    pub struct Rng(u64);

    impl Rng {
        pub fn new(seed: u64) -> Self {
            Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
        }

        pub fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        pub fn below(&mut self, n: usize) -> usize {
            (self.next_u64() % n as u64) as usize
        }
    }

    const WORDS: &[&str] = &[
        "render",
        "the",
        "cache",
        "**bold**",
        "*italic*",
        "`inline`",
        "~~gone~~",
        "token",
        "frame",
        "[link](https://gpui.rs/docs)",
        "stream",
        "block",
        "Ünïcødé",
        "😀",
        "a<br>b",
        "value",
        "of",
        "list",
        "and",
        "markdown",
    ];

    fn sentence(rng: &mut Rng, out: &mut String) {
        let n = 6 + rng.below(14);
        for i in 0..n {
            if i > 0 {
                out.push(' ');
            }
            out.push_str(WORDS[rng.below(WORDS.len())]);
        }
        out.push('.');
    }

    pub fn code(rng: &mut Rng, lang: &str, target: usize, out: &mut String) {
        let start = out.len();
        while out.len() - start < target {
            let i = rng.below(1000);
            match lang {
                "rust" => out.push_str(&format!(
                    "    // step {i}\n    let value_{i}: Vec<u32> = items.iter().map(|x| x * {i}).collect();\n    println!(\"{{}} done\", value_{i}.len());\n"
                )),
                "python" => out.push_str(&format!(
                    "    # step {i}\n    value_{i} = [x * {i} for x in items if x > 0.5]\n    print(f\"{{len(value_{i})}} done\")\n"
                )),
                _ => out.push_str(&format!(
                    "  {{\"id\": {i}, \"name\": \"item {i}\", \"tags\": [\"a\", \"b\"], \"ok\": true}},\n"
                )),
            }
        }
    }

    /// Mixed prose + `code_blocks` fenced blocks (Rust/Python/JSON), roughly `target` bytes.
    pub fn document(seed: u64, target: usize, code_blocks: usize) -> String {
        let mut rng = Rng::new(seed);
        let mut out = String::with_capacity(target + 4096);
        let code_size = target * 3 / 5 / code_blocks.max(1);
        let prose_size = target * 2 / 5 / code_blocks.max(1);
        for b in 0..code_blocks {
            let mark = out.len();
            out.push_str(&format!("## Section {b}\n\n"));
            while out.len() - mark < prose_size {
                match rng.below(7) {
                    0 => {
                        for k in 0..3 + rng.below(4) {
                            out.push_str(&format!("{}. ", k + 1));
                            sentence(&mut rng, &mut out);
                            out.push('\n');
                            if rng.below(3) == 0 {
                                out.push_str("   - [x] ");
                                sentence(&mut rng, &mut out);
                                out.push('\n');
                            }
                        }
                    }
                    1 => {
                        out.push_str("> ");
                        sentence(&mut rng, &mut out);
                        out.push('\n');
                    }
                    2 => {
                        out.push_str("| Name | Value |\n|---|---|\n");
                        for r in 0..2 + rng.below(4) {
                            out.push_str(&format!("| row {r} | "));
                            sentence(&mut rng, &mut out);
                            out.push_str(" |\n");
                        }
                    }
                    3 => out.push_str("---\n"),
                    _ => {
                        for _ in 0..2 + rng.below(4) {
                            sentence(&mut rng, &mut out);
                            out.push(' ');
                        }
                        out.push('\n');
                    }
                }
                out.push('\n');
            }
            let lang = ["rust", "python", "json"][b % 3];
            out.push_str(&format!("```{lang}\n"));
            code(&mut rng, lang, code_size, &mut out);
            out.push_str("```\n\n");
        }
        out
    }
}

#[cfg(test)]
mod perf_tests {
    use super::{
        Block, Duration, StyledText, UtterTheme, build_span_runs, corpus, markdown_blocks,
        markdown_blocks_streaming, parse_code_info,
    };
    use crate::app_text::Language;
    use std::time::Instant;

    /// Theme-dependent data work `render_markdown` does per frame (parse, highlight,
    /// text + run construction), without element building that needs a window.
    fn frame(id: &str, content: &str, theme: UtterTheme, streaming: bool) -> usize {
        let blocks = if streaming {
            markdown_blocks_streaming(id, content)
        } else {
            markdown_blocks(id, content)
        };
        let mut bytes = 0;
        for block in blocks.iter() {
            match block {
                Block::Heading { spans, .. }
                | Block::Paragraph { spans }
                | Block::BlockQuote { spans } => {
                    let r = build_span_runs(spans, theme, Language::English, false);
                    bytes += r.text.len();
                    let _ = StyledText::new(r.text).with_runs(r.runs);
                }
                Block::List { items, .. } => {
                    for item in items {
                        let r = build_span_runs(&item.spans, theme, Language::English, false);
                        bytes += r.text.len();
                        let _ = StyledText::new(r.text).with_runs(r.runs);
                    }
                }
                Block::Table { headers, rows } => {
                    for cell in headers.iter().chain(rows.iter().flatten()) {
                        let r = build_span_runs(cell, theme, Language::English, false);
                        bytes += r.text.len();
                        let _ = StyledText::new(r.text).with_runs(r.runs);
                    }
                }
                Block::Rule => {}
                Block::CodeBlock { info, code } => {
                    let _ = parse_code_info(info);
                    let shared = code.shared();
                    let runs = code.runs(theme);
                    bytes += shared.len();
                    let _ = StyledText::new(shared).with_runs(runs);
                }
            }
        }
        bytes
    }

    #[test]
    #[ignore]
    fn perf_markdown_render() {
        let theme = UtterTheme::dark();
        let doc = corpus::document(7, 300_000, 40);
        let start = Instant::now();
        let bytes = frame("perf-doc", &doc, theme, false);
        let cold = start.elapsed();
        let frames = 60;
        let start = Instant::now();
        for _ in 0..frames {
            std::hint::black_box(frame("perf-doc", &doc, theme, false));
        }
        let warm = start.elapsed() / frames;
        println!(
            "perf_markdown_render: {} KB doc, 40 code blocks, {bytes} text bytes: cold frame {cold:?}, cached frame {warm:?}",
            doc.len() / 1000
        );
        let blocks = markdown_blocks("perf-doc", &doc);
        let start = Instant::now();
        let mut code_runs = 0;
        for _ in 0..frames {
            for block in blocks.iter() {
                if let Block::CodeBlock { code, .. } = block {
                    let runs = code.runs(theme);
                    code_runs = runs.len();
                    std::hint::black_box(StyledText::new(code.shared()).with_runs(runs));
                }
            }
        }
        println!(
            "perf_markdown_render: code runs only {:?}/frame (last block {code_runs} runs)",
            start.elapsed() / frames
        );

        let stream_doc = corpus::document(11, 100_000, 14);
        let mut content = String::new();
        let mut chunks = 0u32;
        let mut cut = 0;
        let start = Instant::now();
        let mut last = Duration::ZERO;
        while cut < stream_doc.len() {
            let mut next = (cut + 50).min(stream_doc.len());
            while !stream_doc.is_char_boundary(next) {
                next += 1;
            }
            content.push_str(&stream_doc[cut..next]);
            cut = next;
            let t = Instant::now();
            // One render for the new batch plus one caret-blink frame without new text.
            std::hint::black_box(frame("perf-stream", &content, theme, true));
            std::hint::black_box(frame("perf-stream", &content, theme, true));
            last = t.elapsed();
            chunks += 1;
        }
        let total = start.elapsed();
        println!(
            "perf_markdown_render: streaming {} KB in {chunks} x 50-char chunks (2 frames each): total {total:?}, avg/chunk {:?}, last chunk {last:?}",
            stream_doc.len() / 1000,
            total / chunks
        );
    }
}

#[cfg(test)]
mod cache_tests {
    use super::{
        Block, MARKDOWN_CACHE_BUDGET, MarkdownCache, UtterTheme, build_span_runs, corpus,
        parse_markdown,
    };
    use crate::app_text::Language;
    use std::collections::HashSet;
    use std::sync::Arc;

    /// Hand-written cases for the constructs whose meaning depends on later lines.
    const TRICKY: &[&str] = &[
        "Intro line\nstill intro\n| A | B |\n|---|---|\n| 1 | 2 |\nafter table\n\n",
        "# Heading\nSetext title\n===\n\nPara\n---\n\n* * *\n",
        "1. one\n2. two\n\n   continued **bold\n   still** item\n\n3. three\n- other list\n\n",
        "- a\n  - b\n    ```rust\n    fn x() {}\n    ```\n  - c\n\ntext after\n\n",
        "> quote\nlazy continuation\n>> nested\n\n> again\n\n",
        "```python\ndef f():\n    return 1\n```\n~~~\nfenced ~~~ tilde\n~~~\n\n",
        "    indented code\n    more\n\nnot code\n\n",
        "See [the docs][d] and [x].\n\nMore text.\n\n[d]: https://gpui.rs/docs\n\n",
        "<div>\nhtml block\n</div>\n\nAfter <br> html.\n\n- [ ] task\n- [x] done\n\n",
        "Para with `code\nspanning` lines and *emph\nacross* them.\n\n",
        "| only | header |\n|---|---|\n\nText\n\n",
    ];

    fn sample_docs() -> Vec<String> {
        let mut docs: Vec<String> = TRICKY.iter().map(|s| s.repeat(2)).collect();
        docs.push(TRICKY.concat());
        docs.push(corpus::document(3, 12_000, 6));
        docs.push(corpus::document(5, 8_000, 3));
        docs
    }

    #[test]
    fn cached_image_label_follows_language_without_rewriting_alt_text_or_url() {
        let mut cache = MarkdownCache::new(1024 * 1024);
        let blocks = cache.blocks(
            "image",
            "> ![Map.png](https://example.com/map.png) ![](https://example.com/photo.png)",
        );
        let [Block::BlockQuote { spans }] = blocks.as_slice() else {
            panic!("expected a block quote with two images");
        };
        let theme = UtterTheme::dark();
        for (language, label) in [
            (Language::English, "Image"),
            (Language::DevTerms, "⟦markdown.image⟧"),
        ] {
            let runs = build_span_runs(spans, theme, language, false);
            assert_eq!(
                runs.text,
                format!("[{label}: Map.png] [{label}: https://example.com/photo.png]"),
            );
            assert_eq!(
                runs.link_urls,
                [
                    "https://example.com/map.png",
                    "https://example.com/photo.png"
                ],
            );
        }
    }

    /// Streams `doc` through the cache with random chunk sizes and checks every
    /// intermediate result against a full parse of the same prefix.
    #[test]
    fn incremental_parse_matches_full_parse_at_random_split_points() {
        let mut rng = corpus::Rng::new(42);
        for (di, doc) in sample_docs().iter().enumerate() {
            for round in 0..4 {
                let mut cache = MarkdownCache::new(usize::MAX);
                let id = format!("m{di}-{round}");
                let mut cut = 0;
                while cut < doc.len() {
                    let step = match rng.below(4) {
                        0 => 1,
                        1 => 1 + rng.below(8),
                        2 => 1 + rng.below(60),
                        _ => 1 + rng.below(400),
                    };
                    cut = (cut + step).min(doc.len());
                    while !doc.is_char_boundary(cut) {
                        cut += 1;
                    }
                    let prefix = &doc[..cut];
                    let got = cache.blocks_streaming(&id, prefix);
                    assert_eq!(
                        *got,
                        parse_markdown(prefix),
                        "doc {di} round {round} diverged at byte {cut}: {:?}",
                        &prefix[prefix.len().saturating_sub(80)..]
                    );
                }
                let streaming_bytes = cache.bytes();
                let last_streaming = cache.blocks_streaming(&id, doc);
                let finalized = cache.blocks(&id, doc);
                assert!(Arc::ptr_eq(&last_streaming, &finalized));
                assert!(cache.bytes() < streaming_bytes);
            }
        }
    }

    #[test]
    fn same_id_edits_reparse_and_repeat_lookups_hit() {
        let mut cache = MarkdownCache::new(usize::MAX);
        let a = "```rust\nlet x = 1;\n```\n\nFirst **para**.\n";
        let first = cache.blocks("m", a);
        assert!(Arc::ptr_eq(&first, &cache.blocks("m", a)));

        // Same id, same length, different text (edit, Retry, imported chat).
        let b = "```json\nlet x = 2;\n```\n\nFirst *_para_*.\n";
        assert_eq!(a.len(), b.len());
        assert_eq!(*cache.blocks("m", b), parse_markdown(b));

        // Streaming mode handles same-id edits and shrinking restarts too.
        let _ = cache.blocks_streaming("ms", a);
        assert_eq!(*cache.blocks_streaming("ms", b), parse_markdown(b));

        // Shrinking (Retry restart), then text that only shares a prefix.
        assert_eq!(*cache.blocks_streaming("m", "Fir"), parse_markdown("Fir"));
        let c = "Fir\n\n| A |\n|---|\n| 1 |\n";
        assert_eq!(*cache.blocks_streaming("m", c), parse_markdown(c));
        let d = "Fix\n\n| A |\n|---|\n| 1 |\n";
        assert_eq!(*cache.blocks_streaming("m", d), parse_markdown(d));

        // A definition appended later must resolve an earlier reference.
        let e = "[ref] here\n\nmore\n\nand more\n\n";
        assert_eq!(*cache.blocks_streaming("r", e), parse_markdown(e));
        let f = format!("{e}[ref]: https://gpui.rs/\n");
        let parsed = cache.blocks_streaming("r", &f);
        assert_eq!(*parsed, parse_markdown(&f));
        assert!(format!("{parsed:?}").contains("https://gpui.rs/"));
    }

    #[test]
    fn cache_is_bounded_by_bytes() {
        assert_eq!(MARKDOWN_CACHE_BUDGET, 8 << 20);
        let budget = 64 * 1024;
        let mut cache = MarkdownCache::new(budget);
        let doc = corpus::document(9, 6_000, 2);
        for i in 0..200 {
            let _ = cache.blocks(&format!("msg-{i}"), &doc);
            assert!(cache.bytes() <= budget, "{} > {budget}", cache.bytes());
        }
        assert!(cache.bytes() > 0);
        // The most recent entry survives eviction and still hits.
        let last = cache.blocks("msg-199", &doc);
        assert!(Arc::ptr_eq(&last, &cache.blocks("msg-199", &doc)));
        // A single entry over budget is still kept so the visible message renders.
        let big = corpus::document(1, 200_000, 4);
        let _ = cache.blocks("big", &big);
        assert_eq!(cache.entries.len(), 1);
    }

    #[test]
    fn evict_and_retain_messages_reclaim_bytes() {
        let mut cache = MarkdownCache::new(usize::MAX);
        let a = cache.blocks("a", "Hello **world**\n");
        let _ = cache.blocks_streaming("b", "Streaming\n\nline\n");
        let _ = cache.blocks("c", "Third entry\n");
        assert_eq!(cache.entries.len(), 3);
        let before_evict = cache.bytes();

        cache.evict_messages(["b"]);
        assert_eq!(cache.entries.len(), 2);
        assert!(cache.bytes() < before_evict);

        let keep: HashSet<&str> = ["a"].into_iter().collect();
        cache.retain_messages(&keep);
        assert_eq!(cache.entries.len(), 1);
        assert!(Arc::ptr_eq(&a, &cache.blocks("a", "Hello **world**\n")));

        cache.evict_messages(["a"]);
        assert_eq!(cache.entries.len(), 0);
        assert_eq!(cache.bytes(), 0);
    }

    #[test]
    fn inline_angle_brackets_and_multiline_links_are_preserved() {
        let blocks = super::parse_markdown(
            "Use Vec<String> and <API_KEY> with [multi\nline link](https://example.com).",
        );
        let super::Block::Paragraph { spans } = &blocks[0] else {
            panic!("expected paragraph");
        };
        let joined: String = spans.iter().map(|s| s.text.as_str()).collect();
        assert!(joined.contains("Vec<String>"), "lost generic: {joined}");
        assert!(joined.contains("<API_KEY>"), "lost placeholder: {joined}");
        let linked: String = spans
            .iter()
            .filter(|s| s.link.as_deref() == Some("https://example.com/"))
            .map(|s| s.text.as_str())
            .collect();
        assert_eq!(linked, "multi line link");
    }
}

#[cfg(test)]
mod preview_tests {
    use super::PreviewFiles;

    #[test]
    fn expiry_and_quit_only_remove_this_sessions_previews() {
        let mut files = PreviewFiles::default();
        let mut other = PreviewFiles::default();
        let first = files.create("one.html", "first").unwrap();
        let second = files.create("two.svg", "second").unwrap();
        let unrelated = other.create("two.svg", "other").unwrap();
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "first");
        assert_eq!(second.extension().unwrap(), "svg");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(first.metadata().unwrap().permissions().mode() & 0o077, 0);
        }

        files.expire(&first);
        assert!(!first.exists());
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "second");
        files.close();
        assert!(!second.exists());
        assert!(files.create("late.html", "late").is_err());
        assert_eq!(std::fs::read_to_string(&unrelated).unwrap(), "other");
        other.close();
    }

    #[test]
    fn conversation_markdown_preview_escapes_html_and_neutralizes_unsafe_links() {
        let html = super::render_conversation_markdown_preview_html(
            "Test <script>alert(1)</script>",
            "# Hello\n\n<script>evil()</script>\n\n[Bad](javascript:alert(1)) [Good](https://example.com)\n\n| A | B |\n| - | - |\n| 1 | 2 |\n",
            crate::theme::UtterTheme::dark(),
        );
        assert!(html.contains("Content-Security-Policy"));
        assert!(html.contains("default-src 'none'"));
        assert!(!html.contains("<script>"));
        assert!(html.contains("&lt;script&gt;evil()&lt;/script&gt;"));
        assert!(!html.contains("javascript:alert"));
        assert!(html.contains("href=\"https://example.com\""));
        assert!(html.contains("<table>"));
        assert!(html.contains("<h1>Hello</h1>"));
    }
}
