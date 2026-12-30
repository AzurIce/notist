//! Exact source-span and syntax-delimiter extractor over `rushdown`'s Arena AST
//! for [`crate::editor::EditorFrontend`].
//!
//! Uses `rushdown`'s retained `Block::source()`, `CodeBlock::value()`,
//! `Text::index()`, `Node::pos()`, `Link::link_kind()`, `ListItem::task()`, and
//! Notist's own extension nodes (`NotistBlock`, `NotistInline`, `MathBlock`,
//! `MathInline`, `WikiLink`) to recover exact delimiter marker spans without
//! introducing a second Markdown parser.

use std::sync::Arc;

use rushdown::ast::{
    Arena, CodeBlockKind, HeadingKind, HtmlBlock, HtmlBlockKind, KindData, LinkKind,
    LinkReferenceKind, Node, NodeRef, Task, TypeData,
};
use rushdown::text::{Lines, MultilineValue};

use crate::ast::Span;
use crate::editor::{
    EditorDecor, EditorDecorKind, EditorDocument, TaskCheckbox, WidgetSlot, WidgetSlotKind,
};
use crate::markdown::comment::{CommentBlock, CommentInline};
use crate::markdown::math::{MathBlock, MathInline};
use crate::markdown::notist_ext::{
    AttrScan, NotistBlock, NotistBlockKind, NotistInline, scan_attr_end,
};
use crate::markdown::wikilink::WikiLink;
use crate::markdown::{decode_md_text, parse_with_rushdown};

/// Parse a Markdown + Notist document into an [`EditorDocument`] with exact
/// UTF-8 byte spans and delimiter marker ranges.
pub fn parse_markdown_editor_decor(source: &str) -> EditorDocument<Span> {
    let source_arc: Arc<str> = Arc::from(source);
    let (arena, root) = parse_with_rushdown(source_arc, false, true, false);
    let mut extractor = EditorExtractor {
        src: source,
        arena: &arena,
        decors: Vec::new(),
        widget_slots: Vec::new(),
        same_line_cursor: None,
    };
    extractor.visit_blocks(root);
    extractor
        .decors
        .sort_by_key(|d| (d.span.start, d.span.end));
    EditorDocument {
        decors: extractor.decors,
        widget_slots: extractor.widget_slots,
    }
}

struct EditorExtractor<'a> {
    src: &'a str,
    arena: &'a Arena,
    decors: Vec<EditorDecor<Span>>,
    widget_slots: Vec<WidgetSlot<Span>>,
    /// `(line_start, min_byte_offset)` when a nested block starts on the same
    /// line as its container marker (e.g. `- - item` or `> # heading`).
    same_line_cursor: Option<(usize, usize)>,
}

