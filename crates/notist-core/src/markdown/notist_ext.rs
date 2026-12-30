use std::cell::RefCell;
use std::fmt;
use std::sync::Arc;

use rushdown::ast::{Arena, KindData, NodeKind, NodeRef, NodeType, PrettyPrint};
use rushdown::parser::{BlockParser, Context, InlineParser, State};
use rushdown::text::{BasicReader, BlockReader, Reader};

/// Opaque block-level Notist directive or invocation captured verbatim by `rushdown`
/// and lowered into frontend-agnostic `notist_core::ast` nodes.
#[derive(Debug)]
pub(crate) struct NotistBlock {
    pub kind: NotistBlockKind,
    pub text: RefCell<String>,
    pub start: usize,
    pub end: RefCell<usize>,
    pub complete: RefCell<bool>,
    /// Per-line `(text_offset, src_offset, padding)` mapping for `text` back into `source`,
    /// preserving exact byte offsets when container prefixes (`> `, list indentation) or
    /// expanded tabs are stripped across continuation lines.
    pub line_map: RefCell<Vec<(usize, usize, usize)>>,
}

impl NotistBlock {
    pub(crate) fn map_text_offset(&self, pos: usize) -> usize {
        let map = self.line_map.borrow();
        if map.is_empty() {
            return self.start + pos;
        }
        let idx = map
            .partition_point(|&(text_start, _, _)| text_start <= pos)
            .saturating_sub(1);
        let (text_start, src_start, padding) = map[idx];
        src_start + pos.saturating_sub(text_start).saturating_sub(padding)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotistBlockKind {
    DocAttr,
    BlockAttr,
    Import,
    Call,
    AttributedCall,
}

impl NodeKind for NotistBlock {
    fn typ(&self) -> NodeType {
        NodeType::LeafBlock
    }
    fn kind_name(&self) -> &'static str {
        "NotistBlock"
    }
}

impl PrettyPrint for NotistBlock {
    fn pretty_print(&self, w: &mut dyn fmt::Write, _: &str, _: usize) -> fmt::Result {
        write!(w, "{:?}({:?})", self.kind, self.text.borrow())
    }
}

#[derive(Debug, Clone)]
pub(crate) struct NotistBlockParser {
    pub source: Arc<str>,
    pub allow_bare_ident: bool,
    pub allow_top_level_directives: bool,
}

impl BlockParser for NotistBlockParser {
    fn trigger(&self) -> &[u8] {
        b"@#"
    }

