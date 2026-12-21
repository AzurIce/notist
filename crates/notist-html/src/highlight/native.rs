//! Lossless lexical syntax highlighter for `.not` code snippets and embedded
//! Notist code expressions inside Notist Markdown.
//! Preserves every input byte (including incomplete or malformed snippets)
//! without evaluation, imports, or external parser dependencies.
use crate::escape_text;

use super::markdown;

pub(super) const MAX_NESTING_DEPTH: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CodeStop {
    /// Highlight until end of `source`.
    Eof,
    /// Highlight a single `#statement` in markup mode, stopping at `\r`, `\n`,
    /// `;`, or `]` (when `stop_at_bracket` is true) once delimiter depth is 0.
    Statement { stop_at_bracket: bool },
}

pub(super) fn render(source: &str, module: bool) -> String {
    let mut html = String::with_capacity(source.len() + 64);
    html.push_str(if module {
        "<span class=\"z-source z-notc\">"
    } else {
        "<span class=\"z-source z-not\">"
    });
    if module {
        highlight_code_range(source, 0, CodeStop::Eof, 0, &mut html);
    } else {
        markdown::highlight_markup(source, 0, true, false, true, 0, &mut html);
    }
    html.push_str("</span>");
    html
}

pub(super) fn emit(html: &mut String, class: Option<&str>, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(class) = class {
        html.push_str("<span class=\"");
        html.push_str(class);
        html.push_str("\">");
        html.push_str(&escape_text(text));
        html.push_str("</span>");
    } else {
        html.push_str(&escape_text(text));
    }
}

pub(super) fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

pub(super) fn is_ident_cont(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

pub(super) fn is_keyword(ident: &str) -> bool {
    matches!(
        ident,
        "fn" | "struct"
            | "import"
            | "as"
            | "let"
            | "if"
            | "else"
            | "match"
            | "for"
            | "in"
            | "where"
            | "return"
    )
}

pub(super) fn is_statement_keyword(ident: &str) -> bool {
    matches!(
        ident,
        "import" | "let" | "fn" | "struct" | "if" | "else" | "for" | "match" | "return"
    )
}

fn is_builtin_type(ident: &str) -> bool {
    matches!(
        ident,
        "Int"
            | "Float"
            | "Bool"
            | "String"
            | "Path"
            | "Inline"
            | "Block"
            | "Data"
            | "Json"
            | "List"
            | "Type"
            | "Never"
            | "Unit"
    )
}

fn is_pascal_type(ident: &str) -> bool {
    let bytes = ident.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    if !first.is_ascii_uppercase() {
        return false;
    }
    bytes.len() == 1 || bytes[1..].iter().any(u8::is_ascii_lowercase)
}

fn is_screaming_const(ident: &str) -> bool {
    let bytes = ident.as_bytes();
    bytes.len() > 1
        && bytes[0].is_ascii_uppercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
}

pub(super) fn scan_string(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
        } else if bytes[i] == b'"' {
            return i + 1;
        } else {
            i += 1;
        }
    }
    bytes.len()
}

pub(super) fn scan_raw_string(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'r') {
        return None;
    }
    let mut i = start + 1;
    let mut hashes = 0usize;
    while i < bytes.len() && bytes[i] == b'#' {
        hashes += 1;
        i += 1;
    }
    if bytes.get(i) != Some(&b'"') {
        return None;
    }
    i += 1;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let mut k = 0;
            while k < hashes && i + 1 + k < bytes.len() && bytes[i + 1 + k] == b'#' {
                k += 1;
            }
            if k == hashes {
                return Some(i + 1 + hashes);
            }
        }
        i += 1;
    }
    Some(bytes.len())
}

pub(super) fn scan_line_comment(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 2;
    while i < bytes.len() && !matches!(bytes[i], b'\n' | b'\r') {
        i += 1;
    }
    i
}

pub(super) fn scan_block_comment(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 2;
    let mut depth = 1usize;
    while i < bytes.len() && depth > 0 {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            depth += 1;
            i += 2;
        } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
            depth -= 1;
            i += 2;
        } else {
            i += 1;
        }
    }
    i
}

