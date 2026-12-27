//! Frontend-agnostic attribute attachment pass over `BlockPiece` / `InlinePiece`.

use crate::ast::{AttrExpr, BlockPiece, InlinePiece, ListItemPiece, Span};
use crate::lexer::ParseDiagnostic;

/// Frontend-agnostic AST pass that attaches `BlockPiece::Attr` and `InlinePiece::Attr`
/// placeholder nodes to the immediately following AST node in the same sequence.
pub(crate) fn attach_block_attrs(
    blocks: Vec<BlockPiece>,
    diagnostics: &mut Vec<ParseDiagnostic>,
) -> Vec<BlockPiece> {
    let mut out = Vec::with_capacity(blocks.len());
    let mut pending_attrs: Vec<AttrExpr> = Vec::new();
    let mut pending_span: Option<Span> = None;

    for block in blocks {
        match block {
            BlockPiece::Attr { attrs, span } => {
                pending_attrs.extend(attrs);
                pending_span = Some(match pending_span {
                    Some(prev) => prev.merge(span),
                    None => span,
                });
            }
            mut piece => {
                piece = match piece {
                    BlockPiece::Paragraph {
                        inlines,
                        attrs,
                        span,
                    } => BlockPiece::Paragraph {
                        inlines: attach_inline_attrs(inlines, diagnostics),
                        attrs,
                        span,
                    },
                    BlockPiece::Heading {
                        level,
                        title,
                        attrs,
                        span,
                    } => BlockPiece::Heading {
                        level,
                        title: attach_inline_attrs(title, diagnostics),
                        attrs,
                        span,
                    },
                    BlockPiece::List {
                        ordered,
                        start,
                        items,
                        attrs,
                        span,
                    } => BlockPiece::List {
                        ordered,
                        start,
                        items: items
                            .into_iter()
                            .map(|item| ListItemPiece {
                                attrs: item.attrs,
                                blocks: attach_block_attrs(item.blocks, diagnostics),
                                span: item.span,
                            })
                            .collect(),
                        attrs,
                        span,
                    },
                    BlockPiece::Quote { body, attrs, span } => BlockPiece::Quote {
                        body: attach_block_attrs(body, diagnostics),
                        attrs,
                        span,
                    },
                    BlockPiece::Table {
                        headers,
                        alignments,
                        rows,
                        attrs,
                        span,
                    } => BlockPiece::Table {
                        headers: headers
                            .into_iter()
                            .map(|cell| attach_inline_attrs(cell, diagnostics))
                            .collect(),
                        alignments,
                        rows: rows
                            .into_iter()
                            .map(|row| {
                                row.into_iter()
                                    .map(|cell| attach_inline_attrs(cell, diagnostics))
                                    .collect()
                            })
                            .collect(),
                        attrs,
                        span,
                    },
                    other => other,
                };

                if !pending_attrs.is_empty() {
                    let mut combined = std::mem::take(&mut pending_attrs);
                    let attr_span = pending_span.take();
                    match &mut piece {
                        BlockPiece::List {
                            items, attrs, span, ..
                        } => {
                            if let Some(first) = items.first_mut() {
                                combined.append(&mut first.attrs);
                                first.attrs = combined;
                                if let Some(a_span) = attr_span {
                                    *span = a_span.merge(*span);
                                }
                            } else {
                                combined.append(attrs);
                                *attrs = combined;
                            }
                        }
                        BlockPiece::Paragraph { attrs, .. }
                        | BlockPiece::Heading { attrs, .. }
                        | BlockPiece::CodeBlock { attrs, .. }
                        | BlockPiece::Quote { attrs, .. }
                        | BlockPiece::Divider { attrs, .. }
                        | BlockPiece::Table { attrs, .. }
                        | BlockPiece::Math { attrs, .. }
                        | BlockPiece::Expr { attrs, .. } => {
                            combined.append(attrs);
                            *attrs = combined;
                        }
                        BlockPiece::Attr { .. } => unreachable!(),
                    }
                }
                out.push(piece);
            }
        }
    }

    if let Some(span) = pending_span {
        diagnostics.push(ParseDiagnostic {
            span,
            message: "attribute annotation has no following content element".into(),
        });
    }

    out
}