    fn open(
        &self,
        arena: &mut Arena,
        _: NodeRef,
        reader: &mut BasicReader,
        ctx: &mut Context,
    ) -> Option<(NodeRef, State)> {
        let (line, segment) = reader.peek_line()?;
        let offset = ctx.block_offset()?;
        let raw = line.get(offset..)?;
        let trimmed = raw.trim_end_matches(['\r', '\n']);
        let bytes = trimmed.as_bytes();
        let start = segment.start() + offset.saturating_sub(segment.padding());
        let src_tail = self.source.as_bytes().get(start..).unwrap_or(&[]);

        // 1. Document attribute line(s): `@!{ ... }`, `@!Data { ... }`, `@!Agent { ... }`, `@!Tag(...)`, `@!Wide`
        if self.allow_top_level_directives && bytes.starts_with(b"@!") {
            match scan_attr_end(bytes, 0, true, true) {
                AttrScan::Complete(end) if trimmed[end..].trim().is_empty() => {
                    reader.advance_to_eol();
                    return Some((
                        make_block(arena, NotistBlockKind::DocAttr, trimmed, start, true),
                        State::NO_CHILDREN,
                    ));
                }
                AttrScan::Complete(_) => {
                    // Explicit `@!...` header followed by trailing content on the same line:
                    // capture as `DocAttr` so the parser emits a clean diagnostic instead of
                    // silently degrading into paragraph text.
                    reader.advance_to_eol();
                    return Some((
                        make_block(arena, NotistBlockKind::DocAttr, trimmed, start, true),
                        State::NO_CHILDREN,
                    ));
                }
                AttrScan::Incomplete => {
                    if let AttrScan::Complete(full_end) =
                        scan_attr_end(src_tail, 0, true, true)
                        && rest_of_line_is_blank(src_tail, full_end)
                    {
                        reader.advance_to_eol();
                        return Some((
                            make_block(arena, NotistBlockKind::DocAttr, raw, start, false),
                            State::NO_CHILDREN,
                        ));
                    }
                    // Unclosed `@!{ ...` / `@!Type { ...` / `@!Type(...` header:
                    // capture as a complete single-line `DocAttr` so the embedded parser
                    // reports a span-accurate diagnostic instead of silently degrading into prose.
                    reader.advance_to_eol();
                    return Some((
                        make_block(arena, NotistBlockKind::DocAttr, trimmed, start, true),
                        State::NO_CHILDREN,
                    ));
                }
                AttrScan::Invalid => {}
            }
            return None;
        }

        // 2. Block attribute line(s): `@{ ... }`, `@Data { ... }`, `@Agent { ... }`, `@Tag(...)`, `@Wide`,
        //    or attributed block call: `@... #call[...]`
        if bytes.first() == Some(&b'@') && bytes.get(1) != Some(&b'!') {
            match scan_attr_end(bytes, 0, false, true) {
                AttrScan::Complete(attr_end) => {
                    let after = trimmed[attr_end..].trim_start();
                    if after.is_empty() {
                        reader.advance_to_eol();
                        return Some((
                            make_block(arena, NotistBlockKind::BlockAttr, trimmed, start, true),
                            State::NO_CHILDREN,
                        ));
                    }
                    let hash_rel = attr_end + (trimmed[attr_end..].len() - after.len());
                    if bytes.get(hash_rel) == Some(&b'#')
                        && is_hash_invocation(bytes, hash_rel, self.allow_bare_ident)
                    {
                        match scan_call_end(bytes, hash_rel, self.allow_bare_ident) {
                            CallScan::Complete(end) if trimmed[end..].trim().is_empty() => {
                                reader.advance_to_eol();
                                return Some((
                                    make_block(
                                        arena,
                                        NotistBlockKind::AttributedCall,
                                        trimmed,
                                        start,
                                        true,
                                    ),
                                    State::NO_CHILDREN,
                                ));
                            }
                            CallScan::Incomplete => {
                                let closes_later = matches!(
                                    scan_call_end(
                                        src_tail,
                                        hash_rel,
                                        self.allow_bare_ident,
                                    ),
                                    CallScan::Complete(_)
                                );
                                reader.advance_to_eol();
                                return Some((
                                    make_block(
                                        arena,
                                        NotistBlockKind::AttributedCall,
                                        if closes_later { raw } else { trimmed },
                                        start,
                                        !closes_later,
                                    ),
                                    State::NO_CHILDREN,
                                ));
                            }
                            _ => return None,
                        }
                    }
                    return None;
                }
                AttrScan::Incomplete => {
                    if let AttrScan::Complete(full_end) =
                        scan_attr_end(src_tail, 0, false, true)
                        && rest_of_line_is_blank(src_tail, full_end)
                    {
                        reader.advance_to_eol();
                        return Some((
                            make_block(arena, NotistBlockKind::BlockAttr, raw, start, false),
                            State::NO_CHILDREN,
                        ));
                    }
                    return None;
                }
                AttrScan::Invalid => return None,
            }
        }

        // 3. Top-level `#import ...` directive
        if self.allow_top_level_directives && bytes.starts_with(b"#import") {
            let next = bytes.get(7).copied();
            if next.is_none() || matches!(next, Some(b' ' | b'\t' | b'"')) {
                reader.advance_to_eol();
                return Some((
                    make_block(arena, NotistBlockKind::Import, trimmed, start, true),
                    State::NO_CHILDREN,
                ));
            }
        }

        // 4. Standalone `#call(...)` / `#ns.call[...]` / `#(expr)` (or `#ident` in code literals)
        if bytes.first() == Some(&b'#') && is_hash_invocation(bytes, 0, self.allow_bare_ident) {
            match scan_call_end(bytes, 0, self.allow_bare_ident) {
                CallScan::Complete(end) if trimmed[end..].trim().is_empty() => {
                    reader.advance_to_eol();
                    return Some((
                        make_block(arena, NotistBlockKind::Call, trimmed, start, true),
                        State::NO_CHILDREN,
                    ));
                }
                CallScan::Incomplete => {
                    let closes_later = matches!(
                        scan_call_end(
                            src_tail,
                            0,
                            self.allow_bare_ident,
                        ),
                        CallScan::Complete(_)
                    );
                    reader.advance_to_eol();
                    return Some((
                        make_block(
                            arena,
                            NotistBlockKind::Call,
                            if closes_later { raw } else { trimmed },
                            start,
                            !closes_later,
                        ),
                        State::NO_CHILDREN,
                    ));
                }
                _ => return None,
            }
        }

        None
    }