pub(super) fn scan_balanced_delim(
    bytes: &[u8],
    open: usize,
    open_ch: u8,
    close_ch: u8,
) -> Option<usize> {
    if bytes.get(open) != Some(&open_ch) {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if open_ch != b'[' && bytes.get(i + 1) == Some(&b'/') => {
                i = scan_line_comment(bytes, i);
            }
            b'/' if open_ch != b'[' && bytes.get(i + 1) == Some(&b'*') => {
                i = scan_block_comment(bytes, i);
            }
            b'r' if open_ch != b'[' => {
                if let Some(end) = scan_raw_string(bytes, i) {
                    i = end;
                } else {
                    i += 1;
                }
            }
            b'"' if open_ch != b'[' => {
                i = scan_string(bytes, i);
            }
            b'\\' if open_ch == b'[' && i + 1 < bytes.len() => {
                i += 2;
            }
            b'`' if open_ch == b'[' => {
                let ticks = bytes[i..].iter().take_while(|&&b| b == b'`').count();
                i += ticks;
                while i < bytes.len() {
                    if bytes[i] == b'`' {
                        let close = bytes[i..].iter().take_while(|&&b| b == b'`').count();
                        i += close;
                        if close == ticks {
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
            }
            b if b == open_ch => {
                depth += 1;
                i += 1;
            }
            b if b == close_ch => {
                depth = depth.saturating_sub(1);
                i += 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => i += 1,
        }
    }
    None
}

pub(super) fn scan_balanced_brace(bytes: &[u8], open: usize) -> usize {
    scan_balanced_delim(bytes, open, b'{', b'}').unwrap_or(bytes.len())
}

pub(super) fn scan_balanced_paren(bytes: &[u8], open: usize) -> usize {
    scan_balanced_delim(bytes, open, b'(', b')').unwrap_or(bytes.len())
}

pub(super) fn highlight_code(source: &str, depth: usize, html: &mut String) {
    highlight_code_range(source, 0, CodeStop::Eof, depth, html);
}

pub(super) fn highlight_code_range(
    source: &str,
    start: usize,
    stop: CodeStop,
    depth: usize,
    html: &mut String,
) -> usize {
    let bytes = source.as_bytes();
    let mut i = start;
    let mut prev_kw: Option<&str> = None;
    let mut expect_type = false;
    let mut paren_depth = 0usize;
    let mut brace_depth = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if let CodeStop::Statement { stop_at_bracket } = stop
            && paren_depth == 0
            && brace_depth == 0
        {
            if matches!(b, b'\n' | b'\r') || (stop_at_bracket && b == b']') {
                return i;
            }
            if b == b';' {
                emit(html, None, ";");
                return i + 1;
            }
        }

        // Line comment
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            let end = scan_line_comment(bytes, i);
            emit(html, Some("z-comment"), &source[i..end]);
            i = end;
            continue;
        }
        // Nestable block comment
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let end = scan_block_comment(bytes, i);
            emit(html, Some("z-comment"), &source[i..end]);
            i = end;
            continue;
        }
        // Raw string r#"..."#
        if let Some(end) = scan_raw_string(bytes, i) {
            emit(html, Some("z-string"), &source[i..end]);
            i = end;
            prev_kw = None;
            expect_type = false;
            continue;
        }
        // Path literal p"..."
        if b == b'p' && bytes.get(i + 1) == Some(&b'"') {
            let end = scan_string(bytes, i + 1);
            emit(html, Some("z-string z-other"), &source[i..end]);
            i = end;
            prev_kw = None;
            expect_type = false;
            continue;
        }
        // String literal
        if b == b'"' {
            let end = scan_string(bytes, i);
            emit(html, Some("z-string"), &source[i..end]);
            i = end;
            prev_kw = None;
            expect_type = false;
            continue;
        }
        // Content literal [...]
        if b == b'[' {
            emit(html, None, "[");
            if depth < MAX_NESTING_DEPTH {
                i = markdown::highlight_markup(source, i + 1, true, true, true, depth + 1, html);
            } else {
                i += 1;
            }
            prev_kw = None;
            expect_type = false;
            continue;
        }
        // Track delimiter depth for statement mode
        if b == b'(' {
            paren_depth += 1;
            emit(html, None, "(");
            i += 1;
            prev_kw = None;
            expect_type = false;
            continue;
        }
        if b == b')' {
            paren_depth = paren_depth.saturating_sub(1);
            emit(html, None, ")");
            i += 1;
            prev_kw = None;
            expect_type = false;
            continue;
        }
        if b == b'{' {
            brace_depth += 1;
            emit(html, None, "{");
            i += 1;
            prev_kw = None;
            expect_type = false;
            continue;
        }
        if b == b'}' {
            brace_depth = brace_depth.saturating_sub(1);
            emit(html, None, "}");
            i += 1;
            prev_kw = None;
            expect_type = false;
            continue;
        }
        // Number literal
        if b.is_ascii_digit() {
            let num_start = i;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            emit(html, Some("z-constant z-numeric"), &source[num_start..i]);
            prev_kw = None;
            expect_type = false;
            continue;
        }
        // Identifier / keyword / type / parameter / function
        if is_ident_start(b) {
            let id_start = i;
            i += 1;
            while i < bytes.len() && is_ident_cont(bytes[i]) {
                i += 1;
            }
            let ident = &source[id_start..i];
            let next_non_ws = bytes[i..].iter().copied().find(|c| !c.is_ascii_whitespace());
            let is_field_or_param =
                bytes.get(i) == Some(&b':') && bytes.get(i + 1) != Some(&b':');
            let class = if is_keyword(ident) {
                prev_kw = Some(ident);
                expect_type = false;
                Some("z-keyword")
            } else if matches!(ident, "true" | "false") {
                prev_kw = None;
                expect_type = false;
                Some("z-constant z-language")
            } else if prev_kw == Some("let") {
                prev_kw = None;
                expect_type = false;
                Some("z-constant")
            } else if prev_kw == Some("struct") {
                prev_kw = None;
                expect_type = false;
                Some("z-entity z-name z-type")
            } else if prev_kw == Some("fn") {
                prev_kw = None;
                expect_type = false;
                if bytes.get(i) == Some(&b'.') {
                    Some("z-storage z-type")
                } else {
                    Some("z-entity z-name z-function")
                }
            } else if is_field_or_param {
                prev_kw = None;
                expect_type = false;
                Some("z-variable z-parameter")
            } else if expect_type || is_builtin_type(ident) {
                prev_kw = None;
                expect_type = false;
                Some("z-storage z-type")
            } else if matches!(next_non_ws, Some(b'(' | b'[')) {
                prev_kw = None;
                Some("z-entity z-name z-function")
            } else if is_pascal_type(ident) {
                prev_kw = None;
                Some("z-storage z-type")
            } else if is_screaming_const(ident) {
                prev_kw = None;
                Some("z-constant")
            } else {
                prev_kw = None;
                None
            };
            emit(html, class, ident);
            continue;
        }
        // Two-char operators (match raw bytes before slicing `&str` to stay UTF-8 safe)
        if i + 1 < bytes.len()
            && matches!(
                &bytes[i..i + 2],
                b"->" | b"=>" | b"==" | b"!=" | b"<=" | b">=" | b"&&" | b"||"
            )
        {
            let pair = &source[i..i + 2];
            if pair == "->" {
                expect_type = true;
            }
            emit(html, Some("z-keyword z-operator"), pair);
            i += 2;
            continue;
        }
        // Single-char punctuation / operators
        if b == b':' {
            emit(html, None, ":");
            i += 1;
            continue;
        }
        if matches!(b, b'@' | b'#') {
            emit(html, Some("z-keyword"), &source[i..i + 1]);
            i += 1;
            continue;
        }
        if matches!(
            b,
            b'=' | b'+' | b'-' | b'*' | b'/' | b'%' | b'<' | b'>' | b'!'
        ) {
            emit(html, Some("z-keyword z-operator"), &source[i..i + 1]);
            i += 1;
            continue;
        }
        if !b.is_ascii_whitespace() && !matches!(b, b'<' | b',' | b'.') {
            expect_type = false;
        }
        // Copy one UTF-8 char
        let ch_len = source[i..].chars().next().map_or(1, char::len_utf8);
        emit(html, None, &source[i..i + ch_len]);
        i += ch_len;
    }

    i
}
