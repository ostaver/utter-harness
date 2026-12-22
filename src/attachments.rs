use crate::models::{AttachmentFile, BookMeta, BookTocEntry, Message};
use anyhow::{Result, bail};
use quick_xml::Reader;
use quick_xml::events::Event;
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::Path;
use uuid::Uuid;

pub const MAX_FILE_BYTES: u64 = 50 * 1024 * 1024;
/// Internal prefix emitted only by document extractors. Occurrences in source
/// text are stripped so marker-like content cannot forge page boundaries.
pub const BOOK_PAGE_MARKER_PREFIX: &str = "\u{1f}utter-page\u{1f}";
pub const MAX_CHARS_PER_FILE_NORMAL: usize = 40_000;
pub const MAX_CHARS_TOTAL_NORMAL: usize = 100_000;
pub const MAX_CHARS_PER_FILE_BOOK: usize = 6_000_000;
pub const MAX_CHARS_TOTAL_BOOK: usize = 8_000_000;

pub const SUPPORTED_EXTENSIONS: &[&str] = &[
    "pdf", "epub", "docx", "pptx", "png", "jpg", "jpeg", "webp", "gif", "bmp", "txt", "text", "md",
    "markdown", "mdx", "csv", "tsv", "json", "jsonl", "ndjson", "yaml", "yml", "toml", "ini",
    "cfg", "conf", "log", "xml", "html", "htm", "css", "js", "jsx", "mjs", "cjs", "ts", "tsx",
    "py", "rb", "go", "rs", "java", "c", "h", "cpp", "cc", "hpp", "cs", "php", "sh", "bash", "zsh",
    "sql", "r", "swift", "kt", "kts", "scala", "lua", "vue", "svelte", "astro", "tex", "srt",
    "vtt",
];

pub const MAX_IMAGE_BYTES: usize = 12 * 1024 * 1024;
/// Aggregate raw image bytes accepted in one draft/edit addition set.
pub const MAX_IMAGE_BYTES_TOTAL: u64 = 24 * 1024 * 1024;
/// Hard cap on decompressed bytes per ZIP entry (guards against Zip-Bomb OOM).
const MAX_ZIP_ENTRY_BYTES: u64 = 16 * 1024 * 1024;
/// Hard cap on total decompressed bytes across an archive.
const MAX_ZIP_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
/// Application-level PDF work/output limits (the file-size cap alone does not
/// bound page count or extracted text amplification).
const MAX_PDF_PAGES: usize = 2_000;
const MAX_PDF_OUTPUT_CHARS: usize = MAX_CHARS_PER_FILE_BOOK;

fn read_zip_entry_bounded<R: Read>(entry: R, max_bytes: u64) -> Result<String> {
    let mut buf = Vec::new();
    entry
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        bail!("Archive entry exceeds decompressed size safety limit.");
    }
    Ok(String::from_utf8(buf)
        .unwrap_or_else(|e| String::from_utf8_lossy(&e.into_bytes()).into_owned()))
}

fn decode_pdf_string(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let u16s: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_be_bytes(*c))
            .collect();
        return String::from_utf16_lossy(&u16s).trim().to_string();
    }
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let u16s: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        return String::from_utf16_lossy(&u16s).trim().to_string();
    }
    String::from_utf8_lossy(bytes)
        .replace('\0', "")
        .trim()
        .to_string()
}

fn image_data_url(mime: &str, input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out =
        String::with_capacity("data:;base64,".len() + mime.len() + input.len().div_ceil(3) * 4);
    out.push_str("data:");
    out.push_str(mime);
    out.push_str(";base64,");
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn image_mime_for_ext(ext: &str) -> Option<&'static str> {
    match ext.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        "bmp" => Some("image/bmp"),
        _ => None,
    }
}

pub fn create_pasted_image_attachment(bytes: &[u8], ext: &str) -> Result<AttachmentFile> {
    if bytes.is_empty() {
        bail!("Clipboard image is empty.");
    }
    if bytes.len() > MAX_IMAGE_BYTES {
        bail!("Image exceeds 12 MB limit.");
    }
    let ext_clean = if image_mime_for_ext(ext).is_some() {
        ext.to_ascii_lowercase()
    } else {
        "png".to_string()
    };
    let mime = image_mime_for_ext(&ext_clean).unwrap_or("image/png");
    let data_url = image_data_url(mime, bytes);
    let ts = chrono::Local::now().format("%H%M%S");
    let name = format!("pasted-image-{ts}.{ext_clean}");
    Ok(AttachmentFile {
        id: Uuid::new_v4().to_string(),
        name,
        kind: "IMAGE".to_string(),
        size: bytes.len() as u64,
        chars: 0,
        text: data_url.into(),
        truncated: None,
        book_meta: None,
        error: None,
    })
}

fn extension_lower(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default()
}

