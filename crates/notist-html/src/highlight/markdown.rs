//! Lossless lexical syntax highlighter for Notist Markdown (`.md`, `.notmd`,
//! `.nmd`) and embedded Notist content literals (`[...]`).
//! Covers CommonMark, GFM/Obsidian extensions, and Notist directives/attributes/
//! invocations while preserving every input byte without panics.
use super::native::{
    self, CodeStop, MAX_NESTING_DEPTH, emit, is_ident_cont, is_ident_start, is_statement_keyword,
    scan_balanced_brace, scan_balanced_delim, scan_balanced_paren, scan_line_comment,
};

pub(super) fn render(source: &str) -> String {
    let mut html = String::with_capacity(source.len() + 64);
    html.push_str("<span class=\"z-text z-markdown\">");
    highlight_markup(source, 0, true, false, false, 0, &mut html);
    html.push_str("</span>");
    html
}

fn is_url_or_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(b, b'/' | b'_' | b'-' | b'.' | b':' | b'?' | b'&' | b'=')
}

/// Find the end of the current line (before `\r` or `\n`), optionally stopping
/// at an unmatched `]` when inside a `[...]` content literal.
fn find_line_end(bytes: &[u8], start: usize, stop_at_bracket: bool) -> usize {
    let mut i = start;
    let mut bracket_depth = 0usize;
    while i < bytes.len() && !matches!(bytes[i], b'\n' | b'\r') {
        if stop_at_bracket {
            match bytes[i] {
                b'\\' if i + 1 < bytes.len() && bytes[i + 1].is_ascii_punctuation() => {
                    i += 2;
                    continue;
                }
                b'[' => bracket_depth += 1,
                b']' if bracket_depth == 0 => break,
                b']' => bracket_depth -= 1,
                _ => {}
            }
        }
        i += 1;
    }
    i
}