impl<'a> EditorExtractor<'a> {
    fn node(&self, node: NodeRef) -> &'a Node {
        self.arena.get(node).expect("valid rushdown node ref")
    }

    fn push_widget_slot(&mut self, kind: WidgetSlotKind, span: Span, is_block: bool) {
        let slot_id = self.widget_slots.len() as u32;
        self.widget_slots.push(WidgetSlot {
            id: slot_id,
            kind,
            span,
            is_block,
        });
        self.decors.push(EditorDecor {
            kind: EditorDecorKind::WidgetSlot {
                slot_id,
                slot_kind: kind,
                is_block,
            },
            span,
            markers: Vec::new(),
            content: None,
        });
    }

    /// Visit child blocks of `parent`, returning the combined exact span across
    /// all visited children (if any).
    fn visit_blocks(&mut self, parent: NodeRef) -> Option<Span> {
        let mut combined: Option<Span> = None;
        let mut child = self.node(parent).first_child();
        while let Some(c) = child {
            let next = self.node(c).next_sibling();
            if let Some(s) = self.visit_block(c) {
                combined = Some(match combined {
                    Some(prev) => prev.merge(s),
                    None => s,
                });
            }
            child = next;
        }
        combined
    }

    fn visit_block(&mut self, node_ref: NodeRef) -> Option<Span> {
        let node = self.node(node_ref);
        match node.kind_data() {
            KindData::Extension(data) => {
                if let Some(nb) = data.as_any().downcast_ref::<NotistBlock>() {
                    let start = nb.start.min(self.src.len());
                    let end = (*nb.end.borrow()).min(self.src.len()).max(start);
                    let span = mk_span(start, end);
                    match nb.kind {
                        NotistBlockKind::DocAttr => {
                            self.decors.push(EditorDecor {
                                kind: EditorDecorKind::NotistAttr { is_doc: true },
                                span,
                                markers: vec![span],
                                content: None,
                            });
                        }
                        NotistBlockKind::BlockAttr => {
                            self.decors.push(EditorDecor {
                                kind: EditorDecorKind::NotistAttr { is_doc: false },
                                span,
                                markers: vec![span],
                                content: None,
                            });
                        }
                        NotistBlockKind::Import => {
                            self.decors.push(EditorDecor {
                                kind: EditorDecorKind::NotistImport,
                                span,
                                markers: vec![span],
                                content: None,
                            });
                        }
                        NotistBlockKind::Call => {
                            self.push_widget_slot(WidgetSlotKind::NotistBlockExpr, span, true);
                        }
                        NotistBlockKind::AttributedCall => {
                            if let Some(raw) = self.src.get(start..end) {
                                let bytes = raw.as_bytes();
                                if let AttrScan::Complete(attr_end) =
                                    scan_attr_end(bytes, 0, false, true)
                                {
                                    let attr_span = mk_span(start, start + attr_end);
                                    self.decors.push(EditorDecor {
                                        kind: EditorDecorKind::NotistAttr { is_doc: false },
                                        span: attr_span,
                                        markers: vec![attr_span],
                                        content: None,
                                    });
                                    let mut pos = attr_end;
                                    while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t') {
                                        pos += 1;
                                    }
                                    if pos < bytes.len() {
                                        let call_span = mk_span(start + pos, end);
                                        self.push_widget_slot(
                                            WidgetSlotKind::NotistBlockExpr,
                                            call_span,
                                            true,
                                        );
                                    }
                                } else {
                                    self.push_widget_slot(
                                        WidgetSlotKind::NotistBlockExpr,
                                        span,
                                        true,
                                    );
                                }
                            } else {
                                self.push_widget_slot(WidgetSlotKind::NotistBlockExpr, span, true);
                            }
                        }
                    }
                    return Some(span);
                }
                if let Some(mb) = data.as_any().downcast_ref::<MathBlock>() {
                    let start = mb.start.min(self.src.len());
                    let end = (*mb.end.borrow()).min(self.src.len()).max(start);
                    let span = mk_span(start, end);
                    self.push_widget_slot(WidgetSlotKind::MathBlock, span, true);
                    return Some(span);
                }
                if let Some(cb) = data.as_any().downcast_ref::<CommentBlock>() {
                    let start = cb.start.min(self.src.len());
                    let end = (*cb.end.borrow()).min(self.src.len()).max(start);
                    let closed = *cb.closed.borrow();
                    let span = mk_span(start, end);
                    let open_end = (start + 2).min(end);
                    let open = mk_span(start, open_end);
                    let (markers, content) = if closed && end >= start + 4 {
                        let close_start = end - 2;
                        let close = mk_span(close_start, end);
                        let content =
                            (close_start > open_end).then(|| mk_span(open_end, close_start));
                        (vec![open, close], content)
                    } else {
                        let content = (end > open_end).then(|| mk_span(open_end, end));
                        (vec![open], content)
                    };
                    self.decors.push(EditorDecor {
                        kind: EditorDecorKind::Comment { is_block: true },
                        span,
                        markers,
                        content,
                    });
                    return Some(span);
                }
                None
            }
            KindData::Heading(h) => {
                let pos_hint = node.pos().unwrap_or(0).min(self.src.len());
                let level = h.level();
                let (span, markers, content) = match h.heading_kind() {
                    HeadingKind::Atx => {
                        let start = self.resolve_block_token_start(pos_hint);
                        self.extract_atx_heading(start, level)
                    }
                    HeadingKind::Setext => self.extract_setext_heading(node, pos_hint),
                    _ => {
                        let start = self.resolve_block_token_start(pos_hint);
                        self.extract_atx_heading(start, level)
                    }
                };
                self.decors.push(EditorDecor {
                    kind: EditorDecorKind::Heading { level },
                    span,
                    markers,
                    content,
                });
                self.visit_inlines(node_ref);
                Some(span)
            }
            KindData::Paragraph(_) => {
                // Single block-flanked `$ ... $` paragraph becomes a MathBlock widget.
                if let Some(first) = node.first_child()
                    && self.node(first).next_sibling().is_none()
                    && let KindData::Extension(data) = self.node(first).kind_data()
                    && let Some(m) = data.as_any().downcast_ref::<MathInline>()
                    && m.block
                {
                    let span = mk_span(m.start.min(self.src.len()), m.end.min(self.src.len()));
                    self.push_widget_slot(WidgetSlotKind::MathBlock, span, true);
                    return Some(span);
                }
                let inline_span = self.visit_inlines(node_ref);
                block_source_span(self.src, node).or(inline_span)
            }
            KindData::ThematicBreak(_) => {
                let pos_hint = node.pos().unwrap_or(0).min(self.src.len());
                let start = self.resolve_block_token_start(pos_hint);
                let end = line_end_no_eol(self.src, start);
                let span = mk_span(start, end);
                self.decors.push(EditorDecor {
                    kind: EditorDecorKind::Divider,
                    span,
                    markers: vec![span],
                    content: None,
                });
                Some(span)
            }
            KindData::CodeBlock(cb) => {
                let pos_hint = node.pos().unwrap_or(0).min(self.src.len());
                let start = if cb.code_block_kind() == CodeBlockKind::Fenced {
                    self.resolve_block_token_start(pos_hint)
                } else {
                    pos_hint
                };
                let lang: Arc<str> = Arc::from(cb.info_str(self.src).unwrap_or("").trim());
                let (span, open_fence, close_fence, info_span) =
                    self.extract_code_block(cb, start);
                let mut markers = Vec::new();
                if open_fence.end > open_fence.start {
                    markers.push(open_fence);
                }
                if let Some(cf) = close_fence {
                    markers.push(cf);
                }
                self.decors.push(EditorDecor {
                    kind: EditorDecorKind::CodeBlock {
                        lang,
                        open_fence,
                        close_fence,
                        info_span,
                    },
                    span,
                    markers,
                    content: None,
                });
                Some(span)
            }
            KindData::Blockquote(_) => {
                let start_hint = node.pos().unwrap_or(0).min(self.src.len());
                let inner = self.visit_blocks(node_ref);
                let start = inner
                    .map(|s| (s.start as usize).min(start_hint))
                    .unwrap_or(start_hint);
                let end = inner
                    .map(|s| s.end as usize)
                    .unwrap_or_else(|| line_end_no_eol(self.src, start));
                let span = mk_span(start, end.max(start));
                let line_markers = collect_blockquote_markers(self.src, start, end.max(start));
                self.decors.push(EditorDecor {
                    kind: EditorDecorKind::Quote {
                        line_markers: line_markers.clone(),
                    },
                    span,
                    markers: line_markers,
                    content: None,
                });
                Some(span)
            }
            KindData::List(list) => {
                let ordered = list.is_ordered();
                let list_marker_byte = list.marker();
                let mut list_span: Option<Span> = None;
                let mut item_ref = node.first_child();
                while let Some(it) = item_ref {
                    let next_it = self.node(it).next_sibling();
                    if let Some(s) = self.visit_list_item(it, ordered, list_marker_byte) {
                        list_span = Some(match list_span {
                            Some(prev) => prev.merge(s),
                            None => s,
                        });
                    }
                    item_ref = next_it;
                }
                list_span
            }
            KindData::Table(_) => {
                let pos_hint = node.pos().unwrap_or(0).min(self.src.len());
                let start = self.resolve_block_token_start(pos_hint);
                let end = self.table_end(node_ref, start);
                let span = mk_span(start, end.max(start));
                self.push_widget_slot(WidgetSlotKind::Table, span, true);
                Some(span)
            }
            KindData::HtmlBlock(hb) => self.visit_html_block(hb, node),
            KindData::LinkReferenceDefinition(_) => block_source_span(self.src, node),
            _ => self.visit_blocks(node_ref),
        }
    }

    /// Recover the true start of a block-opening token on the line of `pos_hint`.
    ///
    /// `rushdown` computes `block_pos.start() + pc.block_offset()` without
    /// subtracting virtual tab padding (`segment.padding()`), so blocks nested
    /// inside a tab-indented list item can have `pos()` overshoot by 1..3 bytes.
    /// Re-scanning from the line start (or `same_line_cursor` for same-line
    /// nested constructs like `- - item`) recovers the exact token position.
    fn resolve_block_token_start(&self, pos_hint: usize) -> usize {
        let bytes = self.src.as_bytes();
        let line_start = line_start_of(self.src, pos_hint);
        let line_end = line_end_no_eol(self.src, line_start);
        let mut i = match self.same_line_cursor {
            Some((ls, min_col)) if ls == line_start => min_col.min(line_end),
            _ => line_start,
        };
        loop {
            while i < line_end && matches!(bytes[i], b' ' | b'\t') {
                i += 1;
            }
            if i < line_end && bytes[i] == b'>' {
                i += 1;
                if i < line_end && bytes[i] == b' ' {
                    i += 1;
                }
                continue;
            }
            break;
        }
        i
    }

    fn visit_list_item(
        &mut self,
        item_ref: NodeRef,
        ordered: bool,
        list_marker_byte: u8,
    ) -> Option<Span> {
        let item_node = self.node(item_ref);
        let pos_hint = item_node.pos().unwrap_or(0).min(self.src.len());
        let line_start = line_start_of(self.src, pos_hint);
        let start = self.resolve_block_token_start(pos_hint);
        let line_end = line_end_no_eol(self.src, start);
        let task = match item_node.kind_data() {
            KindData::ListItem(li) => li.task(),
            _ => None,
        };

        let (marker, after_marker) =
            extract_list_marker(self.src, start, line_end, ordered, list_marker_byte);
        let checkbox = task.and_then(|t| {
            extract_task_checkbox(self.src, after_marker, line_end, matches!(t, Task::Completed))
        });

        let prev_cursor = self.same_line_cursor;
        self.same_line_cursor = Some((line_start, after_marker));
        let inner = self.visit_blocks(item_ref);
        self.same_line_cursor = prev_cursor;

        let end = inner
            .map(|s| s.end as usize)
            .unwrap_or(line_end)
            .max(after_marker);
        let span = mk_span(start, end);

        let mut markers = Vec::new();
        if marker.end > marker.start {
            markers.push(marker);
        }
        self.decors.push(EditorDecor {
            kind: EditorDecorKind::ListItem {
                ordered,
                marker,
                checkbox,
            },
            span,
            markers,
            content: inner,
        });
        Some(span)
    }

    fn visit_inlines(&mut self, parent: NodeRef) -> Option<Span> {
        let mut combined: Option<Span> = None;
        let mut child = self.node(parent).first_child();
        while let Some(c) = child {
            let next = self.node(c).next_sibling();
            if let Some(s) = self.visit_inline(c) {
                combined = Some(match combined {
                    Some(prev) => prev.merge(s),
                    None => s,
                });
            }
            child = next;
        }
        combined
    }

    fn visit_inline(&mut self, node_ref: NodeRef) -> Option<Span> {
        let node = self.node(node_ref);
        match node.kind_data() {
            KindData::Text(t) => t
                .index()
                .map(|idx| mk_span(idx.start().min(self.src.len()), idx.stop().min(self.src.len()))),
            KindData::CodeSpan(_) => {
                let start = node.pos()?.min(self.src.len());
                let (span, open, close, content) = extract_code_span(self.src, start)?;
                self.decors.push(EditorDecor {
                    kind: EditorDecorKind::InlineCode,
                    span,
                    markers: vec![open, close],
                    content: Some(content),
                });
                Some(span)
            }
            KindData::Emphasis(_) => {
                let inner = self.visit_inlines(node_ref)?;
                let (span, open, close) = expand_symmetric_delim(self.src, inner, 1, b"*_")?;
                self.decors.push(EditorDecor {
                    kind: EditorDecorKind::Emph,
                    span,
                    markers: vec![open, close],
                    content: Some(inner),
                });
                Some(span)
            }
            KindData::Strong(_) => {
                let inner = self.visit_inlines(node_ref)?;
                let (span, open, close) = expand_symmetric_delim(self.src, inner, 2, b"*_")?;
                self.decors.push(EditorDecor {
                    kind: EditorDecorKind::Strong,
                    span,
                    markers: vec![open, close],
                    content: Some(inner),
                });
                Some(span)
            }
            KindData::Strikethrough(_) => {
                let inner = self.visit_inlines(node_ref)?;
                let (span, open, close) = expand_symmetric_delim(self.src, inner, 2, b"~")
                    .or_else(|| expand_symmetric_delim(self.src, inner, 1, b"~"))?;
                self.decors.push(EditorDecor {
                    kind: EditorDecorKind::Strike,
                    span,
                    markers: vec![open, close],
                    content: Some(inner),
                });
                Some(span)
            }
            KindData::Link(link) => {
                let start = node.pos()?.min(self.src.len());
                let inner = self.visit_inlines(node_ref);
                let target: Arc<str> =
                    Arc::from(decode_md_text(link.destination().str(self.src)));
                let (span, markers, content) =
                    extract_link_spans(self.src, start, inner, link.link_kind(), false)?;
                self.decors.push(EditorDecor {
                    kind: EditorDecorKind::Link {
                        target,
                        wiki: false,
                    },
                    span,
                    markers,
                    content: Some(content),
                });
                Some(span)
            }
            KindData::Image(img) => {
                let start = node.pos()?.min(self.src.len());
                let inner = self.visit_inlines(node_ref);
                let (span, _, _) =
                    extract_link_spans(self.src, start, inner, img.link_kind(), true)?;
                self.push_widget_slot(WidgetSlotKind::Image, span, false);
                Some(span)
            }
            KindData::Extension(data) => {
                if let Some(wl) = data.as_any().downcast_ref::<WikiLink>() {
                    let start = wl.start.min(self.src.len());
                    let end = wl.end.min(self.src.len()).max(start);
                    let span = mk_span(start, end);
                    let (markers, content) = extract_wikilink_markers(self.src, start, end);
                    self.decors.push(EditorDecor {
                        kind: EditorDecorKind::Link {
                            target: Arc::from(wl.target.as_str()),
                            wiki: true,
                        },
                        span,
                        markers,
                        content: Some(content),
                    });
                    return Some(span);
                }
                if let Some(m) = data.as_any().downcast_ref::<MathInline>() {
                    let span = mk_span(m.start.min(self.src.len()), m.end.min(self.src.len()));
                    self.push_widget_slot(WidgetSlotKind::MathInline, span, false);
                    return Some(span);
                }
                if let Some(ni) = data.as_any().downcast_ref::<NotistInline>() {
                    match ni {
                        NotistInline::Attr { text, start } => {
                            let s = (*start).min(self.src.len());
                            let e = (s + text.len()).min(self.src.len());
                            let span = mk_span(s, e);
                            self.decors.push(EditorDecor {
                                kind: EditorDecorKind::NotistAttr { is_doc: false },
                                span,
                                markers: vec![span],
                                content: None,
                            });
                            return Some(span);
                        }
                        NotistInline::Call { start, end, .. } => {
                            let s = (*start).min(self.src.len());
                            let e = (*end).min(self.src.len()).max(s);
                            let span = mk_span(s, e);
                            self.push_widget_slot(WidgetSlotKind::NotistInlineExpr, span, false);
                            return Some(span);
                        }
                    }
                }
                if let Some(ci) = data.as_any().downcast_ref::<CommentInline>() {
                    let start = ci.start.min(self.src.len());
                    let end = ci.end.min(self.src.len()).max(start);
                    let span = mk_span(start, end);
                    let open_end = (start + 2).min(end);
                    let open = mk_span(start, open_end);
                    let (markers, content) = if end >= start + 4 {
                        let close_start = end - 2;
                        let close = mk_span(close_start, end);
                        let content =
                            (close_start > open_end).then(|| mk_span(open_end, close_start));
                        (vec![open, close], content)
                    } else {
                        (vec![open], None)
                    };
                    self.decors.push(EditorDecor {
                        kind: EditorDecorKind::Comment { is_block: false },
                        span,
                        markers,
                        content,
                    });
                    return Some(span);
                }
                None
            }
            KindData::RawHtml(rh) => {
                let span = match rh.value() {
                    MultilineValue::Indices(indices) if !indices.is_empty() => {
                        let s = indices.first().unwrap().start().min(self.src.len());
                        let e = indices.last().unwrap().stop().min(self.src.len()).max(s);
                        Some(mk_span(s, e))
                    }
                    _ => node.pos().map(|p| {
                        let s = self.src.floor_char_boundary(p.min(self.src.len()));
                        let e = self.src[s..]
                            .find('>')
                            .map(|rel| s + rel + 1)
                            .unwrap_or(s);
                        mk_span(s, e)
                    }),
                };
                if let Some(sp) = span {
                    let s = sp.start as usize;
                    let e = sp.end as usize;
                    if e >= s + 7
                        && let Some(raw_html) = self.src.get(s..e)
                        && raw_html.starts_with("<!--")
                        && raw_html.ends_with("-->")
                    {
                        let open = mk_span(s, s + 4);
                        let close = mk_span(e - 3, e);
                        let content = (e - 3 > s + 4).then(|| mk_span(s + 4, e - 3));
                        self.decors.push(EditorDecor {
                            kind: EditorDecorKind::Comment { is_block: false },
                            span: sp,
                            markers: vec![open, close],
                            content,
                        });
                    }
                }
                span
            }
            _ => self.visit_inlines(node_ref),
        }
    }

    fn visit_html_block(&mut self, hb: &HtmlBlock, node: &Node) -> Option<Span> {
        let raw_span = match hb.value() {
            Lines::Segments(segs) if !segs.is_empty() => {
                let first = segs.first().unwrap();
                let last = segs.last().unwrap();
                let start = first.start().min(self.src.len());
                let end = trim_eol_offset(self.src, start, last.stop().min(self.src.len()));
                Some(mk_span(start, end))
            }
            _ => block_source_span(self.src, node),
        };
        if let Some(raw) = raw_span
            && hb.html_block_kind() == HtmlBlockKind::Kind2
        {
            let raw_s = raw.start as usize;
            let raw_e = raw.end as usize;
            let Some(slice) = self.src.get(raw_s..raw_e) else {
                return raw_span;
            };
            let lead_ws = slice.len() - slice.trim_start_matches([' ', '\t']).len();
            let start = raw_s + lead_ws;
            if self
                .src
                .get(start..raw_e)
                .is_some_and(|s| s.starts_with("<!--"))
            {
                let open = mk_span(start, start + 4);
                let (span, markers, content) =
                    if let Some(rel) = self.src.get(start + 4..raw_e).and_then(|s| s.find("-->")) {
                        let close_start = start + 4 + rel;
                        let close_end = close_start + 3;
                        let close = mk_span(close_start, close_end);
                        let content =
                            (close_start > start + 4).then(|| mk_span(start + 4, close_start));
                        (mk_span(start, close_end), vec![open, close], content)
                    } else {
                        let content = (raw_e > start + 4).then(|| mk_span(start + 4, raw_e));
                        (mk_span(start, raw_e), vec![open], content)
                    };
                self.decors.push(EditorDecor {
                    kind: EditorDecorKind::Comment { is_block: true },
                    span,
                    markers,
                    content,
                });
                return Some(span);
            }
        }
        raw_span
    }

    fn extract_atx_heading(&self, start: usize, level: u8) -> (Span, Vec<Span>, Option<Span>) {
        let bytes = self.src.as_bytes();
        let line_end = line_end_no_eol(self.src, start);
        let mut i = start;
        while i < line_end && bytes[i] == b' ' {
            i += 1;
        }
        let hash_start = i;
        let mut hashes = 0u8;
        while i < line_end && bytes[i] == b'#' && hashes < level {
            i += 1;
            hashes += 1;
        }
        if i < line_end && matches!(bytes[i], b' ' | b'\t') {
            i += 1;
        }
        let open_marker = mk_span(hash_start, i);
        let mut markers = vec![open_marker];

        // Optional ATX closing hash sequence (` ##`)
        let mut content_end = line_end;
        let trimmed = self.src[i..line_end].trim_end_matches([' ', '\t']);
        let trimmed_end = i + trimmed.len();
        if trimmed.ends_with('#') {
            let without_hashes = trimmed.trim_end_matches('#');
            if without_hashes.is_empty()
                || without_hashes.ends_with(' ')
                || without_hashes.ends_with('\t')
            {
                let close_start = i + without_hashes.trim_end_matches([' ', '\t']).len();
                if close_start < trimmed_end {
                    markers.push(mk_span(close_start, line_end));
                    content_end = close_start;
                }
            }
        }

        let content = (content_end > open_marker.end as usize)
            .then(|| mk_span(open_marker.end as usize, content_end));
        (mk_span(start, line_end), markers, content)
    }

    fn extract_setext_heading(&self, node: &Node, start: usize) -> (Span, Vec<Span>, Option<Span>) {
        let content_span = block_source_span(self.src, node)
            .unwrap_or_else(|| mk_span(start, line_end_no_eol(self.src, start)));
        let underline_start = next_line_start(self.src, content_span.end as usize);
        if underline_start < self.src.len() {
            let underline_end = line_end_no_eol(self.src, underline_start);
            let underline_span = mk_span(underline_start, underline_end);
            (
                mk_span(start, underline_end),
                vec![underline_span],
                Some(content_span),
            )
        } else {
            (content_span, Vec::new(), Some(content_span))
        }
    }

    fn extract_code_block(
        &self,
        cb: &rushdown::ast::CodeBlock,
        start: usize,
    ) -> (Span, Span, Option<Span>, Option<Span>) {
        let bytes = self.src.as_bytes();
        let last_body_end = match cb.value() {
            Lines::Segments(segs) => segs.last().map(|s| trim_eol_offset(self.src, s.start(), s.stop())),
            _ => None,
        };

        if cb.code_block_kind() != CodeBlockKind::Fenced {
            let end = last_body_end.unwrap_or_else(|| line_end_no_eol(self.src, start));
            return (mk_span(start, end.max(start)), mk_span(start, start), None, None);
        }

        let open_end = line_end_no_eol(self.src, start);
        let open_fence = mk_span(start, open_end);

        // Locate fence char, fence length, and optional info string on opening line.
        let mut i = start;
        while i < open_end && bytes[i] == b' ' {
            i += 1;
        }
        let fence_char = bytes.get(i).copied().unwrap_or(b'`');
        let fence_start = i;
        while i < open_end && bytes[i] == fence_char {
            i += 1;
        }
        let fence_len = (i - fence_start).max(3);
        let info_span = {
            let rest = &self.src[i..open_end];
            let trimmed_start = rest.len() - rest.trim_start().len();
            let trimmed = rest.trim();
            if trimmed.is_empty() {
                None
            } else {
                let s = i + trimmed_start;
                Some(mk_span(s, s + trimmed.len()))
            }
        };

        // Check line immediately after the last code line (or after open_fence if body is empty)
        // for a matching closing fence.
        let after_body = last_body_end.unwrap_or(open_end);
        let close_line_start = next_line_start(self.src, after_body);
        let close_fence = if close_line_start < self.src.len() {
            let close_line_end = line_end_no_eol(self.src, close_line_start);
            let fence_pos = self.resolve_block_token_start(close_line_start);
            let trimmed = &self.src[fence_pos..close_line_end];
            let run = trimmed.bytes().take_while(|&b| b == fence_char).count();
            if run >= fence_len
                && trimmed[run..].bytes().all(|b| matches!(b, b' ' | b'\t'))
            {
                Some(mk_span(fence_pos, close_line_end))
            } else {
                None
            }
        } else {
            None
        };

        let end = close_fence
            .map(|cf| cf.end as usize)
            .unwrap_or(after_body)
            .max(open_end);
        (mk_span(start, end), open_fence, close_fence, info_span)
    }

    fn table_end(&self, table_ref: NodeRef, start: usize) -> usize {
        let mut max_end = line_end_no_eol(self.src, start);
        let mut stack = vec![table_ref];
        while let Some(cur) = stack.pop() {
            let n = self.node(cur);
            if let Some(s) = block_source_span(self.src, n) {
                max_end = max_end.max(s.end as usize);
            }
            if let KindData::Text(t) = n.kind_data()
                && let Some(idx) = t.index()
            {
                max_end = max_end.max(idx.stop());
            }
            let mut c = n.first_child();
            while let Some(ch) = c {
                stack.push(ch);
                c = self.node(ch).next_sibling();
            }
        }
        // Extend to the end of the last table line so trailing `|` is covered.
        line_end_no_eol(self.src, max_end.min(self.src.len()))
    }
}