fn decode_text_bytes(bytes: &[u8]) -> Result<String> {
    // Check UTF-32 first: its LE BOM starts with the UTF-16 LE BOM.
    if bytes.starts_with(&[0xff, 0xfe, 0x00, 0x00]) || bytes.starts_with(&[0x00, 0x00, 0xfe, 0xff])
    {
        bail!("UTF-32 text is not supported; save the file as UTF-8 or UTF-16.");
    }
    let (little_endian, bom_len) = if bytes.starts_with(&[0xff, 0xfe]) {
        (true, 2)
    } else if bytes.starts_with(&[0xfe, 0xff]) {
        (false, 2)
    } else {
        (false, 0)
    };
    if bom_len != 0 {
        let payload = &bytes[bom_len..];
        if !payload.len().is_multiple_of(2) {
            bail!("UTF-16 text has an odd byte length.");
        }
        let units: Vec<u16> = payload
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                if little_endian {
                    u16::from_le_bytes([pair[0], pair[1]])
                } else {
                    u16::from_be_bytes([pair[0], pair[1]])
                }
            })
            .collect();
        return String::from_utf16(&units).map_err(|_| anyhow::anyhow!("Invalid UTF-16 text."));
    }
    // Probe the entire bounded input, not just the first 8 KiB. BOM-less
    // UTF-16 and most binary formats contain NULs and are rejected here.
    if bytes.contains(&0) {
        bail!("Binary file cannot be attached as text.");
    }
    let text = String::from_utf8_lossy(bytes);
    Ok(text.strip_prefix('\u{feff}').unwrap_or(&text).to_string())
}

pub fn extract_attachment(path: &Path, book_mode: bool) -> Result<AttachmentFile> {
    let ext = extension_lower(path);
    match ext.as_str() {
        "doc" | "ppt" | "xls" | "xlsx" | "mobi" => {
            bail!(
                ".{ext} files are not supported directly. Convert to PDF, DOCX, PPTX, EPUB, or TXT."
            );
        }
        _ => {}
    }
    if !ext.is_empty() && !SUPPORTED_EXTENSIONS.contains(&ext.as_str()) {
        bail!("Unsupported attachment extension: .{ext}");
    }
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        bail!("Attachment must be a regular file, not a link or directory.");
    }
    let size = meta.len();
    if size > MAX_FILE_BYTES {
        bail!("File exceeds 50 MB limit.");
    }

    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_string();

    if let Some(mime) = image_mime_for_ext(&ext) {
        if size > MAX_IMAGE_BYTES as u64 {
            bail!("Image exceeds 12 MB limit.");
        }
        let bytes = fs::read(path)?;
        if bytes.is_empty() {
            bail!("Image is empty.");
        }
        let data_url = image_data_url(mime, &bytes);
        return Ok(AttachmentFile {
            id: Uuid::new_v4().to_string(),
            name,
            kind: "IMAGE".to_string(),
            size,
            chars: 0,
            text: data_url.into(),
            truncated: None,
            book_meta: None,
            error: None,
        });
    }

    let limit = if book_mode {
        MAX_CHARS_PER_FILE_BOOK
    } else {
        MAX_CHARS_PER_FILE_NORMAL
    };

    let (mut text, kind, book_meta, early_truncated) = match ext.as_str() {
        "pdf" => {
            let (t, bm, trunc) = extract_pdf(path, limit)?;
            (t, "PDF".to_string(), Some(bm), trunc)
        }
        "epub" => {
            let (t, bm, trunc) = extract_epub(path, limit)?;
            (t, "EPUB".to_string(), Some(bm), trunc)
        }
        "docx" => (extract_docx(path)?, "DOCX".to_string(), None, false),
        "pptx" => {
            let (t, trunc) = extract_pptx(path, limit)?;
            (t, "PPTX".to_string(), None, trunc)
        }
        _ => {
            let bytes = fs::read(path)?;
            let t = decode_text_bytes(&bytes)
                .map_err(|error| anyhow::anyhow!("Cannot decode .{ext} as text: {error}"))?;
            let k = if ext.is_empty() {
                "Text".to_string()
            } else {
                ext.to_ascii_uppercase()
            };
            (t, k, None, false)
        }
    };

    let char_count = text.chars().count();
    let truncated = early_truncated || char_count > limit;
    if char_count > limit {
        let (boundary, _) = text.char_indices().nth(limit).unwrap();
        text.truncate(boundary);
    }

    if text.trim().is_empty() {
        bail!("No readable text in attachment.");
    }
    let chars = char_count.min(limit);
    Ok(AttachmentFile {
        id: Uuid::new_v4().to_string(),
        name,
        kind,
        size,
        chars,
        text: text.into(),
        truncated: if truncated { Some(true) } else { None },
        book_meta,
        error: None,
    })
}

fn push_pdf_bounded(
    out: &mut String,
    out_chars: &mut usize,
    text: &str,
    limit: usize,
    truncated: &mut bool,
) {
    let remaining = limit.saturating_sub(*out_chars);
    let mut chars = text.chars();
    for ch in chars.by_ref().take(remaining) {
        out.push(ch);
        *out_chars += 1;
    }
    if chars.next().is_some() {
        *truncated = true;
    }
}

