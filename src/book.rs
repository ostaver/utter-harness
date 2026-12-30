#![allow(dead_code)]

use crate::attachments::BOOK_PAGE_MARKER_PREFIX;
use crate::compaction::{ModelMessage, compaction_context_messages, compaction_split_index};
use crate::models::{AttachmentFile, CompactionState, Message, Role};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

pub const DEFAULT_BOOK_STUDY_PROMPT: &str = "I have uploaded this book for deep study. Give me a structured Master Study Briefing covering the book's central thesis, how its chapters and arguments build from beginning to end (with page citations), its most important concepts and figures, and suggest high-value ways we can study, drill, or explore specific chapters together.";

pub const MAX_BOOK_CONVERSATION_CHARS: usize = 820_000;
const DEFAULT_BOOK_CHAR_BUDGET: usize = 720_000;
const MIN_BOOK_CHAR_BUDGET: usize = 48_000;
const MAX_BOOK_CHAR_BUDGET: usize = 760_000;
const TARGET_CHUNK_CHARS: usize = 2_400;
const CHUNK_OVERLAP_CHARS: usize = 320;
const VIRTUAL_PAGE_CHARS: usize = 1_800;

pub const BOOK_SCOUT_SYSTEM_PROMPT: &str = r#"You are a fast Book Chapter Scout. Given a book's Chapter Map (plus optional Lexical Search Hints showing exact text matches in the book) and a reader's question, return ONLY a compact JSON object (no markdown fences, no prose) with this exact shape:
{"scope":"chapters"|"whole_book","chapterIndices":[1,2],"reasoning":"low"|"high"}

Rules:
- Use the numeric [N] index from the Chapter Map for chapterIndices.
- When Lexical Search Hints show exact entity/quote/term matches relevant to the question, include their chapter [N] index.
- Pick scope "chapters" and the 1 to 3 most relevant chapterIndices whenever the question can be answered from specific chapter(s) or scenes.
- Pick scope "whole_book" (with chapterIndices: []) ONLY if the question genuinely requires synthesizing or comparing across the entire book.
- Pick reasoning "low" for yes/no questions, factual lookups, names, dates, quotes, definitions, or simple single-chapter checks.
- Pick reasoning "high" for deep analysis, multi-part critique, quizzes, complex comparisons, or thematic essays."#;

#[derive(Debug, Clone)]
pub struct BookPage {
    pub page: usize,
    pub label: String,
    pub text: String,
    pub char_count: usize,
    pub chapter_index: usize,
}

#[derive(Debug, Clone)]
pub struct BookChapter {
    pub index: usize,
    pub chapter_number: Option<usize>,
    pub title: String,
    pub start_page: usize,
    pub end_page: usize,
    pub char_count: usize,
    pub boilerplate: bool,
    pub key_topics: Vec<String>,
    pub digest: String,
}

#[derive(Debug, Clone)]
pub struct BookChunk {
    pub id: usize,
    pub chapter_index: usize,
    pub chapter_title: String,
    pub start_page: usize,
    pub end_page: usize,
    pub text: String,
    pub tf: HashMap<String, usize>,
    pub token_count: usize,
}

#[derive(Debug, Clone)]
pub struct BookIndex {
    pub attachment_id: String,
    pub file_name: String,
    pub title: String,
    pub author: Option<String>,
    pub total_pages: usize,
    pub total_chars: usize,
    pub pages: Vec<BookPage>,
    pub chapters: Vec<BookChapter>,
    pub chunks: Vec<BookChunk>,
    pub idf: HashMap<String, f64>,
    pub avg_chunk_tokens: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BookCoverage {
    FullVerbatim,
    TargetedChapters,
    IndexedHybrid,
}

impl BookCoverage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FullVerbatim => "full-verbatim",
            Self::TargetedChapters => "targeted-chapters",
            Self::IndexedHybrid => "indexed-hybrid",
        }
    }
}

#[derive(Debug, Clone)]
pub struct BookContextSelection {
    pub coverage: BookCoverage,
    pub total_book_chars: usize,
    pub included_chars: usize,
    pub matched_chapters: Vec<String>,
    pub matched_pages: Vec<usize>,
    pub context_block: String,
}

