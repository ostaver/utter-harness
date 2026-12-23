//! HTML-to-Markdown, readability scoring, JSON-LD, RSS/Atom, link extraction,
//! challenge/SPA classification, and query-focused web content extraction.
//!
//! Inspired by `oh-my-pi`'s reader/scraper pipeline: prunes redundant metadata,
//! surfaces schema.org JSON-LD (products, prices, articles, FAQs) and price meta
//! tags, strips scripts/nav/boilerplate, preserves code block languages and
//! tables, detects anti-bot/JS-challenge pages cleanly, resolves relative links,
//! and converts semantic HTML into clean, token-efficient Markdown.

use quick_xml::Reader;
use quick_xml::events::Event;
use reqwest::Url;
use serde_json::Value;
use std::collections::HashSet;

/// Extracted page representation ready for caching, query-focusing, or slicing.
#[derive(Debug, Clone)]
pub struct ExtractedHtml {
    pub title: Option<String>,
    pub markdown_alternate: Option<String>,
    pub markdown: String,
    pub body_text_len: usize,
    pub links: Vec<(String, String)>,
}

/// Classification of pages that cannot be read via static HTTP fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageBlockKind {
    /// Anti-bot or CAPTCHA challenge (Cloudflare, DataDome, PerimeterX, Akamai, AWS WAF, etc.).
    AntiBotChallenge(&'static str),
    /// JavaScript-only Single Page Application shell with minimal static text.
    JsRequiredShell,
}

/// Decodes common named, decimal (`&#NNN;`), and hex (`&#xHHH;`) HTML entities.
pub fn decode_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&'
            && let Some(semi_rel) = bytes[i + 1..].iter().take(12).position(|&b| b == b';')
        {
            let entity = &input[i + 1..i + 1 + semi_rel];
            if let Some(decoded) = decode_entity(entity) {
                out.push_str(&decoded);
                i += semi_rel + 2;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn decode_entity(entity: &str) -> Option<String> {
    if let Some(rest) = entity.strip_prefix('#') {
        let code = if let Some(hex) = rest.strip_prefix('x').or_else(|| rest.strip_prefix('X')) {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            rest.parse::<u32>().ok()?
        };
        if code == 0 {
            return None;
        }
        return char::from_u32(code).map(|c| c.to_string());
    }
    let s = match entity {
        "amp" | "AMP" => "&",
        "lt" | "LT" => "<",
        "gt" | "GT" => ">",
        "quot" | "QUOT" => "\"",
        "apos" => "'",
        "nbsp" => " ",
        "ensp" | "emsp" | "thinsp" => " ",
        "ndash" => "–",
        "mdash" => "—",
        "hellip" => "…",
        "copy" => "©",
        "reg" => "®",
        "trade" => "™",
        "euro" => "€",
        "pound" => "£",
        "yen" => "¥",
        "cent" => "¢",
        "laquo" => "«",
        "raquo" => "»",
        "lsquo" => "‘",
        "rsquo" => "’",
        "ldquo" => "“",
        "rdquo" => "”",
        "bull" => "•",
        "middot" => "·",
        "times" => "×",
        "divide" => "÷",
        "deg" => "°",
        "plusmn" => "±",
        "rarr" => "→",
        "larr" => "←",
        _ => return None,
    };
    Some(s.to_string())
}

/// Strips all HTML tags from a snippet, decodes entities, and normalizes whitespace.
pub fn strip_html_text(input: &str) -> String {
    let mut raw = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => {
                in_tag = true;
                raw.push(' ');
            }
            '>' => in_tag = false,
            _ if !in_tag => raw.push(ch),
            _ => {}
        }
    }
    collapse_inline_ws(&decode_html_entities(&raw))
}