fn extract_pdf(path: &Path, char_budget: usize) -> Result<(String, BookMeta, bool)> {
    let doc = lopdf::Document::load(path)?;
    let pages = doc.get_pages();
    let mut page_nums: Vec<u32> = pages.keys().copied().collect();
    page_nums.sort_unstable();

    const TRUNCATED: &str = "\n[…PDF output truncated to fit the safety budget…]";
    let cap = MAX_PDF_OUTPUT_CHARS.min(char_budget.saturating_add(TRUNCATED.chars().count()));
    let content_limit = cap.saturating_sub(TRUNCATED.chars().count());
    let mut out = String::new();
    let mut out_chars = 0usize;
    let mut truncated = page_nums.len() > MAX_PDF_PAGES;
    let mut failures = 0usize;
    let mut readable_pages = 0usize;
    for &pnum in page_nums.iter().take(MAX_PDF_PAGES) {
        if out_chars >= content_limit {
            truncated = true;
            break;
        }
        match doc.extract_text(&[pnum]) {
            Ok(extracted) => {
                let cleaned = extracted.trim().replace(BOOK_PAGE_MARKER_PREFIX, "");
                let cleaned = cleaned.trim();
                if cleaned.is_empty() {
                    continue;
                }
                readable_pages += 1;
                push_pdf_bounded(
                    &mut out,
                    &mut out_chars,
                    &format!("{BOOK_PAGE_MARKER_PREFIX}[Page {pnum}]\n{cleaned}\n\n"),
                    content_limit,
                    &mut truncated,
                );
            }
            Err(error) => {
                failures += 1;
                push_pdf_bounded(
                    &mut out,
                    &mut out_chars,
                    &format!("[Extraction failed on page {pnum}: {error}]\n\n"),
                    content_limit,
                    &mut truncated,
                );
            }
        }
        if out_chars >= content_limit {
            truncated = true;
            break;
        }
    }
    if readable_pages == 0 && failures > 0 {
        bail!("PDF text extraction failed on every attempted page ({failures} errors).");
    }
    if truncated {
        out.push_str(TRUNCATED);
    }

    let mut title = None;
    let mut author = None;
    if let Ok(info_ref) = doc.trailer.get(b"Info")
        && let Ok(obj_id) = info_ref.as_reference()
        && let Ok(lopdf::Object::Dictionary(dict)) = doc.get_object(obj_id)
    {
        if let Ok(lopdf::Object::String(bytes, _)) = dict.get(b"Title") {
            let s = decode_pdf_string(bytes);
            if !s.is_empty() {
                title = Some(s);
            }
        }
        if let Ok(lopdf::Object::String(bytes, _)) = dict.get(b"Author") {
            let s = decode_pdf_string(bytes);
            if !s.is_empty() {
                author = Some(s);
            }
        }
    }

    let book_meta = BookMeta {
        title,
        author,
        page_count: Some(page_nums.len()),
        toc: Vec::new(),
    };

    Ok((out.trim().to_string(), book_meta, truncated))
}

fn extract_docx(path: &Path) -> Result<String> {
    let file = fs::File::open(path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let xml = read_zip_entry_bounded(archive.by_name("word/document.xml")?, MAX_ZIP_ENTRY_BYTES)?;

    let mut reader = Reader::from_str(&xml);
    let mut out = String::new();
    let mut in_text = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                b"t" => in_text = true,
                b"tab" => out.push('\t'),
                b"br" => out.push('\n'),
                _ => {}
            },
            Ok(Event::Empty(e)) => match e.local_name().as_ref() {
                b"tab" => out.push('\t'),
                b"br" => out.push('\n'),
                _ => {}
            },
            Ok(Event::GeneralRef(e)) if in_text => out.push_str(&decode_html_entities(&format!(
                "&{};",
                String::from_utf8_lossy(e.as_ref())
            ))),
            Ok(Event::Text(e)) if in_text => {
                out.push_str(&e.decode()?);
            }
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                b"t" => in_text = false,
                b"p" => out.push('\n'),
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(error) => return Err(error.into()),
            _ => {}
        }
    }

    Ok(out.trim().to_string())
}

