use crate::assets::FONT_MONO;
use crate::theme::{UtterTheme, color_mix};
use gpui::{FontStyle, FontWeight, Hsla, TextRun, font, rgb};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TokenKind {
    Plain,
    Keyword,
    Type,
    String,
    Comment,
    Number,
    Function,
    Decorator,
    Punct,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LangKind {
    CLike,
    Rust,
    JsTs,
    Python,
    Shell,
    Sql,
    Json,
    HtmlXml,
    Css,
    YamlToml,
    Plain,
}

const TOKEN_KINDS: [TokenKind; 9] = [
    TokenKind::Plain,
    TokenKind::Keyword,
    TokenKind::Type,
    TokenKind::String,
    TokenKind::Comment,
    TokenKind::Number,
    TokenKind::Function,
    TokenKind::Decorator,
    TokenKind::Punct,
];

/// Immutable fenced-code text shared by rendering, copy, save and preview.
/// Syntax tokens do not depend on the theme, so they are computed once here;
/// `runs` only maps them onto the current theme's nine token styles.
#[derive(Clone)]
pub struct CodeText {
    text: Arc<str>,
    lang: LangKind,
    tokens: Arc<[(usize, TokenKind)]>,
}

impl CodeText {
    pub fn new(text: &str, lang_hint: &str) -> Self {
        let lang = classify_lang(lang_hint);
        let tokens: Arc<[(usize, TokenKind)]> = if lang == LangKind::Plain || text.is_empty() {
            Arc::new([])
        } else {
            fold_whitespace(text, tokenize_code(text, lang)).into()
        };
        Self {
            text: text.into(),
            lang,
            tokens,
        }
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn shared(&self) -> Arc<str> {
        Arc::clone(&self.text)
    }

    /// Approximate heap bytes held by this value (text plus tokens).
    pub fn approx_bytes(&self) -> usize {
        self.text.len() + std::mem::size_of_val(&*self.tokens)
    }

    /// GPUI `TextRun`s for the code. Their lengths sum to `as_str().len()` and
    /// always end on UTF-8 boundaries.
    pub fn runs(&self, theme: UtterTheme) -> Vec<TextRun> {
        if self.text.is_empty() {
            return Vec::new();
        }
        if self.lang == LangKind::Plain {
            return vec![TextRun {
                len: self.text.len(),
                font: font(FONT_MONO),
                color: theme.fg.into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            }];
        }
        let styles = TOKEN_KINDS.map(|kind| {
            let (color, weight, style) = color_for(kind, theme);
            let mut f = font(FONT_MONO);
            f.weight = weight;
            f.style = style;
            TextRun {
                len: 0,
                font: f,
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            }
        });
        self.tokens
            .iter()
            .map(|&(len, kind)| TextRun {
                len,
                ..styles[kind as usize].clone()
            })
            .collect()
    }
}

impl PartialEq for CodeText {
    fn eq(&self, other: &Self) -> bool {
        self.lang == other.lang && self.text == other.text
    }
}

impl Eq for CodeText {}

impl PartialEq<str> for CodeText {
    fn eq(&self, other: &str) -> bool {
        &*self.text == other
    }
}

impl std::fmt::Debug for CodeText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("CodeText").field(&&*self.text).finish()
    }
}

/// Merges whitespace-only `Plain` runs into the preceding run. Code renders in
/// JetBrains Mono, whose advance width is the same for every weight and style,
/// and code runs carry no background or decoration, so a space looks the same
/// in any run. Fewer runs make the per-frame `TextRun` vector cheaper to build.
fn fold_whitespace(code: &str, runs: Vec<(usize, TokenKind)>) -> Vec<(usize, TokenKind)> {
    let mut out: Vec<(usize, TokenKind)> = Vec::with_capacity(runs.len());
    let mut offset = 0;
    for (len, kind) in runs {
        let blank = kind == TokenKind::Plain
            && code.as_bytes()[offset..offset + len]
                .iter()
                .all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'));
        offset += len;
        match out.last_mut() {
            Some(last) if blank || last.1 == kind => last.0 += len,
            _ => out.push((len, kind)),
        }
    }
    out
}

