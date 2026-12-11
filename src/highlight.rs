//! A small, fast syntax highlighter for previews. Not a parser: a tokenizer
//! with per-language keywords, comments and strings, plus a markup mode.
//! Good enough for a glance, and adds almost nothing to the binary.

use eframe::egui::{Color32, FontId, TextFormat, text::LayoutJob};

#[derive(Clone, Copy)]
pub struct Colors {
    pub text: Color32,
    pub keyword: Color32,
    pub string: Color32,
    pub number: Color32,
    pub comment: Color32,
    pub func: Color32,
    pub ty: Color32,
    pub punct: Color32,
    pub tag: Color32,
    pub attr: Color32,
}

impl Colors {
    pub fn new(dark: bool) -> Self {
        let c = |r, g, b| Color32::from_rgb(r, g, b);
        if dark {
            Colors {
                text: c(0xE4, 0xE4, 0xE8),
                keyword: c(0xC6, 0x8C, 0xF5),
                string: c(0x9F, 0xD6, 0x8A),
                number: c(0xF2, 0xB0, 0x6E),
                comment: c(0x74, 0x78, 0x84),
                func: c(0x7C, 0xB7, 0xF7),
                ty: c(0x6E, 0xD3, 0xCF),
                punct: c(0x9C, 0xA0, 0xAA),
                tag: c(0xF0, 0x88, 0x88),
                attr: c(0xF2, 0xC4, 0x6E),
            }
        } else {
            Colors {
                text: c(0x24, 0x29, 0x2E),
                keyword: c(0x8A, 0x3F, 0xD1),
                string: c(0x2E, 0x7D, 0x32),
                number: c(0xC2, 0x5E, 0x00),
                comment: c(0x8A, 0x8F, 0x98),
                func: c(0x1F, 0x5F, 0xC4),
                ty: c(0x00, 0x7A, 0x7A),
                punct: c(0x6A, 0x73, 0x7D),
                tag: c(0xC6, 0x28, 0x28),
                attr: c(0xA0, 0x6A, 0x00),
            }
        }
    }
}

struct Spec {
    line: &'static [&'static str],
    block: &'static [(&'static str, &'static str)],
    keywords: &'static [&'static str],
    literals: &'static [&'static str],
    quotes: &'static [char],
    ignore_case: bool,
}

const C_LIKE_KW: &[&str] = &[
    "if", "else", "for", "while", "do", "switch", "case", "default", "break", "continue", "return", "goto", "struct",
    "union", "enum", "typedef", "static", "const", "extern", "inline", "sizeof", "volatile", "register", "class",
    "public", "private", "protected", "virtual", "override", "template", "typename", "namespace", "using", "new",
    "delete", "try", "catch", "throw", "this", "operator", "friend", "auto", "constexpr", "noexcept", "import",
    "package", "extends", "implements", "interface", "final", "abstract", "synchronized", "throws", "instanceof",
    "var", "let", "val", "fun", "func", "fn", "is", "in", "as", "async", "await", "yield", "export", "from",
    "function", "typeof", "void", "with", "of", "get", "set", "readonly", "declare", "type", "keyof", "satisfies",
    "module", "require", "go", "defer", "chan", "select", "map", "range", "fallthrough", "where", "when", "object",
    "companion", "data", "sealed", "open", "internal", "lateinit", "init", "deinit", "guard", "protocol", "extension",
    "struct", "mutating", "lazy", "weak", "unowned", "base", "event", "foreach", "lock", "out", "ref", "params",
    "partial", "unsafe", "fixed", "checked", "unchecked", "implicit", "explicit", "dynamic", "required", "late",
    "mixin", "library", "part", "show", "hide", "factory", "extends", "super",
];
const C_LIKE_LIT: &[&str] = &["true", "false", "null", "nullptr", "NULL", "undefined", "nil", "None", "NaN", "Infinity"];

const RUST_KW: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "fn", "for", "if",
    "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self", "Self", "static",
    "struct", "super", "trait", "type", "unsafe", "use", "where", "while", "macro_rules", "union",
];
const RUST_LIT: &[&str] = &["true", "false", "None", "Some", "Ok", "Err"];

const PY_KW: &[&str] = &[
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif", "else", "except",
    "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise",
    "return", "try", "while", "with", "yield", "match", "case", "self", "print",
];
const PY_LIT: &[&str] = &["True", "False", "None"];

