use std::cell::RefCell;
use std::fmt;
use std::sync::Arc;

use rushdown::ast::{Arena, KindData, NodeKind, NodeRef, NodeType, PrettyPrint};
use rushdown::parser::{BlockParser, Context, InlineParser, State};
use rushdown::text::{BasicReader, BlockReader, Reader};

/// Find the first unescaped `%%` starting at or after `from`.
///
/// A `%%` preceded by an odd number of backslashes (`\%%`, `\\\%%`) is treated
/// as escaped and skipped; an even number (`\\%%`) is unescaped and matches.
pub(crate) fn find_unescaped_double_percent(bytes: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    while i + 1 < bytes.len() {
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

fn has_blank_line(text: &str) -> bool {
    let mut saw_newline = false;
    let mut line_blank = true;
    for b in text.bytes() {
        match b {
            b'\n' => {
                if saw_newline && line_blank {
                    return true;
                }
                saw_newline = true;
                line_blank = true;
            }
            b' ' | b'\t' | b'\r' => {}
            _ => line_blank = false,
        }
    }
    false
}

/// Block-level Obsidian-style `%% ... %%` comment (single-line or multi-line).
#[derive(Debug)]
pub(crate) struct CommentBlock {
    /// Byte offset of the opening `%%` in source.
    pub start: usize,
    /// Byte offset immediately after the closing `%%` (or end of last consumed line if unclosed).
    pub end: RefCell<usize>,
    /// Whether a matching closing `%%` was found.
    pub closed: RefCell<bool>,
}

impl NodeKind for CommentBlock {
    fn typ(&self) -> NodeType {
        NodeType::LeafBlock
    }

    fn kind_name(&self) -> &'static str {
        "CommentBlock"
    }
}

impl PrettyPrint for CommentBlock {
    fn pretty_print(&self, w: &mut dyn fmt::Write, _: &str, _: usize) -> fmt::Result {
        write!(
            w,
            "CommentBlock({}..{}, closed={})",
            self.start,
            *self.end.borrow(),
            *self.closed.borrow()
        )
    }
}

fn make_comment_block(arena: &mut Arena, start: usize, end: usize, closed: bool) -> NodeRef {
    let node = arena.new_node(KindData::Extension(Box::new(CommentBlock {
        start,
        end: RefCell::new(end),
        closed: RefCell::new(closed),
    })));
    arena[node].set_pos(start);
    node
}

#[derive(Debug, Clone)]
pub(crate) struct CommentBlockParser {
    pub source: Arc<str>,
}

impl BlockParser for CommentBlockParser {
    fn trigger(&self) -> &[u8] {
        b"%"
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
        let raw = &line[offset..];
        if !raw.starts_with("%%") {
            return None;
        }
        let trimmed = raw.trim_end_matches(['\r', '\n']);
        let start = segment.start() + offset.saturating_sub(segment.padding());

        // 1. Single-line `%% ... %%` on this line:
        if let Some(close_rel) = find_unescaped_double_percent(trimmed.as_bytes(), 2) {
            if trimmed[close_rel + 2..].trim().is_empty() {
                let end = start + close_rel + 2;
                reader.advance_to_eol();
                return Some((
                    make_comment_block(arena, start, end, true),
                    State::NO_CHILDREN,
                ));
            }
            // Trailing non-whitespace content on the same line (e.g. `%% note %% visible`
            // or `%% a %% %% b %%`): yield to Paragraph + CommentInlineParser.
            return None;
        }

        // 2. Multi-line `%% ...` (no closing `%%` on the opening line):
        // If the closing `%%` is within the same paragraph (no blank line before it)
        // and has trailing non-whitespace content on the closing line, yield to
        // Paragraph + CommentInlineParser so the trailing text is preserved.
        let rest_src = self.source.get(start + 2..).unwrap_or("");
        if let Some(rel_close) = find_unescaped_double_percent(rest_src.as_bytes(), 0) {
            let between = &rest_src[..rel_close];
            let after_close = &rest_src[rel_close + 2..];
            let trailing_on_close_line = after_close
                .split('\n')
                .next()
                .unwrap_or("")
                .trim_end_matches('\r');
            if !trailing_on_close_line.trim().is_empty() && !has_blank_line(between) {
                return None;
            }
        }

        let end = start + trimmed.len();
        reader.advance_to_eol();
        Some((
            make_comment_block(arena, start, end, false),
            State::NO_CHILDREN,
        ))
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
        let comment = data.as_any().downcast_ref::<CommentBlock>()?;
        if *comment.closed.borrow() {
            return None;
        }
        let (line, segment) = reader.peek_line()?;
        let stripped = line.trim_end_matches(['\r', '\n']);
        let pad = segment.padding();

        if let Some(close_rel) = find_unescaped_double_percent(stripped.as_bytes(), 0) {
            let close_end = segment.start() + (close_rel + 2).saturating_sub(pad);
            *comment.end.borrow_mut() = close_end;
            *comment.closed.borrow_mut() = true;
            reader.advance_to_eol();
            return Some(State::NO_CHILDREN);
        }

        let line_end = segment.start() + stripped.len().saturating_sub(pad);
        *comment.end.borrow_mut() = line_end;
        reader.advance_to_eol();
        Some(State::NO_CHILDREN)
    }

    fn can_interrupt_paragraph(&self) -> bool {
        true
    }
}

/// Inline Obsidian-style `%% ... %%` comment.
#[derive(Debug)]
pub(crate) struct CommentInline {
    pub start: usize,
    pub end: usize,
}

impl NodeKind for CommentInline {
    fn typ(&self) -> NodeType {
        NodeType::Inline
    }

    fn kind_name(&self) -> &'static str {
        "CommentInline"
    }
}

impl PrettyPrint for CommentInline {
    fn pretty_print(&self, w: &mut dyn fmt::Write, _: &str, _: usize) -> fmt::Result {
        write!(w, "CommentInline({}..{})", self.start, self.end)
    }
}

#[derive(Debug)]
pub(crate) struct CommentInlineParser;

impl InlineParser for CommentInlineParser {
    fn trigger(&self) -> &[u8] {
        b"%"
    }

    fn parse(
        &self,
        arena: &mut Arena,
        _: NodeRef,
        reader: &mut BlockReader,
        _: &mut Context,
    ) -> Option<NodeRef> {
        let (first_line, first_seg) = reader.peek_line()?;
        if !first_line.starts_with("%%") {
            return None;
        }
        let start = first_seg.start();
        reader.advance(2);

        while let Some((line, segment)) = reader.peek_line() {
            if let Some(close_rel) = find_unescaped_double_percent(line.as_bytes(), 0) {
                let end = segment.start() + (close_rel + 2).saturating_sub(segment.padding());
                reader.advance(close_rel + 2);
                let node = arena.new_node(KindData::Extension(Box::new(CommentInline {
                    start,
                    end,
                })));
                arena[node].set_pos(start);
                return Some(node);
            }
            reader.advance_line();
        }
        None
    }
}