fn mk_span(start: usize, end: usize) -> Span {
    let s = start as u32;
    let e = end.max(start) as u32;
    Span::new(s, e)
}

fn block_source_span(src: &str, node: &Node) -> Option<Span> {
    let TypeData::Block(b) = node.type_data() else {
        return None;
    };
    let segs = b.source();
    let first = segs.first()?;
    let last = segs.last()?;
    let start = first.start().min(src.len());
    let end = trim_eol_offset(src, start, last.stop().min(src.len()));
    Some(mk_span(start, end))
}

fn trim_eol_offset(src: &str, start: usize, mut end: usize) -> usize {
    let bytes = src.as_bytes();
    while end > start && matches!(bytes.get(end - 1), Some(b'\n' | b'\r')) {
        end -= 1;
    }
    end
}

fn line_start_of(src: &str, pos: usize) -> usize {
    let bytes = src.as_bytes();
    let mut i = pos.min(bytes.len());
    while i > 0 && bytes[i - 1] != b'\n' {
        i -= 1;
    }
    i
}

fn line_end_no_eol(src: &str, pos: usize) -> usize {
    let pos = pos.min(src.len());
    let rel = src[pos..].find('\n').unwrap_or(src.len() - pos);
    trim_eol_offset(src, pos, pos + rel)
}