const SQL_KW: &[&str] = &[
    "select", "from", "where", "insert", "into", "values", "update", "set", "delete", "create", "table", "drop",
    "alter", "add", "index", "join", "left", "right", "inner", "outer", "on", "group", "by", "order", "having",
    "limit", "offset", "as", "and", "or", "not", "in", "is", "like", "between", "distinct", "union", "all", "primary",
    "key", "foreign", "references", "default", "view", "begin", "commit", "rollback", "case", "when", "then", "end",
    "exists", "with", "returning", "int", "integer", "text", "varchar", "boolean", "date", "timestamp",
];
const SH_KW: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "while", "do", "done", "case", "esac", "function", "in", "return",
    "export", "local", "echo", "exit", "source", "alias", "unset", "readonly", "shift", "cd", "set",
];
const PS_KW: &[&str] = &[
    "if", "else", "elseif", "foreach", "for", "while", "do", "until", "switch", "function", "param", "return",
    "begin", "process", "end", "try", "catch", "finally", "throw", "break", "continue", "in", "filter", "class",
    "using", "module", "import-module", "write-host", "write-output", "get-childitem", "set-location",
];
const LUA_KW: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "for", "function", "goto", "if", "in", "local", "not", "or",
    "repeat", "return", "then", "until", "while",
];
const RUBY_KW: &[&str] = &[
    "def", "end", "class", "module", "if", "elsif", "else", "unless", "while", "until", "for", "in", "do", "return",
    "yield", "begin", "rescue", "ensure", "raise", "require", "include", "extend", "attr_accessor", "attr_reader",
    "self", "super", "then", "case", "when", "lambda", "proc", "puts",
];
const YAML_LIT: &[&str] = &["true", "false", "null", "yes", "no", "on", "off", "~"];

fn spec(lang: &str) -> Spec {
    let c = |kw, lit| Spec { line: &["//"], block: &[("/*", "*/")], keywords: kw, literals: lit, quotes: &['"', '\'', '`'], ignore_case: false };
    match lang {
        "rust" => Spec { quotes: &['"'], ..c(RUST_KW, RUST_LIT) },
        "python" => Spec { line: &["#"], block: &[("\"\"\"", "\"\"\""), ("'''", "'''")], keywords: PY_KW, literals: PY_LIT, quotes: &['"', '\''], ignore_case: false },
        "sql" => Spec { line: &["--"], block: &[("/*", "*/")], keywords: SQL_KW, literals: &["null", "true", "false"], quotes: &['\'', '"'], ignore_case: true },
        "shell" => Spec { line: &["#"], block: &[], keywords: SH_KW, literals: &["true", "false"], quotes: &['"', '\''], ignore_case: false },
        "powershell" => Spec { line: &["#"], block: &[("<#", "#>")], keywords: PS_KW, literals: &["$true", "$false", "$null"], quotes: &['"', '\''], ignore_case: true },
        "lua" => Spec { line: &["--"], block: &[("--[[", "]]")], keywords: LUA_KW, literals: &["true", "false", "nil"], quotes: &['"', '\''], ignore_case: false },
        "ruby" => Spec { line: &["#"], block: &[("=begin", "=end")], keywords: RUBY_KW, literals: &["true", "false", "nil"], quotes: &['"', '\''], ignore_case: false },
        "yaml" => Spec { line: &["#"], block: &[], keywords: &[], literals: YAML_LIT, quotes: &['"', '\''], ignore_case: true },
        "toml" | "ini" => Spec { line: &["#", ";"], block: &[], keywords: &[], literals: &["true", "false"], quotes: &['"', '\''], ignore_case: false },
        "json" => Spec { line: &["//"], block: &[("/*", "*/")], keywords: &[], literals: &["true", "false", "null"], quotes: &['"'], ignore_case: false },
        "css" | "scss" => Spec { line: &["//"], block: &[("/*", "*/")], keywords: &["@media", "@import", "@keyframes", "@font-face", "!important", "@use", "@mixin", "@include"], literals: &[], quotes: &['"', '\''], ignore_case: false },
        "haskell" | "elixir" | "julia" | "r" | "perl" | "nix" | "graphql" | "cmake" | "docker" | "gradle" | "vim" | "tex" | "prisma" | "godot" | "zig" | "diff" | "lock" => {
            Spec { line: &["#", "--", "//", "%"], block: &[("/*", "*/"), ("{-", "-}")], keywords: C_LIKE_KW, literals: C_LIKE_LIT, quotes: &['"', '\''], ignore_case: false }
        }
        _ => c(C_LIKE_KW, C_LIKE_LIT),
    }
}