fn collapse_inline_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = true;
    for ch in s.chars() {
        if ch.is_whitespace() || ch == '\u{00a0}' {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Detects anti-bot challenges (Cloudflare, DataDome, PerimeterX, Akamai, AWS WAF)
/// or empty JS-required SPA shells. Never attempts to solve or bypass challenges —
/// only classifies them clearly so the caller can report or fall back cleanly.
pub fn detect_challenge_or_spa(
    status: u16,
    raw_html: &str,
    extracted_body_len: usize,
) -> Option<PageBlockKind> {
    let sample_len = raw_html.len().min(32 * 1024);
    let mut end = sample_len;
    while end > 0 && !raw_html.is_char_boundary(end) {
        end -= 1;
    }
    let lower = raw_html[..end].to_ascii_lowercase();

    // Anti-bot challenge signatures (high precision so normal articles mentioning
    // Cloudflare/CAPTCHA aren't misclassified when they have substantial content).
    let looks_small_or_error = matches!(status, 403 | 429 | 503) || extracted_body_len < 600;
    if looks_small_or_error {
        if lower.contains("cf-browser-verification")
            || lower.contains("cdn-cgi/challenge-platform")
            || lower.contains("_cf_chl_opt")
            || (lower.contains("<title>just a moment") && lower.contains("cloudflare"))
            || lower.contains("checking if the site connection is secure")
        {
            return Some(PageBlockKind::AntiBotChallenge("Cloudflare"));
        }
        if lower.contains("geo.captcha-delivery.com")
            || lower.contains("datadome") && lower.contains("captcha")
        {
            return Some(PageBlockKind::AntiBotChallenge("DataDome"));
        }
        if lower.contains("perimeterx") || lower.contains("px-captcha") {
            return Some(PageBlockKind::AntiBotChallenge("PerimeterX"));
        }
        if lower.contains("awswaf") || lower.contains("aws-waf-captcha") {
            return Some(PageBlockKind::AntiBotChallenge("AWS WAF"));
        }
        if lower.contains("g-recaptcha")
            || lower.contains("h-captcha")
            || lower.contains("cf-turnstile")
            || lower.contains("verify you are human")
            || lower.contains("please verify you are a human")
            || lower.contains("access denied") && lower.contains("akamai")
        {
            return Some(PageBlockKind::AntiBotChallenge("anti-bot verification"));
        }
    }

    // Empty JavaScript-only SPA shell (only when HTTP 200 and almost no body prose).
    if status == 200
        && extracted_body_len < 180
        && (lower.contains("enable javascript")
            || lower.contains("javascript is required")
            || lower.contains("you need to enable javascript")
            || lower.contains("requires javascript")
            || (lower.contains("<div id=\"root\"></div>")
                || lower.contains("<div id=\"app\"></div>")
                || lower.contains("<div id=\"__next\"></div>")))
    {
        return Some(PageBlockKind::JsRequiredShell);
    }

    None
}

#[derive(Debug, Default)]
struct PageMeta {
    title: Option<String>,
    og_title: Option<String>,
    description: Option<String>,
    og_description: Option<String>,
    author: Option<String>,
    published: Option<String>,
    canonical: Option<String>,
    markdown_alternate: Option<String>,
    price_amount: Option<String>,
    price_currency: Option<String>,
    json_ld: Vec<String>,
}

/// Simple zero-copy HTML token stream (tags, text, comments).
enum HtmlToken<'a> {
    StartTag {
        name: String,
        attrs: Vec<(String, String)>,
        self_closing: bool,
    },
    EndTag {
        name: String,
    },
    Text(&'a str),
}

fn tokenize_html(html: &str) -> Vec<HtmlToken<'_>> {
    let mut tokens = Vec::new();
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        if bytes[i] != b'<' {
            let start = i;
            while i < len && bytes[i] != b'<' {
                i += 1;
            }
            tokens.push(HtmlToken::Text(&html[start..i]));
            continue;
        }

        // Comment: <!-- ... -->
        if html[i..].starts_with("<!--") {
            if let Some(end_rel) = html[i + 4..].find("-->") {
                i = i + 4 + end_rel + 3;
            } else {
                break;
            }
            continue;
        }
        // Doctype / declaration / CDATA: <! ... > or <? ... >
        if i + 1 < len && (bytes[i + 1] == b'!' || bytes[i + 1] == b'?') {
            if let Some(end_rel) = html[i + 2..].find('>') {
                i = i + 2 + end_rel + 1;
            } else {
                break;
            }
            continue;
        }

        // End tag: </name>
        if i + 1 < len && bytes[i + 1] == b'/' {
            let start = i + 2;
            let mut j = start;
            while j < len && bytes[j] != b'>' {
                j += 1;
            }
            let name = html[start..j].trim().to_ascii_lowercase();
            if !name.is_empty() {
                tokens.push(HtmlToken::EndTag { name });
            }
            i = (j + 1).min(len);
            continue;
        }

        // Start tag: <name attr="val" ...>
        let mut j = i + 1;
        if j >= len || !bytes[j].is_ascii_alphabetic() {
            tokens.push(HtmlToken::Text("<"));
            i += 1;
            continue;
        }
        let name_start = j;
        while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-' || bytes[j] == b':')
        {
            j += 1;
        }
        let name = html[name_start..j].to_ascii_lowercase();

        // Parse attributes until unquoted `>`.
        let mut attrs = Vec::new();
        let mut self_closing = false;
        while j < len {
            while j < len && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j >= len {
                break;
            }
            if bytes[j] == b'>' {
                j += 1;
                break;
            }
            if bytes[j] == b'/' {
                self_closing = true;
                j += 1;
                continue;
            }
            let attr_start = j;
            while j < len
                && !bytes[j].is_ascii_whitespace()
                && bytes[j] != b'='
                && bytes[j] != b'>'
                && bytes[j] != b'/'
            {
                j += 1;
            }
            let attr_name = html[attr_start..j].to_ascii_lowercase();
            while j < len && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let mut attr_val = String::new();
            if j < len && bytes[j] == b'=' {
                j += 1;
                while j < len && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < len && (bytes[j] == b'"' || bytes[j] == b'\'') {
                    let quote = bytes[j];
                    j += 1;
                    let val_start = j;
                    while j < len && bytes[j] != quote {
                        j += 1;
                    }
                    attr_val = decode_html_entities(&html[val_start..j]);
                    if j < len {
                        j += 1;
                    }
                } else {
                    let val_start = j;
                    while j < len && !bytes[j].is_ascii_whitespace() && bytes[j] != b'>' {
                        j += 1;
                    }
                    attr_val = decode_html_entities(&html[val_start..j]);
                }
            }
            if !attr_name.is_empty() {
                attrs.push((attr_name, attr_val));
            }
        }

        let is_raw = matches!(name.as_str(), "script" | "style");
        let void_tag = is_void_tag(&name);
        let is_self_closing = self_closing || void_tag;
        let name_clone = name.clone();
        tokens.push(HtmlToken::StartTag {
            name,
            attrs,
            self_closing: is_self_closing,
        });
        i = j;

        // Raw-text elements (`<script>`, `<style>`) run until their matching closing tag.
        if is_raw && !is_self_closing {
            let close_pat = format!("</{name_clone}");
            let rest_lower = html[i..].to_ascii_lowercase();
            if let Some(close_rel) = rest_lower.find(&close_pat) {
                let raw_content = &html[i..i + close_rel];
                if !raw_content.is_empty() {
                    tokens.push(HtmlToken::Text(raw_content));
                }
                let after = i + close_rel + close_pat.len();
                let gt = html[after..]
                    .find('>')
                    .map(|p| after + p + 1)
                    .unwrap_or(len);
                tokens.push(HtmlToken::EndTag { name: name_clone });
                i = gt;
            } else {
                break;
            }
        }
    }

    tokens
}

fn is_void_tag(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn attr_value<'a>(attrs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

fn detect_code_language(attrs: &[(String, String)]) -> Option<String> {
    let class = attr_value(attrs, "class")?;
    for token in class.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        let lang = lower
            .strip_prefix("language-")
            .or_else(|| lower.strip_prefix("lang-"))
            .or_else(|| lower.strip_prefix("brush:"));
        if let Some(l) = lang {
            let clean: String = l
                .chars()
                .take(24)
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '#' | '-' | '_'))
                .collect();
            if !clean.is_empty() && clean != "none" && clean != "plaintext" {
                return Some(clean);
            }
        }
    }
    None
}

fn resolve_href(base: Option<&Url>, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("javascript:")
        || lower.starts_with("data:")
        || lower.starts_with("vbscript:")
    {
        return None;
    }
    if let Ok(u) = Url::parse(trimmed) {
        return matches!(u.scheme(), "http" | "https").then(|| u.to_string());
    }
    let base = base?;
    base.join(trimmed)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https"))
        .map(|u| u.to_string())
}