#[derive(Debug, Clone)]
pub struct BookQueryAnalysis {
    pub total_book_chars: usize,
    pub explicit_chapters: Vec<usize>,
    pub explicit_pages: Vec<usize>,
    pub cross_book: bool,
    pub is_quick: bool,
    pub needs_scout: bool,
    pub scout_chapter_map: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookScoutResult {
    pub scope: String,
    pub chapter_indices: Vec<usize>,
    pub reasoning: Option<String>,
    pub fallback: bool,
}

fn stopwords() -> &'static HashSet<&'static str> {
    static SET: OnceLock<HashSet<&'static str>> = OnceLock::new();
    SET.get_or_init(|| {
        [
            "a",
            "about",
            "above",
            "after",
            "again",
            "against",
            "all",
            "also",
            "am",
            "an",
            "and",
            "any",
            "are",
            "around",
            "as",
            "ask",
            "at",
            "back",
            "be",
            "because",
            "been",
            "before",
            "being",
            "between",
            "book",
            "both",
            "but",
            "by",
            "can",
            "chapter",
            "chapters",
            "could",
            "describe",
            "detail",
            "details",
            "did",
            "discuss",
            "do",
            "does",
            "done",
            "each",
            "explain",
            "find",
            "first",
            "for",
            "from",
            "get",
            "give",
            "had",
            "has",
            "have",
            "he",
            "help",
            "her",
            "here",
            "him",
            "his",
            "how",
            "if",
            "in",
            "into",
            "is",
            "it",
            "its",
            "just",
            "know",
            "like",
            "list",
            "make",
            "many",
            "may",
            "me",
            "mean",
            "more",
            "most",
            "much",
            "must",
            "my",
            "name",
            "new",
            "no",
            "not",
            "now",
            "of",
            "on",
            "one",
            "only",
            "or",
            "other",
            "our",
            "out",
            "over",
            "page",
            "pages",
            "part",
            "people",
            "point",
            "question",
            "quiz",
            "quote",
            "read",
            "said",
            "same",
            "say",
            "section",
            "see",
            "she",
            "should",
            "show",
            "so",
            "some",
            "study",
            "such",
            "summarize",
            "summary",
            "take",
            "teach",
            "tell",
            "than",
            "that",
            "the",
            "their",
            "them",
            "then",
            "there",
            "these",
            "they",
            "thing",
            "think",
            "this",
            "those",
            "through",
            "time",
            "to",
            "two",
            "under",
            "up",
            "use",
            "very",
            "want",
            "was",
            "way",
            "we",
            "well",
            "were",
            "what",
            "when",
            "where",
            "which",
            "while",
            "who",
            "whole",
            "why",
            "will",
            "with",
            "work",
            "world",
            "would",
            "write",
            "you",
            "your",
        ]
        .into_iter()
        .collect()
    })
}

fn parse_roman(token: &str) -> Option<usize> {
    let upper = token.to_ascii_uppercase();
    if upper.is_empty()
        || !upper
            .chars()
            .all(|c| matches!(c, 'I' | 'V' | 'X' | 'L' | 'C' | 'D' | 'M'))
    {
        return None;
    }
    let val = |c: char| -> i32 {
        match c {
            'I' => 1,
            'V' => 5,
            'X' => 10,
            'L' => 50,
            'C' => 100,
            'D' => 500,
            'M' => 1000,
            _ => 0,
        }
    };
    let chars: Vec<char> = upper.chars().collect();
    let mut total = 0i32;
    for i in 0..chars.len() {
        let curr = val(chars[i]);
        let next = if i + 1 < chars.len() {
            val(chars[i + 1])
        } else {
            0
        };
        if curr < next {
            total -= curr;
        } else {
            total += curr;
        }
    }
    if (1..=60).contains(&total) {
        Some(total as usize)
    } else {
        None
    }
}

pub fn parse_number_token(raw: &str) -> Option<usize> {
    let cleaned = raw
        .trim()
        .to_ascii_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-");
    if let Ok(n) = cleaned.parse::<usize>() {
        return if (1..=500).contains(&n) {
            Some(n)
        } else {
            None
        };
    }
    let word = match cleaned.as_str() {
        "one" | "first" => Some(1),
        "two" | "second" => Some(2),
        "three" | "third" => Some(3),
        "four" | "fourth" => Some(4),
        "five" | "fifth" => Some(5),
        "six" | "sixth" => Some(6),
        "seven" | "seventh" => Some(7),
        "eight" | "eighth" => Some(8),
        "nine" | "ninth" => Some(9),
        "ten" | "tenth" => Some(10),
        "eleven" | "eleventh" => Some(11),
        "twelve" | "twelfth" => Some(12),
        "thirteen" | "thirteenth" => Some(13),
        "fourteen" | "fourteenth" => Some(14),
        "fifteen" | "fifteenth" => Some(15),
        "sixteen" | "sixteenth" => Some(16),
        "seventeen" | "seventeenth" => Some(17),
        "eighteen" | "eighteenth" => Some(18),
        "nineteen" | "nineteenth" => Some(19),
        "twenty" | "twentieth" => Some(20),
        _ => None,
    };
    word.or_else(|| parse_roman(&cleaned))
}

fn stem_token(word: &str) -> String {
    let clen = word.chars().count();
    if clen <= 3 {
        return word.to_string();
    }
    if let Some(s) = word.strip_suffix("ies").filter(|_| clen > 4) {
        return format!("{s}y");
    }
    if let Some(s) = word.strip_suffix("ing").filter(|_| clen > 5) {
        return s.to_string();
    }
    if let Some(s) = word.strip_suffix("tion").filter(|_| clen > 6) {
        return format!("{s}t");
    }
    if let Some(s) = word.strip_suffix("ment").filter(|_| clen > 6) {
        return s.to_string();
    }
    if let Some(s) = word.strip_suffix("ness").filter(|_| clen > 6) {
        return s.to_string();
    }
    if let Some(s) = word.strip_suffix("ed").filter(|_| clen > 4) {
        return s.to_string();
    }
    if let Some(s) = word.strip_suffix("ly").filter(|_| clen > 5) {
        return s.to_string();
    }
    if let Some(s) = word.strip_suffix("es").filter(|_| clen > 4) {
        return s.to_string();
    }
    if let Some(s) = word
        .strip_suffix('s')
        .filter(|_| !word.ends_with("ss") && clen > 3)
    {
        return s.to_string();
    }
    word.to_string()
}

fn tokenize(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let stops = stopwords();
    let mut out = Vec::new();
    let mut curr = String::new();
    for ch in lower.chars() {
        if ch.is_alphanumeric() {
            curr.push(ch);
        } else if !curr.is_empty() {
            if curr.chars().count() >= 2 && !stops.contains(curr.as_str()) {
                out.push(stem_token(&curr));
            }
            curr.clear();
        }
    }
    if curr.chars().count() >= 2 && !stops.contains(curr.as_str()) {
        out.push(stem_token(&curr));
    }
    out
}

fn clean_display_title(file_name: &str, meta_title: Option<&str>) -> String {
    if let Some(t) = meta_title.map(str::trim).filter(|s| s.len() >= 2) {
        return t.to_string();
    }
    let stem = file_name
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(file_name);
    let cleaned = stem.replace('_', " ");
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        file_name.to_string()
    } else {
        collapsed
    }
}