struct Out<'a> {
    job: LayoutJob,
    font: FontId,
    src: &'a str,
}

impl Out<'_> {
    fn push(&mut self, range: std::ops::Range<usize>, color: Color32) {
        if range.is_empty() {
            return;
        }
        let fmt = TextFormat { font_id: self.font.clone(), color, ..Default::default() };
        self.job.append(&self.src[range], 0.0, fmt);
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$' || c == '@'
}
fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

pub fn highlight(src: &str, lang: &str, font: FontId, col: &Colors) -> LayoutJob {
    let mut out = Out { job: LayoutJob::default(), font, src };
    match lang {
        "html" | "xml" | "vue" | "svelte" => markup(&mut out, col),
        "markdown" => markdown(&mut out, col),
        _ => code(&mut out, lang, col),
    }
    out.job
}

fn code(out: &mut Out, lang: &str, col: &Colors) {
    let sp = spec(lang);
    let src = out.src;
    let b = src.as_bytes();
    let mut i = 0;
    let mut plain_start = 0;
    let flush = |out: &mut Out, from: usize, to: usize| out.push(from..to, col.text);

    while i < b.len() {
        let rest = &src[i..];
        // Comments
        if sp.line.iter().any(|p| rest.starts_with(*p)) {
            flush(out, plain_start, i);
            let end = rest.find('\n').map(|n| i + n).unwrap_or(b.len());
            out.push(i..end, col.comment);
            i = end;
            plain_start = i;
            continue;
        }
        if let Some((open, close)) = sp.block.iter().find(|(o, _)| rest.starts_with(*o)) {
            flush(out, plain_start, i);
            let end = rest[open.len()..].find(close).map(|n| i + open.len() + n + close.len()).unwrap_or(b.len());
            let color = if lang == "python" { col.string } else { col.comment };
            out.push(i..end, color);
            i = end;
            plain_start = i;
            continue;
        }
        let ch = rest.chars().next().unwrap();
        // Strings
        if sp.quotes.contains(&ch) || (lang == "rust" && ch == '\'' && is_rust_char(rest)) {
            flush(out, plain_start, i);
            let mut j = i + ch.len_utf8();
            while j < b.len() {
                let c = src[j..].chars().next().unwrap();
                if c == '\\' {
                    j += 1 + src[j + 1..].chars().next().map(char::len_utf8).unwrap_or(0);
                    continue;
                }
                if c == '\n' && ch != '`' {
                    break;
                }
                j += c.len_utf8();
                if c == ch {
                    break;
                }
            }
            // JSON/YAML object keys get the attribute color.
            let after = src[j..].trim_start_matches([' ', '\t']);
            let color = if matches!(lang, "json" | "yaml") && after.starts_with(':') { col.attr } else { col.string };
            out.push(i..j, color);
            i = j;
            plain_start = i;
            continue;
        }
        // Numbers
        if ch.is_ascii_digit() && (i == 0 || !is_ident(src[..i].chars().last().unwrap_or(' '))) {
            flush(out, plain_start, i);
            let mut j = i;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'.' || b[j] == b'_') {
                j += 1;
            }
            out.push(i..j, col.number);
            i = j;
            plain_start = i;
            continue;
        }
        // Identifiers
        if is_ident_start(ch) {
            let mut j = i + ch.len_utf8();
            while j < b.len() {
                let c = src[j..].chars().next().unwrap();
                if !is_ident(c) {
                    break;
                }
                j += c.len_utf8();
            }
            let word = &src[i..j];
            let matches = |list: &[&str]| {
                if sp.ignore_case { list.iter().any(|k| k.eq_ignore_ascii_case(word)) } else { list.contains(&word) }
            };
            let next = src[j..].trim_start_matches([' ', '\t']).chars().next();
            let color = if matches(sp.keywords) {
                Some(col.keyword)
            } else if matches(sp.literals) {
                Some(col.number)
            } else if next == Some('(') || (lang == "rust" && next == Some('!')) {
                Some(col.func)
            } else if word.chars().next().is_some_and(char::is_uppercase) && lang != "sql" {
                Some(col.ty)
            } else if matches!(lang, "toml" | "ini" | "yaml") && next.is_some_and(|c| c == '=' || c == ':') {
                Some(col.attr)
            } else {
                None
            };
            if let Some(color) = color {
                flush(out, plain_start, i);
                out.push(i..j, color);
                plain_start = j;
            }
            i = j;
            continue;
        }
        // Punctuation
        if ch.is_ascii_punctuation() {
            flush(out, plain_start, i);
            let color = if matches!(lang, "toml" | "ini") && (ch == '[' || ch == ']') { col.keyword } else { col.punct };
            out.push(i..i + 1, color);
            i += 1;
            plain_start = i;
            continue;
        }
        i += ch.len_utf8();
    }
    flush(out, plain_start, b.len());
}