    fn cont(
        &self,
        arena: &mut Arena,
        node: NodeRef,
        reader: &mut BasicReader,
        _: &mut Context,
    ) -> Option<State> {
        let KindData::Extension(data) = arena[node].kind_data() else {
            return None;
        };
        let block = data.as_any().downcast_ref::<NotistBlock>()?;
        if *block.complete.borrow() {
            return None;
        }
        let (line, segment) = reader.peek_line()?;
        let padding = segment.padding();
        let mut text = block.text.borrow_mut();
        block
            .line_map
            .borrow_mut()
            .push((text.len(), segment.start(), padding));
        text.push_str(&line);
        *block.end.borrow_mut() =
            segment.start() + line.trim_end_matches(['\r', '\n']).len().saturating_sub(padding);
        reader.advance_to_eol();

        let bytes = text.as_bytes();
        match block.kind {
            NotistBlockKind::DocAttr => {
                if matches!(scan_attr_end(bytes, 0, true, true), AttrScan::Complete(_)) {
                    *block.complete.borrow_mut() = true;
                }
            }
            NotistBlockKind::BlockAttr => {
                if matches!(scan_attr_end(bytes, 0, false, true), AttrScan::Complete(_)) {
                    *block.complete.borrow_mut() = true;
                }
            }
            NotistBlockKind::AttributedCall => {
                let attr_end = match scan_attr_end(bytes, 0, false, true) {
                    AttrScan::Complete(end) => end,
                    _ => 0,
                };
                let mut pos = attr_end;
                while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t') {
                    pos += 1;
                }
                if matches!(
                    scan_call_end(bytes, pos, self.allow_bare_ident),
                    CallScan::Complete(_)
                ) {
                    *block.complete.borrow_mut() = true;
                }
            }
            NotistBlockKind::Call => {
                if matches!(
                    scan_call_end(bytes, 0, self.allow_bare_ident),
                    CallScan::Complete(_)
                ) {
                    *block.complete.borrow_mut() = true;
                }
            }
            NotistBlockKind::Import => {
                *block.complete.borrow_mut() = true;
            }
        }
        Some(State::NO_CHILDREN)
    }

    fn can_interrupt_paragraph(&self) -> bool {
        true
    }
}

fn rest_of_line_is_blank(bytes: &[u8], mut pos: usize) -> bool {
    while pos < bytes.len() {
        match bytes[pos] {
            b' ' | b'\t' | b'\r' => pos += 1,
            b'\n' => return true,
            _ => return false,
        }
    }
    true
}

fn make_block(
    arena: &mut Arena,
    kind: NotistBlockKind,
    text: &str,
    start: usize,
    complete: bool,
) -> NodeRef {
    let end = start + text.trim_end_matches(['\r', '\n']).len();
    arena.new_node(KindData::Extension(Box::new(NotistBlock {
        kind,
        text: RefCell::new(text.to_owned()),
        start,
        end: RefCell::new(end),
        complete: RefCell::new(complete),
        line_map: RefCell::new(vec![(0, start, 0)]),
    })))
}

