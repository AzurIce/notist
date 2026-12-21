//! Lossless lexical syntax highlighter for Typst (`.typ`) code snippets.
//! Covers Typst Markup and Code dual modes while preserving every input byte
//! without external parser dependencies.

pub(super) fn render(source: &str) -> String {
    let mut html = String::with_capacity(source.len() + 64);
    html.push_str("<span class=\"z-source z-typst\">");
    highlight_markup(source, 0, true, false, &mut html);
    html.push_str("</span>");
    html
}

fn push_escaped(html: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => html.push_str("&amp;"),
            '<' => html.push_str("&lt;"),
            '>' => html.push_str("&gt;"),
            '"' => html.push_str("&quot;"),
            _ => html.push(ch),
        }
    }
}

fn emit(html: &mut String, class: Option<&str>, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(class) = class {
        html.push_str("<span class=\"");
        html.push_str(class);
        html.push_str("\">");
        push_escaped(html, text);
        html.push_str("</span>");
    } else {
        push_escaped(html, text);
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_cont(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn scan_ident(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        if is_ident_cont(bytes[i]) {
            i += 1;
        } else if bytes[i] == b'-' && bytes.get(i + 1).is_some_and(|&n| is_ident_cont(n)) {
            i += 2;
        } else {
            break;
        }
    }
    i
}

fn is_label_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':' | b'.')
}

fn scan_label(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'<')
        || !bytes
            .get(start + 1)
            .is_some_and(|&b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return None;
    }
    let mut i = start + 2;
    while i < bytes.len() && is_label_char(bytes[i]) {
        i += 1;
    }
    (bytes.get(i) == Some(&b'>')).then_some(i + 1)
}

fn scan_reference(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'@') {
        return None;
    }
    if start > 0 && is_ident_cont(bytes[start - 1]) {
        return None;
    }
    if !bytes
        .get(start + 1)
        .is_some_and(|&b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return None;
    }
    let mut i = start + 2;
    while i < bytes.len() && is_label_char(bytes[i]) {
        i += 1;
    }
    while i > start + 1 && matches!(bytes[i - 1], b'.' | b':') {
        i -= 1;
    }
    (i > start + 1).then_some(i)
}

fn is_keyword(ident: &str) -> bool {
    matches!(
        ident,
        "let"
            | "set"
            | "show"
            | "import"
            | "include"
            | "if"
            | "else"
            | "for"
            | "while"
            | "in"
            | "not"
            | "and"
            | "or"
            | "return"
            | "break"
            | "continue"
            | "as"
            | "context"
    )
}

fn is_statement_keyword(ident: &str) -> bool {
    matches!(
        ident,
        "let"
            | "set"
            | "show"
            | "import"
            | "include"
            | "if"
            | "else"
            | "for"
            | "while"
            | "return"
            | "context"
    )
}

fn is_constant(ident: &str) -> bool {
    matches!(ident, "true" | "false" | "none" | "auto")
}

fn scan_line_comment(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 2;
    while i < bytes.len() && !matches!(bytes[i], b'\n' | b'\r') {
        i += 1;
    }
    i
}

fn scan_block_comment(bytes: &[u8], start: usize) -> usize {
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

fn scan_string(bytes: &[u8], start: usize) -> usize {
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

fn scan_raw(bytes: &[u8], start: usize) -> usize {
    let ticks = bytes[start..].iter().take_while(|&&b| b == b'`').count();
    let mut i = start + ticks;
    if ticks == 2 {
        return i;
    }
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let close = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            if ticks == 1 {
                return i + 1;
            }
            if close >= ticks {
                return i + close;
            }
            i += close;
        } else {
            i += 1;
        }
    }
    bytes.len()
}