pub fn parse_book_pages(raw_text: &str) -> Vec<BookPage> {
    static MARKER_RE: OnceLock<Regex> = OnceLock::new();
    let re = MARKER_RE.get_or_init(|| {
        Regex::new(&format!(
            r"(?im)^(?:{})?\[(?:Page|Slide|Section)\s+(\d+)\](?:[ \t]+([^\n]*))?\n?",
            regex::escape(BOOK_PAGE_MARKER_PREFIX)
        ))
        .unwrap()
    });

    let matches: Vec<_> = re.captures_iter(raw_text).collect();
    let prefixed = matches
        .iter()
        .map(|m| {
            m.get(0)
                .is_some_and(|mark| mark.as_str().starts_with(BOOK_PAGE_MARKER_PREFIX))
        })
        .collect::<Vec<_>>();
    let any_prefixed = prefixed.iter().any(|value| *value);
    let all_prefixed = !prefixed.is_empty() && prefixed.iter().all(|value| *value);
    let clean_legacy_sequence = matches.iter().enumerate().all(|(index, m)| {
        m.get(1)
            .and_then(|number| number.as_str().parse::<usize>().ok())
            == Some(index + 1)
    }) && matches
        .first()
        .is_some_and(|m| raw_text[..m.get(0).unwrap().start()].trim().is_empty());
    let prefixed_sequence = all_prefixed
        && matches
            .first()
            .is_some_and(|m| raw_text[..m.get(0).unwrap().start()].trim().is_empty())
        && matches
            .iter()
            .filter_map(|m| m.get(1).and_then(|n| n.as_str().parse::<usize>().ok()))
            .collect::<Vec<_>>()
            .windows(2)
            .all(|w| w[0] < w[1]);
    // New extractors mark every boundary with the internal prefix and may skip
    // blank/image-only pages (producing strictly increasing page numbers such as
    // 2, 3, 5). Legacy unpremarked sequences still require a contiguous 1..=N
    // run. Mixed marker-like text falls back to sanitized virtual pages.
    if matches.len() >= 2 && (prefixed_sequence || (!any_prefixed && clean_legacy_sequence)) {
        let mut pages = Vec::with_capacity(matches.len());
        for i in 0..matches.len() {
            let full = matches[i].get(0).unwrap();
            let page_num: usize = matches[i]
                .get(1)
                .and_then(|m| m.as_str().parse().ok())
                .unwrap_or(i + 1);
            let label = matches[i]
                .get(2)
                .map(|m| m.as_str().trim().to_string())
                .unwrap_or_default();
            let start = full.end();
            let end = if i + 1 < matches.len() {
                matches[i + 1].get(0).unwrap().start()
            } else {
                raw_text.len()
            };
            let text = raw_text[start..end].trim().to_string();
            let char_count = text.chars().count();
            pages.push(BookPage {
                page: page_num,
                label,
                text,
                char_count,
                chapter_index: 0,
            });
        }
        return pages;
    }

    // Virtual ~1,800-char pages (strip any stray internal page marker prefix).
    let cleaned_raw: std::borrow::Cow<'_, str> = if raw_text.contains(BOOK_PAGE_MARKER_PREFIX) {
        std::borrow::Cow::Owned(raw_text.replace(BOOK_PAGE_MARKER_PREFIX, ""))
    } else {
        std::borrow::Cow::Borrowed(raw_text)
    };
    let mut pages = Vec::new();
    let mut buf = String::new();
    let mut buf_chars = 0usize;
    let mut page_num = 1usize;
    for para in cleaned_raw.split("\n\n") {
        let p = para.trim();
        if p.is_empty() {
            continue;
        }
        let p_chars = p.chars().count();
        if !buf.is_empty() && buf_chars + p_chars > VIRTUAL_PAGE_CHARS {
            let text = std::mem::take(&mut buf);
            let char_count = buf_chars;
            buf_chars = 0;
            pages.push(BookPage {
                page: page_num,
                label: String::new(),
                text,
                char_count,
                chapter_index: 0,
            });
            page_num += 1;
        }
        if !buf.is_empty() {
            buf.push_str("\n\n");
            buf_chars += 2;
        }
        buf.push_str(p);
        buf_chars += p_chars;
    }
    if !buf.is_empty() || pages.is_empty() {
        pages.push(BookPage {
            page: page_num,
            label: String::new(),
            text: buf,
            char_count: buf_chars,
            chapter_index: 0,
        });
    }
    pages
}

fn extract_chapter_number(title: &str) -> Option<usize> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"(?i)\b(?:chapter|part|lecture|unit|module|глава|дел)\s+([a-z]+(?:-[a-z]+)?|\d+|[ivxlcdm]+)\b").unwrap()
    });
    if let Some(c) = re.captures(title)
        && let Some(m) = c.get(1)
    {
        return parse_number_token(m.as_str());
    }
    None
}

fn is_boilerplate(title: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"(?i)^(?:title page|copyright|dedication|table of contents|contents|acknowledgm?ents|about the author|cover)$").unwrap()
    });
    re.is_match(title.trim())
}

