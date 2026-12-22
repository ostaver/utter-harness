use regex::Regex;
use std::sync::OnceLock;

const MAX_TITLE_LENGTH: usize = 32;

fn filler_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(?:(?:hey|hi|hello|please|pls|can you|could you|would you|will you|help me|i need you to|i want you to|tell me|give me)\b[\s,:-]*)+").unwrap()
    })
}

fn leading_noise_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[\s>#*\-•`]+").unwrap())
}

fn markdown_marks_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    // Preserve underscores inside `snake_case` identifiers; only strip `*`, `` ` ``, `~`.
    RE.get_or_init(|| Regex::new(r"[`*~]+").unwrap())
}

fn whitespace_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+").unwrap())
}

fn sentence_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(.{8,}?)[.?!](?:\s|$)").unwrap())
}

fn trailing_punct_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[,:;.\-–—]+$").unwrap())
}

/// Derive a short, clean, word-safe chat title from a user prompt.
pub fn title_from(text: &str) -> String {
    let first_line = text
        .lines()
        .map(|line| {
            let s = leading_noise_regex().replace(line, "");
            let s = markdown_marks_regex().replace_all(&s, "");
            let s = whitespace_regex().replace_all(&s, " ");
            s.trim().to_string()
        })
        .find(|line| !line.is_empty())
        .unwrap_or_default();

    if first_line.is_empty() {
        return "New chat".to_string();
    }

    let mut cleaned = filler_regex().replace(&first_line, "").trim().to_string();
    if cleaned.chars().count() < 4 {
        cleaned = first_line;
    }

    if let Some(caps) = sentence_regex().captures(&cleaned)
        && let Some(m) = caps.get(1)
        && m.as_str().chars().count() <= MAX_TITLE_LENGTH
    {
        let prefix = m.as_str().trim();
        let lower_prefix = prefix.to_ascii_lowercase();
        let is_abbrev = lower_prefix.ends_with("e.g")
            || lower_prefix.ends_with("i.e")
            || lower_prefix.ends_with("vs")
            || lower_prefix.ends_with("dr")
            || lower_prefix.ends_with("mr")
            || lower_prefix.ends_with("ms");
        if !is_abbrev {
            cleaned = prefix.to_string();
        }
    }

    cleaned = trailing_punct_regex()
        .replace(&cleaned, "")
        .trim()
        .to_string();
    if cleaned.is_empty() {
        return "New chat".to_string();
    }

    // Capitalize first Unicode lowercase letter (supports English & Macedonian Cyrillic).
    let mut chars = cleaned.chars();
    if let Some(first) = chars.next()
        && first.is_lowercase()
    {
        let upper: String = first.to_uppercase().collect();
        cleaned = format!("{upper}{}", chars.as_str());
    }

    if cleaned.chars().count() <= MAX_TITLE_LENGTH {
        return cleaned;
    }

    let slice: String = cleaned.chars().take(MAX_TITLE_LENGTH).collect();
    let cut = if let Some(last_space) = slice.rfind(' ') {
        if slice[..last_space].chars().count() >= MAX_TITLE_LENGTH / 2 {
            slice[..last_space].to_string()
        } else {
            slice
        }
    } else {
        slice
    };

    let cut = cut.trim_end_matches(|c: char| ",:;.-–— \t".contains(c));
    format!("{cut}…")
}