fn extract_pptx(path: &Path, char_budget: usize) -> Result<(String, bool)> {
    let file = fs::File::open(path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let mut slides: Vec<(usize, String)> = Vec::new();

    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        let name = entry.name()?.into_owned();
        if let Some(rest) = name.strip_prefix("ppt/slides/slide")
            && let Some(num_str) = rest.strip_suffix(".xml")
            && let Ok(num) = num_str.parse::<usize>()
        {
            slides.push((num, name));
        }
    }
    slides.sort_by_key(|(n, _)| *n);

    let mut out = String::new();
    let mut total_bytes = 0u64;
    let mut truncated = false;
    for (num, name) in slides {
        if total_bytes >= MAX_ZIP_TOTAL_BYTES {
            truncated = true;
            break;
        }
        let xml = read_zip_entry_bounded(
            archive.by_name(&name)?,
            MAX_ZIP_ENTRY_BYTES.min(MAX_ZIP_TOTAL_BYTES - total_bytes),
        )?;
        total_bytes += xml.len() as u64;
        let mut reader = Reader::from_str(&xml);
        let mut slide_text = String::new();
        let mut in_t = false;
        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) if e.local_name().as_ref() == b"t" => in_t = true,
                Ok(Event::GeneralRef(e)) if in_t => slide_text.push_str(&decode_html_entities(
                    &format!("&{};", String::from_utf8_lossy(e.as_ref())),
                )),
                Ok(Event::Text(e)) if in_t => {
                    slide_text.push_str(&e.decode()?);
                }
                Ok(Event::End(e)) => match e.local_name().as_ref() {
                    b"t" => in_t = false,
                    b"p" => slide_text.push('\n'),
                    _ => {}
                },
                Ok(Event::Eof) => break,
                Err(error) => return Err(error.into()),
                _ => {}
            }
        }
        let slide_text = slide_text.replace(BOOK_PAGE_MARKER_PREFIX, "");
        if !slide_text.trim().is_empty() {
            out.push_str(&format!(
                "{BOOK_PAGE_MARKER_PREFIX}[Slide {num}]\n{}\n\n",
                slide_text.trim()
            ));
            if out.chars().count() >= char_budget {
                truncated = true;
                break;
            }
        }
    }

    Ok((out.trim().to_string(), truncated))
}

fn decode_html_entities(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';').filter(|&i| i > 0 && i <= 16) {
            let ent = &after[..semi];
            let decoded: Option<String> =
                if let Some(hex) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X")) {
                    u32::from_str_radix(hex, 16)
                        .ok()
                        .and_then(char::from_u32)
                        .map(|c| c.to_string())
                } else if let Some(dec) = ent.strip_prefix('#') {
                    dec.parse::<u32>()
                        .ok()
                        .and_then(char::from_u32)
                        .map(|c| c.to_string())
                } else {
                    match ent {
                        "lt" => Some("<".into()),
                        "gt" => Some(">".into()),
                        "amp" => Some("&".into()),
                        "quot" => Some("\"".into()),
                        "apos" => Some("'".into()),
                        "nbsp" => Some(" ".into()),
                        "mdash" => Some("—".into()),
                        "ndash" => Some("–".into()),
                        "hellip" => Some("…".into()),
                        "lsquo" => Some("‘".into()),
                        "rsquo" => Some("’".into()),
                        "ldquo" => Some("“".into()),
                        "rdquo" => Some("”".into()),
                        "laquo" => Some("«".into()),
                        "raquo" => Some("»".into()),
                        "copy" => Some("©".into()),
                        "reg" => Some("®".into()),
                        "trade" => Some("™".into()),
                        "bull" => Some("•".into()),
                        "middot" => Some("·".into()),
                        "times" => Some("×".into()),
                        "divide" => Some("÷".into()),
                        "deg" => Some("°".into()),
                        "shy" => Some(String::new()),
                        _ => None,
                    }
                };
            if let Some(d) = decoded {
                out.push_str(&d);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn strip_html_text_impl(html: &str, strict: bool) -> Result<String> {
    let mut reader = Reader::from_str(html);
    // Tolerate HTML5 void tags (<meta>, <link>, <br>, <img>) without XML self-closing.
    reader.config_mut().check_end_names = false;
    reader.config_mut().allow_dangling_amp = true;
    let mut out = String::new();
    let mut skip_depth = 0usize;
    let mut bad_events = 0usize;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = e.local_name();
                let lower = String::from_utf8_lossy(name.as_ref()).to_ascii_lowercase();
                if matches!(lower.as_str(), "script" | "style" | "head") {
                    skip_depth += 1;
                } else if matches!(
                    lower.as_str(),
                    "p" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "li" | "tr" | "br"
                ) {
                    out.push('\n');
                }
            }
            Ok(Event::Empty(e)) => {
                let name = e.local_name();
                if name.as_ref().eq_ignore_ascii_case(b"br") {
                    out.push('\n');
                }
            }
            Ok(Event::End(e)) => {
                let name = e.local_name();
                let lower = String::from_utf8_lossy(name.as_ref()).to_ascii_lowercase();
                if matches!(lower.as_str(), "script" | "style" | "head") && skip_depth > 0 {
                    skip_depth -= 1;
                }
            }
            Ok(Event::GeneralRef(e)) if skip_depth == 0 => out.push_str(&decode_html_entities(
                &format!("&{};", String::from_utf8_lossy(e.as_ref())),
            )),
            Ok(Event::Text(e)) if skip_depth == 0 => {
                let raw = String::from_utf8_lossy(e.as_ref());
                out.push_str(&decode_html_entities(&raw));
            }
            Ok(Event::CData(e)) if skip_depth == 0 => {
                out.push_str(&String::from_utf8_lossy(e.as_ref()));
            }
            Ok(Event::Eof) => break,
            Err(error) => {
                if strict {
                    return Err(error.into());
                }
                bad_events += 1;
                if bad_events > 64 {
                    break;
                }
            }
            _ => {}
        }
    }
    Ok(out
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n"))
}

/// Compatibility helper for callers that want best-effort HTML text.
/// Document extraction uses [`strip_html_text_checked`] so malformed markup is
/// reported instead of silently accepted as a partial document.
#[allow(dead_code)]
pub fn strip_html_text(html: &str) -> String {
    strip_html_text_impl(html, false).unwrap_or_default()
}

