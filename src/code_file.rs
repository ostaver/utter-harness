use regex::Regex;
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeInfo {
    pub lang: String,
    pub filename: Option<String>,
}

fn keyed_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)\b(?:title|file|filename|name)=(?:"([^"]+)"|'([^']+)'|(\S+))"#).unwrap()
    })
}

fn bare_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[^\s{}]+\.[A-Za-z0-9]{1,10}$").unwrap())
}

fn safe_ext_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z0-9]{1,8}$").unwrap())
}

pub fn sanitize_filename(value: &str) -> Option<String> {
    let base = value.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base
        .chars()
        .filter(|&c| {
            !matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')
                && !(c as u32 <= 0x1f || c as u32 == 0x7f)
        })
        .collect();
    let trimmed = cleaned.trim_matches(|c: char| c.is_whitespace() || c == '.');
    let truncated: String = trimmed.chars().take(120).collect();
    let final_name = truncated
        .trim_end_matches(|c: char| c.is_whitespace() || c == '.')
        .to_string();
    if final_name.is_empty() {
        return None;
    }
    // DOS reserved names only exist on Windows; on Unix `aux.rs` is legal.
    if cfg!(windows) && crate::harness::executor::is_windows_reserved_name(&final_name) {
        Some(format!("_{final_name}"))
    } else {
        Some(final_name)
    }
}

pub fn extension_of(filename: &str) -> String {
    match filename.rfind('.') {
        Some(dot) if dot > 0 => filename[dot + 1..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

pub fn parse_code_info(info: &str) -> CodeInfo {
    let trimmed = info.trim();
    let keyed = keyed_name_re().captures(trimmed);
    let mut raw_name = keyed.as_ref().and_then(|c| {
        c.get(1)
            .or_else(|| c.get(2))
            .or_else(|| c.get(3))
            .map(|m| m.as_str().to_string())
    });

    let without_keyed = if let Some(c) = keyed {
        let full = c.get(0).unwrap();
        format!("{} {}", &trimmed[..full.start()], &trimmed[full.end()..])
    } else {
        trimmed.to_string()
    };

    let tokens: Vec<&str> = without_keyed.split_whitespace().collect();
    let first = tokens.first().copied().unwrap_or("");
    let rest = if tokens.len() > 1 { &tokens[1..] } else { &[] };

    let mut lang = first.to_string();
    if let Some(colon) = first.find(':')
        && colon > 0
    {
        lang = first[..colon].to_string();
        if raw_name.is_none() {
            raw_name = Some(first[colon + 1..].to_string());
        }
    }

    if raw_name.is_none()
        && let Some(found) = rest.iter().find(|t| bare_name_re().is_match(t))
    {
        raw_name = Some((*found).to_string());
    }

    if raw_name.is_none() && bare_name_re().is_match(first) {
        raw_name = Some(first.to_string());
        lang = extension_of(first);
    }

    CodeInfo {
        lang: lang.to_ascii_lowercase(),
        filename: raw_name.and_then(|n| sanitize_filename(&n)),
    }
}

pub fn code_filename(info: &CodeInfo) -> String {
    if let Some(name) = &info.filename {
        return name.clone();
    }
    match info.lang.as_str() {
        "dockerfile" => return "Dockerfile".to_string(),
        "makefile" => return "Makefile".to_string(),
        _ => {}
    }
    let ext = match info.lang.as_str() {
        "javascript" => "js",
        "typescript" => "ts",
        "python" => "py",
        "ruby" => "rb",
        "rust" => "rs",
        "golang" => "go",
        "kotlin" => "kt",
        "csharp" | "c#" => "cs",
        "c++" => "cpp",
        "shell" | "bash" | "zsh" => "sh",
        "console" | "text" | "plaintext" | "plain" | "code" | "output" => "txt",
        "powershell" | "pwsh" => "ps1",
        "yaml" => "yml",
        "markdown" => "md",
        "htm" | "xhtml" => "html",
        other if safe_ext_re().is_match(other) => other,
        _ => "txt",
    };
    format!("snippet.{ext}")
}

pub fn is_previewable(info: &CodeInfo) -> bool {
    let ext = extension_of(&code_filename(info));
    matches!(ext.as_str(), "html" | "htm" | "xhtml" | "svg")
}