fn classify_lang(lang: &str) -> LangKind {
    match lang.trim().to_ascii_lowercase().as_str() {
        "rs" | "rust" => LangKind::Rust,
        "js" | "jsx" | "ts" | "tsx" | "javascript" | "typescript" | "mjs" | "cjs" => LangKind::JsTs,
        "py" | "python" | "py3" | "rb" | "ruby" | "lua" => LangKind::Python,
        "sh" | "bash" | "zsh" | "shell" | "ps1" | "powershell" | "pwsh" | "dockerfile"
        | "docker" | "makefile" | "make" => LangKind::Shell,
        "sql" | "postgres" | "postgresql" | "sqlite" | "mysql" => LangKind::Sql,
        "json" | "jsonc" => LangKind::Json,
        "html" | "htm" | "xhtml" | "xml" | "svg" | "astro" | "vue" | "svelte" => LangKind::HtmlXml,
        "css" | "scss" | "sass" | "less" => LangKind::Css,
        "yaml" | "yml" | "toml" | "ini" | "env" => LangKind::YamlToml,
        "c" | "h" | "cpp" | "c++" | "cxx" | "cc" | "hpp" | "cs" | "csharp" | "c#" | "java"
        | "kt" | "kotlin" | "go" | "golang" | "swift" | "zig" | "glsl" | "frag" | "vert"
        | "wgsl" | "hlsl" | "metal" | "dart" | "php" => LangKind::CLike,
        _ => LangKind::Plain,
    }
}