pub fn strip_html_text_checked(html: &str) -> Result<String> {
    strip_html_text_impl(html, true)
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex_s) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex_s, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(&e.into_bytes()).into_owned())
}

fn resolve_epub_href(opf_dir: &str, href: &str) -> String {
    let no_frag = href.split('#').next().unwrap_or(href);
    let decoded = percent_decode(no_frag);
    let combined = if decoded.starts_with('/') {
        decoded.trim_start_matches('/').to_string()
    } else {
        format!("{opf_dir}{decoded}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for seg in combined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

fn extract_epub(path: &Path, char_budget: usize) -> Result<(String, BookMeta, bool)> {
    let file = fs::File::open(path)?;
    let mut archive = zip::ZipArchive::new(file)?;

    // Locate OPF path from META-INF/container.xml
    let mut opf_path = String::new();
    if let Ok(container) = archive.by_name("META-INF/container.xml") {
        let xml = read_zip_entry_bounded(container, 1024 * 1024)?;
        let mut reader = Reader::from_str(&xml);
        loop {
            match reader.read_event() {
                Ok(Event::Empty(e)) | Ok(Event::Start(e))
                    if e.local_name().as_ref() == b"rootfile" =>
                {
                    for attr in e.attributes() {
                        let attr = attr?;
                        if attr.key.as_ref() == b"full-path" {
                            let decoded =
                                decode_html_entities(&String::from_utf8_lossy(&attr.value));
                            opf_path = percent_decode(&decoded);
                        }
                    }
                }
                Ok(Event::Eof) => break,
                Err(error) => return Err(error.into()),
                _ => {}
            }
        }
    }

    let opf_dir = opf_path
        .rsplit_once('/')
        .map(|(d, _)| format!("{d}/"))
        .unwrap_or_default();

    let mut title = None;
    let mut author = None;
    let mut manifest: HashMap<String, String> = HashMap::new();
    let mut spine: Vec<String> = Vec::new();

    if !opf_path.is_empty()
        && let Ok(opf_file) = archive.by_name(&opf_path)
    {
        let xml = read_zip_entry_bounded(opf_file, 4 * 1024 * 1024)?;
        let mut reader = Reader::from_str(&xml);
        let mut current_tag = String::new();
        let mut metadata_text = String::new();
        let mut metadata_depth = 0usize;
        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) => {
                    let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                    if !current_tag.is_empty() {
                        metadata_depth += 1;
                    } else if matches!(tag.as_str(), "title" | "creator") {
                        current_tag = tag.clone();
                        metadata_text.clear();
                        metadata_depth = 1;
                    }
                    if tag == "item" {
                        let mut id = String::new();
                        let mut href = String::new();
                        for attr in e.attributes() {
                            let attr = attr?;
                            match attr.key.as_ref() {
                                b"id" => id = String::from_utf8_lossy(&attr.value).into_owned(),
                                b"href" => {
                                    href =
                                        decode_html_entities(&String::from_utf8_lossy(&attr.value))
                                }
                                _ => {}
                            }
                        }
                        if !id.is_empty() && !href.is_empty() {
                            manifest.insert(id, href);
                        }
                    } else if tag == "itemref" {
                        for attr in e.attributes() {
                            let attr = attr?;
                            if attr.key.as_ref() == b"idref" {
                                spine.push(String::from_utf8_lossy(&attr.value).into_owned());
                            }
                        }
                    }
                }
                Ok(Event::Empty(e)) => {
                    let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                    if tag == "item" {
                        let mut id = String::new();
                        let mut href = String::new();
                        for attr in e.attributes() {
                            let attr = attr?;
                            match attr.key.as_ref() {
                                b"id" => id = String::from_utf8_lossy(&attr.value).into_owned(),
                                b"href" => {
                                    href =
                                        decode_html_entities(&String::from_utf8_lossy(&attr.value))
                                }
                                _ => {}
                            }
                        }
                        if !id.is_empty() && !href.is_empty() {
                            manifest.insert(id, href);
                        }
                    } else if tag == "itemref" {
                        for attr in e.attributes() {
                            let attr = attr?;
                            if attr.key.as_ref() == b"idref" {
                                spine.push(String::from_utf8_lossy(&attr.value).into_owned());
                            }
                        }
                    }
                }
                Ok(Event::Text(e)) => {
                    if !current_tag.is_empty() {
                        metadata_text.push_str(&e.decode()?);
                    }
                }
                Ok(Event::GeneralRef(e)) => {
                    if !current_tag.is_empty() {
                        metadata_text.push_str(&decode_html_entities(&format!(
                            "&{};",
                            String::from_utf8_lossy(e.as_ref())
                        )));
                    }
                }
                Ok(Event::End(_)) => {
                    if !current_tag.is_empty() {
                        metadata_depth = metadata_depth.saturating_sub(1);
                        if metadata_depth == 0 {
                            let text = metadata_text.trim();
                            if !text.is_empty() {
                                match current_tag.as_str() {
                                    "title" if title.is_none() => title = Some(text.to_owned()),
                                    "creator" if author.is_none() => author = Some(text.to_owned()),
                                    _ => {}
                                }
                            }
                            metadata_text.clear();
                            current_tag.clear();
                        }
                    }
                }

                Ok(Event::Eof) => break,
                Err(error) => return Err(error.into()),
                _ => {}
            }
        }
    }

    let mut out = String::new();
    let mut toc = Vec::new();
    let mut page_idx = 0usize;

    let item_paths: Vec<String> = if !spine.is_empty() {
        spine
            .iter()
            .filter_map(|idref| manifest.get(idref))
            .map(|href| resolve_epub_href(&opf_dir, href))
            .collect()
    } else {
        let mut fallback = Vec::new();
        for i in 0..archive.len() {
            if let Ok(entry) = archive.by_index(i) {
                let n = entry.name()?.into_owned();
                if n.ends_with(".xhtml") || n.ends_with(".html") || n.ends_with(".htm") {
                    fallback.push(n);
                }
            }
        }
        fallback.sort();
        fallback
    };

    let mut total_bytes = 0u64;
    let mut failed_entries = 0usize;
    let mut truncated = false;
    let mut out_chars = 0usize;
    for item_path in item_paths {
        if total_bytes >= MAX_ZIP_TOTAL_BYTES || out_chars >= char_budget {
            truncated = true;
            break;
        }
        let Ok(entry) = archive.by_name(&item_path) else {
            failed_entries += 1;
            total_bytes = total_bytes.saturating_add(1);
            continue;
        };
        let declared = entry.size().max(1);
        let remaining = MAX_ZIP_TOTAL_BYTES - total_bytes;
        let limit = MAX_ZIP_ENTRY_BYTES.min(remaining);
        match read_zip_entry_bounded(entry, limit) {
            Ok(html) => {
                total_bytes = total_bytes.saturating_add(declared.max(html.len() as u64));
                let Ok(cleaned) = strip_html_text_checked(&html) else {
                    failed_entries += 1;
                    continue;
                };
                let text = cleaned.replace(BOOK_PAGE_MARKER_PREFIX, "");
                if text.is_empty() {
                    continue;
                }
                page_idx += 1;
                if let Some(first_line) = text.lines().next() {
                    let label: String = first_line.chars().take(80).collect();
                    if !label.is_empty() {
                        toc.push(BookTocEntry {
                            title: label,
                            page: page_idx,
                            level: 1,
                        });
                    }
                }
                let section = format!("{BOOK_PAGE_MARKER_PREFIX}[Section {page_idx}]\n{text}\n\n");
                out_chars += section.chars().count();
                out.push_str(&section);
            }
            Err(_) => {
                // Charge failed decompression too. Otherwise an archive full
                // of oversized entries can repeat the same expensive work
                // without ever advancing the total budget.
                failed_entries += 1;
                total_bytes = total_bytes.saturating_add(declared.max(limit.saturating_add(1)));
            }
        }
    }
    if page_idx == 0 && failed_entries > 0 {
        bail!("No readable EPUB sections ({failed_entries} extraction failures).");
    }
    if failed_entries > 0 {
        out.push_str(&format!(
            "\n[…{failed_entries} EPUB section(s) could not be extracted…]\n"
        ));
    }

    let book_meta = BookMeta {
        title,
        author,
        page_count: Some(page_idx.max(1)),
        toc,
    };

    Ok((out.trim().to_string(), book_meta, truncated))
}