/// Inline Notist attribute annotation (`@{ ... }`, `@Type { ... }`, `@Tag(...)`,
/// `@Wide**...**`) or `#call(...)` / `#(expr)` / `#ident` interpolation.
#[derive(Debug)]
pub(crate) enum NotistInline {
    Attr {
        text: String,
        start: usize,
    },
    Call {
        text: String,
        start: usize,
        end: usize,
    },
}

impl NodeKind for NotistInline {
    fn typ(&self) -> NodeType {
        NodeType::Inline
    }
    fn kind_name(&self) -> &'static str {
        "NotistInline"
    }
}

impl PrettyPrint for NotistInline {
    fn pretty_print(&self, w: &mut dyn fmt::Write, _: &str, _: usize) -> fmt::Result {
        write!(w, "{self:?}")
    }
}

#[derive(Debug, Clone)]
pub(crate) struct NotistInlineParser {
    pub source: Arc<str>,
    pub allow_bare_ident: bool,
}

impl InlineParser for NotistInlineParser {
    fn trigger(&self) -> &[u8] {
        b"@#"
    }

    fn parse(
        &self,
        arena: &mut Arena,
        parent: NodeRef,
        reader: &mut BlockReader,
        _: &mut Context,
    ) -> Option<NodeRef> {
        let (line, segment) = reader.peek_line()?;
        let bytes = line.as_bytes();
        let start = segment.start();

        // Inline attribute annotation:
        // - Always supports `@{ ... }`, `@Type { ... }`, `@Type(...)` (no preceding alnum/`_`,
        //   unless immediately chained after another `NotistInline::Attr`).
        // - Bare `@Wide` / `@mod.Wide` is ONLY recognized when immediately attached to a
        //   non-text inline delimiter (`*`, `~`, `` ` ``, `[`, `$`, `#`) or another inline
        //   annotation `@...`, keeping prose mentions (`contact @Alice`, `contact @Alice (lead)`)
        //   and emails (`foo@bar.com`) safe.
        if bytes.first() == Some(&b'@') && bytes.get(1) != Some(&b'!') {
            let preceded_by_attr = arena[parent].last_child().is_some_and(|last| {
                matches!(
                    arena[last].kind_data(),
                    KindData::Extension(ext) if ext.as_any().downcast_ref::<NotistInline>().is_some_and(|n| matches!(n, NotistInline::Attr { .. }))
                )
            });
            if !preceded_by_attr && start > 0 {
                if let Some(prev_char) = self.source.get(..start).and_then(|s| s.chars().next_back())
                    && (prev_char.is_alphanumeric() || prev_char == '_')
                {
                    return None;
                }
            }
            if let AttrScan::Complete(consumed) = scan_attr_end(bytes, 0, false, false) {
                let raw = line.get(..consumed)?.to_owned();
                reader.advance(consumed);
                return Some(arena.new_node(KindData::Extension(Box::new(
                    NotistInline::Attr { text: raw, start },
                ))));
            }
            if let AttrScan::Complete(consumed) = scan_attr_end(bytes, 0, false, true)
                && inline_bare_unit_followed_by_target(bytes, consumed)
            {
                let raw = line.get(..consumed)?.to_owned();
                reader.advance(consumed);
                return Some(arena.new_node(KindData::Extension(Box::new(
                    NotistInline::Attr { text: raw, start },
                ))));
            }
            return None;
        }

        // Inline `#call(...)` / `#ns.call[...]` / `#(expr)` (or `#ident` in code literals)
        if bytes.first() == Some(&b'#') {
            if !self.allow_bare_ident
                && start > 0
                && self
                    .source
                    .as_bytes()
                    .get(start - 1)
                    .copied()
                    .is_some_and(is_url_or_ident_byte)
            {
                return None;
            }
            if !is_hash_invocation(bytes, 0, self.allow_bare_ident) {
                return None;
            }
            let CallScan::Complete(end_rel) = scan_call_end(bytes, 0, self.allow_bare_ident) else {
                return None;
            };
            let raw = line.get(..end_rel)?.to_owned();
            reader.advance(end_rel);
            return Some(arena.new_node(KindData::Extension(Box::new(
                NotistInline::Call {
                    text: raw,
                    start,
                    end: start + end_rel,
                },
            ))));
        }

        None
    }
}