fn extract_meta_and_json_ld(tokens: &[HtmlToken<'_>], base: Option<&Url>) -> PageMeta {
    let mut meta = PageMeta::default();
    let mut in_title = false;
    let mut title_buf = String::new();
    let mut in_json_ld = false;
    let mut json_ld_buf = String::new();

    for tok in tokens {
        match tok {
            HtmlToken::StartTag {
                name,
                attrs,
                self_closing,
            } => match name.as_str() {
                "title" if !self_closing && meta.title.is_none() => {
                    in_title = true;
                    title_buf.clear();
                }
                "meta" => {
                    let key = attr_value(attrs, "name")
                        .or_else(|| attr_value(attrs, "property"))
                        .map(|s| s.trim().to_ascii_lowercase());
                    let content = attr_value(attrs, "content")
                        .map(collapse_inline_ws)
                        .filter(|s| !s.is_empty());
                    if let (Some(k), Some(v)) = (key, content) {
                        match k.as_str() {
                            "description" if meta.description.is_none() => {
                                meta.description = Some(v);
                            }
                            "og:description" if meta.og_description.is_none() => {
                                meta.og_description = Some(v);
                            }
                            "og:title" if meta.og_title.is_none() => {
                                meta.og_title = Some(v);
                            }
                            "author" | "article:author" if meta.author.is_none() => {
                                meta.author = Some(v);
                            }
                            "article:published_time" | "date" | "pubdate"
                                if meta.published.is_none() =>
                            {
                                meta.published = Some(v);
                            }
                            "og:price:amount" | "product:price:amount"
                                if meta.price_amount.is_none() =>
                            {
                                meta.price_amount = Some(v);
                            }
                            "og:price:currency" | "product:price:currency"
                                if meta.price_currency.is_none() =>
                            {
                                meta.price_currency = Some(v);
                            }
                            _ => {}
                        }
                    }
                }
                "link" => {
                    let rel = attr_value(attrs, "rel")
                        .map(|s| s.to_ascii_lowercase())
                        .unwrap_or_default();
                    let typ = attr_value(attrs, "type")
                        .map(|s| s.to_ascii_lowercase())
                        .unwrap_or_default();
                    if let Some(href) =
                        attr_value(attrs, "href").and_then(|h| resolve_href(base, h))
                    {
                        if rel.split_whitespace().any(|r| r == "canonical")
                            && meta.canonical.is_none()
                        {
                            meta.canonical = Some(href);
                        } else if rel.split_whitespace().any(|r| r == "alternate")
                            && typ.contains("markdown")
                            && meta.markdown_alternate.is_none()
                        {
                            meta.markdown_alternate = Some(href);
                        }
                    }
                }
                "script" if !self_closing => {
                    let typ = attr_value(attrs, "type")
                        .map(|s| s.to_ascii_lowercase())
                        .unwrap_or_default();
                    if typ.contains("ld+json") {
                        in_json_ld = true;
                        json_ld_buf.clear();
                    }
                }
                _ => {}
            },
            HtmlToken::EndTag { name } => match name.as_str() {
                "title" if in_title => {
                    in_title = false;
                    let cleaned = collapse_inline_ws(&decode_html_entities(&title_buf));
                    if !cleaned.is_empty() {
                        meta.title = Some(cleaned);
                    }
                }
                "script" if in_json_ld => {
                    in_json_ld = false;
                    let trimmed = json_ld_buf.trim();
                    if !trimmed.is_empty() && meta.json_ld.len() < 8 {
                        meta.json_ld.push(trimmed.to_string());
                    }
                }
                _ => {}
            },
            HtmlToken::Text(t) => {
                if in_title && title_buf.len() < 512 {
                    title_buf.push_str(t);
                } else if in_json_ld && json_ld_buf.len() < 128 * 1024 {
                    json_ld_buf.push_str(t);
                }
            }
        }
    }

    meta
}

fn format_json_ld_summary(blocks: &[String], base: Option<&Url>) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw in blocks {
        let Ok(val) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        collect_json_ld_value(&val, base, &mut lines);
        if lines.len() >= 40 {
            break;
        }
    }
    if lines.is_empty() {
        return None;
    }
    lines.truncate(40);
    Some(lines.join("\n"))
}