fn scan_math(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if i + 1 < bytes.len() => i += 2,
            b'"' => i = scan_string(bytes, i),
            b'$' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

fn scan_number(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    if bytes[i] == b'0'
        && let Some(&prefix) = bytes.get(i + 1)
        && matches!(prefix, b'x' | b'X' | b'b' | b'B' | b'o' | b'O')
        && bytes.get(i + 2).is_some_and(u8::is_ascii_hexdigit)
    {
        i += 2;
        while i < bytes.len() && bytes[i].is_ascii_hexdigit() {
            i += 1;
        }
        return i;
    }
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if bytes.get(i) == Some(&b'.') && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
    }
    if let Some(&b'e' | &b'E') = bytes.get(i) {
        let mut j = i + 1;
        if let Some(&b'+' | &b'-') = bytes.get(j) {
            j += 1;
        }
        if bytes.get(j).is_some_and(u8::is_ascii_digit) {
            i = j;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
        }
    }
    if bytes.get(i) == Some(&b'%') {
        return i + 1;
    }
    for unit in [
        &b"deg"[..],
        &b"rad"[..],
        &b"pt"[..],
        &b"mm"[..],
        &b"cm"[..],
        &b"in"[..],
        &b"em"[..],
        &b"fr"[..],
    ] {
        if bytes[i..].starts_with(unit)
            && !bytes.get(i + unit.len()).is_some_and(|&b| is_ident_cont(b))
        {
            return i + unit.len();
        }
    }
    i
}

fn scan_url(bytes: &[u8], start: usize) -> Option<usize> {
    let rest = &bytes[start..];
    if !(rest.starts_with(b"http://") || rest.starts_with(b"https://")) {
        return None;
    }
    let mut i = start;
    while i < bytes.len()
        && !bytes[i].is_ascii_whitespace()
        && !matches!(bytes[i], b')' | b']' | b'>' | b'"' | b'\'')
    {
        i += 1;
    }
    Some(i)
}

fn scan_balanced(bytes: &[u8], open: usize, open_ch: u8, close_ch: u8) -> usize {
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if open_ch == b'[' && i + 1 < bytes.len() => i += 2,
            b'/' if bytes.get(i + 1) == Some(&b'*') => i = scan_block_comment(bytes, i),
            b'/' if bytes.get(i + 1) == Some(&b'/') => i = scan_line_comment(bytes, i),
            b'"' if open_ch != b'[' => i = scan_string(bytes, i),
            b'`' => i = scan_raw(bytes, i),
            c if c == open_ch => {
                depth += 1;
                i += 1;
            }
            c if c == close_ch => {
                depth = depth.saturating_sub(1);
                i += 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => i += 1,
        }
    }
    bytes.len()
}