fn is_keyword(lang: LangKind, word: &str) -> bool {
    match lang {
        LangKind::Rust => matches!(
            word,
            "fn" | "let"
                | "mut"
                | "const"
                | "static"
                | "pub"
                | "struct"
                | "enum"
                | "trait"
                | "impl"
                | "for"
                | "in"
                | "while"
                | "loop"
                | "if"
                | "else"
                | "match"
                | "return"
                | "break"
                | "continue"
                | "use"
                | "mod"
                | "crate"
                | "super"
                | "self"
                | "Self"
                | "where"
                | "as"
                | "async"
                | "await"
                | "move"
                | "ref"
                | "type"
                | "unsafe"
                | "extern"
                | "dyn"
                | "true"
                | "false"
        ),
        LangKind::JsTs => matches!(
            word,
            "function"
                | "const"
                | "let"
                | "var"
                | "return"
                | "if"
                | "else"
                | "for"
                | "while"
                | "do"
                | "switch"
                | "case"
                | "default"
                | "break"
                | "continue"
                | "class"
                | "extends"
                | "implements"
                | "interface"
                | "type"
                | "enum"
                | "import"
                | "export"
                | "from"
                | "as"
                | "new"
                | "try"
                | "catch"
                | "finally"
                | "throw"
                | "async"
                | "await"
                | "yield"
                | "typeof"
                | "instanceof"
                | "in"
                | "of"
                | "this"
                | "super"
                | "true"
                | "false"
                | "null"
                | "undefined"
                | "void"
                | "readonly"
                | "private"
                | "public"
                | "protected"
        ),
        LangKind::Python => matches!(
            word,
            "def"
                | "class"
                | "return"
                | "if"
                | "elif"
                | "else"
                | "for"
                | "while"
                | "in"
                | "not"
                | "and"
                | "or"
                | "is"
                | "import"
                | "from"
                | "as"
                | "with"
                | "try"
                | "except"
                | "finally"
                | "raise"
                | "pass"
                | "break"
                | "continue"
                | "lambda"
                | "yield"
                | "async"
                | "await"
                | "global"
                | "nonlocal"
                | "assert"
                | "del"
                | "True"
                | "False"
                | "None"
                | "self"
                | "match"
                | "case"
        ),
        LangKind::Shell => matches!(
            word,
            "if" | "then"
                | "else"
                | "elif"
                | "fi"
                | "for"
                | "while"
                | "do"
                | "done"
                | "case"
                | "esac"
                | "in"
                | "function"
                | "return"
                | "local"
                | "export"
                | "set"
                | "echo"
                | "exit"
                | "true"
                | "false"
                | "param"
                | "foreach"
                | "try"
                | "catch"
        ),
        LangKind::Sql => {
            const SQL_KEYWORDS: &[&str] = &[
                "SELECT",
                "FROM",
                "WHERE",
                "JOIN",
                "LEFT",
                "RIGHT",
                "INNER",
                "OUTER",
                "ON",
                "AS",
                "AND",
                "OR",
                "NOT",
                "IN",
                "IS",
                "NULL",
                "INSERT",
                "INTO",
                "VALUES",
                "UPDATE",
                "SET",
                "DELETE",
                "CREATE",
                "TABLE",
                "INDEX",
                "DROP",
                "ALTER",
                "GROUP",
                "BY",
                "ORDER",
                "ASC",
                "DESC",
                "LIMIT",
                "OFFSET",
                "HAVING",
                "DISTINCT",
                "UNION",
                "CASE",
                "WHEN",
                "THEN",
                "ELSE",
                "END",
                "PRIMARY",
                "KEY",
                "FOREIGN",
                "REFERENCES",
                "DEFAULT",
                "TRUE",
                "FALSE",
                "WITH",
                "RETURNING",
            ];
            SQL_KEYWORDS.iter().any(|kw| word.eq_ignore_ascii_case(kw))
        }
        LangKind::Json => matches!(word, "true" | "false" | "null"),
        LangKind::YamlToml => matches!(word, "true" | "false" | "null" | "yes" | "no"),
        LangKind::Css => matches!(
            word,
            "important"
                | "inherit"
                | "initial"
                | "unset"
                | "none"
                | "auto"
                | "block"
                | "flex"
                | "grid"
                | "inline"
                | "relative"
                | "absolute"
                | "fixed"
                | "sticky"
                | "solid"
                | "hidden"
        ),
        LangKind::CLike => matches!(
            word,
            "if" | "else"
                | "for"
                | "while"
                | "do"
                | "switch"
                | "case"
                | "default"
                | "break"
                | "continue"
                | "return"
                | "struct"
                | "class"
                | "enum"
                | "union"
                | "typedef"
                | "const"
                | "static"
                | "extern"
                | "volatile"
                | "inline"
                | "virtual"
                | "override"
                | "public"
                | "private"
                | "protected"
                | "namespace"
                | "using"
                | "template"
                | "typename"
                | "new"
                | "delete"
                | "try"
                | "catch"
                | "throw"
                | "func"
                | "package"
                | "import"
                | "var"
                | "defer"
                | "go"
                | "select"
                | "chan"
                | "map"
                | "range"
                | "interface"
                | "uniform"
                | "varying"
                | "attribute"
                | "layout"
                | "in"
                | "out"
                | "inout"
                | "discard"
                | "precision"
                | "highp"
                | "mediump"
                | "lowp"
                | "true"
                | "false"
                | "null"
                | "nullptr"
                | "nil"
                | "void"
                | "auto"
        ),
        LangKind::HtmlXml | LangKind::Plain => false,
    }
}