fn json_ld_types(obj: &serde_json::Map<String, Value>) -> Vec<&str> {
    match obj.get("@type") {
        Some(Value::String(s)) => vec![s.as_str()],
        Some(Value::Array(arr)) => arr.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

fn json_str(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => {
            let c = strip_html_text(s);
            (!c.is_empty()).then_some(c)
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn collect_json_ld_value(val: &Value, base: Option<&Url>, lines: &mut Vec<String>) {
    if lines.len() >= 40 {
        return;
    }
    match val {
        Value::Array(arr) => {
            for item in arr {
                collect_json_ld_value(item, base, lines);
            }
        }
        Value::Object(obj) => {
            if let Some(graph) = obj.get("@graph") {
                collect_json_ld_value(graph, base, lines);
            }
            let types = json_ld_types(obj);
            if types.contains(&"Product") {
                format_product_ld(obj, base, lines);
            } else if types
                .iter()
                .any(|t| *t == "ItemList" || *t == "OfferCatalog")
            {
                if let Some(items) = obj.get("itemListElement").and_then(Value::as_array) {
                    for item in items.iter().take(25) {
                        if lines.len() >= 40 {
                            break;
                        }
                        let target = item.get("item").unwrap_or(item);
                        if let Some(tobj) = target.as_object() {
                            if json_ld_types(tobj).contains(&"Product") {
                                format_product_ld(tobj, base, lines);
                            } else if let Some(name) = tobj.get("name").and_then(json_str) {
                                let url = tobj
                                    .get("url")
                                    .and_then(Value::as_str)
                                    .and_then(|u| resolve_href(base, u));
                                if let Some(url) = url {
                                    lines.push(format!("- [{name}]({url})"));
                                } else {
                                    lines.push(format!("- {name}"));
                                }
                            }
                        }
                    }
                }
            } else if types.contains(&"FAQPage")
                && let Some(entities) = obj.get("mainEntity").and_then(Value::as_array)
            {
                for qa in entities.iter().take(10) {
                    let q = qa.get("name").and_then(json_str);
                    let a = qa
                        .get("acceptedAnswer")
                        .and_then(|v| v.get("text"))
                        .and_then(json_str);
                    if let (Some(q), Some(a)) = (q, a) {
                        let a_short: String = a.chars().take(280).collect();
                        lines.push(format!("- **Q:** {q} — **A:** {a_short}"));
                    }
                }
            }
        }
        _ => {}
    }
}

fn format_product_ld(
    obj: &serde_json::Map<String, Value>,
    base: Option<&Url>,
    lines: &mut Vec<String>,
) {
    let Some(name) = obj.get("name").and_then(json_str) else {
        return;
    };
    let mut parts: Vec<String> = Vec::new();
    if let Some(brand) = obj.get("brand") {
        let b = brand
            .as_str()
            .map(strip_html_text)
            .or_else(|| brand.get("name").and_then(json_str));
        if let Some(b) = b.filter(|s| !s.is_empty()) {
            parts.push(b);
        }
    }
    if let Some(offers) = obj.get("offers") {
        let offer = offers.as_array().and_then(|a| a.first()).unwrap_or(offers);
        let price = offer
            .get("price")
            .or_else(|| offer.get("lowPrice"))
            .and_then(json_str);
        let high = offer.get("highPrice").and_then(json_str);
        let currency = offer.get("priceCurrency").and_then(json_str);
        if let Some(price) = price {
            let mut p = price;
            if let Some(high) = high
                && high != p
            {
                p.push_str(&format!("–{high}"));
            }
            if let Some(cur) = currency {
                p.push(' ');
                p.push_str(&cur);
            }
            parts.push(p);
        }
        if let Some(avail) = offer.get("availability").and_then(Value::as_str) {
            let short = avail.rsplit('/').next().unwrap_or(avail);
            if !short.is_empty() {
                parts.push(short.to_string());
            }
        }
    }
    if let Some(sku) = obj.get("sku").and_then(json_str) {
        parts.push(format!("SKU: {sku}"));
    }
    if let Some(rating) = obj.get("aggregateRating").and_then(Value::as_object)
        && let Some(val) = rating.get("ratingValue").and_then(json_str)
    {
        let count = rating
            .get("reviewCount")
            .or_else(|| rating.get("ratingCount"))
            .and_then(json_str);
        if let Some(c) = count {
            parts.push(format!("★ {val} ({c})"));
        } else {
            parts.push(format!("★ {val}"));
        }
    }
    let url = obj
        .get("url")
        .and_then(Value::as_str)
        .and_then(|u| resolve_href(base, u));
    let title_part = match url {
        Some(u) => format!("[{name}]({u})"),
        None => name,
    };
    if parts.is_empty() {
        lines.push(format!("- **{title_part}**"));
    } else {
        lines.push(format!("- **{title_part}** — {}", parts.join(" | ")));
    }
}

fn is_noise_tag(name: &str) -> bool {
    matches!(
        name,
        "head"
            | "script"
            | "style"
            | "noscript"
            | "template"
            | "svg"
            | "iframe"
            | "canvas"
            | "nav"
            | "footer"
            | "aside"
            | "dialog"
    )
}

fn is_hidden_or_cookie_element(attrs: &[(String, String)]) -> bool {
    if attrs.iter().any(|(k, _)| k == "hidden") {
        return true;
    }
    if attr_value(attrs, "aria-hidden").is_some_and(|v| v.eq_ignore_ascii_case("true")) {
        return true;
    }
    if let Some(style) = attr_value(attrs, "style") {
        let compact: String = style
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_ascii_lowercase();
        if compact.contains("display:none") || compact.contains("visibility:hidden") {
            return true;
        }
    }
    for key in ["id", "class", "role"] {
        if let Some(val) = attr_value(attrs, key) {
            let lower = val.to_ascii_lowercase();
            if lower.contains("cookie-banner")
                || lower.contains("cookie-consent")
                || lower.contains("cookiebanner")
                || lower.contains("onetrust")
                || lower.contains("gdpr-banner")
                || lower.contains("cc-window")
            {
                return true;
            }
        }
    }
    false
}

#[derive(Clone, Copy)]
enum ListKind {
    Unordered,
    Ordered(usize),
}

struct MdRenderer<'a> {
    base: Option<&'a Url>,
    out: String,
    skip_depth: usize,
    in_pre: bool,
    pre_fence_pos: Option<usize>,
    in_code: bool,
    heading_level: u8,
    blockquote_depth: usize,
    list_stack: Vec<ListKind>,
    link_href: Option<String>,
    link_text: String,
    in_table: bool,
    table_rows: Vec<Vec<String>>,
    current_row: Vec<String>,
    current_cell: String,
    in_cell: bool,
    first_row_is_header: bool,
    links: Vec<(String, String)>,
    seen_links: HashSet<String>,
}

impl<'a> MdRenderer<'a> {
    fn new(base: Option<&'a Url>) -> Self {
        Self {
            base,
            out: String::new(),
            skip_depth: 0,
            in_pre: false,
            pre_fence_pos: None,
            in_code: false,
            heading_level: 0,
            blockquote_depth: 0,
            list_stack: Vec::new(),
            link_href: None,
            link_text: String::new(),
            in_table: false,
            table_rows: Vec::new(),
            current_row: Vec::new(),
            current_cell: String::new(),
            in_cell: false,
            first_row_is_header: false,
            links: Vec::new(),
            seen_links: HashSet::new(),
        }
    }

    fn push_text(&mut self, text: &str) {
        if self.in_cell {
            self.current_cell.push_str(text);
        } else if self.link_href.is_some() {
            self.link_text.push_str(text);
        } else {
            self.out.push_str(text);
        }
    }

    fn ensure_blank_line(&mut self) {
        if self.in_cell || self.link_href.is_some() {
            return;
        }
        let trimmed_end = self.out.trim_end_matches([' ', '\t']);
        self.out.truncate(trimmed_end.len());
        if self.out.is_empty() {
            return;
        }
        if self.out.ends_with("\n\n") {
            return;
        }
        if self.out.ends_with('\n') {
            self.out.push('\n');
        } else {
            self.out.push_str("\n\n");
        }
    }

    fn ensure_newline(&mut self) {
        if self.in_cell {
            if !self.current_cell.ends_with(' ') && !self.current_cell.is_empty() {
                self.current_cell.push(' ');
            }
            return;
        }
        if self.link_href.is_some() {
            if !self.link_text.ends_with(' ') && !self.link_text.is_empty() {
                self.link_text.push(' ');
            }
            return;
        }
        let trimmed_end = self.out.trim_end_matches([' ', '\t']);
        self.out.truncate(trimmed_end.len());
        if !self.out.is_empty() && !self.out.ends_with('\n') {
            self.out.push('\n');
        }
    }

    fn flush_link(&mut self) {
        let Some(href) = self.link_href.take() else {
            return;
        };
        let label = collapse_inline_ws(&self.link_text);
        self.link_text.clear();
        if label.is_empty() {
            return;
        }
        if self.links.len() < 120 && self.seen_links.insert(href.clone()) {
            self.links.push((label.clone(), href.clone()));
        }
        let formatted = if label == href {
            href
        } else {
            format!("[{label}]({href})")
        };
        if self.in_cell {
            self.current_cell.push_str(&formatted);
        } else {
            self.out.push_str(&formatted);
        }
    }

    fn flush_table(&mut self) {
        if self.table_rows.is_empty() {
            self.in_table = false;
            return;
        }
        let col_count = self
            .table_rows
            .iter()
            .map(Vec::len)
            .max()
            .unwrap_or(0)
            .min(12);
        if col_count == 0 {
            self.table_rows.clear();
            self.in_table = false;
            return;
        }
        self.ensure_blank_line();
        for (idx, row) in self.table_rows.iter().enumerate() {
            self.out.push('|');
            for c in 0..col_count {
                let cell = row
                    .get(c)
                    .map(|s| s.replace('|', "\\|"))
                    .unwrap_or_default();
                self.out.push(' ');
                self.out.push_str(&cell);
                self.out.push_str(" |");
            }
            self.out.push('\n');
            if idx == 0 {
                self.out.push('|');
                for _ in 0..col_count {
                    self.out.push_str(" --- |");
                }
                self.out.push('\n');
            }
        }
        self.out.push('\n');
        self.table_rows.clear();
        self.first_row_is_header = false;
        self.in_table = false;
    }

    fn render(&mut self, tokens: &[HtmlToken<'_>]) {
        let mut skip_tags: Vec<String> = Vec::new();
        for tok in tokens {
            match tok {
                HtmlToken::StartTag {
                    name,
                    attrs,
                    self_closing,
                } => {
                    if self.skip_depth > 0 {
                        if !self_closing {
                            self.skip_depth += 1;
                            skip_tags.push(name.clone());
                        }
                        continue;
                    }
                    if is_noise_tag(name) || is_hidden_or_cookie_element(attrs) {
                        if !self_closing {
                            self.skip_depth = 1;
                            skip_tags.push(name.clone());
                        }
                        continue;
                    }
                    self.start_tag(name, attrs, *self_closing);
                }
                HtmlToken::EndTag { name } => {
                    if self.skip_depth > 0 {
                        if let Some(pos) = skip_tags.iter().rposition(|t| t == name) {
                            let drop_count = skip_tags.len() - pos;
                            skip_tags.truncate(pos);
                            self.skip_depth = self.skip_depth.saturating_sub(drop_count);
                        }
                        continue;
                    }
                    self.end_tag(name);
                }
                HtmlToken::Text(raw) => {
                    if self.skip_depth > 0 {
                        continue;
                    }
                    if self.in_pre {
                        self.push_text(&decode_html_entities(raw));
                    } else {
                        let decoded = decode_html_entities(raw);
                        let has_leading_ws =
                            decoded.chars().next().is_some_and(char::is_whitespace);
                        let has_trailing_ws =
                            decoded.chars().last().is_some_and(char::is_whitespace);
                        let compact = collapse_inline_ws(&decoded);
                        if compact.is_empty() {
                            if (has_leading_ws || has_trailing_ws) && !self.ends_with_break() {
                                self.push_text(" ");
                            }
                        } else {
                            if has_leading_ws && !self.ends_with_break() {
                                self.push_text(" ");
                            }
                            self.push_text(&compact);
                            if has_trailing_ws {
                                self.push_text(" ");
                            }
                        }
                    }
                }
            }
        }
        self.flush_link();
        if self.in_table {
            self.flush_table();
        }
    }

    fn ends_with_break(&self) -> bool {
        let target = if self.in_cell {
            &self.current_cell
        } else if self.link_href.is_some() {
            &self.link_text
        } else {
            &self.out
        };
        target.is_empty() || target.ends_with([' ', '\n', '\t', '>', '(', '['])
    }

    fn start_tag(&mut self, name: &str, attrs: &[(String, String)], self_closing: bool) {
        match name {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.flush_link();
                let lvl = name[1..].parse::<u8>().unwrap_or(2);
                self.heading_level = lvl;
                self.ensure_blank_line();
                for _ in 0..lvl {
                    self.out.push('#');
                }
                self.out.push(' ');
            }
            "p" | "section" | "article" | "main" | "header" => {
                self.ensure_blank_line();
                if self.blockquote_depth > 0 && !self.in_cell {
                    for _ in 0..self.blockquote_depth {
                        self.out.push_str("> ");
                    }
                }
            }
            "div" => {
                if !self.in_cell && self.link_href.is_none() {
                    self.ensure_newline();
                } else if !self.ends_with_break() {
                    self.push_text(" ");
                }
            }
            "br" => {
                if self.in_pre {
                    self.push_text("\n");
                } else {
                    self.ensure_newline();
                }
            }
            "hr" => {
                self.ensure_blank_line();
                self.out.push_str("---\n\n");
            }
            "blockquote" => {
                self.blockquote_depth += 1;
                self.ensure_blank_line();
                for _ in 0..self.blockquote_depth {
                    self.out.push_str("> ");
                }
            }
            "pre" => {
                self.flush_link();
                self.ensure_blank_line();
                let lang = detect_code_language(attrs);
                self.out.push_str("```");
                if let Some(l) = lang {
                    self.out.push_str(&l);
                    self.pre_fence_pos = None;
                } else {
                    self.pre_fence_pos = Some(self.out.len());
                }
                self.out.push('\n');
                self.in_pre = true;
            }
            "code" if self.in_pre => {
                // Attach language from `<pre><code class="language-rust">` if not on `<pre>`.
                if let Some(pos) = self.pre_fence_pos.take()
                    && let Some(lang) = detect_code_language(attrs)
                {
                    self.out.insert_str(pos, &lang);
                }
            }
            "code" if !self.in_pre => {
                self.in_code = true;
                self.push_text("`");
            }
            "strong" | "b" if !self.in_pre && !self.in_code => {
                self.push_text("**");
            }
            "em" | "i" if !self.in_pre && !self.in_code => {
                self.push_text("*");
            }
            "ul" => {
                self.ensure_newline();
                self.list_stack.push(ListKind::Unordered);
            }
            "ol" => {
                self.ensure_newline();
                self.list_stack.push(ListKind::Ordered(0));
            }
            "li" => {
                self.ensure_newline();
                let indent = self.list_stack.len().saturating_sub(1).min(4);
                for _ in 0..indent {
                    self.out.push_str("  ");
                }
                match self.list_stack.last_mut() {
                    Some(ListKind::Ordered(n)) => {
                        *n += 1;
                        self.out.push_str(&format!("{}. ", *n));
                    }
                    _ => self.out.push_str("- "),
                }
            }
            "a" if !self_closing => {
                if let Some(href) =
                    attr_value(attrs, "href").and_then(|h| resolve_href(self.base, h))
                {
                    self.flush_link();
                    self.link_href = Some(href);
                    self.link_text.clear();
                }
            }
            "img" => {
                if let Some(alt) = attr_value(attrs, "alt")
                    .map(collapse_inline_ws)
                    .filter(|s| s.len() >= 3 && s.len() <= 140)
                    && self.link_href.is_some()
                    && self.link_text.trim().is_empty()
                {
                    self.link_text.push_str(&alt);
                }
            }
            "table" if !self.in_table => {
                self.flush_link();
                self.in_table = true;
                self.table_rows.clear();
                self.current_row.clear();
                self.current_cell.clear();
                self.in_cell = false;
            }
            "tr" if self.in_table => {
                self.current_row.clear();
            }
            "th" | "td" if self.in_table => {
                if name == "th" && self.table_rows.is_empty() {
                    self.first_row_is_header = true;
                }
                self.in_cell = true;
                self.current_cell.clear();
            }
            "dt" => {
                self.ensure_newline();
                self.push_text("**");
            }
            "dd" => {
                self.push_text(": ");
            }
            _ => {}
        }
    }

    fn end_tag(&mut self, name: &str) {
        match name {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.flush_link();
                self.heading_level = 0;
                self.ensure_blank_line();
            }
            "p" | "section" | "article" | "main" | "header" => {
                self.flush_link();
                self.ensure_blank_line();
            }
            "div" => {
                if !self.in_cell && self.link_href.is_none() {
                    self.ensure_newline();
                }
            }
            "blockquote" => {
                self.blockquote_depth = self.blockquote_depth.saturating_sub(1);
                self.ensure_blank_line();
            }
            "pre" => {
                if !self.out.ends_with('\n') {
                    self.out.push('\n');
                }
                self.out.push_str("```\n\n");
                self.in_pre = false;
                self.pre_fence_pos = None;
            }
            "code" if !self.in_pre && self.in_code => {
                self.in_code = false;
                self.push_text("`");
            }
            "strong" | "b" if !self.in_pre && !self.in_code => {
                self.push_text("**");
            }
            "em" | "i" if !self.in_pre && !self.in_code => {
                self.push_text("*");
            }
            "ul" | "ol" => {
                self.list_stack.pop();
                self.ensure_blank_line();
            }
            "li" => {
                self.flush_link();
                self.ensure_newline();
            }
            "a" => {
                self.flush_link();
            }
            "th" | "td" if self.in_table && self.in_cell => {
                self.flush_link();
                let cell = collapse_inline_ws(&self.current_cell);
                self.current_cell.clear();
                self.in_cell = false;
                self.current_row.push(cell);
            }
            "tr" if self.in_table => {
                if self.in_cell {
                    let cell = collapse_inline_ws(&self.current_cell);
                    self.current_cell.clear();
                    self.in_cell = false;
                    self.current_row.push(cell);
                }
                if self.current_row.iter().any(|c| !c.is_empty()) {
                    self.table_rows.push(std::mem::take(&mut self.current_row));
                } else {
                    self.current_row.clear();
                }
            }
            "table" if self.in_table => {
                self.flush_table();
            }
            "dt" => {
                self.push_text("**");
            }
            "dd" => {
                self.ensure_newline();
            }
            _ => {}
        }
    }
}

/// Finds the token slice for `<main>`, `<article>`, `[role="main"]`, or a
/// semantic content container when present.
fn find_primary_region<'a>(tokens: &'a [HtmlToken<'a>]) -> Option<&'a [HtmlToken<'a>]> {
    for target in ["main", "article"] {
        if let Some(slice) = find_tag_slice(tokens, |name, attrs| {
            name == target
                || (target == "main"
                    && attr_value(attrs, "role").is_some_and(|r| r.eq_ignore_ascii_case("main")))
        }) {
            return Some(slice);
        }
    }
    find_tag_slice(tokens, |name, attrs| {
        matches!(name, "div" | "section")
            && ["id", "class"].into_iter().any(|k| {
                attr_value(attrs, k).is_some_and(|v| {
                    let lower = v.to_ascii_lowercase();
                    lower
                        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
                        .any(|tok| {
                            matches!(
                                tok,
                                "main-content"
                                    | "post-content"
                                    | "article-content"
                                    | "entry-content"
                                    | "markdown-body"
                                    | "docs-content"
                                    | "doc-content"
                            )
                        })
                })
            })
    })
}

fn find_tag_slice<'a>(
    tokens: &'a [HtmlToken<'a>],
    predicate: impl Fn(&str, &[(String, String)]) -> bool,
) -> Option<&'a [HtmlToken<'a>]> {
    let mut best: Option<&'a [HtmlToken<'a>]> = None;
    let mut i = 0;
    while i < tokens.len() {
        if let HtmlToken::StartTag {
            name,
            attrs,
            self_closing: false,
        } = &tokens[i]
            && predicate(name, attrs)
        {
            let tag = name.as_str();
            let start = i;
            let mut depth = 1usize;
            let mut j = i + 1;
            while j < tokens.len() && depth > 0 {
                match &tokens[j] {
                    HtmlToken::StartTag {
                        name: n,
                        self_closing: false,
                        ..
                    } if n == tag => depth += 1,
                    HtmlToken::EndTag { name: n } if n == tag => depth -= 1,
                    _ => {}
                }
                j += 1;
            }
            let slice = &tokens[start..j];
            if best.is_none_or(|b| slice.len() > b.len()) {
                best = Some(slice);
            }
            i = j;
            continue;
        }
        i += 1;
    }
    best
}