fn next_line_start(src: &str, pos: usize) -> usize {
    let pos = pos.min(src.len());
    match src[pos..].find('\n') {
        Some(rel) => pos + rel + 1,
        None => src.len(),
    }
}

fn collect_blockquote_markers(src: &str, start: usize, end: usize) -> Vec<Span> {
    let bytes = src.as_bytes();
    let end = end.min(src.len());
    let mut markers = Vec::new();
    let mut line_start = start.min(end);
    // Align to start of the line containing `start`.
    while line_start > 0 && bytes[line_start - 1] != b'\n' {
        line_start -= 1;
    }
    while line_start <= end && line_start < src.len() {
        let line_end = line_end_no_eol(src, line_start);
        let mut i = line_start;
        let mut spaces = 0;
        while i < line_end && bytes[i] == b' ' && spaces < 3 {
            i += 1;
            spaces += 1;
        }
        if i < line_end && bytes[i] == b'>' {
            let m_start = i;
            i += 1;
            if i < line_end && bytes[i] == b' ' {
                i += 1;
            }
            markers.push(mk_span(m_start, i));
        }
        let next = next_line_start(src, line_end);
        if next <= line_start {
            break;
        }
        line_start = next;
    }
    markers
}

fn extract_list_marker(
    src: &str,
    start: usize,
    line_end: usize,
    ordered: bool,
    expected_marker: u8,
) -> (Span, usize) {
    let bytes = src.as_bytes();
    let mut i = start.min(line_end);
    while i < line_end && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
    }
    let m_start = i;
    if ordered {
        while i < line_end && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i < line_end && (bytes[i] == expected_marker || matches!(bytes[i], b'.' | b')')) {
            i += 1;
        }
    } else if i < line_end
        && (bytes[i] == expected_marker || matches!(bytes[i], b'-' | b'*' | b'+'))
    {
        i += 1;
    }
    let m_end = i;
    let mut after = m_end;
    if after < line_end && matches!(bytes[after], b' ' | b'\t') {
        after += 1;
    }
    (mk_span(m_start, m_end), after)
}