fn find_inline_close(bytes: &[u8], start: usize, delim: u8) -> Option<usize> {
    if bytes.get(start) == Some(&delim) {
        return None;
    }
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if i + 1 < bytes.len() => i += 2,
            b'\n' if bytes.get(i + 1) == Some(&b'\n') => return None,
            b'\r'
                if bytes.get(i + 1) == Some(&b'\n')
                    && bytes.get(i + 2) == Some(&b'\r')
                    && bytes.get(i + 3) == Some(&b'\n') =>
            {
                return None;
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => i = scan_line_comment(bytes, i),
            b'/' if bytes.get(i + 1) == Some(&b'*') => i = scan_block_comment(bytes, i),
            b'`' => i = scan_raw(bytes, i),
            b'$' => i = scan_math(bytes, i).unwrap_or(i + 1),
            b'#' => {
                i += 1;
                if bytes.get(i) == Some(&b'(') {
                    i = scan_balanced(bytes, i, b'(', b')');
                } else if bytes.get(i) == Some(&b'{') {
                    i = scan_balanced(bytes, i, b'{', b'}');
                } else if bytes.get(i) == Some(&b'[') {
                    i = scan_balanced(bytes, i, b'[', b']');
                } else if bytes.get(i).is_some_and(|&c| is_ident_start(c)) {
                    i = scan_ident(bytes, i);
                    loop {
                        if bytes.get(i) == Some(&b'.')
                            && bytes.get(i + 1).is_some_and(|&c| is_ident_start(c))
                        {
                            i = scan_ident(bytes, i + 1);
                        } else if bytes.get(i) == Some(&b'(') {
                            i = scan_balanced(bytes, i, b'(', b')');
                        } else if bytes.get(i) == Some(&b'[') {
                            i = scan_balanced(bytes, i, b'[', b']');
                        } else {
                            break;
                        }
                    }
                }
            }
            b']' => return None,
            c if c == delim => {
                if delim == b'_' && bytes.get(i + 1).is_some_and(u8::is_ascii_alphanumeric) {
                    i += 1;
                    continue;
                }
                if i > start {
                    return Some(i);
                }
                return None;
            }
            _ => i += 1,
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CodeStop {
    Statement,
    Delimiter(u8),
}

fn highlight_code(
    source: &str,
    start: usize,
    stop: CodeStop,
    paren_depth: usize,
    html: &mut String,
) -> usize {
    let bytes = source.as_bytes();
    let mut i = start;

    while i < bytes.len() {
        let b = bytes[i];
        match stop {
            CodeStop::Statement if matches!(b, b'\n' | b'\r' | b']') => return i,
            CodeStop::Statement if b == b';' => {
                emit(html, None, ";");
                return i + 1;
            }
            CodeStop::Delimiter(close) if b == close => {
                emit(html, None, &source[i..i + 1]);
                return i + 1;
            }
            _ => {}
        }

        // Comments
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            let end = scan_line_comment(bytes, i);
            emit(html, Some("z-comment"), &source[i..end]);
            i = end;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let end = scan_block_comment(bytes, i);
            emit(html, Some("z-comment"), &source[i..end]);
            i = end;
            continue;
        }
        // String literal
        if b == b'"' {
            let end = scan_string(bytes, i);
            emit(html, Some("z-string"), &source[i..end]);
            i = end;
            continue;
        }
        // Raw literal
        if b == b'`' {
            let end = scan_raw(bytes, i);
            emit(html, Some("z-markup z-raw"), &source[i..end]);
            i = end;
            continue;
        }
        // Math literal
        if b == b'$'
            && let Some(end) = scan_math(bytes, i)
        {
            emit(html, Some("z-markup z-raw"), &source[i..end]);
            i = end;
            continue;
        }
        // Nested delimiters
        if b == b'(' {
            emit(html, None, "(");
            i = highlight_code(
                source,
                i + 1,
                CodeStop::Delimiter(b')'),
                paren_depth + 1,
                html,
            );
            continue;
        }
        if b == b'{' {
            emit(html, None, "{");
            i = highlight_code(source, i + 1, CodeStop::Delimiter(b'}'), 0, html);
            continue;
        }
        if b == b'[' {
            emit(html, None, "[");
            i = highlight_markup(source, i + 1, true, true, html);
            continue;
        }
        // Label literal `<label>` (avoiding comparison like `a<b`)
        if b == b'<'
            && (i == 0
                || !matches!(
                    bytes[i - 1],
                    b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b')' | b']'
                ))
            && let Some(end) = scan_label(bytes, i)
        {
            emit(html, Some("z-constant"), &source[i..end]);
            i = end;
            continue;
        }
        // Number + Typst unit literals
        if b.is_ascii_digit() {
            let end = scan_number(bytes, i);
            emit(html, Some("z-constant"), &source[i..end]);
            i = end;
            continue;
        }
        // Identifier / keyword / constant / function / parameter
        if is_ident_start(b) {
            let end = scan_ident(bytes, i);
            let ident = &source[i..end];
            let class = if is_keyword(ident) {
                Some("z-keyword")
            } else if is_constant(ident) {
                Some("z-constant")
            } else if matches!(bytes.get(end), Some(b'(' | b'[')) {
                Some("z-entity z-name z-function")
            } else if paren_depth > 0
                && bytes.get(end) == Some(&b':')
                && bytes.get(end + 1) != Some(&b':')
            {
                Some("z-variable z-parameter")
            } else {
                None
            };
            emit(html, class, ident);
            i = end;
            continue;
        }
        // Two-char operators
        if i + 1 < bytes.len() {
            let pair = &source[i..i + 2];
            if matches!(
                pair,
                "=>" | "==" | "!=" | "<=" | ">=" | "+=" | "-=" | "*=" | "/=" | ".."
            ) {
                emit(html, Some("z-keyword z-operator"), pair);
                i += 2;
                continue;
            }
        }
        // Single-char operators
        if matches!(b, b'=' | b'+' | b'-' | b'*' | b'/' | b'<' | b'>') {
            emit(html, Some("z-keyword z-operator"), &source[i..i + 1]);
            i += 1;
            continue;
        }
        let ch_len = source[i..].chars().next().map_or(1, char::len_utf8);
        emit(html, None, &source[i..i + ch_len]);
        i += ch_len;
    }

    i
}

fn highlight_markup(
    source: &str,
    start: usize,
    mut at_line_start: bool,
    stop_at_bracket: bool,
    html: &mut String,
) -> usize {
    let bytes = source.as_bytes();
    let mut i = start;

    while i < bytes.len() {
        if at_line_start {
            let ws_start = i;
            while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
                i += 1;
            }
            emit(html, None, &source[ws_start..i]);
            if i >= bytes.len() {
                break;
            }
            if bytes[i] == b'\n' {
                emit(html, None, "\n");
                i += 1;
                continue;
            }
            if bytes[i] == b'\r' {
                emit(html, None, "\r");
                i += 1;
                continue;
            }
            at_line_start = false;

            // Heading: `=`+ followed by space/tab
            if bytes[i] == b'=' {
                let eq_end = i + bytes[i..].iter().take_while(|&&b| b == b'=').count();
                if bytes
                    .get(eq_end)
                    .is_some_and(|&b| matches!(b, b' ' | b'\t'))
                {
                    let mut line_end = eq_end;
                    let mut bracket_depth = 0usize;
                    while line_end < bytes.len() && !matches!(bytes[line_end], b'\n' | b'\r') {
                        if stop_at_bracket {
                            match bytes[line_end] {
                                b'\\' if line_end + 1 < bytes.len() => {
                                    line_end += 2;
                                    continue;
                                }
                                b'[' => bracket_depth += 1,
                                b']' if bracket_depth == 0 => break,
                                b']' => bracket_depth -= 1,
                                _ => {}
                            }
                        }
                        line_end += 1;
                    }
                    html.push_str("<span class=\"z-markup z-heading\">");
                    emit(
                        html,
                        Some("z-punctuation z-definition z-heading"),
                        &source[i..eq_end],
                    );
                    highlight_markup(&source[eq_end..line_end], 0, false, false, html);
                    html.push_str("</span>");
                    i = line_end;
                    continue;
                }
            }

            // List item prefix: `-`, `+`, or `/` followed by space/tab
            if matches!(bytes[i], b'-' | b'+' | b'/')
                && bytes.get(i + 1).is_some_and(|&b| matches!(b, b' ' | b'\t'))
            {
                emit(
                    html,
                    Some("z-punctuation z-definition z-list_item"),
                    &source[i..i + 1],
                );
                i += 1;
                continue;
            }
        }

        let b = bytes[i];
        if b == b'\n' {
            emit(html, None, "\n");
            i += 1;
            at_line_start = true;
            continue;
        }
        if stop_at_bracket {
            if b == b']' {
                emit(html, None, "]");
                return i + 1;
            }
            if b == b'[' {
                emit(html, None, "[");
                i = highlight_markup(source, i + 1, true, true, html);
                continue;
            }
        }

        // Escape sequence
        if b == b'\\' && i + 1 < bytes.len() {
            let next_len = source[i + 1..].chars().next().map_or(1, char::len_utf8);
            emit(
                html,
                Some("z-constant z-character z-escape"),
                &source[i..i + 1 + next_len],
            );
            i += 1 + next_len;
            continue;
        }
        // Bare URLs (prevent `//` inside `https://...` from starting a comment)
        if b == b'h'
            && let Some(end) = scan_url(bytes, i)
        {
            emit(html, Some("z-markup z-underline z-link"), &source[i..end]);
            i = end;
            continue;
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
        // Raw inline / fenced raw block
        if b == b'`' {
            let end = scan_raw(bytes, i);
            emit(html, Some("z-markup z-raw"), &source[i..end]);
            i = end;
            continue;
        }
        // Math `$...$`
        if b == b'$'
            && let Some(end) = scan_math(bytes, i)
        {
            emit(html, Some("z-markup z-raw"), &source[i..end]);
            i = end;
            continue;
        }
        // Label `<label>`
        if b == b'<'
            && let Some(end) = scan_label(bytes, i)
        {
            emit(html, Some("z-constant"), &source[i..end]);
            i = end;
            continue;
        }
        // Reference `@ref`
        if b == b'@'
            && let Some(end) = scan_reference(bytes, i)
        {
            emit(html, Some("z-constant"), &source[i..end]);
            i = end;
            continue;
        }
        // Code-mode entry `#...`
        if b == b'#' {
            if bytes.get(i + 1) == Some(&b'{') {
                emit(html, Some("z-keyword"), "#");
                emit(html, None, "{");
                i = highlight_code(source, i + 2, CodeStop::Delimiter(b'}'), 0, html);
                continue;
            }
            if bytes.get(i + 1) == Some(&b'(') {
                emit(html, Some("z-keyword"), "#");
                emit(html, None, "(");
                i = highlight_code(source, i + 2, CodeStop::Delimiter(b')'), 1, html);
                continue;
            }
            if bytes.get(i + 1) == Some(&b'[') {
                emit(html, Some("z-keyword"), "#");
                emit(html, None, "[");
                i = highlight_markup(source, i + 2, true, true, html);
                continue;
            }
            if bytes.get(i + 1).is_some_and(|&c| is_ident_start(c)) {
                let ident_start = i + 1;
                let ident_end = scan_ident(bytes, ident_start);
                let ident = &source[ident_start..ident_end];
                if is_keyword(ident) {
                    emit(html, Some("z-keyword"), &source[i..ident_end]);
                    i = ident_end;
                    if is_statement_keyword(ident) {
                        i = highlight_code(source, i, CodeStop::Statement, 0, html);
                    }
                    continue;
                }
                if is_constant(ident) {
                    emit(html, Some("z-keyword"), "#");
                    emit(html, Some("z-constant"), ident);
                    i = ident_end;
                    continue;
                }
                emit(html, Some("z-keyword"), "#");
                let is_dotted = bytes.get(ident_end) == Some(&b'.')
                    && bytes.get(ident_end + 1).is_some_and(|&c| is_ident_start(c));
                emit(
                    html,
                    if is_dotted {
                        None
                    } else {
                        Some("z-entity z-name z-function")
                    },
                    ident,
                );
                i = ident_end;
                loop {
                    if bytes.get(i) == Some(&b'.')
                        && bytes.get(i + 1).is_some_and(|&c| is_ident_start(c))
                    {
                        emit(html, None, ".");
                        let m_start = i + 1;
                        let m_end = scan_ident(bytes, m_start);
                        let more_dots = bytes.get(m_end) == Some(&b'.')
                            && bytes.get(m_end + 1).is_some_and(|&c| is_ident_start(c));
                        let is_call = matches!(bytes.get(m_end), Some(b'(' | b'['));
                        emit(
                            html,
                            if is_call || !more_dots {
                                Some("z-entity z-name z-function")
                            } else {
                                None
                            },
                            &source[m_start..m_end],
                        );
                        i = m_end;
                    } else if bytes.get(i) == Some(&b'(') {
                        emit(html, None, "(");
                        i = highlight_code(source, i + 1, CodeStop::Delimiter(b')'), 1, html);
                    } else if bytes.get(i) == Some(&b'[') {
                        emit(html, None, "[");
                        i = highlight_markup(source, i + 1, true, true, html);
                    } else {
                        break;
                    }
                }
                continue;
            }
        }
        // Bold `*...*`
        if b == b'*'
            && let Some(close) = find_inline_close(bytes, i + 1, b'*')
        {
            html.push_str("<span class=\"z-markup z-bold\">*");
            highlight_markup(&source[i + 1..close], 0, false, false, html);
            html.push_str("*</span>");
            i = close + 1;
            continue;
        }
        // Italic `_..._`
        if b == b'_'
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
            && let Some(close) = find_inline_close(bytes, i + 1, b'_')
        {
            html.push_str("<span class=\"z-markup z-italic\">_");
            highlight_markup(&source[i + 1..close], 0, false, false, html);
            html.push_str("_</span>");
            i = close + 1;
            continue;
        }

        let ch_len = source[i..].chars().next().map_or(1, char::len_utf8);
        emit(html, None, &source[i..i + ch_len]);
        i += ch_len;
    }

    i
}