/// Tracks text and image capacity without modifying files that already occupy it.
pub(crate) struct AttachmentBudget {
    total: usize,
    per_file: usize,
    used: usize,
    image_used: u64,
}

fn image_bytes(attachment: &AttachmentFile) -> u64 {
    // Imported JSON can lie about `size`; include an estimate from the actual
    // data URL so it cannot bypass the aggregate budget.
    let estimated = (attachment.text.len() as u64).saturating_mul(3) / 4;
    attachment.size.max(estimated)
}

impl AttachmentBudget {
    pub(crate) fn new(book_mode: bool, existing: &[AttachmentFile]) -> Self {
        let mut budget = Self::from_used(book_mode, 0);
        for att in existing {
            if att.kind == "IMAGE" {
                budget.account_staged(att);
            } else {
                budget.used = budget
                    .used
                    .saturating_add(att.text.chars().take(budget.remaining()).count());
            }
        }
        budget
    }

    pub(crate) fn from_used(book_mode: bool, used: usize) -> Self {
        let (total, per_file) = if book_mode {
            (MAX_CHARS_TOTAL_BOOK, MAX_CHARS_PER_FILE_BOOK)
        } else {
            (MAX_CHARS_TOTAL_NORMAL, MAX_CHARS_PER_FILE_NORMAL)
        };
        Self {
            total,
            per_file,
            used,
            image_used: 0,
        }
    }

    pub(crate) fn remaining(&self) -> usize {
        self.total.saturating_sub(self.used)
    }

    pub(crate) fn image_remaining(&self) -> u64 {
        MAX_IMAGE_BYTES_TOTAL.saturating_sub(self.image_used)
    }