fn extract_task_checkbox(
    src: &str,
    from: usize,
    line_end: usize,
    checked: bool,
) -> Option<TaskCheckbox<Span>> {
    let bytes = src.as_bytes();
    let mut i = from.min(line_end);
    while i < line_end && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
    }
    if i + 3 <= line_end
        && bytes[i] == b'['
        && matches!(bytes[i + 1], b' ' | b'x' | b'X')
        && bytes[i + 2] == b']'
    {
        Some(TaskCheckbox {
            span: mk_span(i, i + 3),
            checked,
        })
    } else {
        None
    }
}

fn extract_code_span(src: &str, start: usize) -> Option<(Span, Span, Span, Span)> {
    let bytes = src.as_bytes();
    if start >= bytes.len() || bytes[start] != b'`' {
        return None;
    }
    let mut opener = 0;
    while start + opener < bytes.len() && bytes[start + opener] == b'`' {
        opener += 1;
    }
    let content_start = start + opener;
    let mut i = content_start;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let run_start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            if i - run_start == opener {
                let open = mk_span(start, content_start);
                let close = mk_span(run_start, i);
                let content = mk_span(content_start, run_start);
                return Some((mk_span(start, i), open, close, content));
            }
        } else {
            i += 1;
        }
    }
    None
}

