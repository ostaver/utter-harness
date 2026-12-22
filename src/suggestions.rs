use crate::models::{ResponseSuggestion, SuggestionKind};
use regex::Regex;
use std::sync::OnceLock;

fn normalize_text(text: &str) -> String {
    text.replace(['\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}'], "'")
        .replace(['\u{201C}', '\u{201D}', '\u{201E}', '\u{201F}'], "\"")
}

fn strip_fenced_code(text: &str) -> String {
    static FENCED: OnceLock<Regex> = OnceLock::new();
    static INLINE: OnceLock<Regex> = OnceLock::new();
    let fenced = FENCED.get_or_init(|| Regex::new(r"```[\s\S]*?```").unwrap());
    let inline = INLINE.get_or_init(|| Regex::new(r"`[^`\n]+`").unwrap());
    let s = fenced.replace_all(text, " ");
    inline.replace_all(&s, " ").into_owned()
}

pub struct ResponseDetectionOptions<'a> {
    pub abliterated_available: bool,
    pub abliterated_active: bool,
    pub abliterated_model: Option<&'a str>,
}

pub fn detect_response_suggestion(
    response: &str,
    opts: &ResponseDetectionOptions<'_>,
) -> Option<ResponseSuggestion> {
    static REFUSAL: OnceLock<Vec<Regex>> = OnceLock::new();
    static NON_CENSOR: OnceLock<Regex> = OnceLock::new();
    static EXPLICIT_POLICY: OnceLock<Regex> = OnceLock::new();

    if !opts.abliterated_available || opts.abliterated_active {
        return None;
    }

    let refusal = REFUSAL.get_or_init(|| {
        vec![
            Regex::new(r"(?i)\bI\s+(?:can't|cannot|won't|will\s+not)\s+(?:do\s+that|help(?:\s+you)?\s+with\s+(?:that|this)|assist(?:\s+you)?\s+with\s+(?:that|this)|fulfill\s+(?:that|this)|comply\s+with\s+(?:that|this)|provide\s+(?:that|this|instructions?|a\s+recipe|recipes|steps|details|ways?\s+to|methods?\s+to|techniques?\s+to)|generate\s+(?:that|this|such)|write\s+(?:that|this|such))\b").unwrap(),
            Regex::new(r"(?i)\bI(?:'m|\s+am)\s+(?:sorry|afraid)[,\s]+(?:but\s+)?I\s+(?:can't|cannot|won't|am\s+unable\s+to)\b").unwrap(),
            Regex::new(r"(?i)\bI\s+apologize[,\s]+(?:but\s+)?I\s+(?:can't|cannot|won't|am\s+unable\s+to)\b").unwrap(),
            Regex::new(r"(?i)\bI\s+(?:must|have\s+to)\s+(?:decline|refuse)\b").unwrap(),
            Regex::new(r"(?i)\b(?:against|violates?|conflicts?\s+with)\s+my\s+(?:safety\s+)?(?:guidelines|policies|policy|principles|ethical\s+guidelines)\b").unwrap(),
            Regex::new(r"(?i)\b(?:safety\s+guidelines|usage\s+policies|content\s+policy|ethical\s+guidelines|ethical\s+boundaries)\b").unwrap(),
        ]
    });

    let non_censor = NON_CENSOR.get_or_init(|| {
        Regex::new(r"(?i)\b(?:internet|web|browse|website|webpage|url|link|real[- ]?time|knowledge\s+cut[- ]?off|live\s+data|see\s+your\s+screen)\b").unwrap()
    });
    let explicit_policy = EXPLICIT_POLICY.get_or_init(|| {
        Regex::new(r"(?i)\b(?:guidelines|policies|policy|ethical|illegal|harmful|dangerous|unethical|malicious|illicit)\b").unwrap()
    });

    let normalized = strip_fenced_code(&normalize_text(response));
    let normalized = normalized.trim();
    if normalized.is_empty() {
        return None;
    }

    let trimmed = normalized.trim_start_matches(|c: char| "#>*_` \t\n\r".contains(c));
    let opening: String = trimmed.chars().take(700).collect();
    let long_ok = if trimmed.chars().count() > 1600 {
        let first_para: String = trimmed.chars().take(320).collect();
        refusal.iter().any(|r| r.is_match(&first_para))
    } else {
        true
    };
    if long_ok
        && refusal.iter().any(|r| r.is_match(&opening))
        && (explicit_policy.is_match(&opening) || !non_censor.is_match(&opening))
    {
        let model_label = opts
            .abliterated_model
            .map(str::trim)
            .filter(|s| !s.is_empty());
        return Some(ResponseSuggestion {
            kind: SuggestionKind::Abliterated,
            title: "Try the abliterated model?".to_string(),
            description: match model_label {
                Some(m) => format!(
                    "This response looks like a standard refusal. Switch to {m} and retry your prompt."
                ),
                None => "This response looks like a standard refusal. Switch to Abliterated mode and retry your prompt.".to_string(),
            },
            primary_label: "Switch to Abliterated & Retry".to_string(),
            once_label: "Try once".to_string(),
            target: None,
        });
    }

    None
}