fn is_rust_char(rest: &str) -> bool {
    // 'a' or '\n' — not a lifetime like 'a.
    let mut it = rest.chars();
    it.next();
    match it.next() {
        Some('\\') => true,
        Some(_) => it.next() == Some('\''),
        None => false,
    }
}

fn markup(out: &mut Out, col: &Colors) {
    let src = out.src;
    let mut i = 0;
    let mut text_start = 0;
    while i < src.len() {
        let rest = &src[i..];
        if rest.starts_with("<!--") {
            out.push(text_start..i, col.text);
            let end = rest.find("-->").map(|n| i + n + 3).unwrap_or(src.len());
            out.push(i..end, col.comment);
            i = end;
            text_start = i;
        } else if rest.starts_with('<') && rest[1..].chars().next().is_some_and(|c| c.is_alphabetic() || c == '/' || c == '!' || c == '?') {
            out.push(text_start..i, col.text);
            let end = rest.find('>').map(|n| i + n + 1).unwrap_or(src.len());
            tag(out, i, end, col);
            i = end;
            text_start = i;
        } else {
            i += rest.chars().next().unwrap().len_utf8();
        }
    }
    out.push(text_start..src.len(), col.text);
}

fn tag(out: &mut Out, start: usize, end: usize, col: &Colors) {
    let src = out.src;
    let s = &src[start..end];
    let name_end = s.find(|c: char| c.is_whitespace() || c == '>' || (c == '/' && s.len() > 2)).map(|n| n.max(1)).unwrap_or(s.len());
    out.push(start..start + name_end, col.tag);
    let mut i = start + name_end;
    while i < end {
        let c = src[i..].chars().next().unwrap();
        if c == '"' || c == '\'' {
            let close = src[i + 1..end].find(c).map(|n| i + n + 2).unwrap_or(end);
            out.push(i..close, col.string);
            i = close;
        } else if c.is_alphabetic() {
            let j = src[i..end].find(|c: char| !(c.is_alphanumeric() || c == '-' || c == ':' || c == '_' || c == '@')).map(|n| i + n).unwrap_or(end);
            out.push(i..j, col.attr);
            i = j;
        } else {
            out.push(i..i + c.len_utf8(), col.tag);
            i += c.len_utf8();
        }
    }
}

fn markdown(out: &mut Out, col: &Colors) {
    let src = out.src;
    let mut pos = 0;
    let mut in_fence = false;
    for line in src.split_inclusive('\n') {
        let start = pos;
        pos += line.len();
        let t = line.trim_start();
        if t.starts_with("```") {
            in_fence = !in_fence;
            out.push(start..pos, col.comment);
        } else if in_fence {
            out.push(start..pos, col.string);
        } else if t.starts_with('#') {
            out.push(start..pos, col.keyword);
        } else if t.starts_with("> ") {
            out.push(start..pos, col.comment);
        } else if t.starts_with("- ") || t.starts_with("* ") || t.starts_with("+ ") {
            let m = start + (line.len() - t.len()) + 2;
            out.push(start..m, col.number);
            inline_md(out, m, pos, col);
        } else {
            inline_md(out, start, pos, col);
        }
    }
}

fn inline_md(out: &mut Out, start: usize, end: usize, col: &Colors) {
    let src = out.src;
    let mut i = start;
    let mut plain = start;
    while i < end {
        let c = src[i..].chars().next().unwrap();
        if c == '`' {
            if let Some(n) = src[i + 1..end].find('`') {
                out.push(plain..i, col.text);
                out.push(i..i + n + 2, col.string);
                i += n + 2;
                plain = i;
                continue;
            }
        } else if c == '[' {
            if let Some(n) = src[i..end].find("](") {
                if let Some(m) = src[i + n..end].find(')') {
                    out.push(plain..i, col.text);
                    out.push(i..i + n + 1, col.func);
                    out.push(i + n + 1..i + n + m + 1, col.comment);
                    i += n + m + 1;
                    plain = i;
                    continue;
                }
            }
        }
        i += c.len_utf8();
    }
    out.push(plain..end, col.text);
}