fn clean_markdown(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut blank_run = 0usize;
    let mut prev_line: Option<&str> = None;

    for line in raw.lines() {
        let trimmed = line.trim_end();
        if trimmed.trim().is_empty() {
            blank_run += 1;
            if blank_run <= 1 && !out.is_empty() {
                out.push('\n');
            }
            continue;
        }
        // Drop trivial empty bold/italic markers or lone punctuation noise.
        let core = trimmed.trim();
        if matches!(core, "**" | "****" | "*" | "** **" | "``") {
            continue;
        }
        // Collapse immediately repeated boilerplate lines (e.g. "Add to cart" x3).
        if prev_line == Some(core) && core.len() < 80 {
            continue;
        }
        blank_run = 0;
        prev_line = Some(core);
        out.push_str(trimmed);
        out.push('\n');
    }

    out.trim().to_string()
}

/// Converts raw HTML into structured, token-efficient Markdown with pruned
/// front matter, optional JSON-LD structured data, and resolved page links.
pub fn html_to_markdown(html: &str, final_url: Option<&Url>) -> ExtractedHtml {
    let tokens = tokenize_html(html);
    let meta = extract_meta_and_json_ld(&tokens, final_url);

    // Render full body and optionally primary (<main>/<article>/content) region;
    // prefer the primary region when it holds substantial prose so navigation
    // chrome is omitted without dropping catalog/grid pages.
    let body_tokens = find_tag_slice(&tokens, |name, _| name == "body").unwrap_or(&tokens);
    let mut full_renderer = MdRenderer::new(final_url);
    full_renderer.render(body_tokens);
    let full_md = clean_markdown(&full_renderer.out);

    let (chosen_body, links) = if let Some(primary_tokens) = find_primary_region(body_tokens) {
        let mut primary_renderer = MdRenderer::new(final_url);
        primary_renderer.render(primary_tokens);
        let primary_md = clean_markdown(&primary_renderer.out);
        if primary_md.len() >= 300 && primary_md.len() * 4 >= full_md.len() {
            (primary_md, primary_renderer.links)
        } else {
            (full_md, full_renderer.links)
        }
    } else {
        (full_md, full_renderer.links)
    };
    let body_text_len = chosen_body.len();

    // Pruned front matter (avoid repeating identical title / og:title / canonical).
    let title = meta.title.or(meta.og_title);
    let desc = meta.description.or(meta.og_description);

    let mut sections: Vec<String> = Vec::new();
    let mut header_lines: Vec<String> = Vec::new();
    if let Some(t) = &title {
        header_lines.push(format!("# {t}"));
    }
    if let Some(u) = final_url {
        let url_str = u.as_str();
        if let Some(canon) = &meta.canonical
            && canon != url_str
        {
            header_lines.push(format!("URL: {url_str} (canonical: {canon})"));
        } else {
            header_lines.push(format!("URL: {url_str}"));
        }
    }
    if let Some(author) = &meta.author {
        header_lines.push(format!("Author: {author}"));
    }
    if let Some(published) = &meta.published {
        header_lines.push(format!("Published: {published}"));
    }
    if let Some(amount) = &meta.price_amount {
        if let Some(cur) = &meta.price_currency {
            header_lines.push(format!("Price: {amount} {cur}"));
        } else {
            header_lines.push(format!("Price: {amount}"));
        }
    }
    if let Some(d) = &desc
        && title.as_deref() != Some(d.as_str())
    {
        header_lines.push(format!("Summary: {d}"));
    }
    if !header_lines.is_empty() {
        sections.push(header_lines.join("\n"));
    }

    if let Some(ld) = format_json_ld_summary(&meta.json_ld, final_url) {
        sections.push(format!("## Structured Data\n{ld}"));
    }

    if !chosen_body.is_empty() {
        sections.push(chosen_body);
    }

    ExtractedHtml {
        title,
        markdown_alternate: meta.markdown_alternate,
        markdown: sections.join("\n\n"),
        body_text_len,
        links,
    }
}

