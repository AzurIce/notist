//! Frontend-agnostic source-mapped decoration IR for live-preview editors.
//!
//! Unlike [`crate::content::Block`] / [`crate::content::Inline`] (which are
//! evaluated, value-semantic content trees), [`EditorDocument`] preserves exact
//! source spans and delimiter marker ranges so CodeMirror 6 and similar editors
//! can perform Obsidian-style inline marker hiding/revealing uniformly across
//! `.md`, `.org`, and future markup frontends.

use std::sync::Arc;

use crate::ast::Span;
use crate::frontend::DocumentFrontend;
use crate::text::{Utf16OffsetMap, Utf16Range};

/// Complete editor live-preview projection of a single document.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EditorDocument<S = Span> {
    /// Ordered decoration nodes covering 1:1 inline/block syntax and widget slots.
    pub decors: Vec<EditorDecor<S>>,
    /// Non-1:1 or dynamically evaluated widget slots anchored to source spans.
    pub widget_slots: Vec<WidgetSlot<S>>,
}

impl<S> Default for EditorDocument<S> {
    fn default() -> Self {
        Self {
            decors: Vec::new(),
            widget_slots: Vec::new(),
        }
    }
}

impl EditorDocument<Span> {
    /// Convert all UTF-8 byte spans in this document into UTF-16 code unit ranges.
    pub fn to_utf16(&self, map: &Utf16OffsetMap) -> EditorDocument<Utf16Range> {
        self.map_spans(|s| map.span_to_utf16(s))
    }
}

impl<S: Copy> EditorDocument<S> {
    pub fn map_spans<T>(&self, mut f: impl FnMut(S) -> T) -> EditorDocument<T> {
        EditorDocument {
            decors: self.decors.iter().map(|d| d.map_spans(&mut f)).collect(),
            widget_slots: self
                .widget_slots
                .iter()
                .map(|w| w.map_spans(&mut f))
                .collect(),
        }
    }
}

/// A single source-mapped decoration item for an editor.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EditorDecor<S = Span> {
    pub kind: EditorDecorKind<S>,
    /// Full source range of the construct (used for cursor-inside detection).
    pub span: S,
    /// Syntax delimiter ranges hidden when cursor is outside and dimmed when inside.
    pub markers: Vec<S>,
    /// Core content range (e.g. heading text, link label, emphasis body).
    pub content: Option<S>,
}

impl<S: Copy> EditorDecor<S> {
    pub fn map_spans<T>(&self, f: &mut impl FnMut(S) -> T) -> EditorDecor<T> {
        EditorDecor {
            kind: self.kind.map_spans(f),
            span: f(self.span),
            markers: self.markers.iter().copied().map(&mut *f).collect(),
            content: self.content.map(&mut *f),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(tag = "type", rename_all = "kebab-case"))]
pub enum EditorDecorKind<S = Span> {
    Heading {
        level: u8,
    },
    Strong,
    Emph,
    Strike,
    Underline,
    InlineCode,
    Link {
        target: Arc<str>,
        wiki: bool,
    },
    Quote {
        line_markers: Vec<S>,
    },
    ListItem {
        ordered: bool,
        marker: S,
        checkbox: Option<TaskCheckbox<S>>,
    },
    CodeBlock {
        lang: Arc<str>,
        open_fence: S,
        close_fence: Option<S>,
        info_span: Option<S>,
    },
    Divider,
    /// Source comment hidden from rendered output (e.g. `%% ... %%` or `<!-- ... -->`).
    Comment {
        is_block: bool,
    },
    /// Top-level `#import ...` directive.
    NotistImport,
    /// Element `@...` or document `@!...` attribute annotation.
    NotistAttr {
        is_doc: bool,
    },
    /// Non-1:1 or evaluated widget slot (paired with [`WidgetSlot`]).
    WidgetSlot {
        slot_id: u32,
        slot_kind: WidgetSlotKind,
        is_block: bool,
    },
}

impl<S: Copy> EditorDecorKind<S> {
    pub fn map_spans<T>(&self, f: &mut impl FnMut(S) -> T) -> EditorDecorKind<T> {
        match self {
            Self::Heading { level } => EditorDecorKind::Heading { level: *level },
            Self::Strong => EditorDecorKind::Strong,
            Self::Emph => EditorDecorKind::Emph,
            Self::Strike => EditorDecorKind::Strike,
            Self::Underline => EditorDecorKind::Underline,
            Self::InlineCode => EditorDecorKind::InlineCode,
            Self::Link { target, wiki } => EditorDecorKind::Link {
                target: Arc::clone(target),
                wiki: *wiki,
            },
            Self::Quote { line_markers } => EditorDecorKind::Quote {
                line_markers: line_markers.iter().copied().map(&mut *f).collect(),
            },
            Self::ListItem {
                ordered,
                marker,
                checkbox,
            } => EditorDecorKind::ListItem {
                ordered: *ordered,
                marker: f(*marker),
                checkbox: checkbox.map(|cb| TaskCheckbox {
                    span: f(cb.span),
                    checked: cb.checked,
                }),
            },
            Self::CodeBlock {
                lang,
                open_fence,
                close_fence,
                info_span,
            } => EditorDecorKind::CodeBlock {
                lang: Arc::clone(lang),
                open_fence: f(*open_fence),
                close_fence: close_fence.map(&mut *f),
                info_span: info_span.map(&mut *f),
            },
            Self::Divider => EditorDecorKind::Divider,
            Self::Comment { is_block } => EditorDecorKind::Comment {
                is_block: *is_block,
            },
            Self::NotistImport => EditorDecorKind::NotistImport,
            Self::NotistAttr { is_doc } => EditorDecorKind::NotistAttr { is_doc: *is_doc },
            Self::WidgetSlot {
                slot_id,
                slot_kind,
                is_block,
            } => EditorDecorKind::WidgetSlot {
                slot_id: *slot_id,
                slot_kind: *slot_kind,
                is_block: *is_block,
            },
        }
    }
}

/// Task-list checkbox token (e.g. `[ ]` / `[x]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TaskCheckbox<S = Span> {
    pub span: S,
    pub checked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
pub enum WidgetSlotKind {
    MathInline,
    MathBlock,
    Table,
    Image,
    NotistBlockExpr,
    NotistInlineExpr,
}

/// Anchor for a widget rendered via evaluated Content IR / `notist-html`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct WidgetSlot<S = Span> {
    pub id: u32,
    pub kind: WidgetSlotKind,
    pub span: S,
    pub is_block: bool,
}

impl<S: Copy> WidgetSlot<S> {
    pub fn map_spans<T>(&self, f: &mut impl FnMut(S) -> T) -> WidgetSlot<T> {
        WidgetSlot {
            id: self.id,
            kind: self.kind,
            span: f(self.span),
            is_block: self.is_block,
        }
    }
}

/// Optional extension trait for [`DocumentFrontend`] implementations that
/// support live-preview editor decorations.
pub trait EditorFrontend: DocumentFrontend {
    fn parse_editor_decor(&self, source: &str) -> EditorDocument<Span>;
}