    /// Accounts one image, returning false without mutation when it does not fit.
    pub(crate) fn fit_image(&mut self, attachment: &AttachmentFile) -> bool {
        let bytes = image_bytes(attachment);
        if bytes > self.image_remaining() {
            return false;
        }
        self.image_used = self.image_used.saturating_add(bytes);
        true
    }

    /// Preflight without mutating file payloads. Limits may have changed since extraction.
    pub(crate) fn account_draft(&mut self, staged: &[AttachmentFile]) -> bool {
        let mut fits = true;
        for file in staged {
            if file.kind == "IMAGE" {
                fits &= self.fit_image(file);
            } else {
                fits &= file.chars > 0 && file.chars <= self.remaining().min(self.per_file);
                self.account_staged(file);
            }
        }
        fits
    }

    // Count staged files as they would fit the current mode without modifying
    // their payloads: a previously staged Book file can exceed this mode's cap.
    pub(crate) fn account_staged(&mut self, attachment: &AttachmentFile) {
        if attachment.kind == "IMAGE" {
            self.image_used = self.image_used.saturating_add(image_bytes(attachment));
        } else {
            self.used = self
                .used
                .saturating_add(attachment.chars.min(self.per_file));
        }
    }

    pub(crate) fn remove_staged(&mut self, attachment: &AttachmentFile) {
        if attachment.kind == "IMAGE" {
            self.image_used = self.image_used.saturating_sub(image_bytes(attachment));
        } else {
            self.used = self
                .used
                .saturating_sub(attachment.chars.min(self.per_file));
        }
    }

    pub(crate) fn fit_staged(&mut self, attachment: &mut AttachmentFile) -> bool {
        if attachment.kind == "IMAGE" {
            return !self.fit_image(attachment);
        }
        let limit = self.remaining().min(self.per_file);
        let trimmed = attachment.chars > limit;
        if trimmed {
            let actual = attachment.text.chars().count();
            let new_chars = limit.min(actual);
            if let Some((boundary, _)) = attachment.text.char_indices().nth(new_chars) {
                attachment.text = attachment.text[..boundary].into();
            }
            attachment.chars = new_chars;
            attachment.truncated = Some(true);
        }
        self.account_staged(attachment);
        trimmed
    }
}

pub fn fit_attachments_to_budget(attachments: &mut Vec<AttachmentFile>, book_mode: bool) -> bool {
    fit_additions_to_budget(&[], attachments, book_mode)
}

/// Editing may add files, but must never truncate a previously sent attachment,
/// even if the user has since left Book mode. Excess new images are rejected as
/// a set; images cannot be safely truncated like UTF-8 text.
pub(crate) fn fit_additions_to_budget(
    existing: &[AttachmentFile],
    additions: &mut Vec<AttachmentFile>,
    book_mode: bool,
) -> bool {
    let mut budget = AttachmentBudget::new(book_mode, existing);
    let mut trimmed_any = false;
    let mut kept = Vec::with_capacity(additions.len());
    for mut att in additions.drain(..) {
        if att.kind == "IMAGE" {
            if budget.fit_image(&att) {
                kept.push(att);
            } else {
                trimmed_any = true;
            }
        } else {
            trimmed_any |= budget.fit_staged(&mut att);
            kept.push(att);
        }
    }
    *additions = kept;
    trimmed_any
}