/// Formats extracted links cleanly for site mapping / catalog discovery.
pub fn format_extracted_links(links: &[(String, String)], max_links: usize) -> Option<String> {
    if links.is_empty() {
        return None;
    }
    let mut out = String::from("## Extracted Links\n");
    for (idx, (label, url)) in links.iter().take(max_links).enumerate() {
        let short_label: String = label.chars().take(120).collect();
        out.push_str(&format!("{}. [{}]({})\n", idx + 1, short_label, url));
    }
    Some(out.trim_end().to_string())
}

/// Parses RSS 2.0 or Atom XML into clean numbered Markdown items.
pub fn feed_xml_to_markdown(xml: &str, max_items: usize) -> Option<String> {
    let mut reader = Reader::from_str(xml);

    let mut items: Vec<(String, String, String, String)> = Vec::new();
    let mut in_item = false;
    let mut cur_tag = String::new();
    let mut title = String::new();
    let mut link = String::new();
    let mut desc = String::new();
    let mut date = String::new();
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                if name == "item" || name == "entry" {
                    in_item = true;
                    title.clear();
                    link.clear();
                    desc.clear();
                    date.clear();
                } else if in_item {
                    if name == "link" && link.is_empty() {
                        for attr in e.attributes().flatten() {
                            if attr.key.as_ref() == b"href" {
                                link = decode_html_entities(&String::from_utf8_lossy(
                                    attr.value.as_ref(),
                                ));
                            }
                        }
                    }
                    cur_tag = name;
                }
            }
            Ok(Event::Empty(e)) if in_item => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                if name == "link" && link.is_empty() {
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref() == b"href" {
                            link =
                                decode_html_entities(&String::from_utf8_lossy(attr.value.as_ref()));
                        }
                    }
                }
            }
            Ok(Event::Text(e)) if in_item => {
                if let Ok(t) = e.decode() {
                    match cur_tag.as_str() {
                        "title" => title.push_str(&t),
                        "link" if link.is_empty() => link.push_str(&t),
                        "description" | "summary" | "content" if desc.len() < 600 => {
                            desc.push_str(&t);
                        }
                        "pubdate" | "published" | "updated" if date.is_empty() => {
                            date.push_str(&t);
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::GeneralRef(e)) if in_item => {
                let entity = format!("&{};", String::from_utf8_lossy(e.as_ref()));
                let decoded = decode_html_entities(&entity);
                match cur_tag.as_str() {
                    "title" => title.push_str(&decoded),
                    "link" if link.is_empty() => link.push_str(&decoded),
                    "description" | "summary" | "content" if desc.len() < 600 => {
                        desc.push_str(&decoded);
                    }
                    _ => {}
                }
            }
            Ok(Event::CData(e)) if in_item => {
                let t = String::from_utf8_lossy(e.as_ref());
                match cur_tag.as_str() {
                    "title" => title.push_str(&t),
                    "description" | "summary" | "content" if desc.len() < 600 => {
                        desc.push_str(&t);
                    }
                    _ => {}
                }
            }
            Ok(Event::End(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                if (name == "item" || name == "entry") && in_item {
                    in_item = false;
                    let t = strip_html_text(&title);
                    let l = link.trim().to_string();
                    let d = strip_html_text(&desc);
                    let dt = date.trim().to_string();
                    if !t.is_empty() || !l.is_empty() {
                        items.push((t, l, d, dt));
                        if items.len() >= max_items {
                            break;
                        }
                    }
                }
                cur_tag.clear();
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    if items.is_empty() {
        return None;
    }

    let mut out = String::new();
    for (idx, (t, l, d, dt)) in items.into_iter().enumerate() {
        let heading = if !t.is_empty() && !l.is_empty() {
            format!("{}. [{}]({})", idx + 1, t, l)
        } else if !t.is_empty() {
            format!("{}. {}", idx + 1, t)
        } else {
            format!("{}. {}", idx + 1, l)
        };
        out.push_str(&heading);
        if !dt.is_empty() {
            out.push_str(&format!(" ({dt})"));
        }
        out.push('\n');
        if !d.is_empty() {
            let short: String = d.chars().take(320).collect();
            out.push_str(&format!("   {short}\n"));
        }
    }
    Some(out.trim().to_string())
}

/// Extracts the most relevant sections of `content` for `query` when `content`
/// exceeds `max_chars`, preserving front matter and document order.
pub fn focus_content_for_query(content: &str, query: &str, max_chars: usize) -> String {
    let total_chars = content.chars().count();
    if total_chars <= max_chars {
        return content.to_string();
    }

    let terms: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric())
        .map(|w| w.to_lowercase())
        .filter(|w| w.chars().count() >= 2)
        .collect();
    if terms.is_empty() {
        return slice_chars(content, 0, max_chars).0;
    }
    let phrase = query.trim().to_lowercase();

    let blocks: Vec<&str> = content
        .split("\n\n")
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .collect();
    if blocks.len() <= 2 {
        return slice_chars(content, 0, max_chars).0;
    }

    let mut selected = vec![false; blocks.len()];
    selected[0] = true;
    let mut used = blocks[0].chars().count();

    let mut scored: Vec<(usize, usize)> = Vec::new();
    for (idx, block) in blocks.iter().enumerate().skip(1) {
        let lower = block.to_lowercase();
        let mut score = 0usize;
        let mut distinct = 0usize;
        for term in &terms {
            let hits = lower.matches(term.as_str()).count();
            if hits > 0 {
                distinct += 1;
                score += hits.min(5) * (term.chars().count().min(8));
            }
        }
        if distinct > 1 {
            score += distinct * 12;
        }
        if phrase.len() >= 4 && lower.contains(&phrase) {
            score += 30;
        }
        if score > 0 {
            scored.push((idx, score));
        }
    }

    scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    for (idx, _) in scored {
        let len = blocks[idx].chars().count() + 2;
        if used + len <= max_chars {
            selected[idx] = true;
            used += len;
        }
    }

    if used < max_chars / 3 {
        for (idx, block) in blocks.iter().enumerate().skip(1) {
            if selected[idx] {
                continue;
            }
            let len = block.chars().count() + 2;
            if used + len > max_chars {
                break;
            }
            selected[idx] = true;
            used += len;
        }
    }

    let mut out = String::new();
    let mut omitted_prev = false;
    for (idx, block) in blocks.iter().enumerate() {
        if selected[idx] {
            if !out.is_empty() {
                if omitted_prev {
                    out.push_str("\n\n…\n\n");
                } else {
                    out.push_str("\n\n");
                }
            }
            out.push_str(block);
            omitted_prev = false;
        } else {
            omitted_prev = true;
        }
    }
    if omitted_prev {
        out.push_str("\n\n…");
    }
    out.push_str(&format!(
        "\n\n[focused on query {:?}: showing {} of {} chars]",
        query.trim(),
        out.chars().count(),
        total_chars
    ));
    out
}

/// Slices a string by character offset and length, returning `(slice, end_char, total_chars)`.
pub fn slice_chars(s: &str, offset: usize, max_chars: usize) -> (String, usize, usize) {
    let total = s.chars().count();
    if offset >= total {
        return (String::new(), total, total);
    }
    let start_byte = s
        .char_indices()
        .nth(offset)
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    let end_char = (offset + max_chars).min(total);
    let end_byte = s
        .char_indices()
        .nth(end_char)
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    (s[start_byte..end_byte].to_string(), end_char, total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_to_markdown_strips_noise_extracts_json_ld_code_lang_and_links() {
        let html = r#"<!doctype html>
        <html>
          <head>
            <title>Anhoch &amp; Laptop Store</title>
            <meta name="description" content="Laptops in Skopje">
            <meta property="og:title" content="Anhoch &amp; Laptop Store">
            <meta property="product:price:amount" content="26980">
            <meta property="product:price:currency" content="MKD">
            <link rel="alternate" type="text/markdown" href="/laptops.md">
            <style>.hidden { color: red; }</style>
            <script>alert('noise');</script>
            <script type="application/ld+json">
            {
              "@type": "Product",
              "name": "Lenovo IdeaPad Slim 3",
              "brand": {"@type": "Brand", "name": "Lenovo"},
              "offers": {"price": "26980", "priceCurrency": "MKD", "availability": "https://schema.org/InStock"},
              "url": "/product/ideapad-slim-3"
            }
            </script>
          </head>
          <body>
            <nav><a href="/menu">Navigation Menu</a></nav>
            <main>
              <h1>Top Laptops</h1>
              <p>Great value &euro;440 machine. See <a href="/details/1">Specs</a>.</p>
              <pre><code class="language-rust">fn main() {}</code></pre>
              <table>
                <tr><th>Model</th><th>Price</th></tr>
                <tr><td>IdeaPad 3</td><td>26,980 MKD</td></tr>
              </table>
            </main>
            <footer>Copyright footer</footer>
          </body>
        </html>"#;
        let url = Url::parse("https://anhoch.example/catalog").unwrap();
        let extracted = html_to_markdown(html, Some(&url));
        assert_eq!(extracted.title.as_deref(), Some("Anhoch & Laptop Store"));
        assert_eq!(
            extracted.markdown_alternate.as_deref(),
            Some("https://anhoch.example/laptops.md")
        );
        assert!(extracted.markdown.contains("# Anhoch & Laptop Store"));
        assert!(extracted.markdown.contains("Price: 26980 MKD"));
        assert!(extracted.markdown.contains("Lenovo IdeaPad Slim 3"));
        assert!(extracted.markdown.contains("```rust\nfn main() {}"));
        assert!(
            extracted
                .markdown
                .contains("[Specs](https://anhoch.example/details/1)")
        );
        assert!(extracted.markdown.contains("| Model | Price |"));
        assert!(extracted.markdown.contains("€440"));
        assert!(!extracted.markdown.contains("alert('noise')"));
        assert!(!extracted.markdown.contains("Navigation Menu"));
        assert!(!extracted.markdown.contains("Copyright footer"));
        assert_eq!(
            extracted.links,
            vec![(
                "Specs".to_string(),
                "https://anhoch.example/details/1".to_string()
            )]
        );
    }

    #[test]
    fn detects_cloudflare_challenge_and_js_spa_shell() {
        let cf = "<html><head><title>Just a moment...</title></head><body><script src='/cdn-cgi/challenge-platform/h/b'></script>Cloudflare</body></html>";
        assert_eq!(
            detect_challenge_or_spa(403, cf, 12),
            Some(PageBlockKind::AntiBotChallenge("Cloudflare"))
        );

        let spa = "<html><body><div id=\"root\"></div><noscript>You need to enable JavaScript to run this app.</noscript></body></html>";
        assert_eq!(
            detect_challenge_or_spa(200, spa, 0),
            Some(PageBlockKind::JsRequiredShell)
        );

        // Normal article mentioning Cloudflare with substantial prose is NOT flagged.
        let article = format!(
            "<html><body><main>{}</main></body></html>",
            "Cloudflare runs a global edge network. ".repeat(40)
        );
        assert_eq!(detect_challenge_or_spa(200, &article, 1500), None);
    }

    #[test]
    fn focus_content_prioritizes_matching_sections() {
        let mut doc = String::from("# Store Catalog\n\n");
        for i in 0..40 {
            doc.push_str(&format!(
                "Section {i}: Generic desktop accessory description padding text.\n\n"
            ));
        }
        doc.push_str("Lenovo ThinkPad E16 Ryzen 7 16GB RAM 54990 MKD in Skopje.\n\n");
        for i in 40..80 {
            doc.push_str(&format!(
                "Section {i}: More unrelated printer cable description padding.\n\n"
            ));
        }
        let focused = focus_content_for_query(&doc, "ThinkPad Ryzen MKD", 500);
        assert!(focused.contains("# Store Catalog"));
        assert!(focused.contains("Lenovo ThinkPad E16 Ryzen 7"));
        assert!(focused.contains("[focused on query"));
    }

    #[test]
    fn feed_xml_parses_rss_items() {
        let rss = r#"<?xml version="1.0" encoding="UTF-8"?>
        <rss version="2.0"><channel>
          <item>
            <title>Anhoch Laptop &amp; Deals</title>
            <link>https://anhoch.example/laptops</link>
            <description>&lt;b&gt;Best&lt;/b&gt; prices in Macedonia.</description>
            <pubDate>Tue, 23 Dec 2026</pubDate>
          </item>
        </channel></rss>"#;
        let md = feed_xml_to_markdown(rss, 10).unwrap();
        assert!(md.contains("1. [Anhoch Laptop & Deals](https://anhoch.example/laptops)"));
        assert!(md.contains("Best prices in Macedonia."));
    }
}