pub fn index_book(att: &AttachmentFile) -> BookIndex {
    let mut pages = parse_book_pages(&att.text);
    let total_pages = pages.len().max(1);
    let total_chars: usize = pages.iter().map(|p| p.char_count).sum();

    let max_page = pages
        .last()
        .map_or(total_pages, |p| p.page)
        .max(total_pages);
    // Build chapters from TOC, detected headings, or fixed-size Parts
    let mut boundaries: Vec<(usize, String)> = Vec::new();
    if let Some(meta) = &att.book_meta {
        for entry in &meta.toc {
            if entry.page >= 1 && entry.page <= max_page {
                boundaries.push((entry.page, entry.title.clone()));
            }
        }
    }

    if boundaries.is_empty() {
        static HEADING_RE: OnceLock<Regex> = OnceLock::new();
        let h_re = HEADING_RE.get_or_init(|| {
            Regex::new(r"(?i)^(?:chapter|part|section|lecture|глава)\s+(?:\d+|[ivxlcdm]+|[a-z]+)(?:[:.\s\-–—]+.*)?$").unwrap()
        });
        for p in &pages {
            if let Some(line) = p.text.lines().take(5).find(|l| {
                let t = l.trim();
                t.len() >= 4 && t.len() <= 100 && h_re.is_match(t)
            }) {
                boundaries.push((p.page, line.trim().to_string()));
            }
        }
    }

    boundaries.sort_by_key(|(p, _)| *p);
    boundaries.dedup_by_key(|(p, _)| *p);

    if boundaries.is_empty() {
        let part_pages = (total_pages / 10).clamp(5, 25);
        let mut p = 1usize;
        let mut part_idx = 1usize;
        while p <= total_pages {
            boundaries.push((p, format!("Part {part_idx}")));
            p += part_pages;
            part_idx += 1;
        }
    }

    // Keep front-matter pages before the first boundary in their own chapter so
    // they don't leak into Chapter 1.
    if let Some(first_page_num) = pages.first().map(|p| p.page)
        && let Some(&(first_b_page, _)) = boundaries.first()
        && first_b_page > first_page_num
    {
        boundaries.insert(0, (first_page_num, "Front Matter".to_string()));
    }

    // Assign each page to its chapter in O(pages * log(chapters)) instead of O(chapters * pages).
    let mut chapter_pages: Vec<Vec<usize>> = vec![Vec::new(); boundaries.len()];
    for (p_idx, page) in pages.iter_mut().enumerate() {
        let ch_idx = match boundaries.binary_search_by_key(&page.page, |(bp, _)| *bp) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        page.chapter_index = ch_idx;
        chapter_pages[ch_idx].push(p_idx);
    }

    // Build 2,400-char chunks (splitting oversized EPUB pages too) and compute
    // chapter stats + BM25 TF/DF in a single tokenization pass.
    let mut chapters = Vec::with_capacity(boundaries.len());
    let mut chunks = Vec::new();
    let mut df: HashMap<String, usize> = HashMap::new();
    let mut chunk_id = 0usize;

    let mut push_chunk = |text: String,
                          ch_index: usize,
                          ch_title: &str,
                          start_page: usize,
                          end_page: usize,
                          ch_freq: &mut HashMap<String, usize>| {
        if text.trim().is_empty() {
            return;
        }
        let toks = tokenize(&text);
        let token_count = toks.len().max(1);
        let mut tf: HashMap<String, usize> = HashMap::new();
        for t in toks {
            if let Some(v) = ch_freq.get_mut(&t) {
                *v += 1;
            } else {
                ch_freq.insert(t.clone(), 1);
            }
            *tf.entry(t).or_insert(0) += 1;
        }
        for term in tf.keys() {
            if let Some(v) = df.get_mut(term) {
                *v += 1;
            } else {
                df.insert(term.clone(), 1);
            }
        }
        chunks.push(BookChunk {
            id: chunk_id,
            chapter_index: ch_index,
            chapter_title: ch_title.to_string(),
            start_page,
            end_page,
            text,
            tf,
            token_count,
        });
        chunk_id += 1;
    };

    for i in 0..boundaries.len() {
        let (start_page, ref title) = boundaries[i];
        let end_page = if i + 1 < boundaries.len() {
            boundaries[i + 1].0.saturating_sub(1).max(start_page)
        } else {
            pages.last().map(|p| p.page).unwrap_or(total_pages)
        };

        let mut char_count = 0usize;
        let mut freq: HashMap<String, usize> = HashMap::new();
        let mut digest = String::new();
        let mut buf = String::new();
        let mut buf_chars = 0usize;
        let mut buf_start = start_page;
        let mut buf_end = start_page;

        for &p_idx in &chapter_pages[i] {
            let page = &pages[p_idx];
            char_count += page.char_count;
            if digest.is_empty() && !page.text.trim().is_empty() {
                digest = page
                    .text
                    .chars()
                    .take(180)
                    .collect::<String>()
                    .replace('\n', " ");
            }

            // Split oversized single pages (e.g. full EPUB chapters) on paragraph boundaries.
            if page.char_count > TARGET_CHUNK_CHARS {
                if !buf.is_empty() {
                    let flushed = std::mem::take(&mut buf);
                    buf_chars = 0;
                    push_chunk(flushed, i, title, buf_start, buf_end, &mut freq);
                }
                let mut sub = format!("[Page {}]\n", page.page);
                let mut sub_chars = sub.chars().count();
                for para in page.text.split("\n\n") {
                    let p_chars = para.chars().count();
                    if sub_chars > 32 && sub_chars + p_chars + 2 > TARGET_CHUNK_CHARS {
                        let flushed = std::mem::take(&mut sub);
                        let overlap_start = flushed
                            .char_indices()
                            .rev()
                            .nth(CHUNK_OVERLAP_CHARS.saturating_sub(1))
                            .map(|(idx, _)| idx)
                            .unwrap_or(0);
                        let overlap = flushed[overlap_start..].to_string();
                        push_chunk(flushed, i, title, page.page, page.page, &mut freq);
                        sub = format!("[Page {}]\n{}", page.page, overlap);
                        sub_chars = sub.chars().count();
                    }
                    if p_chars > TARGET_CHUNK_CHARS {
                        // Very long paragraph without blank lines: slice cleanly by char boundary.
                        let mut cur = para;
                        while !cur.is_empty() {
                            let take_at = cur
                                .char_indices()
                                .nth(TARGET_CHUNK_CHARS)
                                .map(|(idx, _)| idx)
                                .unwrap_or(cur.len());
                            let piece = &cur[..take_at];
                            sub.push_str(piece);
                            let flushed = std::mem::take(&mut sub);
                            push_chunk(flushed, i, title, page.page, page.page, &mut freq);
                            sub = format!("[Page {}]\n", page.page);
                            sub_chars = sub.chars().count();
                            cur = &cur[take_at..];
                        }
                    } else {
                        sub.push_str(para);
                        sub.push_str("\n\n");
                        sub_chars += p_chars + 2;
                    }
                }
                // Push the trailing partial chunk only when it carries content
                // beyond the page header: when the page's last paragraph is
                // itself oversized, the split loop leaves `sub` as a bare
                // "[Page N]" tag, which used to become a junk BM25 chunk.
                let header_len = format!("[Page {}]\n", page.page).chars().count();
                if sub.chars().count() > header_len {
                    push_chunk(sub, i, title, page.page, page.page, &mut freq);
                }
                buf_start = page.page;
                buf_end = page.page;
                continue;
            }

            let tagged = format!("[Page {}]\n{}\n\n", page.page, page.text);
            let tagged_chars = tagged.chars().count();
            if !buf.is_empty() && buf_chars + tagged_chars > TARGET_CHUNK_CHARS {
                let flushed = std::mem::take(&mut buf);
                let keep: String = flushed
                    .chars()
                    .rev()
                    .take(CHUNK_OVERLAP_CHARS)
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect();
                push_chunk(flushed, i, title, buf_start, buf_end, &mut freq);
                buf_chars = keep.chars().count();
                buf = keep;
                buf_start = page.page;
            }
            if buf.is_empty() {
                buf_start = page.page;
            }
            buf.push_str(&tagged);
            buf_chars += tagged_chars;
            buf_end = page.page;
        }

        if !buf.trim().is_empty() {
            push_chunk(buf, i, title, buf_start, buf_end, &mut freq);
        }

        let mut top: Vec<(String, usize)> = freq.into_iter().collect();
        top.sort_by_key(|a| std::cmp::Reverse(a.1));
        let key_topics: Vec<String> = top.into_iter().take(6).map(|(w, _)| w).collect();

        chapters.push(BookChapter {
            index: i,
            chapter_number: extract_chapter_number(title),
            title: title.clone(),
            start_page,
            end_page,
            char_count,
            boilerplate: is_boilerplate(title),
            key_topics,
            digest,
        });
    }

    let n = chunks.len().max(1) as f64;
    let avg_chunk_tokens = chunks.iter().map(|c| c.token_count).sum::<usize>() as f64 / n;
    let idf: HashMap<String, f64> = df
        .into_iter()
        .map(|(k, d)| {
            let val = ((n - d as f64 + 0.5) / (d as f64 + 0.5) + 1.0).ln();
            (k, val.max(0.1))
        })
        .collect();

    BookIndex {
        attachment_id: att.id.clone(),
        file_name: att.name.clone(),
        title: clean_display_title(
            &att.name,
            att.book_meta.as_ref().and_then(|m| m.title.as_deref()),
        ),
        author: att.book_meta.as_ref().and_then(|m| m.author.clone()),
        total_pages,
        total_chars,
        pages,
        chapters,
        chunks,
        idf,
        avg_chunk_tokens,
    }
}