/// Find the first unescaped `%%` in `bytes[from..limit]` following notist-core's
/// odd/even backslash rule (`\%%` escaped, `\\%%` unescaped).
fn find_unescaped_double_percent(bytes: &[u8], from: usize, limit: usize) -> Option<usize> {
    let mut i = from;
    while i + 1 < limit {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'%' && bytes[i + 1] == b'%' {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Scan an inline code span starting at `start` (where `bytes[start] == b'`'`).
/// Returns `Some(end)` if a matching closing backtick run is found within the
/// current paragraph (without crossing a blank line or unmatched `]`).
fn scan_inline_code(bytes: &[u8], start: usize, stop_at_bracket: bool) -> Option<usize> {
    let ticks = bytes[start..].iter().take_while(|&&b| b == b'`').count();
    let mut i = start + ticks;
    let mut bracket_depth = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' if bytes.get(i + 1) == Some(&b'\n') => return None,
            b'\r'
                if bytes.get(i + 1) == Some(&b'\n')
                    && bytes.get(i + 2) == Some(&b'\r')
                    && bytes.get(i + 3) == Some(&b'\n') =>
            {
                return None;
            }
            b'[' if stop_at_bracket => {
                bracket_depth += 1;
                i += 1;
            }
            b']' if stop_at_bracket => {
                if bracket_depth == 0 {
                    return None;
                }
                bracket_depth -= 1;
                i += 1;
            }
            b'`' => {
                let close = bytes[i..].iter().take_while(|&&b| b == b'`').count();
                i += close;
                if close == ticks {
                    return Some(i);
                }
            }
            _ => i += 1,
        }
    }
    None
}

/// Scan a fenced code block starting at `fence_start` (3+ `` ` `` or `~` at line start).
/// Returns `Some(end)` where `end` is the byte offset at the end of the closing
/// fence line (excluding its trailing newline), or EOF if unclosed.
fn scan_fenced_code_block(bytes: &[u8], fence_start: usize, stop_at_bracket: bool) -> Option<usize> {
    let fch = *bytes.get(fence_start)?;
    if !matches!(fch, b'`' | b'~') {
        return None;
    }
    let flen = bytes[fence_start..]
        .iter()
        .take_while(|&&b| b == fch)
        .count();
    if flen < 3 {
        return None;
    }
    let first_line_end = find_line_end(bytes, fence_start, stop_at_bracket);
    // CommonMark: backtick fence info string cannot contain backticks
    // (so ```` ```code``` ```` on a single line stays an inline code span).
    if fch == b'`' && bytes[fence_start + flen..first_line_end].contains(&b'`') {
        return None;
    }

    let mut pos = first_line_end;
    while pos < bytes.len() {
        // Advance past EOL
        if bytes[pos] == b'\r' {
            pos += 1;
            if bytes.get(pos) == Some(&b'\n') {
                pos += 1;
            }
        } else if bytes[pos] == b'\n' {
            pos += 1;
        } else {
            // Stopped early (e.g. unmatched `]` when stop_at_bracket)
            return Some(pos);
        }

        let line_start = pos;
        let line_end = find_line_end(bytes, line_start, stop_at_bracket);
        let mut p = line_start;
        while p < line_end && matches!(bytes[p], b' ' | b'\t') {
            p += 1;
        }
        let close_count = bytes[p..line_end].iter().take_while(|&&b| b == fch).count();
        if close_count >= flen
            && bytes[p + close_count..line_end]
                .iter()
                .all(|&b| matches!(b, b' ' | b'\t'))
        {
            return Some(line_end);
        }
        pos = line_end;
    }
    Some(bytes.len())
}

/// Scan a display math block `$$` starting at `start` (at line start).
/// Handles both single-line `$$expr$$` and multi-line `$$\n...\n$$`.
/// If a multi-line `$$` fence has no closing `$$` line, returns only the
/// opening line so subsequent lines are not swallowed.
fn scan_math_block(bytes: &[u8], start: usize, stop_at_bracket: bool) -> Option<usize> {
    if !bytes[start..].starts_with(b"$$") {
        return None;
    }
    let line_end = find_line_end(bytes, start, stop_at_bracket);
    let mut trimmed_end = line_end;
    while trimmed_end > start && matches!(bytes[trimmed_end - 1], b' ' | b'\t') {
        trimmed_end -= 1;
    }
    // Single-line `$$expr$$`
    if trimmed_end >= start + 4 && bytes[trimmed_end - 2..trimmed_end] == *b"$$" {
        return Some(line_end);
    }
    // Multi-line `$$` fence (opening line contains only `$$` + optional horizontal ws)
    if trimmed_end != start + 2 {
        return None;
    }
    let mut pos = line_end;
    while pos < bytes.len() {
        if bytes[pos] == b'\r' {
            pos += 1;
            if bytes.get(pos) == Some(&b'\n') {
                pos += 1;
            }
        } else if bytes[pos] == b'\n' {
            pos += 1;
        } else {
            break;
        }
        let next_start = pos;
        let next_end = find_line_end(bytes, next_start, stop_at_bracket);
        let mut p = next_start;
        while p < next_end && matches!(bytes[p], b' ' | b'\t') {
            p += 1;
        }
        let mut q = next_end;
        while q > p && matches!(bytes[q - 1], b' ' | b'\t') {
            q -= 1;
        }
        if &bytes[p..q] == b"$$" {
            return Some(next_end);
        }
        pos = next_end;
    }
    // Unclosed `$$`: highlight just the opening fence line without swallowing the rest
    Some(line_end)
}

/// Scan inline math `$...$` or inline `$$...$$` starting at `start`.
/// Follows `notist-core/src/markdown/math.rs` flanking rules so currency like
/// `Price is $5 and $10` is not mis-highlighted as math.
fn scan_inline_math(source: &str, start: usize, stop_at_bracket: bool) -> Option<usize> {
    let bytes = source.as_bytes();
    if bytes.get(start) != Some(&b'$') {
        return None;
    }
    let line_end = find_line_end(bytes, start, stop_at_bracket);

    // Inline `$$...$$` on the same line
    if bytes[start..line_end].starts_with(b"$$") {
        let mut i = start + 2;
        while i + 1 < line_end {
            if bytes[i] == b'\\' && i + 1 < line_end {
                i += 2;
                continue;
            }
            if bytes[i] == b'$' && bytes[i + 1] == b'$' {
                if i > start + 2 && !source[start + 2..i].trim().is_empty() {
                    return Some(i + 2);
                }
                return None;
            }
            i += 1;
        }
        return None;
    }

    // Inline `$...$` (or flanked `$ ... $`) on the same line
    let rest = &source[start + 1..line_end];
    let first_ch = rest.chars().next()?;
    if first_ch == '$' {
        return None;
    }
    let flanked = first_ch.is_whitespace();
    let mut i = start + 1;
    let mut escaped = false;
    while i < line_end {
        let ch = source[i..line_end].chars().next()?;
        let ch_len = ch.len_utf8();
        if ch == '$' && !escaped {
            if i > start + 1 {
                let inner = &source[start + 1..i];
                if let Some(last_ch) = inner.chars().next_back()
                    && last_ch.is_whitespace() == flanked
                    && !inner.trim().is_empty()
                {
                    return Some(i + 1);
                }
            }
            return None;
        }
        escaped = ch == '\\' && !escaped;
        i += ch_len;
    }
    None
}

/// Scan a thematic break (`---`, `***`, `___`) on a line starting at `start`.
fn is_thematic_break(bytes: &[u8], start: usize, line_end: usize) -> bool {
    let Some(&ch) = bytes.get(start) else {
        return false;
    };
    if !matches!(ch, b'-' | b'*' | b'_') {
        return false;
    }
    let mut count = 0usize;
    for &b in &bytes[start..line_end] {
        if b == ch {
            count += 1;
        } else if !matches!(b, b' ' | b'\t') {
            return false;
        }
    }
    count >= 3
}

/// Scan an ordered list marker (`1. `, `12) `) at `start`.
/// Returns `Some(marker_end)` (exclusive of the trailing space/tab).
fn scan_ordered_list_marker(bytes: &[u8], start: usize, line_end: usize) -> Option<usize> {
    let mut i = start;
    while i < line_end && bytes[i].is_ascii_digit() && i - start < 9 {
        i += 1;
    }
    if i == start {
        return None;
    }
    if i < line_end
        && matches!(bytes[i], b'.' | b')')
        && bytes
            .get(i + 1)
            .is_some_and(|&b| matches!(b, b' ' | b'\t'))
    {
        Some(i + 1)
    } else {
        None
    }
}

/// Scan a GFM task checkbox (`[ ]`, `[x]`, `[X]`) at `start`.
fn scan_task_checkbox(bytes: &[u8], start: usize, line_end: usize) -> Option<usize> {
    if start + 3 > line_end {
        return None;
    }
    if bytes[start] == b'['
        && matches!(bytes[start + 1], b' ' | b'x' | b'X')
        && bytes[start + 2] == b']'
        && (start + 3 == line_end
            || bytes
                .get(start + 3)
                .is_some_and(|&b| matches!(b, b' ' | b'\t')))
    {
        Some(start + 3)
    } else {
        None
    }
}

/// Scan an Obsidian/GFM callout marker `[!NOTE]`, `[!TIP]+`, `[!WARNING]-` at `start`.
fn scan_callout_marker(bytes: &[u8], start: usize, line_end: usize) -> Option<usize> {
    if start + 4 > line_end || bytes[start] != b'[' || bytes[start + 1] != b'!' {
        return None;
    }
    let mut i = start + 2;
    let name_start = i;
    while i < line_end && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'-')) {
        i += 1;
    }
    if i == name_start || bytes.get(i) != Some(&b']') {
        return None;
    }
    i += 1;
    if i < line_end && matches!(bytes[i], b'+' | b'-') {
        i += 1;
    }
    if i == line_end || matches!(bytes[i], b' ' | b'\t') {
        Some(i)
    } else {
        None
    }
}