fn is_builtin_type(lang: LangKind, word: &str) -> bool {
    match lang {
        LangKind::Rust => matches!(
            word,
            "u8" | "u16"
                | "u32"
                | "u64"
                | "u128"
                | "usize"
                | "i8"
                | "i16"
                | "i32"
                | "i64"
                | "i128"
                | "isize"
                | "f32"
                | "f64"
                | "bool"
                | "char"
                | "str"
                | "String"
                | "Vec"
                | "Option"
                | "Result"
                | "Box"
                | "Arc"
                | "Rc"
                | "HashMap"
                | "HashSet"
                | "Path"
                | "PathBuf"
        ),
        LangKind::JsTs => matches!(
            word,
            "string"
                | "number"
                | "boolean"
                | "any"
                | "unknown"
                | "never"
                | "object"
                | "symbol"
                | "bigint"
                | "Promise"
                | "Array"
                | "Record"
                | "Map"
                | "Set"
                | "Date"
                | "RegExp"
        ),
        LangKind::Python => matches!(
            word,
            "int" | "float" | "str" | "bool" | "list" | "dict" | "set" | "tuple" | "bytes" | "Any"
        ),
        LangKind::CLike => matches!(
            word,
            "int"
                | "uint"
                | "float"
                | "double"
                | "bool"
                | "char"
                | "short"
                | "long"
                | "signed"
                | "unsigned"
                | "size_t"
                | "uint8_t"
                | "uint16_t"
                | "uint32_t"
                | "uint64_t"
                | "int32_t"
                | "int64_t"
                | "string"
                | "vec2"
                | "vec3"
                | "vec4"
                | "ivec2"
                | "ivec3"
                | "ivec4"
                | "mat2"
                | "mat3"
                | "mat4"
                | "sampler2D"
                | "samplerCube"
        ),
        _ => false,
    }
}

fn color_for(kind: TokenKind, theme: UtterTheme) -> (Hsla, FontWeight, FontStyle) {
    let df = theme.dark_factor;
    match kind {
        TokenKind::Plain => (theme.fg.into(), FontWeight::NORMAL, FontStyle::Normal),
        TokenKind::Keyword => (
            color_mix(rgb(0x9b95ff), theme.accent_ink, df).into(),
            FontWeight::SEMIBOLD,
            FontStyle::Normal,
        ),
        TokenKind::Type => (
            color_mix(rgb(0x63d2ff), rgb(0x0b6bcb), df).into(),
            FontWeight::MEDIUM,
            FontStyle::Normal,
        ),
        TokenKind::String => (
            color_mix(rgb(0x6ce5b1), rgb(0x0f766e), df).into(),
            FontWeight::NORMAL,
            FontStyle::Normal,
        ),
        TokenKind::Comment => (theme.muted.into(), FontWeight::NORMAL, FontStyle::Italic),
        TokenKind::Number => (
            color_mix(rgb(0xffb86c), rgb(0xb45309), df).into(),
            FontWeight::NORMAL,
            FontStyle::Normal,
        ),
        TokenKind::Function => (
            color_mix(rgb(0x82b4ff), rgb(0x254eda), df).into(),
            FontWeight::MEDIUM,
            FontStyle::Normal,
        ),
        TokenKind::Decorator => (
            color_mix(rgb(0xd49eff), rgb(0x7c3aed), df).into(),
            FontWeight::MEDIUM,
            FontStyle::Normal,
        ),
        TokenKind::Punct => (
            color_mix(rgb(0x8fa8c2), rgb(0x5b7086), df).into(),
            FontWeight::NORMAL,
            FontStyle::Normal,
        ),
    }
}

fn push_run(runs: &mut Vec<(usize, TokenKind)>, len: usize, kind: TokenKind) {
    if len == 0 {
        return;
    }
    if let Some((last_len, last_kind)) = runs.last_mut()
        && *last_kind == kind
    {
        *last_len += len;
        return;
    }
    runs.push((len, kind));
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$'
}

fn is_ident_cont(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn scan_quoted(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == quote {
            return i + 1;
        }
        if bytes[i] == b'\n' && quote != b'`' {
            return i;
        }
        i += 1;
    }
    bytes.len()
}

fn scan_line_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while i < bytes.len() && bytes[i] != b'\n' {
        i += 1;
    }
    i
}

