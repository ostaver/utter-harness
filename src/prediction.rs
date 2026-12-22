//! Model-facing copy and validation. Never localize the control protocol.
use regex::Regex;
use std::sync::LazyLock;

const SKIP: &str = "NO_PREDICTION";
const MAX_CHOICES: usize = 4;
const MAX_LENGTH: usize = 500;

pub fn prompt(alternatives: bool) -> String {
    let (request, constraints) = if alternatives {
        (
            "Reply with up to 4 different messages they might send next, one per line, most likely first, each exactly as the user would type it.",
            "- Make each line a different next step or intent, never a rewording of another line. Include only plausible ones; fewer lines is fine.\n- One message per line. No numbering, bullets, quotes, preamble, or markdown.\n- Keep each short; usually under 20 words.",
        )
    } else {
        (
            "Reply with that message only, exactly as the user would type it.",
            "- One line. No quotes, preamble, or markdown.\n- Keep it short; usually under 20 words.",
        )
    };
    format!(
        r#"<composer-prediction>
Predict the user's next message in this conversation. {request}
- Write as the user: their voice, language, tone, and typical length, judged only from messages they typed themselves. Mirror how they phrase requests.
- Follow up on the latest assistant reply: approve, redirect, ask for the next step, or report a result.
{constraints}
- The user is the person at the keyboard. Messages attributed to another agent, session, or tool are relayed, not theirs: `<irc>` blocks, and pasted notes headed with a sender (e.g. "Note from the build session: …", "From LEAD: …"). Never predict a relay or write in its sender's voice.
- No confident guess: reply exactly {SKIP}
</composer-prediction>"#
    )
}

fn single(reply: &str) -> Option<String> {
    static SPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
    static SECRET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\$\$.+?\$\$").unwrap());
    let collapsed = SPACE.replace_all(reply.trim(), " ");
    let mut text = collapsed.as_ref();
    for (left, right) in [('"', '"'), ('“', '”'), ('`', '`')] {
        if let Some(inner) = text.strip_prefix(left).and_then(|s| s.strip_suffix(right)) {
            text = inner.trim();
            break;
        }
    }
    if text.is_empty()
        || text.contains(SKIP)
        || text.chars().count() > MAX_LENGTH
        || SECRET.is_match(text)
    {
        return None;
    }
    Some(text.to_owned())
}

pub fn parse(reply: &str, alternatives: bool) -> Vec<String> {
    static CONTROLS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?:\x1b\]|\x9d)[^\x07\x1b]*(?:\x07|\x1b\\)|(?:\x1b\[|\x9b)[0-?]*[ -/]*[@-~]|[\p{Cc}&&[^\s]]"
    ).unwrap()
    });
    static MARKER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*(?:[-*•]|[0-9]{1,2}[.)])\s+").unwrap());
    static SEPARATOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}]+").unwrap());
    let clean = CONTROLS.replace_all(reply, "");
    if !alternatives {
        return single(&clean).into_iter().collect();
    }
    let mut lines = clean
        .lines()
        .map(|line| MARKER.replace(line, ""))
        .filter(|line| !line.trim().is_empty())
        .enumerate()
        .peekable();
    let mut choices = Vec::new();
    let mut seen = Vec::new();
    while let Some((i, line)) = lines.next() {
        if choices.is_empty() && line.contains(SKIP) {
            break;
        }
        let Some(text) = single(&line) else { continue };
        if i == 0 && lines.peek().is_some() && text.ends_with(':') {
            continue;
        }
        let lower = text.to_lowercase();
        let normalized = SEPARATOR.replace_all(&lower, " ");
        let key = normalized.trim();
        let key = if key.is_empty() { &text } else { key };
        if seen.iter().any(|previous| previous == key) {
            continue;
        }
        seen.push(key.to_owned());
        choices.push(text);
        if choices.len() == MAX_CHOICES {
            break;
        }
    }
    choices
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn single_line_limits_and_redactions() {
        assert_eq!(
            parse("\x1b[31m“  try\n\t again ”\x1b[0m", false),
            ["try again"]
        );
        assert_eq!(parse("`a\0b`", false), ["ab"]);
        assert_eq!(parse(" \"hello\" ", false), ["hello"]);
        assert_eq!(parse(&"é".repeat(500), false), ["é".repeat(500)]);
        for bad in [
            " ",
            "``",
            "say NO_PREDICTION",
            "copy $$SEC1$$",
            "$$token with spaces$$",
            &"é".repeat(501),
        ] {
            assert!(parse(bad, false).is_empty());
        }
    }
    #[test]
    fn ranked_choices_drop_preamble_duplicates_and_declines() {
        let reply = "\nOptions:\r\n1) FIX it!\n- fix-it\n* $$SEC4$$\n• Да\n12. ДА?\nNO_PREDICTION\n?\n!\nextra";
        assert_eq!(parse(reply, true), ["FIX it!", "Да", "?", "!"]);
        for bad in [
            "\n- NO_PREDICTION\ntry again",
            "Choices:\n$$SEC1$$\nNO_PREDICTION\ntry again",
            "\n\n",
        ] {
            assert!(parse(bad, true).is_empty());
        }
        assert_eq!(parse("do this:", true), ["do this:"]);
    }
}