/// Scan a WikiLink `[[target]]` or `[[target|alias]]` (and optional leading `!` for embed).
/// Returns `(target_start, target_end, pipe_pos, close_end)`.
fn scan_wikilink(
    bytes: &[u8],
    start: usize,
    stop_at_bracket: bool,
) -> Option<(usize, usize, Option<usize>, usize)> {
    let open = if bytes.get(start) == Some(&b'!') {
        start + 1
    } else {
        start
    };
    let line_end = find_line_end(bytes, open, false);
    if !bytes[open..line_end].starts_with(b"[[") {
        return None;
    }
    let inner_start = open + 2;
    let mut i = inner_start;
    let mut pipe = None;
    while i + 1 < line_end {
        if bytes[i] == b'[' && bytes[i + 1] == b'[' {
            return None;
        }
        if bytes[i] == b']' && bytes[i + 1] == b']' {
            if i == inner_start {
                return None;
            }
            // Do not allow empty/whitespace-only target
            if bytes[inner_start..i]
                .iter()
                .all(|b| matches!(b, b' ' | b'\t'))
            {
                return None;
            }
            let _ = stop_at_bracket;
            return Some((inner_start, i, pipe, i + 2));
        }
        if bytes[i] == b']' {
            return None;
        }
        if bytes[i] == b'|' && pipe.is_none() {
            pipe = Some(i);
        }
        i += 1;
    }
    None
}

/// Scan a footnote reference `[^id]` at `start`.
fn scan_footnote(bytes: &[u8], start: usize, line_end: usize) -> Option<usize> {
    if start + 4 > line_end || bytes[start] != b'[' || bytes[start + 1] != b'^' {
        return None;
    }
    let mut i = start + 2;
    while i < line_end && !matches!(bytes[i], b']' | b'[' | b' ' | b'\t') {
        i += 1;
    }
    if i > start + 2 && bytes.get(i) == Some(&b']') {
        Some(i + 1)
    } else {
        None
    }
}