fn inline_bare_unit_followed_by_target(bytes: &[u8], pos: usize) -> bool {
    let mut cur = pos;
    while cur < bytes.len() {
        match bytes[cur] {
            b'*' | b'~' | b'`' | b'[' | b'$' | b'#' => return true,
            b'@' => {
                if let AttrScan::Complete(next) = scan_attr_end(bytes, cur, false, false) {
                    return next > cur;
                }
                if let AttrScan::Complete(next) = scan_attr_end(bytes, cur, false, true)
                    && next > cur
                {
                    cur = next;
                    continue;
                }
                return false;
            }
            _ => return false,
        }
    }
    false
}

pub(crate) enum AttrScan {
    Complete(usize),
    Incomplete,
    Invalid,
}

/// Scan an `@...` or `@!...` annotation starting at `at_pos`:
/// - `@{ ... }` / `@!{ ... }`
/// - `@Path { ... }` / `@!Path { ... }` (optional horizontal space before `{`)
/// - `@Path(...)` / `@!Path(...)` (immediately adjacent `(`)
/// - `@Path` / `@!Path` when `allow_bare_unit` is `true`
pub(crate) fn scan_attr_end(
    bytes: &[u8],
    at_pos: usize,
    is_doc: bool,
    allow_bare_unit: bool,
) -> AttrScan {
    let len = bytes.len();
    if bytes.get(at_pos) != Some(&b'@') {
        return AttrScan::Invalid;
    }
    let mut i = if is_doc {
        if bytes.get(at_pos + 1) != Some(&b'!') {
            return AttrScan::Invalid;
        }
        at_pos + 2
    } else {
        if bytes.get(at_pos + 1) == Some(&b'!') {
            return AttrScan::Invalid;
        }
        at_pos + 1
    };
    if i >= len {
        return AttrScan::Invalid;
    }

    // Sugar `@{ ... }` / `@!{ ... }`
    if bytes[i] == b'{' {
        return match find_balanced_delim(bytes, i, b'{', b'}') {
            Some(close) => AttrScan::Complete(close + 1),
            None => AttrScan::Incomplete,
        };
    }

    // Path: `Ident ('.' Ident)*`
    if !(bytes[i].is_ascii_alphabetic() || bytes[i] == b'_') {
        return AttrScan::Invalid;
    }
    i += 1;
    while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
        i += 1;
    }
    while i < len && bytes[i] == b'.' {
        let next = i + 1;
        if next >= len || !(bytes[next].is_ascii_alphabetic() || bytes[next] == b'_') {
            break;
        }
        i = next + 1;
        while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
            i += 1;
        }
    }
    let path_end = i;

    // Immediately adjacent tuple struct constructor `@Tag(...)`
    if bytes.get(path_end) == Some(&b'(') {
        return match find_balanced_delim(bytes, path_end, b'(', b')') {
            Some(close) => AttrScan::Complete(close + 1),
            None => AttrScan::Incomplete,
        };
    }

    // Optional horizontal spaces before named struct / Data literal `@Agent { ... }`
    let mut ws = path_end;
    while ws < len && matches!(bytes[ws], b' ' | b'\t') {
        ws += 1;
    }
    if bytes.get(ws) == Some(&b'{') {
        return match find_balanced_delim(bytes, ws, b'{', b'}') {
            Some(close) => AttrScan::Complete(close + 1),
            None => AttrScan::Incomplete,
        };
    }

    if allow_bare_unit {
        AttrScan::Complete(path_end)
    } else {
        AttrScan::Invalid
    }
}

pub(crate) fn is_url_or_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(b, b'/' | b'_' | b'-' | b'.' | b':' | b'?' | b'&' | b'=')
}