pub fn format_chapter_map(book: &BookIndex) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "Book: \"{}\" ({} pages, ~{} chars)",
        book.title, book.total_pages, book.total_chars
    ));
    if let Some(a) = &book.author {
        lines.push(format!("Author: {a}"));
    }
    lines.push("Chapter Map:".to_string());
    for (i, ch) in book.chapters.iter().enumerate() {
        let topics = if ch.key_topics.is_empty() {
            String::new()
        } else {
            format!(" — topics: {}", ch.key_topics.join(", "))
        };
        lines.push(format!(
            "[{}] {} (pp. {}–{}){}",
            i + 1,
            ch.title,
            ch.start_page,
            ch.end_page,
            topics
        ));
    }
    lines.join("\n")
}

pub fn analyze_book_query(books: &[BookIndex], query: &str) -> BookQueryAnalysis {
    static CH_RE: OnceLock<Regex> = OnceLock::new();
    static CH_PLURAL_RE: OnceLock<Regex> = OnceLock::new();
    static PG_RE: OnceLock<Regex> = OnceLock::new();
    let ch_re = CH_RE.get_or_init(|| {
        Regex::new(r"(?i)\b(?:chapters?|chs?\.?|parts?|глава|глави)\s+(\d+|[ivxlcdm]+|one|two|three|four|five|six|seven|eight|nine|ten|eleven|twelve)\b").unwrap()
    });
    let ch_plural_re = CH_PLURAL_RE.get_or_init(|| {
        Regex::new(r"(?i)\b(?:chapters|chs\.?|parts|глави)\s+(\d+)\s*(?:(?:-|–|—|to)\s*(\d+)|(?:,|and|&)\s*(\d+))").unwrap()
    });
    let pg_re =
        PG_RE.get_or_init(|| Regex::new(r"(?i)\b(?:page|pages|pp?\.?|стр\.?)\s+(\d+)\b").unwrap());

    let total_book_chars: usize = books.iter().map(|b| b.total_chars).sum();
    let mut explicit_chapters = Vec::new();
    for cap in ch_plural_re.captures_iter(query) {
        if let Some(a) = cap.get(1).and_then(|m| m.as_str().parse::<usize>().ok()) {
            if let Some(b) = cap.get(2).and_then(|m| m.as_str().parse::<usize>().ok()) {
                let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                for n in lo..=hi.min(lo.saturating_add(12)) {
                    if !explicit_chapters.contains(&n) {
                        explicit_chapters.push(n);
                    }
                }
            } else if let Some(b) = cap.get(3).and_then(|m| m.as_str().parse::<usize>().ok()) {
                for n in [a, b] {
                    if !explicit_chapters.contains(&n) {
                        explicit_chapters.push(n);
                    }
                }
            }
        }
    }
    for cap in ch_re.captures_iter(query) {
        if let Some(n) = cap.get(1).and_then(|m| parse_number_token(m.as_str()))
            && !explicit_chapters.contains(&n)
        {
            explicit_chapters.push(n);
        }
    }
    let mut explicit_pages = Vec::new();
    for cap in pg_re.captures_iter(query) {
        if let Some(n) = cap.get(1).and_then(|m| m.as_str().parse::<usize>().ok())
            && !explicit_pages.contains(&n)
        {
            explicit_pages.push(n);
        }
    }

    let lower = query.to_ascii_lowercase();
    let cross_book = query.trim() == DEFAULT_BOOK_STUDY_PROMPT
        || lower.contains("whole book")
        || lower.contains("entire book")
        || lower.contains("overall")
        || lower.contains("across chapters");

    let is_quick = query.chars().count() < 120
        && !cross_book
        && (lower.starts_with("what ")
            || lower.starts_with("who ")
            || lower.starts_with("when ")
            || lower.starts_with("where ")
            || lower.starts_with("is ")
            || lower.starts_with("does ")
            || lower.starts_with("did "));

    let needs_scout = books.len() == 1
        && books[0].chapters.len() >= 3
        && books[0].total_chars >= 40_000
        && explicit_chapters.is_empty()
        && explicit_pages.is_empty()
        && !cross_book;

    let scout_chapter_map = if needs_scout {
        format_chapter_map(&books[0])
    } else {
        String::new()
    };

    BookQueryAnalysis {
        total_book_chars,
        explicit_chapters,
        explicit_pages,
        cross_book,
        is_quick,
        needs_scout,
        scout_chapter_map,
    }
}