fn expand_symmetric_delim(
    src: &str,
    inner: Span,
    width: usize,
    allowed: &[u8],
) -> Option<(Span, Span, Span)> {
    let bytes = src.as_bytes();
    let inner_start = inner.start as usize;
    let inner_end = inner.end as usize;
    if inner_start < width || inner_end + width > bytes.len() {
        return None;
    }
    let open_start = inner_start - width;
    let close_end = inner_end + width;
    let ch = bytes[open_start];
    if !allowed.contains(&ch) {
        return None;
    }
    if bytes[open_start..inner_start].iter().all(|&b| b == ch)
        && bytes[inner_end..close_end].iter().all(|&b| b == ch)
    {
        let open = mk_span(open_start, inner_start);
        let close = mk_span(inner_end, close_end);
        Some((mk_span(open_start, close_end), open, close))
    } else {
        None
    }
}

fn extract_link_spans(
    src: &str,
    start: usize,
    inner: Option<Span>,
    kind: &LinkKind,
    is_image: bool,
) -> Option<(Span, Vec<Span>, Span)> {
    let bytes = src.as_bytes();
    if start >= bytes.len() {
        return None;
    }

    if let LinkKind::Auto(_) = kind {
        if bytes[start] == b'<' {
            let rel = src[start + 1..].find('>')?;
            let end = start + 1 + rel + 1;
            return Some((
                mk_span(start, end),
                vec![mk_span(start, start + 1), mk_span(end - 1, end)],
                mk_span(start + 1, end - 1),
            ));
        }
        let end = inner.map(|s| s.end as usize).unwrap_or(start);
        return Some((mk_span(start, end), Vec::new(), mk_span(start, end)));
    }

    let open_bracket = if is_image {
        if bytes[start] == b'!' && bytes.get(start + 1) == Some(&b'[') {
            start + 1
        } else {
            return None;
        }
    } else if bytes[start] == b'[' {
        start
    } else {
        return None;
    };

    let label_start = open_bracket + 1;
    let search_from = inner.map(|s| s.end as usize).unwrap_or(label_start);
    let close_bracket = find_unescaped_byte(bytes, search_from, b']')?;

    let end = match kind {
        LinkKind::Inline => {
            if bytes.get(close_bracket + 1) != Some(&b'(') {
                return None;
            }
            scan_inline_link_dest_end(bytes, close_bracket + 1)?
        }
        LinkKind::Reference(r) => match r.link_reference_kind() {
            LinkReferenceKind::Full => {
                if bytes.get(close_bracket + 1) == Some(&b'[') {
                    find_unescaped_byte(bytes, close_bracket + 2, b']').map(|p| p + 1)?
                } else {
                    close_bracket + 1
                }
            }
            LinkReferenceKind::Collapsed => {
                if bytes.get(close_bracket + 1) == Some(&b'[')
                    && bytes.get(close_bracket + 2) == Some(&b']')
                {
                    close_bracket + 3
                } else {
                    close_bracket + 1
                }
            }
            LinkReferenceKind::Shortcut => close_bracket + 1,
            _ => close_bracket + 1,
        },
        _ => close_bracket + 1,
    };

    let open_marker = mk_span(start, label_start);
    let close_marker = mk_span(close_bracket, end);
    let content = mk_span(label_start, close_bracket);
    Some((mk_span(start, end), vec![open_marker, close_marker], content))
}