/// Scan a Markdown inline link `[label](url)` or image `![alt](url)`.
/// Returns `(bracket_open, bracket_close, paren_open, paren_close_exclusive)`.
fn scan_markdown_link(bytes: &[u8], start: usize) -> Option<(usize, usize, usize, usize)> {
    let bracket_open = if bytes.get(start) == Some(&b'!') {
        start + 1
    } else {
        start
    };
    if bytes.get(bracket_open) != Some(&b'[') {
        return None;
    }
    let line_end = find_line_end(bytes, bracket_open, false);
    let mut i = bracket_open + 1;
    let mut depth = 1usize;
    while i < line_end {
        match bytes[i] {
            b'\\' if i + 1 < line_end => i += 2,
            b'`' => {
                if let Some(end) = scan_inline_code(bytes, i, false)
                    && end <= line_end
                {
                    i = end;
                } else {
                    i += 1;
                }
            }
            b'[' => {
                depth += 1;
                i += 1;
            }
            b']' => {
                depth -= 1;
                if depth == 0 {
                    if bytes.get(i + 1) == Some(&b'(') {
                        let paren_open = i + 1;
                        let paren_close = scan_balanced_delim(bytes, paren_open, b'(', b')')?;
                        // Keep link destination on the same line
                        if paren_close <= line_end {
                            return Some((bracket_open, i, paren_open, paren_close));
                        }
                    }
                    return None;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

/// Scan an inline Notist attribute `@...` or `@!...` starting at `start`.
/// Returns `Some(end)` after emitting it into `html`.
fn try_highlight_attr(
    source: &str,
    start: usize,
    at_line_start: bool,
    stop_at_bracket: bool,
    depth: usize,
    html: &mut String,
) -> Option<usize> {
    let bytes = source.as_bytes();
    if bytes.get(start) != Some(&b'@') {
        return None;
    }
    let is_doc = bytes.get(start + 1) == Some(&b'!');
    if !at_line_start && start > 0 {
        let prev = bytes[start - 1];
        if prev.is_ascii_alphanumeric() || prev == b'_' {
            return None;
        }
    }
    let prefix_len = if is_doc { 2 } else { 1 };
    let after_prefix = start + prefix_len;
    if after_prefix >= bytes.len() {
        return None;
    }

    // Anonymous attribute `@{ ... }` / `@!{ ... }`
    if bytes[after_prefix] == b'{' {
        let end = scan_balanced_brace(bytes, after_prefix);
        emit(html, Some("z-keyword"), &source[start..after_prefix]);
        native::highlight_code(&source[after_prefix..end], depth + 1, html);
        return Some(end);
    }

    // Named attribute `@Path...` / `@!Path...`
    if !is_ident_start(bytes[after_prefix]) {
        return None;
    }
    let mut p = after_prefix + 1;
    while p < bytes.len() && is_ident_cont(bytes[p]) {
        p += 1;
    }
    while p < bytes.len() && bytes[p] == b'.' {
        let next = p + 1;
        if next >= bytes.len() || !is_ident_start(bytes[next]) {
            break;
        }
        p = next + 1;
        while p < bytes.len() && is_ident_cont(bytes[p]) {
            p += 1;
        }
    }
    let path_end = p;

    // Tuple struct constructor `@Tag(...)` / `@!Tag(...)`
    if bytes.get(path_end) == Some(&b'(') {
        let end = scan_balanced_paren(bytes, path_end);
        emit(html, Some("z-keyword"), &source[start..after_prefix]);
        emit(html, Some("z-support z-type"), &source[after_prefix..path_end]);
        native::highlight_code(&source[path_end..end], depth + 1, html);
        return Some(end);
    }

    // Optional horizontal spaces before `{ ... }`: `@Note { kind: "info" }`
    let mut ws = path_end;
    while ws < bytes.len() && matches!(bytes[ws], b' ' | b'\t') {
        ws += 1;
    }
    if bytes.get(ws) == Some(&b'{') {
        let end = scan_balanced_brace(bytes, ws);
        emit(html, Some("z-keyword"), &source[start..after_prefix]);
        emit(html, Some("z-support z-type"), &source[after_prefix..path_end]);
        emit(html, None, &source[path_end..ws]);
        native::highlight_code(&source[ws..end], depth + 1, html);
        return Some(end);
    }

    // Bare unit attribute `@Wide` / `@!Draft`:
    // - At line start: allowed if rest of line is blank or followed by `#call` / `@attr`
    // - Inline: allowed if immediately attached to an inline target (`*`, `~`, `` ` ``, `[`, `$`, `#`, `@`)
    let line_end = find_line_end(bytes, path_end, stop_at_bracket);
    let bare_ok = if at_line_start {
        let rest = &bytes[ws..line_end];
        rest.is_empty() || matches!(rest.first(), Some(b'#' | b'@'))
    } else if !is_doc {
        bytes
            .get(path_end)
            .is_some_and(|&c| matches!(c, b'*' | b'~' | b'`' | b'[' | b'$' | b'#' | b'@'))
    } else {
        false
    };
    if bare_ok {
        emit(html, Some("z-keyword"), &source[start..after_prefix]);
        emit(html, Some("z-support z-type"), &source[after_prefix..path_end]);
        return Some(path_end);
    }

    None
}

/// Check if `#ident...` at `hash_pos` is a Notist call/invocation (not a plain `#hashtag`).
fn is_hash_call(bytes: &[u8], hash_pos: usize, allow_bare_ident: bool) -> bool {
    let len = bytes.len();
    let mut j = hash_pos + 1;
    if j >= len || !is_ident_start(bytes[j]) {
        return false;
    }
    if allow_bare_ident {
        return true;
    }
    while j < len && is_ident_cont(bytes[j]) {
        j += 1;
    }
    while j < len && bytes[j] == b'.' {
        j += 1;
        if j >= len || !is_ident_start(bytes[j]) {
            return false;
        }
        while j < len && is_ident_cont(bytes[j]) {
            j += 1;
        }
    }
    if j < len
        && bytes[j] == b'<'
        && let Some(end) = scan_balanced_delim(bytes, j, b'<', b'>')
    {
        j = end;
    }
    j < len && matches!(bytes[j], b'(' | b'[')
}

/// Try to highlight a Notist `#...` directive, code block, or function call.
fn try_highlight_hash(
    source: &str,
    start: usize,
    stop_at_bracket: bool,
    allow_bare_ident: bool,
    depth: usize,
    html: &mut String,
) -> Option<usize> {
    let bytes = source.as_bytes();
    if bytes.get(start) != Some(&b'#') {
        return None;
    }
    if !allow_bare_ident && start > 0 && is_url_or_ident_byte(bytes[start - 1]) {
        return None;
    }
    let next = *bytes.get(start + 1)?;

    // `#[...]` content block
    if next == b'[' {
        emit(html, Some("z-keyword"), "#");
        emit(html, None, "[");
        let end = if depth < MAX_NESTING_DEPTH {
            highlight_markup(source, start + 2, true, true, allow_bare_ident, depth + 1, html)
        } else {
            start + 2
        };
        return Some(end);
    }

    // `#(expr)` code interpolation
    if next == b'(' {
        let end = scan_balanced_paren(bytes, start + 1);
        emit(html, Some("z-keyword"), "#");
        native::highlight_code(&source[start + 1..end], depth + 1, html);
        return Some(end);
    }

    if !is_ident_start(next) {
        return None;
    }

    let ident_start = start + 1;
    let mut ident_end = ident_start + 1;
    while ident_end < bytes.len() && is_ident_cont(bytes[ident_end]) {
        ident_end += 1;
    }
    let ident = &source[ident_start..ident_end];

    // Statement keyword: `#import`, `#let`, `#fn`, `#struct`, `#if`, `#for`, `#match`, `#return`, `#else`
    if is_statement_keyword(ident) {
        emit(html, Some("z-keyword"), "#");
        let end = native::highlight_code_range(
            source,
            ident_start,
            CodeStop::Statement { stop_at_bracket },
            depth + 1,
            html,
        );
        return Some(end);
    }

    // `#call(args)[body]` / `#ns.call(...)` (or bare `#ident` in `.not` content literals)
    if !is_hash_call(bytes, start, allow_bare_ident) {
        return None;
    }

    emit(html, Some("z-keyword"), "#");
    let is_dotted = bytes.get(ident_end) == Some(&b'.')
        && bytes
            .get(ident_end + 1)
            .is_some_and(|&c| is_ident_start(c));
    let is_call = matches!(bytes.get(ident_end), Some(b'(' | b'[' | b'<'));
    emit(
        html,
        if is_call || !is_dotted {
            Some("z-entity z-name z-function")
        } else {
            None
        },
        ident,
    );

    let mut i = ident_end;
    loop {
        if bytes.get(i) == Some(&b'.') {
            if bytes.get(i + 1).is_some_and(|&c| is_ident_start(c)) {
                emit(html, None, ".");
                let m_start = i + 1;
                let mut m_end = m_start + 1;
                while m_end < bytes.len() && is_ident_cont(bytes[m_end]) {
                    m_end += 1;
                }
                let more_dots = bytes.get(m_end) == Some(&b'.')
                    && bytes.get(m_end + 1).is_some_and(|&c| is_ident_start(c));
                let m_call = matches!(bytes.get(m_end), Some(b'(' | b'[' | b'<'));
                emit(
                    html,
                    if m_call || !more_dots {
                        Some("z-entity z-name z-function")
                    } else {
                        None
                    },
                    &source[m_start..m_end],
                );
                i = m_end;
                continue;
            }
            if bytes.get(i + 1).is_some_and(|c| c.is_ascii_digit()) {
                emit(html, None, ".");
                let n_start = i + 1;
                let mut n_end = n_start + 1;
                while n_end < bytes.len() && bytes[n_end].is_ascii_digit() {
                    n_end += 1;
                }
                emit(html, Some("z-constant z-numeric"), &source[n_start..n_end]);
                i = n_end;
                continue;
            }
            break;
        }
        if bytes.get(i) == Some(&b'<')
            && let Some(end) = scan_balanced_delim(bytes, i, b'<', b'>')
            && bytes.get(end).is_some_and(|b| matches!(b, b'(' | b'['))
        {
            native::highlight_code(&source[i..end], depth + 1, html);
            i = end;
            continue;
        }
        if bytes.get(i) == Some(&b'(') {
            let end = scan_balanced_paren(bytes, i);
            native::highlight_code(&source[i..end], depth + 1, html);
            i = end;
            continue;
        }
        if bytes.get(i) == Some(&b'[') {
            emit(html, None, "[");
            if depth < MAX_NESTING_DEPTH {
                i = highlight_markup(source, i + 1, true, true, allow_bare_ident, depth + 1, html);
            } else {
                i += 1;
            }
            continue;
        }
        break;
    }

    Some(i)
}

/// Find the closing delimiter for inline Markdown emphasis (`***`, `**`, `*`, `__`, `_`, `~~`).
/// Enforces left/right-flanking rules so math expressions (`2 * 3 * 4`) and
/// snake_case identifiers (`foo_bar_baz`) are not falsely highlighted.
fn find_emphasis_close(
    source: &str,
    start: usize,
    delim: &[u8],
    stop_at_bracket: bool,
) -> Option<usize> {
    let bytes = source.as_bytes();
    let dch = delim[0];
    let dlen = delim.len();

    // Opening delimiter must not be immediately followed by whitespace or EOL
    let next_ch = source[start..].chars().next()?;
    if next_ch.is_whitespace() {
        return None;
    }
    // For `_`/`__`, suppress intraword opening after ASCII alnum
    if dch == b'_'
        && start > dlen
        && bytes[start - dlen - 1].is_ascii_alphanumeric()
    {
        return None;
    }

    let mut i = start;
    let mut bracket_depth = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        match b {
            b'\\' if i + 1 < bytes.len() && bytes[i + 1].is_ascii_punctuation() => {
                i += 2;
                continue;
            }
            b'\n' if bytes.get(i + 1) == Some(&b'\n') => return None,
            b'\r'
                if bytes.get(i + 1) == Some(&b'\n')
                    && bytes.get(i + 2) == Some(&b'\r')
                    && bytes.get(i + 3) == Some(&b'\n') =>
            {
                return None;
            }
            b'`' => {
                if let Some(end) = scan_inline_code(bytes, i, stop_at_bracket) {
                    i = end;
                    continue;
                }
                i += 1;
                continue;
            }
            b'$' => {
                if let Some(end) = scan_inline_math(source, i, stop_at_bracket) {
                    i = end;
                    continue;
                }
                i += 1;
                continue;
            }
            b'[' if stop_at_bracket => {
                bracket_depth += 1;
                i += 1;
                continue;
            }
            b']' if stop_at_bracket => {
                if bracket_depth == 0 {
                    return None;
                }
                bracket_depth -= 1;
                i += 1;
                continue;
            }
            c if c == dch => {
                let run = bytes[i..].iter().take_while(|&&x| x == dch).count();
                let matches_len = match dlen {
                    1 => run == 1 || run >= 3,
                    2 => run >= 2,
                    3 => run >= 3,
                    _ => run == dlen,
                };
                if matches_len && i > start {
                    let prev_ch = source[start..i].chars().next_back();
                    let right_flanking = prev_ch.is_some_and(|ch| !ch.is_whitespace());
                    let intraword_ok = dch != b'_'
                        || !bytes
                            .get(i + dlen)
                            .is_some_and(u8::is_ascii_alphanumeric);
                    if right_flanking && intraword_ok {
                        return Some(i);
                    }
                }
                i += run;
                continue;
            }
            _ => {
                let ch_len = source[i..].chars().next().map_or(1, char::len_utf8);
                i += ch_len;
            }
        }
    }
    None
}

/// Core lossless Notist Markdown highlighter.
///
/// - `at_line_start`: whether `start` is positioned at the start of a line (or after
///   container prefix markers like `>`).
/// - `stop_at_bracket`: when `true`, stops upon encountering an unmatched `]` (emitting
///   it and returning the offset immediately after `]`).
/// - `allow_bare_ident`: when `true` (inside `.not` `[...]` content literals), allows
///   bare `#ident` interpolations and `//` line comments.
pub(super) fn highlight_markup(
    source: &str,
    start: usize,
    mut at_line_start: bool,
    stop_at_bracket: bool,
    allow_bare_ident: bool,
    depth: usize,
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
            if stop_at_bracket && bytes[i] == b']' {
                emit(html, None, "]");
                return i + 1;
            }

            let b = bytes[i];

            // 1. Fenced code block (``` or ~~~)
            if matches!(b, b'`' | b'~')
                && let Some(end) = scan_fenced_code_block(bytes, i, stop_at_bracket)
            {
                emit(html, Some("z-markup z-raw"), &source[i..end]);
                i = end;
                at_line_start = false;
                continue;
            }

            // 2. Display math block (`$$` fence or single-line `$$expr$$`)
            if b == b'$'
                && let Some(end) = scan_math_block(bytes, i, stop_at_bracket)
            {
                emit(html, Some("z-markup z-raw"), &source[i..end]);
                i = end;
                at_line_start = false;
                continue;
            }

            // 3. Obsidian comment block / line (`%% ... %%`, unclosed stops at EOL)
            if bytes[i..].starts_with(b"%%") {
                let line_end = find_line_end(bytes, i, stop_at_bracket);
                if let Some(close) = find_unescaped_double_percent(bytes, i + 2, line_end) {
                    emit(html, Some("z-comment"), &source[i..close + 2]);
                    i = close + 2;
                    at_line_start = false;
                    continue;
                }
                // Bare opening `%%` fence on its own line: allow matching a closing `%%`
                // on a later line; otherwise only highlight to EOL without swallowing lines.
                let only_fence = bytes[i + 2..line_end]
                    .iter()
                    .all(|&c| matches!(c, b' ' | b'\t'));
                if only_fence {
                    let search_limit = if stop_at_bracket {
                        // Do not cross an unmatched `]`
                        let mut lim = line_end;
                        let mut bdepth = 0usize;
                        while lim < bytes.len() {
                            match bytes[lim] {
                                b'[' => bdepth += 1,
                                b']' if bdepth == 0 => break,
                                b']' => bdepth -= 1,
                                _ => {}
                            }
                            lim += 1;
                        }
                        lim
                    } else {
                        bytes.len()
                    };
                    if let Some(close) = find_unescaped_double_percent(bytes, line_end, search_limit)
                    {
                        emit(html, Some("z-comment"), &source[i..close + 2]);
                        i = close + 2;
                        at_line_start = false;
                        continue;
                    }
                }
                // Unclosed `%%`: highlight only to EOL so subsequent lines stay intact
                emit(html, Some("z-comment"), &source[i..line_end]);
                i = line_end;
                at_line_start = false;
                continue;
            }

            // 4. `.not` line comment inside `[...]` content literals
            if allow_bare_ident && b == b'/' && bytes.get(i + 1) == Some(&b'/') {
                let end = scan_line_comment(bytes, i).min(find_line_end(bytes, i, stop_at_bracket));
                emit(html, Some("z-comment"), &source[i..end]);
                i = end;
                at_line_start = false;
                continue;
            }

            // 5. Blockquote (`> ...`) and GFM/Obsidian callouts (`> [!NOTE] ...`)
            if b == b'>' {
                let line_end = find_line_end(bytes, i, stop_at_bracket);
                html.push_str("<span class=\"z-markup z-quote\">");
                let mut p = i;
                while p < line_end && bytes[p] == b'>' {
                    emit(html, Some("z-punctuation z-definition z-quote"), ">");
                    p += 1;
                    let qws_start = p;
                    while p < line_end && matches!(bytes[p], b' ' | b'\t') {
                        p += 1;
                    }
                    emit(html, None, &source[qws_start..p]);
                }
                let mut inner_at_start = true;
                if let Some(callout_end) = scan_callout_marker(bytes, p, line_end) {
                    emit(html, Some("z-support z-type"), &source[p..callout_end]);
                    p = callout_end;
                    inner_at_start = false;
                }
                if p < line_end {
                    if depth < MAX_NESTING_DEPTH {
                        highlight_markup(
                            &source[p..line_end],
                            0,
                            inner_at_start,
                            false,
                            allow_bare_ident,
                            depth + 1,
                            html,
                        );
                    } else {
                        emit(html, None, &source[p..line_end]);
                    }
                }
                html.push_str("</span>");
                i = line_end;
                at_line_start = false;
                continue;
            }

            // 6. ATX Heading (`# `, `## `, ..., strictly requiring space/tab/EOL per CommonMark)
            if b == b'#' {
                let hashes = bytes[i..].iter().take_while(|&&c| c == b'#').count();
                let after = bytes.get(i + hashes).copied();
                let is_atx = (1..=6).contains(&hashes)
                    && (after.is_none()
                        || matches!(after, Some(b' ' | b'\t' | b'\r' | b'\n'))
                        || (stop_at_bracket && after == Some(b']')));
                if is_atx {
                    let line_end = find_line_end(bytes, i, stop_at_bracket);
                    html.push_str("<span class=\"z-markup z-heading\">");
                    emit(
                        html,
                        Some("z-punctuation z-definition z-heading"),
                        &source[i..i + hashes],
                    );
                    if i + hashes < line_end {
                        if depth < MAX_NESTING_DEPTH {
                            highlight_markup(
                                &source[i + hashes..line_end],
                                0,
                                false,
                                false,
                                allow_bare_ident,
                                depth + 1,
                                html,
                            );
                        } else {
                            emit(html, None, &source[i + hashes..line_end]);
                        }
                    }
                    html.push_str("</span>");
                    i = line_end;
                    at_line_start = false;
                    continue;
                }
            }

            // 7. Thematic break (`---`, `***`, `___`)
            let line_end = find_line_end(bytes, i, stop_at_bracket);
            if is_thematic_break(bytes, i, line_end) {
                emit(
                    html,
                    Some("z-punctuation z-definition z-thematic-break"),
                    &source[i..line_end],
                );
                i = line_end;
                at_line_start = false;
                continue;
            }

            // 8. Unordered list marker (`- `, `* `, `+ `) + optional GFM task checkbox
            if matches!(b, b'-' | b'*' | b'+')
                && bytes
                    .get(i + 1)
                    .is_some_and(|&c| matches!(c, b' ' | b'\t'))
            {
                emit(
                    html,
                    Some("z-punctuation z-definition z-list_item"),
                    &source[i..i + 1],
                );
                i += 1;
                let lws_start = i;
                while i < line_end && matches!(bytes[i], b' ' | b'\t') {
                    i += 1;
                }
                emit(html, None, &source[lws_start..i]);
                if let Some(cb_end) = scan_task_checkbox(bytes, i, line_end) {
                    emit(
                        html,
                        Some("z-constant z-other z-checkbox"),
                        &source[i..cb_end],
                    );
                    i = cb_end;
                    at_line_start = false;
                } else {
                    // Allow nested markers like `- - nested` or `- > quote`
                    at_line_start = true;
                }
                continue;
            }

            // 9. Ordered list marker (`1. `, `1) `) + optional GFM task checkbox
            if b.is_ascii_digit()
                && let Some(marker_end) = scan_ordered_list_marker(bytes, i, line_end)
            {
                emit(
                    html,
                    Some("z-punctuation z-definition z-list_item"),
                    &source[i..marker_end],
                );
                i = marker_end;
                let lws_start = i;
                while i < line_end && matches!(bytes[i], b' ' | b'\t') {
                    i += 1;
                }
                emit(html, None, &source[lws_start..i]);
                if let Some(cb_end) = scan_task_checkbox(bytes, i, line_end) {
                    emit(
                        html,
                        Some("z-constant z-other z-checkbox"),
                        &source[i..cb_end],
                    );
                    i = cb_end;
                    at_line_start = false;
                } else {
                    at_line_start = true;
                }
                continue;
            }

            // 10. Notist document/block attribute (`@!Attr { ... }`, `@Attr { ... }`, `@Wide`)
            if b == b'@'
                && let Some(end) = try_highlight_attr(source, i, true, stop_at_bracket, depth, html)
            {
                i = end;
                at_line_start = false;
                continue;
            }

            at_line_start = false;
        }

        let b = bytes[i];
        if b == b'\n' {
            emit(html, None, "\n");
            i += 1;
            at_line_start = true;
            continue;
        }
        if stop_at_bracket && b == b']' {
            emit(html, None, "]");
            return i + 1;
        }

        // Backslash escape of ASCII punctuation
        if b == b'\\'
            && bytes
                .get(i + 1)
                .is_some_and(u8::is_ascii_punctuation)
        {
            emit(html, Some("z-constant z-character z-escape"), &source[i..i + 2]);
            i += 2;
            continue;
        }

        // Inline code span `` `...` ``
        if b == b'`' {
            if let Some(end) = scan_inline_code(bytes, i, stop_at_bracket) {
                emit(html, Some("z-markup z-raw"), &source[i..end]);
                i = end;
            } else {
                let ticks = bytes[i..].iter().take_while(|&&c| c == b'`').count();
                emit(html, None, &source[i..i + ticks]);
                i += ticks;
            }
            continue;
        }

        // Inline Obsidian comment `%% ... %%` (never swallows past EOL if unclosed)
        if b == b'%' && bytes[i..].starts_with(b"%%") {
            let line_end = find_line_end(bytes, i, stop_at_bracket);
            if let Some(close) = find_unescaped_double_percent(bytes, i + 2, line_end) {
                emit(html, Some("z-comment"), &source[i..close + 2]);
                i = close + 2;
            } else {
                emit(html, None, "%%");
                i += 2;
            }
            continue;
        }

        // HTML comment `<!-- ... -->`
        if b == b'<' && bytes[i..].starts_with(b"<!--") {
            let line_end = find_line_end(bytes, i, stop_at_bracket);
            if let Some(rel) = source[i + 4..line_end].find("-->") {
                let end = i + 4 + rel + 3;
                emit(html, Some("z-comment"), &source[i..end]);
                i = end;
                continue;
            }
        }

        // Inline math `$...$` / `$$...$$`
        if b == b'$'
            && let Some(end) = scan_inline_math(source, i, stop_at_bracket)
        {
            emit(html, Some("z-markup z-raw"), &source[i..end]);
            i = end;
            continue;
        }

        // Inline Notist attribute (`@{ ... }`, `@Type { ... }`, `@Tag(...)`, `@Wide**...**`)
        if b == b'@'
            && let Some(end) = try_highlight_attr(source, i, false, stop_at_bracket, depth, html)
        {
            i = end;
            continue;
        }

        // Notist directive / code / call (`#import`, `#let`, `#task(false)[...]`, `#[...]`, `#(expr)`)
        if b == b'#'
            && let Some(end) = try_highlight_hash(
                source,
                i,
                stop_at_bracket,
                allow_bare_ident,
                depth,
                html,
            )
        {
            i = end;
            continue;
        }

        // WikiLink `[[target]]` / `[[path|alias]]` or Obsidian embed `![[target]]`
        if (b == b'[' || b == b'!')
            && let Some((t_start, t_end, pipe, close_end)) =
                scan_wikilink(bytes, i, stop_at_bracket)
        {
            html.push_str("<span class=\"z-markup z-underline z-link\">");
            emit(html, None, &source[i..t_start]);
            if let Some(pipe_pos) = pipe {
                emit(html, Some("z-constant"), &source[t_start..pipe_pos]);
                emit(html, None, "|");
                emit(html, Some("z-string"), &source[pipe_pos + 1..t_end]);
            } else {
                emit(html, Some("z-constant"), &source[t_start..t_end]);
            }
            emit(html, None, &source[t_end..close_end]);
            html.push_str("</span>");
            i = close_end;
            continue;
        }

        // Footnote `[^1]` / `[^note]`
        if b == b'[' {
            let line_end = find_line_end(bytes, i, stop_at_bracket);
            if let Some(end) = scan_footnote(bytes, i, line_end) {
                emit(html, Some("z-constant z-other z-reference"), &source[i..end]);
                i = end;
                continue;
            }
        }

        // Markdown link `[text](url)` or image `![alt](url)`
        if (b == b'[' || (b == b'!' && bytes.get(i + 1) == Some(&b'[')))
            && let Some((b_open, b_close, p_open, p_close)) = scan_markdown_link(bytes, i)
        {
            html.push_str("<span class=\"z-markup z-underline z-link\">");
            emit(html, None, &source[i..b_open + 1]);
            if b_open + 1 < b_close {
                if depth < MAX_NESTING_DEPTH {
                    highlight_markup(
                        &source[b_open + 1..b_close],
                        0,
                        false,
                        false,
                        allow_bare_ident,
                        depth + 1,
                        html,
                    );
                } else {
                    emit(html, None, &source[b_open + 1..b_close]);
                }
            }
            emit(html, None, "]");
            html.push_str("</span>");
            emit(html, None, "(");
            if p_open + 1 < p_close - 1 {
                emit(
                    html,
                    Some("z-string z-other z-link"),
                    &source[p_open + 1..p_close - 1],
                );
            }
            emit(html, None, ")");
            i = p_close;
            continue;
        }

        // Literal nested `[` inside `[...]` content block (keep balanced so its `]`
        // does not prematurely close the outer content block)
        if stop_at_bracket && b == b'[' {
            emit(html, None, "[");
            if depth < MAX_NESTING_DEPTH {
                i = highlight_markup(source, i + 1, false, true, allow_bare_ident, depth + 1, html);
            } else {
                i += 1;
            }
            continue;
        }

        // Strikethrough `~~...~~`
        if b == b'~'
            && bytes.get(i + 1) == Some(&b'~')
            && let Some(close) = find_emphasis_close(source, i + 2, b"~~", stop_at_bracket)
        {
            html.push_str("<span class=\"z-markup z-strikethrough\">~~");
            if depth < MAX_NESTING_DEPTH {
                highlight_markup(
                    &source[i + 2..close],
                    0,
                    false,
                    false,
                    allow_bare_ident,
                    depth + 1,
                    html,
                );
            } else {
                emit(html, None, &source[i + 2..close]);
            }
            html.push_str("~~</span>");
            i = close + 2;
            continue;
        }

        // Bold + Italic `***...***`, Bold `**...**`, Italic `*...*`
        if b == b'*' {
            let run = bytes[i..].iter().take_while(|&&c| c == b'*').count();
            if run >= 3
                && let Some(close) = find_emphasis_close(source, i + 3, b"***", stop_at_bracket)
            {
                html.push_str("<span class=\"z-markup z-bold z-italic\">***");
                if depth < MAX_NESTING_DEPTH {
                    highlight_markup(
                        &source[i + 3..close],
                        0,
                        false,
                        false,
                        allow_bare_ident,
                        depth + 1,
                        html,
                    );
                } else {
                    emit(html, None, &source[i + 3..close]);
                }
                html.push_str("***</span>");
                i = close + 3;
                continue;
            }
            if run >= 2
                && let Some(close) = find_emphasis_close(source, i + 2, b"**", stop_at_bracket)
            {
                html.push_str("<span class=\"z-markup z-bold\">**");
                if depth < MAX_NESTING_DEPTH {
                    highlight_markup(
                        &source[i + 2..close],
                        0,
                        false,
                        false,
                        allow_bare_ident,
                        depth + 1,
                        html,
                    );
                } else {
                    emit(html, None, &source[i + 2..close]);
                }
                html.push_str("**</span>");
                i = close + 2;
                continue;
            }
            if run == 1
                && let Some(close) = find_emphasis_close(source, i + 1, b"*", stop_at_bracket)
            {
                html.push_str("<span class=\"z-markup z-italic\">*");
                if depth < MAX_NESTING_DEPTH {
                    highlight_markup(
                        &source[i + 1..close],
                        0,
                        false,
                        false,
                        allow_bare_ident,
                        depth + 1,
                        html,
                    );
                } else {
                    emit(html, None, &source[i + 1..close]);
                }
                html.push_str("*</span>");
                i = close + 1;
                continue;
            }
        }

        // Underscore Bold `__...__` / Italic `_..._`
        if b == b'_' {
            let run = bytes[i..].iter().take_while(|&&c| c == b'_').count();
            if run >= 2
                && let Some(close) = find_emphasis_close(source, i + 2, b"__", stop_at_bracket)
            {
                html.push_str("<span class=\"z-markup z-bold\">__");
                if depth < MAX_NESTING_DEPTH {
                    highlight_markup(
                        &source[i + 2..close],
                        0,
                        false,
                        false,
                        allow_bare_ident,
                        depth + 1,
                        html,
                    );
                } else {
                    emit(html, None, &source[i + 2..close]);
                }
                html.push_str("__</span>");
                i = close + 2;
                continue;
            }
            if run == 1
                && let Some(close) = find_emphasis_close(source, i + 1, b"_", stop_at_bracket)
            {
                html.push_str("<span class=\"z-markup z-italic\">_");
                if depth < MAX_NESTING_DEPTH {
                    highlight_markup(
                        &source[i + 1..close],
                        0,
                        false,
                        false,
                        allow_bare_ident,
                        depth + 1,
                        html,
                    );
                } else {
                    emit(html, None, &source[i + 1..close]);
                }
                html.push_str("_</span>");
                i = close + 1;
                continue;
            }
        }

        // Plain UTF-8 character
        let ch_len = source[i..].chars().next().map_or(1, char::len_utf8);
        emit(html, None, &source[i..i + ch_len]);
        i += ch_len;
    }

    i
}