pub fn parse_book_scout_response(raw: &str) -> BookScoutResult {
    let fallback = BookScoutResult {
        scope: "whole_book".to_string(),
        chapter_indices: Vec::new(),
        reasoning: None,
        fallback: true,
    };
    let trimmed = raw
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) else {
        return fallback;
    };
    if end <= start {
        return fallback;
    }
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&trimmed[start..=end]) else {
        return fallback;
    };

    let mut chapter_indices = Vec::new();
    if let Some(arr) = val.get("chapterIndices").and_then(|v| v.as_array()) {
        for item in arr {
            let n = item
                .as_u64()
                .map(|x| x as usize)
                .or_else(|| item.as_str().and_then(|s| s.trim().parse().ok()));
            if let Some(idx) = n
                && (1..=500).contains(&idx)
                && !chapter_indices.contains(&idx)
            {
                chapter_indices.push(idx);
                if chapter_indices.len() >= 4 {
                    break;
                }
            }
        }
    }

    let scope = if val.get("scope").and_then(|v| v.as_str()) == Some("chapters")
        && !chapter_indices.is_empty()
    {
        "chapters".to_string()
    } else {
        "whole_book".to_string()
    };

    let reasoning = match val.get("reasoning").and_then(|v| v.as_str()) {
        Some("low") => Some("low".to_string()),
        Some("high") => Some("high".to_string()),
        _ => None,
    };

    BookScoutResult {
        chapter_indices: if scope == "chapters" {
            chapter_indices
        } else {
            Vec::new()
        },
        scope,
        reasoning,
        fallback: false,
    }
}

pub fn compute_book_context_budget(context_window: Option<u64>, used_chars: usize) -> usize {
    let window_chars = context_window
        .map(|w| (w as usize).saturating_mul(3))
        .unwrap_or(DEFAULT_BOOK_CHAR_BUDGET);
    // Floor only the window-derived component BEFORE applying the headroom
    // cap: flooring after the `.min(headroom)` used to restore 48k past the
    // hard conversation cap once `used_chars` approached the ceiling.
    window_chars
        .clamp(MIN_BOOK_CHAR_BUDGET, MAX_BOOK_CHAR_BUDGET)
        .min(MAX_BOOK_CONVERSATION_CHARS.saturating_sub(used_chars.saturating_add(24_000)))
}

fn context_wrapper_chars(mode: &str, style: &str) -> usize {
    format!("<book_study_context mode=\"{mode}\"{style}>\n\n</book_study_context>")
        .chars()
        .count()
}

fn page_overhead(page: usize) -> usize {
    // `[Page N]\n` before the body and `\n\n` after it.
    format!("[Page {page}]\n\n\n").chars().count()
}

fn chunk_overhead(chunk: &BookChunk) -> usize {
    // Chapter/page header before the body and two newlines after it.
    format!(
        "--- {} (pp. {}–{}) ---\n\n",
        chunk.chapter_title, chunk.start_page, chunk.end_page
    )
    .chars()
    .count()
        + 1
}

fn full_context_overhead(books: &[BookIndex]) -> usize {
    context_wrapper_chars("full-verbatim", "")
        + books
            .iter()
            .map(|book| {
                format_chapter_map(book).chars().count()
                    + "\n\n=== VERBATIM TEXT ===\n\n".chars().count()
                    + book
                        .pages
                        .iter()
                        .map(|page| page_overhead(page.page))
                        .sum::<usize>()
            })
            .sum::<usize>()
}

fn finalize_book_context(
    mut selection: BookContextSelection,
    mode: &str,
    style: &str,
    body: String,
    budget_chars: usize,
) -> BookContextSelection {
    const TRUNCATED: &str = "\n[…context truncated to fit the book budget…]";
    let opening = format!("<book_study_context mode=\"{mode}\"{style}>\n");
    let closing = "\n</book_study_context>";
    let overhead = opening.chars().count() + closing.chars().count();
    let available = budget_chars.saturating_sub(overhead);
    let mut fitted = body.trim().to_string();
    if fitted.chars().count() > available {
        let keep = available.saturating_sub(TRUNCATED.chars().count());
        fitted = fitted.chars().take(keep).collect();
        if TRUNCATED.chars().count() <= available {
            fitted.push_str(TRUNCATED);
        }
    }
    let mut block = format!("{opening}{fitted}{closing}");
    // Tiny synthetic budgets can be smaller than the wrapper itself.
    if block.chars().count() > budget_chars {
        block = block.chars().take(budget_chars).collect();
    }
    selection.included_chars = block.chars().count();
    selection.context_block = block;
    selection
}

fn bm25_score(book: &BookIndex, chunk: &BookChunk, query_tokens: &[String]) -> f64 {
    let k1 = 1.5;
    let b = 0.75;
    let dl = chunk.token_count as f64;
    let avgdl = book.avg_chunk_tokens.max(1.0);
    let mut score = 0.0;
    for term in query_tokens {
        let Some(&tf_raw) = chunk.tf.get(term) else {
            continue;
        };
        let tf = tf_raw as f64;
        let idf = book.idf.get(term).copied().unwrap_or(0.5);
        score += idf * (tf * (k1 + 1.0)) / (tf + k1 * (1.0 - b + b * (dl / avgdl)));
    }
    score
}