pub(crate) fn attach_inline_attrs(
    inlines: Vec<InlinePiece>,
    diagnostics: &mut Vec<ParseDiagnostic>,
) -> Vec<InlinePiece> {
    // Coalesce adjacent plain `Text` nodes (e.g. across soft line breaks) before
    // attaching inline annotations so `@{ k: "v" }foo\nbar` attaches cleanly
    // to the whole continuous text node.
    let mut merged: Vec<InlinePiece> = Vec::with_capacity(inlines.len());
    for piece in inlines {
        if let InlinePiece::Text(ref next_text, next_span) = piece
            && let Some(InlinePiece::Text(prev_text, prev_span)) = merged.last_mut()
        {
            prev_text.push_str(next_text);
            *prev_span = prev_span.merge(next_span);
            continue;
        }
        merged.push(piece);
    }

    let mut out = Vec::with_capacity(merged.len());
    let mut pending_attrs: Vec<AttrExpr> = Vec::new();
    let mut pending_span: Option<Span> = None;

    let mut iter = merged.into_iter().peekable();
    while let Some(piece) = iter.next() {
        match piece {
            InlinePiece::Attr { attrs, span } => {
                pending_attrs.extend(attrs);
                pending_span = Some(match pending_span {
                    Some(prev) => prev.merge(span),
                    None => span,
                });
            }
            mut node => {
                // Skip pure-whitespace text separator between an annotation and a following element
                // (e.g. `@{ collapsed: true } [A](a.md)`), keeping the space in output.
                if !pending_attrs.is_empty()
                    && let InlinePiece::Text(ref s, _) = node
                    && s.chars().all(char::is_whitespace)
                    && iter.peek().is_some()
                {
                    out.push(node);
                    continue;
                }

                node = match node {
                    InlinePiece::Strong(inner, span) => {
                        InlinePiece::Strong(attach_inline_attrs(inner, diagnostics), span)
                    }
                    InlinePiece::Emph(inner, span) => {
                        InlinePiece::Emph(attach_inline_attrs(inner, diagnostics), span)
                    }
                    InlinePiece::Strike(inner, span) => {
                        InlinePiece::Strike(attach_inline_attrs(inner, diagnostics), span)
                    }
                    InlinePiece::Link {
                        target,
                        label,
                        kind,
                        span,
                    } => InlinePiece::Link {
                        target,
                        label: attach_inline_attrs(label, diagnostics),
                        kind,
                        span,
                    },
                    InlinePiece::Attributed {
                        attrs,
                        target,
                        span,
                    } => {
                        let resolved = attach_inline_attrs(vec![*target], diagnostics);
                        let target = resolved
                            .into_iter()
                            .next()
                            .unwrap_or_else(|| InlinePiece::Text(String::new(), span));
                        InlinePiece::Attributed {
                            attrs,
                            target: Box::new(target),
                            span,
                        }
                    }
                    other => other,
                };

                if !pending_attrs.is_empty() {
                    let attr_span = pending_span.take().unwrap_or(Span::DUMMY);
                    let mut combined = std::mem::take(&mut pending_attrs);
                    let node_span = inline_piece_span(&node);
                    node = match node {
                        InlinePiece::Attributed {
                            mut attrs,
                            target,
                            span,
                        } => {
                            combined.append(&mut attrs);
                            InlinePiece::Attributed {
                                attrs: combined,
                                target,
                                span: attr_span.merge(span),
                            }
                        }
                        other => InlinePiece::Attributed {
                            attrs: combined,
                            target: Box::new(other),
                            span: attr_span.merge(node_span),
                        },
                    };
                }
                out.push(node);
            }
        }
    }

    if let Some(span) = pending_span {
        diagnostics.push(ParseDiagnostic {
            span,
            message: "attribute annotation has no following content element".into(),
        });
    }

    out
}

fn inline_piece_span(piece: &InlinePiece) -> Span {
    match piece {
        InlinePiece::Attr { span, .. }
        | InlinePiece::Text(_, span)
        | InlinePiece::Strong(_, span)
        | InlinePiece::Emph(_, span)
        | InlinePiece::Strike(_, span)
        | InlinePiece::Raw(_, span)
        | InlinePiece::Link { span, .. }
        | InlinePiece::Image { span, .. }
        | InlinePiece::Math(_, span)
        | InlinePiece::Expr(_, span)
        | InlinePiece::Attributed { span, .. } => *span,
    }
}