fn escape_xml_attr(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\t' => out.push_str("&#9;"),
            c if c.is_control() => out.push_str(&format!("&#{};", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub(crate) fn is_valid_image_data_url(raw: &str) -> bool {
    let Some(rest) = raw.strip_prefix("data:image/") else {
        return false;
    };
    let Some((mime, payload)) = rest.split_once(";base64,") else {
        return false;
    };
    if !matches!(mime, "png" | "jpeg" | "webp" | "gif" | "bmp")
        || payload.is_empty()
        || !payload.len().is_multiple_of(4)
        || raw.len() > MAX_IMAGE_BYTES.div_ceil(3) * 4 + 64
    {
        return false;
    }
    let first_pad = payload.find('=').unwrap_or(payload.len());
    payload.len() - first_pad <= 2
        && payload[first_pad..].bytes().all(|b| b == b'=')
        && payload[..first_pad]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
}

/// Structured text + validated image data URLs for model wire serialization.
/// Keeping images out of `content` prevents in-band `<image_data_url>` tag
/// injection or silent text deletion when user text or documents mention that tag.
pub fn message_parts_for_model(msg: &Message, book_mode: bool) -> (String, Vec<String>) {
    let mut out = msg.content.trim().to_string();
    let mut images = Vec::new();
    if msg.attachments.is_empty() {
        return (out, images);
    }

    let per_file_limit = if book_mode {
        MAX_CHARS_PER_FILE_BOOK
    } else {
        MAX_CHARS_PER_FILE_NORMAL
    };

    for att in &msg.attachments {
        if att.text.trim().is_empty() {
            continue;
        }
        if att.kind == "IMAGE" {
            let url = att.text.trim();
            if is_valid_image_data_url(url) {
                images.push(url.to_string());
                continue;
            }
            let block = format!(
                "<document name=\"{}\" type=\"IMAGE\">\n[Invalid or unsupported image payload omitted]\n</document>",
                escape_xml_attr(&att.name)
            );
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str(&block);
        } else {
            let body: String = att.text.chars().take(per_file_limit).collect();
            let block = format!(
                "<document name=\"{}\" type=\"{}\">\n{}\n</document>",
                escape_xml_attr(&att.name),
                escape_xml_attr(&att.kind),
                body
            );
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str(&block);
        }
    }

    (out, images)
}

#[cfg(test)]
pub fn message_for_model(msg: &Message, book_mode: bool) -> String {
    let mut out = msg.content.trim().to_string();
    if msg.attachments.is_empty() {
        return out;
    }

    let per_file_limit = if book_mode {
        MAX_CHARS_PER_FILE_BOOK
    } else {
        MAX_CHARS_PER_FILE_NORMAL
    };

    for att in &msg.attachments {
        if att.text.trim().is_empty() {
            continue;
        }
        let block = if att.kind == "IMAGE" {
            let url = att.text.trim();
            if is_valid_image_data_url(url) {
                format!("<image_data_url>{url}</image_data_url>")
            } else {
                format!(
                    "<document name=\"{}\" type=\"IMAGE\">\n[Invalid or unsupported image payload omitted]\n</document>",
                    escape_xml_attr(&att.name)
                )
            }
        } else {
            let body: String = att.text.chars().take(per_file_limit).collect();
            format!(
                "<document name=\"{}\" type=\"{}\">\n{}\n</document>",
                escape_xml_attr(&att.name),
                escape_xml_attr(&att.kind),
                body
            )
        };
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&block);
    }

    out
}

#[cfg(test)]
mod regression_tests {
    use super::*;

    fn attachment(kind: &str, size: u64, text: &str) -> AttachmentFile {
        AttachmentFile {
            id: uuid::Uuid::new_v4().to_string(),
            name: format!("file.{}", kind.to_ascii_lowercase()),
            kind: kind.into(),
            size,
            chars: text.chars().count(),
            text: text.into(),
            truncated: None,
            book_meta: None,
            error: None,
        }
    }

    #[test]
    fn aggregate_images_reject_new_payloads_without_touching_existing() {
        let existing = vec![attachment("IMAGE", MAX_IMAGE_BYTES_TOTAL, "old")];
        let old_text = existing[0].text.clone();
        let mut additions = vec![attachment("IMAGE", 1, "new")];
        assert!(fit_additions_to_budget(&existing, &mut additions, false));
        assert!(additions.is_empty());
        assert_eq!(existing[0].text, old_text);

        let mut pair = vec![
            attachment("IMAGE", MAX_IMAGE_BYTES_TOTAL, "first"),
            attachment("IMAGE", 1, "second"),
        ];
        assert!(fit_attachments_to_budget(&mut pair, false));
        assert_eq!(pair.len(), 1);
        assert_eq!(pair[0].text.as_ref(), "first");
    }

    #[test]
    fn text_validation_supports_utf16_and_scans_past_eight_kib() {
        let dir = std::env::temp_dir().join(format!("utter-att-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let utf16 = dir.join("utf16.txt");
        let mut bytes = vec![0xff, 0xfe];
        for unit in "hello".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        fs::write(&utf16, bytes).unwrap();
        let parsed = extract_attachment(&utf16, false).unwrap();
        assert_eq!(parsed.text.as_ref(), "hello");

        let late_nul = dir.join("late.txt");
        let mut binary = vec![b'a'; 9000];
        binary.push(0);
        fs::write(&late_nul, binary).unwrap();
        assert!(extract_attachment(&late_nul, false).is_err());
        let unknown = dir.join("payload.exe");
        fs::write(&unknown, b"text").unwrap();
        assert!(extract_attachment(&unknown, false).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrapper_metadata_is_escaped_and_bad_images_are_omitted() {
        let msg = serde_json::from_value::<Message>(serde_json::json!({
            "id": "m", "role": "user", "content": "",
            "attachments": [{
                "id": "a", "name": "a\"&<\n.txt", "kind": "TXT",
                "size": 1, "chars": 1, "text": "x"
            }, {
                "id": "b", "name": "bad.png", "kind": "IMAGE",
                "size": 4, "chars": 0, "text": "data:image/png;base64,not-base64"
            }]
        }))
        .unwrap();
        let rendered = message_for_model(&msg, false);
        assert!(rendered.contains("&quot;"));
        assert!(rendered.contains("&amp;"));
        assert!(rendered.contains("&lt;"));
        assert!(rendered.contains("&#10;"));
        assert!(rendered.contains("Invalid or unsupported image payload omitted"));
        assert!(!rendered.contains("not-base64"));
    }

    #[test]
    fn strict_html_rejects_malformed_markup() {
        assert!(strip_html_text_checked("<").is_err());
        assert!(
            strip_html_text_checked("<p>Hello&nbsp;</p>")
                .unwrap()
                .contains("Hello")
        );
    }
}