pub fn select_book_context(
    books: &[BookIndex],
    query: &str,
    budget_chars: usize,
    scout: Option<&BookScoutResult>,
) -> BookContextSelection {
    let analysis = analyze_book_query(books, query);
    let total_book_chars = analysis.total_book_chars;

    // 1. Full verbatim if everything fits cleanly and not explicitly scoped to a single chapter
    if total_book_chars.saturating_add(full_context_overhead(books)) <= budget_chars
        && analysis.explicit_chapters.is_empty()
        && analysis.explicit_pages.is_empty()
        && scout.is_none_or(|s| s.scope != "chapters")
    {
        let mut body = String::new();
        for book in books {
            body.push_str(&format_chapter_map(book));
            body.push_str("\n\n=== VERBATIM TEXT ===\n\n");
            for page in &book.pages {
                body.push_str(&format!("[Page {}]\n{}\n\n", page.page, page.text));
            }
        }
        return finalize_book_context(
            BookContextSelection {
                coverage: BookCoverage::FullVerbatim,
                total_book_chars,
                included_chars: 0,
                matched_chapters: Vec::new(),
                matched_pages: Vec::new(),
                context_block: String::new(),
            },
            "full-verbatim",
            "",
            body,
            budget_chars,
        );
    }

    // 2. Targeted chapters/pages (disambiguate scout 1-based chapter map indices
    // from user-mentioned chapter numbers so front matter never causes drift).
    let scout_indices: Vec<usize> = scout
        .filter(|s| s.scope == "chapters")
        .map(|s| s.chapter_indices.clone())
        .unwrap_or_default();

    if !analysis.explicit_chapters.is_empty()
        || !scout_indices.is_empty()
        || !analysis.explicit_pages.is_empty()
    {
        let mut body = String::new();
        let mut matched_chapters = Vec::new();
        let mut matched_pages = Vec::new();
        let mut included = 0usize;
        let style = if analysis.is_quick {
            " response_style=\"concise\""
        } else {
            ""
        };
        let content_budget =
            budget_chars.saturating_sub(context_wrapper_chars("targeted-chapters", style));

        for book in books {
            if book.chapters.is_empty() {
                continue;
            }
            let map = format_chapter_map(book);
            let heading = "\n\n=== TARGETED VERBATIM PASSAGES ===\n\n";
            let map_cost = map.chars().count() + heading.chars().count();
            if included + map_cost > content_budget {
                continue;
            }
            body.push_str(&map);
            body.push_str(heading);
            included += map_cost;
            let has_numbered_chapters = book.chapters.iter().any(|c| c.chapter_number.is_some());
            for page in &book.pages {
                let Some(ch) = book
                    .chapters
                    .get(page.chapter_index.min(book.chapters.len() - 1))
                else {
                    continue;
                };
                let user_ch_match = analysis.explicit_chapters.iter().any(|&n| {
                    if has_numbered_chapters {
                        ch.chapter_number == Some(n)
                    } else {
                        (ch.index + 1) == n
                    }
                });
                let scout_ch_match = scout_indices.contains(&(ch.index + 1));
                let pg_match = analysis
                    .explicit_pages
                    .iter()
                    .any(|&p| page.page.abs_diff(p) <= 1);
                if user_ch_match || scout_ch_match || pg_match {
                    let page_cost = page.char_count + page_overhead(page.page);
                    if included + page_cost > content_budget {
                        continue;
                    }
                    if !matched_chapters.contains(&ch.title) {
                        matched_chapters.push(ch.title.clone());
                    }
                    matched_pages.push(page.page);
                    body.push_str(&format!("[Page {}]\n{}\n\n", page.page, page.text));
                    included += page_cost;
                }
            }
        }

        if !matched_pages.is_empty() {
            return finalize_book_context(
                BookContextSelection {
                    coverage: BookCoverage::TargetedChapters,
                    total_book_chars,
                    included_chars: 0,
                    matched_chapters,
                    matched_pages,
                    context_block: String::new(),
                },
                "targeted-chapters",
                style,
                body,
                budget_chars,
            );
        }
    }

    // 3. Indexed hybrid (BM25 retrieval + evenly-spread anchors when lexical overlap is weak)
    let q_tokens = tokenize(query);
    let mut body = String::new();
    let mut included = 0usize;
    let mut matched_chapters = Vec::new();
    let content_budget = budget_chars.saturating_sub(context_wrapper_chars("indexed-hybrid", ""));

    for book in books {
        let map = format_chapter_map(book);
        let heading = "\n\n=== RETRIEVED PASSAGES ===\n\n";
        let map_cost = map.chars().count() + heading.chars().count();
        if included + map_cost > content_budget {
            continue;
        }
        body.push_str(&map);
        body.push_str(heading);
        included += map_cost;

        let mut scored: Vec<(usize, f64)> = book
            .chunks
            .iter()
            .enumerate()
            .map(|(i, c)| (i, bm25_score(book, c, &q_tokens)))
            .collect();
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        let max_chunks = (content_budget / TARGET_CHUNK_CHARS).clamp(16, 200);
        let mut picked: Vec<usize> = Vec::new();
        for (idx, score) in scored.into_iter() {
            if picked.len() >= max_chunks {
                break;
            }
            if score <= 0.0 && !picked.is_empty() {
                break;
            }
            let c = &book.chunks[idx];
            let c_cost = c.text.chars().count() + chunk_overhead(c);
            if included + c_cost > content_budget {
                continue;
            }
            picked.push(idx);
            included += c_cost;
        }
        // Spread anchors across the book when lexical matches are absent or sparse
        // (e.g. cross-language query like Macedonian on an English book).
        if picked.len() < 8 && !book.chunks.is_empty() {
            let anchors = 12usize.min(book.chunks.len());
            for a in 0..anchors {
                let idx = a * book.chunks.len() / anchors;
                if picked.contains(&idx) {
                    continue;
                }
                let chunk = &book.chunks[idx];
                let c_cost = chunk.text.chars().count() + chunk_overhead(chunk);
                if included + c_cost <= content_budget {
                    picked.push(idx);
                    included += c_cost;
                }
            }
        }
        picked.sort_unstable();
        for idx in picked {
            let c = &book.chunks[idx];
            if !matched_chapters.contains(&c.chapter_title) {
                matched_chapters.push(c.chapter_title.clone());
            }
            body.push_str(&format!(
                "--- {} (pp. {}–{}) ---\n{}\n\n",
                c.chapter_title, c.start_page, c.end_page, c.text
            ));
        }
    }

    finalize_book_context(
        BookContextSelection {
            coverage: BookCoverage::IndexedHybrid,
            total_book_chars,
            included_chars: 0,
            matched_chapters,
            matched_pages: Vec::new(),
            context_block: String::new(),
        },
        "indexed-hybrid",
        "",
        body,
        budget_chars,
    )
}