fn tokenize_code(code: &str, lang: LangKind) -> Vec<(usize, TokenKind)> {
    let bytes = code.as_bytes();
    let n = bytes.len();
    let mut raw_runs: Vec<(usize, TokenKind)> = Vec::with_capacity(64);
    let mut i = 0usize;

    while i < n {
        let b = bytes[i];

        // Non-ASCII UTF-8 sequence: advance by full char cleanly
        if b >= 0x80 {
            let ch_len = code[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
            push_run(&mut raw_runs, ch_len, TokenKind::Plain);
            i += ch_len;
            continue;
        }

        // Line comments: //, #, -- (skip CSS so `url(https://...)` isn't treated as a comment)
        if matches!(
            lang,
            LangKind::Rust | LangKind::JsTs | LangKind::CLike | LangKind::Json
        ) && b == b'/'
            && i + 1 < n
            && bytes[i + 1] == b'/'
        {
            let end = scan_line_end(bytes, i + 2);
            push_run(&mut raw_runs, end - i, TokenKind::Comment);
            i = end;
            continue;
        }
        if matches!(
            lang,
            LangKind::Python | LangKind::Shell | LangKind::YamlToml
        ) && b == b'#'
        {
            let end = scan_line_end(bytes, i + 1);
            push_run(&mut raw_runs, end - i, TokenKind::Comment);
            i = end;
            continue;
        }
        if lang == LangKind::Sql && b == b'-' && i + 1 < n && bytes[i + 1] == b'-' {
            let end = scan_line_end(bytes, i + 2);
            push_run(&mut raw_runs, end - i, TokenKind::Comment);
            i = end;
            continue;
        }

        // Block comments: /* ... */
        if matches!(
            lang,
            LangKind::Rust
                | LangKind::JsTs
                | LangKind::CLike
                | LangKind::Css
                | LangKind::Sql
                | LangKind::Json
        ) && b == b'/'
            && i + 1 < n
            && bytes[i + 1] == b'*'
        {
            let mut j = i + 2;
            while j + 1 < n && !(bytes[j] == b'*' && bytes[j + 1] == b'/') {
                j += 1;
            }
            let end = if j + 1 < n { j + 2 } else { n };
            push_run(&mut raw_runs, end - i, TokenKind::Comment);
            i = end;
            continue;
        }

        // HTML comments: <!-- ... -->
        if lang == LangKind::HtmlXml && bytes[i..].starts_with(b"<!--") {
            let mut j = i + 4;
            while j + 2 < n && &bytes[j..j + 3] != b"-->" {
                j += 1;
            }
            let end = if j + 2 < n { j + 3 } else { n };
            push_run(&mut raw_runs, end - i, TokenKind::Comment);
            i = end;
            continue;
        }

        // HTML/XML tag names like <div, </div
        if lang == LangKind::HtmlXml && b == b'<' {
            let mut j = i + 1;
            if j < n && (bytes[j] == b'/' || bytes[j] == b'!') {
                j += 1;
            }
            push_run(&mut raw_runs, j - i, TokenKind::Punct);
            let name_start = j;
            while j < n
                && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-' || bytes[j] == b':')
            {
                j += 1;
            }
            if j > name_start {
                push_run(&mut raw_runs, j - name_start, TokenKind::Keyword);
            }
            i = j;
            continue;
        }

        // Triple-quoted strings in Python (must always end on a valid UTF-8 boundary)
        if lang == LangKind::Python
            && (b == b'"' || b == b'\'')
            && i + 2 < n
            && bytes[i + 1] == b
            && bytes[i + 2] == b
        {
            let mut j = i + 3;
            let mut closed = false;
            while j + 2 < n {
                if bytes[j] == b'\\' && j + 1 < n {
                    let next_len = code[j + 1..].chars().next().map_or(1, char::len_utf8);
                    j += 1 + next_len;
                    continue;
                }
                if bytes[j] == b && bytes[j + 1] == b && bytes[j + 2] == b {
                    j += 3;
                    closed = true;
                    break;
                }
                let step = if bytes[j] >= 0x80 {
                    code[j..].chars().next().map_or(1, char::len_utf8)
                } else {
                    1
                };
                j += step;
            }
            let end = if closed { j } else { n };
            push_run(&mut raw_runs, end - i, TokenKind::String);
            i = end;
            continue;
        }

        // Rust raw strings: r"...", r#"..."#, br#"..."#, cr#"..."#
        if lang == LangKind::Rust
            && (b == b'r' || ((b == b'b' || b == b'c') && i + 1 < n && bytes[i + 1] == b'r'))
        {
            let r_pos = if b == b'r' { i } else { i + 1 };
            let mut k = r_pos + 1;
            while k < n && bytes[k] == b'#' {
                k += 1;
            }
            if k < n && bytes[k] == b'"' {
                let hashes = k - (r_pos + 1);
                let mut j = k + 1;
                let mut end = n;
                while j < n {
                    if bytes[j] == b'"' {
                        let mut h = 0usize;
                        while h < hashes && j + 1 + h < n && bytes[j + 1 + h] == b'#' {
                            h += 1;
                        }
                        if h == hashes {
                            end = j + 1 + hashes;
                            break;
                        }
                    }
                    j += 1;
                }
                push_run(&mut raw_runs, end - i, TokenKind::String);
                i = end;
                continue;
            }
        }

        // Python raw strings: r"...", R'...' (backslashes still guard quotes, not doubled)
        if lang == LangKind::Python
            && matches!(b, b'r' | b'R')
            && i + 1 < n
            && matches!(bytes[i + 1], b'"' | b'\'')
        {
            let q = bytes[i + 1];
            let mut j = i + 2;
            while j < n && bytes[j] != q && bytes[j] != b'\n' {
                j += 1;
            }
            let end = if j < n && bytes[j] == q { j + 1 } else { j };
            push_run(&mut raw_runs, end - i, TokenKind::String);
            i = end;
            continue;
        }

        // Strings: "...", '...', `...` (skip Rust lifetimes & apostrophes in HTML/YAML prose)
        if b == b'"'
            || b == b'`'
            || (b == b'\''
                && !matches!(
                    lang,
                    LangKind::Rust | LangKind::HtmlXml | LangKind::YamlToml
                ))
        {
            let end = if lang == LangKind::Shell && b == b'\'' {
                // POSIX single-quoted strings have no backslash escapes.
                let mut j = i + 1;
                while j < n && bytes[j] != b'\'' {
                    j += 1;
                }
                if j < n { j + 1 } else { n }
            } else {
                scan_quoted(bytes, i, b)
            };
            // JSON keys ("foo":) highlighted as Function/property
            let kind = if lang == LangKind::Json && b == b'"' {
                let mut k = end;
                while k < n && (bytes[k] == b' ' || bytes[k] == b'\t') {
                    k += 1;
                }
                if k < n && bytes[k] == b':' {
                    TokenKind::Function
                } else {
                    TokenKind::String
                }
            } else {
                TokenKind::String
            };
            push_run(&mut raw_runs, end - i, kind);
            i = end;
            continue;
        }

        // Rust char literal (including multi-byte UTF-8 and `\u{...}` escapes) vs lifetime
        if lang == LangKind::Rust && b == b'\'' {
            if i + 1 < n && bytes[i + 1] == b'\\' {
                let mut j = i + 2;
                while j < n && bytes[j] != b'\'' && bytes[j] != b'\n' && (j - i) < 12 {
                    j += 1;
                }
                if j < n && bytes[j] == b'\'' {
                    push_run(&mut raw_runs, (j + 1) - i, TokenKind::String);
                    i = j + 1;
                    continue;
                }
            } else if i + 1 < n
                && let Some(ch) = code[i + 1..].chars().next()
            {
                let close = i + 1 + ch.len_utf8();
                if close < n && bytes[close] == b'\'' && ch != '\n' {
                    push_run(&mut raw_runs, (close + 1) - i, TokenKind::String);
                    i = close + 1;
                    continue;
                }
            }
            let mut j = i + 1;
            while j < n && is_ident_cont(bytes[j]) {
                j += 1;
            }
            push_run(&mut raw_runs, j - i, TokenKind::Decorator);
            i = j;
            continue;
        }

        // Decorators / attributes / preprocessor directives: @foo, #[...], #include
        if (b == b'@' && matches!(lang, LangKind::Python | LangKind::JsTs | LangKind::Css))
            || (b == b'#' && matches!(lang, LangKind::CLike | LangKind::Rust))
        {
            if lang == LangKind::Rust && i + 1 < n && (bytes[i + 1] == b'[' || bytes[i + 1] == b'!')
            {
                let mut j = i + 1;
                let mut depth = 0usize;
                let mut in_str = false;
                while j < n {
                    let c = bytes[j];
                    if in_str {
                        if c == b'\\' && j + 1 < n {
                            j += 2;
                            continue;
                        }
                        if c == b'"' {
                            in_str = false;
                        }
                    } else if c == b'\'' {
                        // Skip Rust char literals like `'"'` inside attributes so they
                        // don't toggle `in_str`.
                        if j + 2 < n && bytes[j + 1] != b'\\' && bytes[j + 2] == b'\'' {
                            j += 3;
                            continue;
                        }
                        if j + 3 < n && bytes[j + 1] == b'\\' && bytes[j + 3] == b'\'' {
                            j += 4;
                            continue;
                        }
                    } else if c == b'"' {
                        in_str = true;
                    } else if c == b'[' {
                        depth += 1;
                    } else if c == b']' {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            j += 1;
                            break;
                        }
                    } else if c == b'\n' && depth == 0 {
                        break;
                    }
                    j += 1;
                }
                push_run(&mut raw_runs, j - i, TokenKind::Decorator);
                i = j;
                continue;
            }
            let mut j = i + 1;
            while j < n && (is_ident_cont(bytes[j]) || bytes[j] == b'-') {
                j += 1;
            }
            if j > i + 1 {
                push_run(&mut raw_runs, j - i, TokenKind::Decorator);
                i = j;
                continue;
            }
        }

        // Numbers (including 0x..., 0b..., floats, CSS hex colors)
        if b.is_ascii_digit()
            || (lang == LangKind::Css && b == b'#' && i + 1 < n && bytes[i + 1].is_ascii_hexdigit())
        {
            let mut j = i + 1;
            let mut saw_dot = false;
            while j < n {
                let c = bytes[j];
                if c.is_ascii_alphanumeric() || c == b'_' {
                    j += 1;
                } else if c == b'.' && !saw_dot && j + 1 < n && bytes[j + 1].is_ascii_digit() {
                    // Only consume a decimal point when followed by a digit (avoids
                    // swallowing Rust ranges `0..10` or method calls `42.to_string()`).
                    saw_dot = true;
                    j += 1;
                } else {
                    break;
                }
            }
            push_run(&mut raw_runs, j - i, TokenKind::Number);
            i = j;
            continue;
        }

        // Identifiers / keywords / types / function calls / Rust macros
        if is_ident_start(b) {
            let mut j = i + 1;
            while j < n
                && (is_ident_cont(bytes[j])
                    || (matches!(lang, LangKind::Css | LangKind::HtmlXml | LangKind::YamlToml)
                        && bytes[j] == b'-'))
            {
                j += 1;
            }
            let word = &code[i..j];
            let kind = if lang == LangKind::Rust && j < n && bytes[j] == b'!' {
                j += 1;
                TokenKind::Decorator
            } else if is_keyword(lang, word) {
                TokenKind::Keyword
            } else if is_builtin_type(lang, word) {
                TokenKind::Type
            } else if (j < n && bytes[j] == b'(')
                || (matches!(lang, LangKind::YamlToml | LangKind::Css) && j < n && bytes[j] == b':')
            {
                TokenKind::Function
            } else if word
                .as_bytes()
                .first()
                .is_some_and(|c| c.is_ascii_uppercase())
                && word.bytes().any(|c| c.is_ascii_lowercase())
                && matches!(
                    lang,
                    LangKind::Rust | LangKind::JsTs | LangKind::CLike | LangKind::Python
                )
            {
                TokenKind::Type
            } else {
                TokenKind::Plain
            };
            push_run(&mut raw_runs, j - i, kind);
            i = j;
            continue;
        }

        // Punctuation & operators
        if b.is_ascii_punctuation() {
            push_run(&mut raw_runs, 1, TokenKind::Punct);
        } else {
            push_run(&mut raw_runs, 1, TokenKind::Plain);
        }
        i += 1;
    }

    raw_runs
}