/// Determine whether `#...` at `hash_pos` begins a Notist interpolation/invocation.
pub(crate) fn is_hash_invocation(bytes: &[u8], hash_pos: usize, allow_bare_ident: bool) -> bool {
    let len = bytes.len();
    let mut j = hash_pos + 1;
    if j >= len {
        return false;
    }
    if matches!(bytes[j], b'(' | b'[') {
        return true;
    }
    if !(bytes[j].is_ascii_alphabetic() || bytes[j] == b'_') {
        return false;
    }
    if allow_bare_ident {
        return true;
    }
    while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
        j += 1;
    }
    while j < len && bytes[j] == b'.' {
        j += 1;
        if j >= len || !(bytes[j].is_ascii_alphabetic() || bytes[j] == b'_') {
            return false;
        }
        while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
            j += 1;
        }
    }
    if j < len && bytes[j] == b'<'
        && let Some(close) = find_balanced_delim(bytes, j, b'<', b'>')
    {
        j = close + 1;
    }
    j < len && matches!(bytes[j], b'(' | b'[')
}

pub(crate) enum CallScan {
    Complete(usize),
    Incomplete,
    Invalid,
}

/// Scan a `#(expr)` or `#ident(.ident)*` postfix chain (including chained `(...)`,
/// `[...]`, `<...>`, `.0`, and `.method(...)`) to determine whether delimiters are complete.
pub(crate) fn scan_call_end(bytes: &[u8], hash_pos: usize, allow_bare_ident: bool) -> CallScan {
    let len = bytes.len();
    let mut i = hash_pos + 1;
    if i >= len {
        return CallScan::Invalid;
    }
    if bytes[i] == b'(' {
        return match find_balanced_delim(bytes, i, b'(', b')') {
            Some(close) => CallScan::Complete(close + 1),
            None => CallScan::Incomplete,
        };
    }
    let mut had_call = allow_bare_ident;
    if bytes[i] == b'[' {
        match find_balanced_delim(bytes, i, b'[', b']') {
            Some(close) => {
                i = close + 1;
                had_call = true;
            }
            None => return CallScan::Incomplete,
        }
    } else {
        if !(bytes[i].is_ascii_alphabetic() || bytes[i] == b'_') {
            return CallScan::Invalid;
        }
        while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
            i += 1;
        }
    }
    loop {
        if i < len && bytes[i] == b'.' {
            let next = i + 1;
            if next < len && (bytes[next].is_ascii_alphabetic() || bytes[next] == b'_') {
                i = next + 1;
                while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                continue;
            }
            if next < len && bytes[next].is_ascii_digit() {
                i = next + 1;
                while i < len && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                continue;
            }
            break;
        }
        if i < len && bytes[i] == b'<' {
            if let Some(close) = find_balanced_delim(bytes, i, b'<', b'>')
                && bytes.get(close + 1).is_some_and(|b| matches!(b, b'(' | b'['))
            {
                i = close + 1;
                continue;
            }
            break;
        }
        if i < len && bytes[i] == b'(' {
            had_call = true;
            match find_balanced_delim(bytes, i, b'(', b')') {
                Some(close) => i = close + 1,
                None => return CallScan::Incomplete,
            }
            continue;
        }
        if i < len && bytes[i] == b'[' {
            had_call = true;
            match find_balanced_delim(bytes, i, b'[', b']') {
                Some(close) => i = close + 1,
                None => return CallScan::Incomplete,
            }
            continue;
        }
        break;
    }
    if had_call {
        CallScan::Complete(i)
    } else {
        CallScan::Invalid
    }
}

pub(crate) fn find_balanced_delim(bytes: &[u8], start: usize, open: u8, close: u8) -> Option<usize> {
    if bytes.get(start) != Some(&open) {
        return None;
    }
    let mut i = start + 1;
    let mut depth = 1usize;
    let mut in_string = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'\\' if open == b'[' && i + 1 < bytes.len() => {
                i += 2;
            }
            b'"' if open == b'(' || open == b'{' => {
                in_string = true;
                i += 1;
            }
            b if b == open => {
                depth += 1;
                i += 1;
            }
            b if b == close => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}