pub fn build_book_model_messages(
    messages: &[Message],
    compaction: Option<&CompactionState>,
    selection: &BookContextSelection,
    exclude_id: Option<&str>,
) -> Vec<ModelMessage> {
    let split_index = compaction_split_index(messages, compaction);
    let active_slice = match split_index {
        Some(idx) => &messages[idx + 1..],
        None => messages,
    };

    let mut out = compaction_context_messages(compaction, split_index.is_some());

    let filtered: Vec<&Message> = active_slice
        .iter()
        .filter(|m| {
            exclude_id.is_none_or(|ex| m.id != ex)
                && (m.role == Role::Tool || !m.error.unwrap_or(false))
        })
        .collect();

    let last_user_pos = filtered.iter().rposition(|m| m.role == Role::User);
    let mut recent = Vec::new();

    for (i, msg) in filtered.iter().enumerate() {
        let mut content = msg.content.trim().to_string();
        if !msg.attachments.is_empty() {
            let documents: Vec<&str> = msg
                .attachments
                .iter()
                .filter(|a| a.kind != "IMAGE")
                .map(|a| a.name.as_str())
                .collect();
            let images: Vec<&str> = msg
                .attachments
                .iter()
                .filter(|a| a.kind == "IMAGE")
                .map(|a| a.name.as_str())
                .collect();
            let mut notes = Vec::new();
            if !documents.is_empty() {
                notes.push(format!("[Book documents: {}]", documents.join(", ")));
            }
            if !images.is_empty() {
                notes.push(format!(
                    "[Image payloads omitted from Book Study context: {}]",
                    images.join(", ")
                ));
            }
            let note = notes.join("\n");
            if content.is_empty() {
                content = note;
            } else {
                content = format!("{note}\n\n{content}");
            }
        }
        if Some(i) == last_user_pos {
            content = format!("{}\n\n{}", selection.context_block, content);
        }
        let tool_calls = msg
            .tool_calls
            .as_ref()
            .filter(|c| !c.is_empty())
            .map(|calls| {
                calls
                    .iter()
                    .map(|c| crate::compaction::ModelToolCall {
                        id: c.id.clone(),
                        call_type: if c.call_type.trim().is_empty() {
                            "function".to_string()
                        } else {
                            c.call_type.clone()
                        },
                        function: crate::compaction::ModelToolFunction {
                            name: c.name.clone(),
                            arguments: c.arguments.clone(),
                        },
                    })
                    .collect()
            });
        if !content.trim().is_empty() || msg.role == Role::Tool || tool_calls.is_some() {
            recent.push(ModelMessage {
                role: msg.role,
                content,
                images: Vec::new(),
                tool_call_id: msg.tool_call_id.clone(),
                tool_calls,
                responses_reasoning: None,
            });
        }
    }

    out.extend(crate::compaction::sanitize_tool_pairing(recent));
    out
}

#[cfg(test)]
mod regression_tests {
    use super::*;
    use crate::models::AttachmentFile;

    fn attachment(text: &str) -> AttachmentFile {
        AttachmentFile {
            id: "book".into(),
            name: "book.txt".into(),
            kind: "TXT".into(),
            size: text.len() as u64,
            chars: text.chars().count(),
            text: text.into(),
            truncated: None,
            book_meta: None,
            error: None,
        }
    }

    #[test]
    fn marker_prefaces_and_mixed_markers_are_not_dropped() {
        let legacy = "preface\n\n[Page 1]\none\n\n[Page 2]\ntwo";
        let pages = parse_book_pages(legacy);
        let text = pages
            .iter()
            .map(|page| page.text.as_str())
            .collect::<String>();
        assert!(text.contains("preface") && text.contains("one") && text.contains("two"));

        let prefixed = format!(
            "{BOOK_PAGE_MARKER_PREFIX}[Page 1]\none\n\n{BOOK_PAGE_MARKER_PREFIX}[Page 2]\ntwo"
        );
        let pages = parse_book_pages(&prefixed);
        assert_eq!(pages.len(), 2);
        assert!(!pages[0].text.contains(BOOK_PAGE_MARKER_PREFIX));

        let mixed = format!("{BOOK_PAGE_MARKER_PREFIX}[Page 1]\none\n\n[Page 2]\ntwo");
        let pages = parse_book_pages(&mixed);
        let text = pages
            .iter()
            .map(|page| page.text.as_str())
            .collect::<String>();
        assert!(text.contains("one") && text.contains("two"));
    }

    #[test]
    fn every_book_context_block_includes_wrapper_in_its_budget() {
        let raw = (1..=4)
            .map(|page| {
                format!(
                    "[Page {page}]\nChapter {page}: a sufficiently long passage for budgeting.\n\n"
                )
            })
            .collect::<String>();
        let index = index_book(&attachment(&raw));
        for query in [DEFAULT_BOOK_STUDY_PROMPT, "Explain Chapter 2"] {
            for budget in [0, 32, 128, 512, 2048] {
                let selection =
                    select_book_context(std::slice::from_ref(&index), query, budget, None);
                let actual = selection.context_block.chars().count();
                assert!(
                    actual <= budget,
                    "query={query:?} budget={budget} actual={actual}"
                );
                assert_eq!(selection.included_chars, actual);
            }
        }
    }

    #[test]
    fn book_image_omission_is_explicit_and_payload_is_not_embedded() {
        let selection = BookContextSelection {
            coverage: BookCoverage::IndexedHybrid,
            total_book_chars: 0,
            included_chars: 0,
            matched_chapters: Vec::new(),
            matched_pages: Vec::new(),
            context_block: "<book_study_context mode=\"indexed-hybrid\">\n\n</book_study_context>"
                .into(),
        };
        let msg = serde_json::from_value::<Message>(serde_json::json!({
            "id": "m", "role": "user", "content": "look",
            "attachments": [{
                "id": "im", "name": "secret.png", "kind": "IMAGE", "size": 3,
                "chars": 0, "text": "data:image/png;base64,AAAA"
            }]
        }))
        .unwrap();
        let out = build_book_model_messages(&[msg], None, &selection, None);
        assert!(out[0].content.contains("Image payloads omitted"));
        assert!(out[0].content.contains("secret.png"));
        assert!(!out[0].content.contains("AAAA"));
    }

    #[test]
    fn prefixed_pages_tolerate_skipped_blank_or_cover_pages_and_strip_fallback_prefixes() {
        let skipped = format!(
            "{BOOK_PAGE_MARKER_PREFIX}[Page 2]\nSecond page text.\n\n{BOOK_PAGE_MARKER_PREFIX}[Page 4]\nFourth page text."
        );
        let pages = parse_book_pages(&skipped);
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].page, 2);
        assert_eq!(pages[1].page, 4);
        assert_eq!(pages[0].text, "Second page text.");

        // Mixed/single prefixed text falling back to virtual pages must strip raw control prefixes.
        let single_prefixed = format!("{BOOK_PAGE_MARKER_PREFIX}[Page 1]\nOnly one page.");
        let fallback = parse_book_pages(&single_prefixed);
        assert!(
            fallback
                .iter()
                .all(|p| !p.text.contains(BOOK_PAGE_MARKER_PREFIX)),
            "leaked raw page marker prefix into virtual page"
        );
    }
}