fn find_unescaped_byte(bytes: &[u8], mut i: usize, target: u8) -> Option<usize> {
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == target {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Scan a CommonMark inline link destination+title `(...)` starting at `open_paren`,
/// returning the byte offset right after the closing `)`.
fn scan_inline_link_dest_end(bytes: &[u8], open_paren: usize) -> Option<usize> {
    if bytes.get(open_paren) != Some(&b'(') {
        return None;
    }
    let mut i = open_paren + 1;
    let mut paren_depth = 0usize;
    let mut in_angle = false;
    let mut quote: Option<u8> = None;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if in_angle {
            if b == b'>' {
                in_angle = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'<' if paren_depth == 0 => in_angle = true,
            b'"' | b'\'' => quote = Some(b),
            b'(' => paren_depth += 1,
            b')' => {
                if paren_depth == 0 {
                    return Some(i + 1);
                }
                paren_depth -= 1;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn extract_wikilink_markers(src: &str, start: usize, end: usize) -> (Vec<Span>, Span) {
    let inner_start = (start + 2).min(end);
    let inner_end = end.saturating_sub(2).max(inner_start);
    let inner = src.get(inner_start..inner_end).unwrap_or("");
    if let Some(pipe_rel) = inner.find('|') {
        let label_start = inner_start + pipe_rel + 1;
        (
            vec![mk_span(start, label_start), mk_span(inner_end, end)],
            mk_span(label_start, inner_end),
        )
    } else {
        (
            vec![mk_span(start, inner_start), mk_span(inner_end, end)],
            mk_span(inner_start, inner_end),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::Utf16OffsetMap;

    fn slice(src: &str, span: Span) -> &str {
        &src[span.start as usize..span.end as usize]
    }

    #[test]
    fn extracts_headings_emphasis_nesting_and_code() {
        let src = "## 标题 **粗体** 和 ***嵌套** 斜体* 与 `` `code` ``\n";
        let doc = parse_markdown_editor_decor(src);

        let heading = doc
            .decors
            .iter()
            .find(|d| matches!(d.kind, EditorDecorKind::Heading { level: 2 }))
            .expect("heading");
        assert_eq!(slice(src, heading.markers[0]), "## ");

        let strongs: Vec<_> = doc
            .decors
            .iter()
            .filter(|d| matches!(d.kind, EditorDecorKind::Strong))
            .collect();
        assert_eq!(strongs.len(), 2);
        assert_eq!(slice(src, strongs[0].span), "**粗体**");
        assert_eq!(slice(src, strongs[0].content.unwrap()), "粗体");
        assert_eq!(slice(src, strongs[1].span), "**嵌套**");
        assert_eq!(slice(src, strongs[1].content.unwrap()), "嵌套");

        let emph = doc
            .decors
            .iter()
            .find(|d| matches!(d.kind, EditorDecorKind::Emph))
            .expect("emph");
        assert_eq!(slice(src, emph.span), "***嵌套** 斜体*");
        assert_eq!(slice(src, emph.markers[0]), "*");
        assert_eq!(slice(src, emph.markers[1]), "*");

        let code = doc
            .decors
            .iter()
            .find(|d| matches!(d.kind, EditorDecorKind::InlineCode))
            .expect("inline code");
        assert_eq!(slice(src, code.span), "`` `code` ``");
        assert_eq!(slice(src, code.markers[0]), "``");
        assert_eq!(slice(src, code.markers[1]), "``");
    }

    #[test]
    fn extracts_links_wikilinks_tasks_codeblocks_and_notist_widgets() {
        let src = "\
#import \"lib.not\" as ui

- [x] 完成 **任务**
- [ ] 待办

看 [笔记](a(1).md) 和 [[arch|架构图]] 与 $x^2$。

```rust
fn main() {}
```

#ui.card[
  hello
]
";
        let doc = parse_markdown_editor_decor(src);

        assert!(doc
            .decors
            .iter()
            .any(|d| matches!(d.kind, EditorDecorKind::NotistImport)
                && slice(src, d.span) == "#import \"lib.not\" as ui"));

        let tasks: Vec<_> = doc
            .decors
            .iter()
            .filter_map(|d| match &d.kind {
                EditorDecorKind::ListItem { checkbox: Some(cb), .. } => Some(cb),
                _ => None,
            })
            .collect();
        assert_eq!(tasks.len(), 2);
        assert!(tasks[0].checked);
        assert_eq!(slice(src, tasks[0].span), "[x]");
        assert!(!tasks[1].checked);
        assert_eq!(slice(src, tasks[1].span), "[ ]");

        let md_link = doc
            .decors
            .iter()
            .find(|d| matches!(&d.kind, EditorDecorKind::Link { wiki: false, .. }))
            .expect("md link");
        assert_eq!(slice(src, md_link.span), "[笔记](a(1).md)");
        assert_eq!(slice(src, md_link.content.unwrap()), "笔记");
        assert_eq!(slice(src, md_link.markers[0]), "[");
        assert_eq!(slice(src, md_link.markers[1]), "](a(1).md)");

        let wiki_link = doc
            .decors
            .iter()
            .find(|d| matches!(&d.kind, EditorDecorKind::Link { wiki: true, .. }))
            .expect("wiki link");
        assert_eq!(slice(src, wiki_link.span), "[[arch|架构图]]");
        assert_eq!(slice(src, wiki_link.content.unwrap()), "架构图");
        assert_eq!(slice(src, wiki_link.markers[0]), "[[arch|");
        assert_eq!(slice(src, wiki_link.markers[1]), "]]");

        let cb = doc
            .decors
            .iter()
            .find(|d| matches!(&d.kind, EditorDecorKind::CodeBlock { .. }))
            .expect("codeblock");
        let EditorDecorKind::CodeBlock {
            lang,
            open_fence,
            close_fence,
            info_span,
        } = &cb.kind
        else {
            unreachable!()
        };
        assert_eq!(lang.as_ref(), "rust");
        assert_eq!(slice(src, *open_fence), "```rust");
        assert_eq!(slice(src, close_fence.unwrap()), "```");
        assert_eq!(slice(src, info_span.unwrap()), "rust");

        assert!(doc
            .widget_slots
            .iter()
            .any(|w| w.kind == WidgetSlotKind::MathInline && slice(src, w.span) == "$x^2$"));
        assert!(doc
            .widget_slots
            .iter()
            .any(|w| w.kind == WidgetSlotKind::NotistBlockExpr
                && slice(src, w.span).starts_with("#ui.card[")));

        // Verify UTF-16 conversion preserves valid ordering with emoji & CJK
        let utf16_map = Utf16OffsetMap::new(src);
        let utf16_doc = doc.to_utf16(&utf16_map);
        assert_eq!(utf16_doc.decors.len(), doc.decors.len());
        assert!(utf16_doc.decors.iter().all(|d| d.span.from <= d.span.to));
    }

    #[test]
    fn handles_unclosed_syntax_without_panicking() {
        let src = "# 标题\n\n😀 **未闭合粗体\n\n```ts\nconst x = 1;\n";
        let doc = parse_markdown_editor_decor(src);
        assert!(doc
            .decors
            .iter()
            .any(|d| matches!(d.kind, EditorDecorKind::Heading { level: 1 })));
        let cb = doc
            .decors
            .iter()
            .find(|d| matches!(d.kind, EditorDecorKind::CodeBlock { .. }))
            .expect("unclosed codeblock");
        assert!(matches!(
            cb.kind,
            EditorDecorKind::CodeBlock {
                close_fence: None,
                ..
            }
        ));
    }

    #[test]
    fn extracts_obsidian_and_html_comment_decors() {
        let src = "\
%% 单行块注释 %%

正文 %% 行内注释 %% 与 **%% 粗体内 %% 重点** 和 `%%` 与 $%%$。

%%
多行块注释
第二行
%%

<!-- html block -->

前 <!-- html inline --> 后 <span>tag</span>

%%%%

%%
未闭合块注释";
        let doc = parse_markdown_editor_decor(src);
        let comments: Vec<_> = doc
            .decors
            .iter()
            .filter(|d| matches!(d.kind, EditorDecorKind::Comment { .. }))
            .collect();

        // Expected comments in source order:
        // 0. `%% 单行块注释 %%` (block)
        // 1. `%% 行内注释 %%` (inline)
        // 2. `%% 粗体内 %%` (inline, inside Strong)
        // 3. `%%\n多行块注释\n第二行\n%%` (block)
        // 4. `<!-- html block -->` (block)
        // 5. `<!-- html inline -->` (inline)
        // 6. `%%%%` (block, empty content)
        // 7. `%%\n未闭合块注释` (block, unclosed -> 1 marker)
        assert_eq!(comments.len(), 8, "comments: {comments:?}");

        // 0: single-line block comment
        assert_eq!(comments[0].kind, EditorDecorKind::Comment { is_block: true });
        assert_eq!(slice(src, comments[0].span), "%% 单行块注释 %%");
        assert_eq!(comments[0].markers.len(), 2);
        assert_eq!(slice(src, comments[0].markers[0]), "%%");
        assert_eq!(slice(src, comments[0].markers[1]), "%%");
        assert_eq!(slice(src, comments[0].content.unwrap()), " 单行块注释 ");

        // 1: inline comment
        assert_eq!(comments[1].kind, EditorDecorKind::Comment { is_block: false });
        assert_eq!(slice(src, comments[1].span), "%% 行内注释 %%");
        assert_eq!(slice(src, comments[1].markers[0]), "%%");
        assert_eq!(slice(src, comments[1].markers[1]), "%%");
        assert_eq!(slice(src, comments[1].content.unwrap()), " 行内注释 ");

        // 2: inline comment inside Strong, and Strong itself still resolves exact markers
        assert_eq!(comments[2].kind, EditorDecorKind::Comment { is_block: false });
        assert_eq!(slice(src, comments[2].span), "%% 粗体内 %%");
        let strong = doc
            .decors
            .iter()
            .find(|d| matches!(d.kind, EditorDecorKind::Strong))
            .expect("strong decor");
        assert_eq!(slice(src, strong.span), "**%% 粗体内 %% 重点**");
        assert_eq!(slice(src, strong.markers[0]), "**");
        assert_eq!(slice(src, strong.markers[1]), "**");

        // 3: multiline block comment
        assert_eq!(comments[3].kind, EditorDecorKind::Comment { is_block: true });
        assert_eq!(slice(src, comments[3].span), "%%\n多行块注释\n第二行\n%%");
        assert_eq!(comments[3].markers.len(), 2);
        assert_eq!(slice(src, comments[3].markers[0]), "%%");
        assert_eq!(slice(src, comments[3].markers[1]), "%%");
        assert_eq!(slice(src, comments[3].content.unwrap()), "\n多行块注释\n第二行\n");

        // 4: HTML block comment
        assert_eq!(comments[4].kind, EditorDecorKind::Comment { is_block: true });
        assert_eq!(slice(src, comments[4].span), "<!-- html block -->");
        assert_eq!(slice(src, comments[4].markers[0]), "<!--");
        assert_eq!(slice(src, comments[4].markers[1]), "-->");
        assert_eq!(slice(src, comments[4].content.unwrap()), " html block ");

        // 5: HTML inline comment (`<span>tag</span>` must NOT produce Comment)
        assert_eq!(comments[5].kind, EditorDecorKind::Comment { is_block: false });
        assert_eq!(slice(src, comments[5].span), "<!-- html inline -->");
        assert_eq!(slice(src, comments[5].markers[0]), "<!--");
        assert_eq!(slice(src, comments[5].markers[1]), "-->");
        assert_eq!(slice(src, comments[5].content.unwrap()), " html inline ");

        // 6: empty comment `%%%%`
        assert_eq!(comments[6].kind, EditorDecorKind::Comment { is_block: true });
        assert_eq!(slice(src, comments[6].span), "%%%%");
        assert_eq!(comments[6].markers.len(), 2);
        assert_eq!(comments[6].content, None);

        // 7: unclosed block comment -> single open marker
        assert_eq!(comments[7].kind, EditorDecorKind::Comment { is_block: true });
        assert_eq!(slice(src, comments[7].span), "%%\n未闭合块注释");
        assert_eq!(comments[7].markers.len(), 1);
        assert_eq!(slice(src, comments[7].markers[0]), "%%");
        assert_eq!(slice(src, comments[7].content.unwrap()), "\n未闭合块注释");

        // UTF-16 projection preserves valid ranges
        let utf16 = doc.to_utf16(&Utf16OffsetMap::new(src));
        assert_eq!(utf16.decors.len(), doc.decors.len());
        assert!(utf16.decors.iter().all(|d| d.span.from <= d.span.to));
    }
}
