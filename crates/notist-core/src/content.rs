//! Immutable single-node content model (`Inline` and `Block`) with structural
//! sharing (`Arc`), canonical flattening of unannotated fragments, attributes,
//! `sectionize`, and immutable tree rewriting.

use crate::ast::{Span, TableAlign};
use crate::data::{Data, StructValue, TypeId};
use crate::path::ResourcePath;
use std::fmt;
use std::sync::Arc;

/// Immutable ordered list of annotations (`Data::Dict` or `Data::Struct`)
/// attached to a content node. Duplicate annotations of the same struct type
/// are preserved in attachment order.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Attrs(Arc<[Data]>);

impl Attrs {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// All annotations in attachment order (both anonymous `Data::Dict` and
    /// typed `Data::Struct` values).
    pub fn items(&self) -> &[Data] {
        &self.0
    }

    pub fn from_items(items: Vec<Data>) -> Self {
        let normalized: Vec<Data> = items
            .into_iter()
            .map(|item| match item {
                Data::Dict(entries) => Data::dict(entries.iter().cloned().collect()),
                other => other,
            })
            .collect();
        Self(Arc::from(normalized))
    }

    /// Construct an `Attrs` carrying a single anonymous `Data::Dict` annotation.
    pub fn from_entries(entries: Vec<(Arc<str>, Data)>) -> Self {
        if entries.is_empty() {
            return Self::empty();
        }
        Self(Arc::from([Data::dict(entries)]))
    }

    /// Merged anonymous dictionary entries across all `Data::Dict` annotations
    /// in order (last write wins per key). Typed `Data::Struct` annotations are
    /// never flattened into this map.
    pub fn dict_entries(&self) -> Vec<(Arc<str>, Data)> {
        let mut out: Vec<(Arc<str>, Data)> = Vec::new();
        for item in self.0.iter() {
            if let Data::Dict(entries) = item {
                for (k, v) in entries.iter() {
                    if let Some(existing) = out.iter_mut().find(|(ek, _)| ek == k) {
                        existing.1 = v.clone();
                    } else {
                        out.push((Arc::clone(k), v.clone()));
                    }
                }
            }
        }
        out
    }

    /// Look up `key` across anonymous `Data::Dict` annotations (last wins).
    /// Never matches fields of typed `Data::Struct` annotations.
    pub fn get(&self, key: &str) -> Option<&Data> {
        for item in self.0.iter().rev() {
            if let Data::Dict(entries) = item {
                for (k, v) in entries.iter().rev() {
                    if k.as_ref() == key {
                        return Some(v);
                    }
                }
            }
        }
        None
    }

    /// Return a new `Attrs` with anonymous key `key = value` set (updating the
    /// last `Data::Dict` entry if present, or appending a new `Data::Dict`).
    pub fn with(&self, key: Arc<str>, value: Data) -> Self {
        let mut items: Vec<Data> = self.0.iter().cloned().collect();
        if let Some(Data::Dict(entries)) = items.last_mut() {
            let mut next: Vec<(Arc<str>, Data)> = entries.iter().cloned().collect();
            next.push((key, value));
            let Data::Dict(dedup) = Data::dict(next) else {
                unreachable!("Data::dict always returns Data::Dict")
            };
            *entries = dedup;
        } else {
            items.push(Data::Dict(Arc::from([(key, value)])));
        }
        Self(Arc::from(items))
    }

    /// Append another `Attrs` list in order, preserving all typed duplicates
    /// and dict annotations.
    pub fn extend_with(&self, other: &Self) -> Self {
        if other.is_empty() {
            return self.clone();
        }
        if self.is_empty() {
            return other.clone();
        }
        let mut items = Vec::with_capacity(self.0.len() + other.0.len());
        items.extend(self.0.iter().cloned());
        items.extend(other.0.iter().cloned());
        Self(Arc::from(items))
    }

    /// Return all typed struct annotations matching `type_id` in order.
    pub fn typed(&self, type_id: &TypeId) -> Vec<StructValue> {
        self.0
            .iter()
            .filter_map(|item| match item {
                Data::Struct(id, fields) if id == type_id => Some(StructValue {
                    type_id: id.clone(),
                    fields: fields.clone(),
                }),
                _ => None,
            })
            .collect()
    }

    /// Return the last typed struct annotation matching `type_id`, if any.
    pub fn last_typed(&self, type_id: &TypeId) -> Option<StructValue> {
        self.0.iter().rev().find_map(|item| match item {
            Data::Struct(id, fields) if id == type_id => Some(StructValue {
                type_id: id.clone(),
                fields: fields.clone(),
            }),
            _ => None,
        })
    }

    /// Return `true` if any typed struct annotation matches `type_id`.
    pub fn has_typed(&self, type_id: &TypeId) -> bool {
        self.0
            .iter()
            .any(|item| matches!(item, Data::Struct(id, _) if id == type_id))
    }

    /// Split heading annotations during `sectionize()`: lift ONLY explicitly
    /// section-scoped anchor attributes (`id` from anonymous `Data::Dict`) to
    /// the outer `Section`, while keeping all other dict entries and all typed
    /// `Data::Struct` annotations on the `Heading`.
    pub fn split_section_anchor(&self) -> (Attrs, Attrs) {
        if self.is_empty() {
            return (Attrs::empty(), Attrs::empty());
        }
        let mut section_id: Option<Data> = None;
        let mut heading_items: Vec<Data> = Vec::with_capacity(self.0.len());
        for item in self.0.iter() {
            match item {
                Data::Dict(entries) => {
                    let mut remaining: Vec<(Arc<str>, Data)> = Vec::with_capacity(entries.len());
                    for (k, v) in entries.iter() {
                        if k.as_ref() == "id" {
                            section_id = Some(v.clone());
                        } else {
                            remaining.push((Arc::clone(k), v.clone()));
                        }
                    }
                    if !remaining.is_empty() {
                        heading_items.push(Data::Dict(Arc::from(remaining)));
                    }
                }
                other => heading_items.push(other.clone()),
            }
        }
        let section_attrs = match section_id {
            Some(id) => Attrs::from_entries(vec![(Arc::from("id"), id)]),
            None => Attrs::empty(),
        };
        let heading_attrs = if heading_items.is_empty() {
            Attrs::empty()
        } else {
            Attrs::from_items(heading_items)
        };
        (section_attrs, heading_attrs)
    }
}

/// Renderer-agnostic value stored in an external/custom content node property.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum CustomValue {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(Arc<str>),
    Path(ResourcePath),
    Data(Data),
    Inline(Inline),
    Block(Block),
    /// A list of pure data/POD values (e.g. `List<Int>`, `List<String>`, `List<Path>`, `List<Data>`).
    DataList(Arc<[CustomValue]>),
    /// A list of content values (e.g. `List<Inline>`, `List<Block>`), even when empty.
    ContentList(Arc<[CustomValue]>),
}

impl CustomValue {
    fn push_plain_text_inline(&self, out: &mut String) {
        match self {
            Self::Inline(i) => i.push_plain_text(out),
            Self::Block(b) => out.push_str(&b.plain_text()),
            Self::DataList(items) | Self::ContentList(items) => {
                for item in items.iter() {
                    item.push_plain_text_inline(out);
                }
            }
            _ => {}
        }
    }

    fn collect_plain_text_block(&self, out: &mut Vec<String>) {
        match self {
            Self::Inline(i) => out.push(i.plain_text()),
            Self::Block(b) => b.collect_plain_text(out),
            Self::DataList(items) | Self::ContentList(items) => {
                for item in items.iter() {
                    item.collect_plain_text_block(out);
                }
            }
            _ => {}
        }
    }

    fn collect_headings(&self, out: &mut Vec<(u8, String)>) {
        match self {
            Self::Block(b) => b.collect_headings(out),
            Self::DataList(items) | Self::ContentList(items) => {
                for item in items.iter() {
                    item.collect_headings(out);
                }
            }
            _ => {}
        }
    }

    fn collect_links(&self, out: &mut Vec<(Arc<str>, Span)>) {
        match self {
            Self::Inline(i) => i.collect_links(out),
            Self::Block(b) => b.collect_links(out),
            Self::DataList(items) | Self::ContentList(items) => {
                for item in items.iter() {
                    item.collect_links(out);
                }
            }
            _ => {}
        }
    }

    fn collect_images(&self, out: &mut Vec<(Arc<str>, Arc<str>, Span)>) {
        match self {
            Self::Inline(i) => i.collect_images(out),
            Self::Block(b) => b.collect_images(out),
            Self::DataList(items) | Self::ContentList(items) => {
                for item in items.iter() {
                    item.collect_images(out);
                }
            }
            _ => {}
        }
    }

    fn collect_ids(&self, out: &mut Vec<(Arc<str>, Span)>) {
        match self {
            Self::Inline(i) => i.collect_ids(out),
            Self::Block(b) => b.collect_ids(out),
            Self::DataList(items) | Self::ContentList(items) => {
                for item in items.iter() {
                    item.collect_ids(out);
                }
            }
            _ => {}
        }
    }

    fn rewrite_inlines<E>(
        &self,
        f: &mut impl FnMut(Inline) -> Result<Inline, E>,
    ) -> Result<(Self, bool), E> {
        match self {
            Self::Inline(i) => {
                let r = i.rewrite_bottom_up(f)?;
                let changed = !r.ptr_eq(i);
                Ok((Self::Inline(r), changed))
            }
            Self::Block(b) => {
                let r = b.rewrite_inlines(f)?;
                let changed = !r.ptr_eq(b);
                Ok((Self::Block(r), changed))
            }
            Self::DataList(items) => {
                let mut changed = false;
                let mut next = Vec::with_capacity(items.len());
                for item in items.iter() {
                    let (r, c) = item.rewrite_inlines(f)?;
                    changed |= c;
                    next.push(r);
                }
                if changed {
                    Ok((Self::DataList(Arc::from(next)), true))
                } else {
                    Ok((self.clone(), false))
                }
            }
            Self::ContentList(items) => {
                let mut changed = false;
                let mut next = Vec::with_capacity(items.len());
                for item in items.iter() {
                    let (r, c) = item.rewrite_inlines(f)?;
                    changed |= c;
                    next.push(r);
                }
                if changed {
                    Ok((Self::ContentList(Arc::from(next)), true))
                } else {
                    Ok((self.clone(), false))
                }
            }
            other => Ok((other.clone(), false)),
        }
    }

    fn rewrite_blocks<E>(
        &self,
        f: &mut impl FnMut(Block) -> Result<Block, E>,
    ) -> Result<(Self, bool), E> {
        match self {
            Self::Block(b) => {
                let r = b.rewrite_blocks(f)?;
                let changed = !r.ptr_eq(b);
                Ok((Self::Block(r), changed))
            }
            Self::DataList(items) => {
                let mut changed = false;
                let mut next = Vec::with_capacity(items.len());
                for item in items.iter() {
                    let (r, c) = item.rewrite_blocks(f)?;
                    changed |= c;
                    next.push(r);
                }
                if changed {
                    Ok((Self::DataList(Arc::from(next)), true))
                } else {
                    Ok((self.clone(), false))
                }
            }
            Self::ContentList(items) => {
                let mut changed = false;
                let mut next = Vec::with_capacity(items.len());
                for item in items.iter() {
                    let (r, c) = item.rewrite_blocks(f)?;
                    changed |= c;
                    next.push(r);
                }
                if changed {
                    Ok((Self::ContentList(Arc::from(next)), true))
                } else {
                    Ok((self.clone(), false))
                }
            }
            other => Ok((other.clone(), false)),
        }
    }
}

/// Pure data payload produced by bodyless external content declarations
/// (`fn name(params...)[slot: Block] -> Inline | Block;`). Completely decoupled
/// from any output renderer (HTML, Web Components, PDF, etc.).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CustomNode {
    pub module: Arc<str>,
    pub name: Arc<str>,
    pub props: Arc<[(Arc<str>, CustomValue)]>,
    pub default_slot: Option<Box<CustomValue>>,
}

/// Shared immutable inline content node.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Inline(Arc<InlineNode>);

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct InlineNode {
    pub kind: InlineKind,
    pub attrs: Attrs,
    pub span: Span,
}

impl PartialEq for InlineNode {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind && self.attrs == other.attrs
    }
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum InlineKind {
    Fragment(Arc<[Inline]>),
    Text(Arc<str>),
    Strong(Inline),
    Emph(Inline),
    Strike(Inline),
    Underline(Inline),
    Raw(Arc<str>),
    Math(Arc<str>),
    Link { target: Arc<str>, label: Inline },
    WikiLink { target: Arc<str>, label: Inline },
    LinkPath { target: ResourcePath, label: Inline },
    Image { target: Arc<str>, alt: Arc<str> },
    ImagePath { target: ResourcePath, alt: Arc<str> },
    Custom(CustomNode),
}

impl Inline {
    pub fn new(kind: InlineKind, attrs: Attrs, span: Span) -> Self {
        Self(Arc::new(InlineNode { kind, attrs, span }))
    }

    pub fn node(&self) -> &InlineNode {
        &self.0
    }

    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn text(text: impl Into<Arc<str>>, span: Span) -> Self {
        Self::new(InlineKind::Text(text.into()), Attrs::empty(), span)
    }

    pub fn empty(span: Span) -> Self {
        Self::new(InlineKind::Fragment(Arc::from([])), Attrs::empty(), span)
    }

    /// Construct a canonical inline fragment: unannotated child fragments
    /// flatten automatically, and an unannotated single-item fragment unwraps.
    pub fn fragment(items: Vec<Inline>, attrs: Attrs, span: Span) -> Self {
        let mut flat = Vec::with_capacity(items.len());
        for item in items {
            if item.0.attrs.is_empty()
                && let InlineKind::Fragment(children) = &item.0.kind
            {
                flat.extend(children.iter().cloned());
                continue;
            }
            flat.push(item);
        }
        if attrs.is_empty() && flat.len() == 1 {
            return flat.pop().expect("len == 1");
        }
        Self::new(InlineKind::Fragment(Arc::from(flat)), attrs, span)
    }

    pub fn concat(left: Inline, right: Inline, span: Span) -> Self {
        Self::fragment(vec![left, right], Attrs::empty(), span)
    }

    pub fn with_attr(&self, key: Arc<str>, value: Data) -> Self {
        Self(Arc::new(InlineNode {
            kind: self.0.kind.clone(),
            attrs: self.0.attrs.with(key, value),
            span: self.0.span,
        }))
    }

    pub fn with_attrs(&self, attrs: Attrs) -> Self {
        if attrs.is_empty() {
            return self.clone();
        }
        Self(Arc::new(InlineNode {
            kind: self.0.kind.clone(),
            attrs: self.0.attrs.extend_with(&attrs),
            span: self.0.span,
        }))
    }

    pub fn plain_text(&self) -> String {
        let mut out = String::new();
        self.push_plain_text(&mut out);
        out
    }

    fn push_plain_text(&self, out: &mut String) {
        match &self.0.kind {
            InlineKind::Fragment(children) => {
                for child in children.iter() {
                    child.push_plain_text(out);
                }
            }
            InlineKind::Text(s) | InlineKind::Raw(s) | InlineKind::Math(s) => out.push_str(s),
            InlineKind::Strong(inner)
            | InlineKind::Emph(inner)
            | InlineKind::Strike(inner)
            | InlineKind::Underline(inner) => inner.push_plain_text(out),
            InlineKind::Link { label, .. }
            | InlineKind::WikiLink { label, .. }
            | InlineKind::LinkPath { label, .. } => {
                label.push_plain_text(out)
            }
            InlineKind::Image { alt, .. } | InlineKind::ImagePath { alt, .. } => out.push_str(alt),
            InlineKind::Custom(custom) => {
                for (_, val) in custom.props.iter() {
                    val.push_plain_text_inline(out);
                }
                if let Some(slot) = &custom.default_slot {
                    slot.push_plain_text_inline(out);
                }
            }
        }
    }

    pub(crate) fn collect_links(&self, out: &mut Vec<(Arc<str>, Span)>) {
        match &self.0.kind {
            InlineKind::Fragment(children) => {
                for child in children.iter() {
                    child.collect_links(out);
                }
            }
            InlineKind::Strong(inner)
            | InlineKind::Emph(inner)
            | InlineKind::Strike(inner)
            | InlineKind::Underline(inner) => inner.collect_links(out),
            InlineKind::Link { target, label } | InlineKind::WikiLink { target, label } => {
                out.push((Arc::clone(target), self.0.span));
                label.collect_links(out);
            }
            InlineKind::LinkPath { label, .. } => {
                label.collect_links(out);
            }
            InlineKind::Custom(custom) => {
                for (_, val) in custom.props.iter() {
                    val.collect_links(out);
                }
                if let Some(slot) = &custom.default_slot {
                    slot.collect_links(out);
                }
            }
            InlineKind::Text(_)
            | InlineKind::Raw(_)
            | InlineKind::Math(_)
            | InlineKind::Image { .. }
            | InlineKind::ImagePath { .. } => {}
        }
    }

    pub(crate) fn collect_images(&self, out: &mut Vec<(Arc<str>, Arc<str>, Span)>) {
        match &self.0.kind {
            InlineKind::Fragment(children) => {
                for child in children.iter() {
                    child.collect_images(out);
                }
            }
            InlineKind::Strong(inner)
            | InlineKind::Emph(inner)
            | InlineKind::Strike(inner)
            | InlineKind::Underline(inner) => inner.collect_images(out),
            InlineKind::Link { label, .. }
            | InlineKind::WikiLink { label, .. }
            | InlineKind::LinkPath { label, .. } => {
                label.collect_images(out)
            }
            InlineKind::Image { target, alt } => {
                out.push((Arc::clone(target), Arc::clone(alt), self.0.span));
            }
            InlineKind::Custom(custom) => {
                for (_, val) in custom.props.iter() {
                    val.collect_images(out);
                }
                if let Some(slot) = &custom.default_slot {
                    slot.collect_images(out);
                }
            }
            InlineKind::Text(_)
            | InlineKind::Raw(_)
            | InlineKind::Math(_)
            | InlineKind::ImagePath { .. } => {}
        }
    }

    pub(crate) fn collect_ids(&self, out: &mut Vec<(Arc<str>, Span)>) {
        if let Some(Data::String(id)) = self.0.attrs.get("id") {
            out.push((Arc::clone(id), self.0.span));
        }
        match &self.0.kind {
            InlineKind::Fragment(children) => {
                for child in children.iter() {
                    child.collect_ids(out);
                }
            }
            InlineKind::Strong(inner)
            | InlineKind::Emph(inner)
            | InlineKind::Strike(inner)
            | InlineKind::Underline(inner) => inner.collect_ids(out),
            InlineKind::Link { label, .. }
            | InlineKind::WikiLink { label, .. }
            | InlineKind::LinkPath { label, .. } => {
                label.collect_ids(out)
            }
            InlineKind::Custom(custom) => {
                for (_, val) in custom.props.iter() {
                    val.collect_ids(out);
                }
                if let Some(slot) = &custom.default_slot {
                    slot.collect_ids(out);
                }
            }
            InlineKind::Text(_)
            | InlineKind::Raw(_)
            | InlineKind::Math(_)
            | InlineKind::Image { .. }
            | InlineKind::ImagePath { .. } => {}
        }
    }

    /// Bottom-up immutable rewrite with structural sharing: unchanged subtrees
    /// retain their original `Arc` pointers.
    pub fn rewrite_bottom_up<E>(
        &self,
        f: &mut impl FnMut(Inline) -> Result<Inline, E>,
    ) -> Result<Inline, E> {
        let rebuilt = match &self.0.kind {
            InlineKind::Fragment(children) => {
                let mut changed = false;
                let mut next = Vec::with_capacity(children.len());
                for child in children.iter() {
                    let rewritten = child.rewrite_bottom_up(f)?;
                    if !rewritten.ptr_eq(child) {
                        changed = true;
                    }
                    next.push(rewritten);
                }
                if changed {
                    Inline::fragment(next, self.0.attrs.clone(), self.0.span)
                } else {
                    self.clone()
                }
            }
            InlineKind::Strong(inner) => {
                let rewritten = inner.rewrite_bottom_up(f)?;
                if rewritten.ptr_eq(inner) {
                    self.clone()
                } else {
                    Inline::new(
                        InlineKind::Strong(rewritten),
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                }
            }
            InlineKind::Emph(inner) => {
                let rewritten = inner.rewrite_bottom_up(f)?;
                if rewritten.ptr_eq(inner) {
                    self.clone()
                } else {
                    Inline::new(
                        InlineKind::Emph(rewritten),
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                }
            }
            InlineKind::Strike(inner) => {
                let rewritten = inner.rewrite_bottom_up(f)?;
                if rewritten.ptr_eq(inner) {
                    self.clone()
                } else {
                    Inline::new(
                        InlineKind::Strike(rewritten),
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                }
            }
            InlineKind::Underline(inner) => {
                let rewritten = inner.rewrite_bottom_up(f)?;
                if rewritten.ptr_eq(inner) {
                    self.clone()
                } else {
                    Inline::new(
                        InlineKind::Underline(rewritten),
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                }
            }
            InlineKind::Link { target, label } => {
                let rewritten = label.rewrite_bottom_up(f)?;
                if rewritten.ptr_eq(label) {
                    self.clone()
                } else {
                    Inline::new(
                        InlineKind::Link {
                            target: Arc::clone(target),
                            label: rewritten,
                        },
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                }
            }
            InlineKind::WikiLink { target, label } => {
                let rewritten = label.rewrite_bottom_up(f)?;
                if rewritten.ptr_eq(label) {
                    self.clone()
                } else {
                    Inline::new(
                        InlineKind::WikiLink {
                            target: Arc::clone(target),
                            label: rewritten,
                        },
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                }
            }
            InlineKind::LinkPath { target, label } => {
                let rewritten = label.rewrite_bottom_up(f)?;
                if rewritten.ptr_eq(label) {
                    self.clone()
                } else {
                    Inline::new(
                        InlineKind::LinkPath {
                            target: target.clone(),
                            label: rewritten,
                        },
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                }
            }
            InlineKind::Custom(custom) => {
                let mut changed = false;
                let mut next_props = Vec::with_capacity(custom.props.len());
                for (k, v) in custom.props.iter() {
                    let (nv, c) = v.rewrite_inlines(f)?;
                    changed |= c;
                    next_props.push((Arc::clone(k), nv));
                }
                let next_slot = match &custom.default_slot {
                    Some(slot) => {
                        let (ns, c) = slot.rewrite_inlines(f)?;
                        changed |= c;
                        Some(Box::new(ns))
                    }
                    None => None,
                };
                if changed {
                    Inline::new(
                        InlineKind::Custom(CustomNode {
                            module: Arc::clone(&custom.module),
                            name: Arc::clone(&custom.name),
                            props: Arc::from(next_props),
                            default_slot: next_slot,
                        }),
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                } else {
                    self.clone()
                }
            }
            InlineKind::Text(_)
            | InlineKind::Raw(_)
            | InlineKind::Math(_)
            | InlineKind::Image { .. }
            | InlineKind::ImagePath { .. } => self.clone(),
        };
        f(rebuilt)
    }
}

/// Shared immutable block content node.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Block(Arc<BlockNode>);

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BlockNode {
    pub kind: BlockKind,
    pub attrs: Attrs,
    pub span: Span,
}

impl PartialEq for BlockNode {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind && self.attrs == other.attrs
    }
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum BlockKind {
    /// Non-unwrapping document root boundary isolating document-level `@!`
    /// annotations (`BlockNode.attrs`) from body block-level `@` annotations.
    Document(Block),
    Fragment(Arc<[Block]>),
    Paragraph(Inline),
    Heading { level: u8, title: Inline },
    Callout { kind: Arc<str>, body: Block },
    CodeBlock { lang: Arc<str>, text: Arc<str> },
    List { ordered: bool, start: u64, items: Arc<[Block]> },
    ListItem(Block),
    Quote(Block),
    Divider,
    Table {
        headers: Arc<[Inline]>,
        alignments: Arc<[TableAlign]>,
        rows: Arc<[Arc<[Inline]>]>,
    },
    Math(Arc<str>),
    Custom(CustomNode),
    Div(Block),
    SectionBox(Block),
    Section { heading: Block, body: Block },
}

impl Block {
    pub fn new(kind: BlockKind, attrs: Attrs, span: Span) -> Self {
        Self(Arc::new(BlockNode { kind, attrs, span }))
    }

    /// Construct a non-unwrapping document root node carrying document-level
    /// metadata `attrs` completely isolated from `body`'s own block attributes.
    pub fn document(body: Block, attrs: Attrs, span: Span) -> Self {
        Self::new(BlockKind::Document(body), attrs, span)
    }

    /// Document-level annotations if this block is a `BlockKind::Document` root.
    pub fn doc_attrs(&self) -> Option<&Attrs> {
        match &self.0.kind {
            BlockKind::Document(_) => Some(&self.0.attrs),
            _ => None,
        }
    }

    /// Inner body block if this block is a `BlockKind::Document`, or `self` otherwise.
    pub fn doc_body(&self) -> &Block {
        match &self.0.kind {
            BlockKind::Document(body) => body,
            _ => self,
        }
    }

    pub fn node(&self) -> &BlockNode {
        &self.0
    }

    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn empty(span: Span) -> Self {
        Self::new(BlockKind::Fragment(Arc::from([])), Attrs::empty(), span)
    }

    /// Children safe to splice into a surrounding sequence. Annotated fragments
    /// retain their group boundary even as the only child of a document.
    pub fn ungrouped_children(&self) -> Option<&[Block]> {
        match &self.0.kind {
            BlockKind::Fragment(items) if self.0.attrs.is_empty() => Some(items),
            _ => None,
        }
    }

    /// Construct a canonical block fragment: unannotated child fragments
    /// flatten automatically, and an unannotated single-item fragment unwraps.
    pub fn fragment(items: Vec<Block>, attrs: Attrs, span: Span) -> Self {
        let mut flat = Vec::with_capacity(items.len());
        for item in items {
            if let Some(children) = item.ungrouped_children() {
                flat.extend(children.iter().cloned());
                continue;
            }
            flat.push(item);
        }
        if attrs.is_empty() && flat.len() == 1 {
            return flat.pop().expect("len == 1");
        }
        Self::new(BlockKind::Fragment(Arc::from(flat)), attrs, span)
    }

    pub fn concat(left: Block, right: Block, span: Span) -> Self {
        Self::fragment(vec![left, right], Attrs::empty(), span)
    }

    pub fn with_attr(&self, key: Arc<str>, value: Data) -> Self {
        Self(Arc::new(BlockNode {
            kind: self.0.kind.clone(),
            attrs: self.0.attrs.with(key, value),
            span: self.0.span,
        }))
    }

    pub fn with_attrs(&self, attrs: Attrs) -> Self {
        if attrs.is_empty() {
            return self.clone();
        }
        Self(Arc::new(BlockNode {
            kind: self.0.kind.clone(),
            attrs: self.0.attrs.extend_with(&attrs),
            span: self.0.span,
        }))
    }

    pub fn plain_text(&self) -> String {
        let mut parts = Vec::new();
        self.collect_plain_text(&mut parts);
        parts.join("\n")
    }

    fn collect_plain_text(&self, out: &mut Vec<String>) {
        match &self.0.kind {
            BlockKind::Fragment(children) => {
                for child in children.iter() {
                    child.collect_plain_text(out);
                }
            }
            BlockKind::Paragraph(inline) | BlockKind::Heading { title: inline, .. } => {
                out.push(inline.plain_text());
            }
            BlockKind::Document(body)
            | BlockKind::Callout { body, .. }
            | BlockKind::ListItem(body)
            | BlockKind::Quote(body)
            | BlockKind::Div(body)
            | BlockKind::SectionBox(body) => {
                body.collect_plain_text(out);
            }
            BlockKind::List { items, .. } => {
                for item in items.iter() {
                    item.collect_plain_text(out);
                }
            }
            BlockKind::CodeBlock { text, .. } | BlockKind::Math(text) => {
                out.push(text.to_string())
            }
            BlockKind::Table { headers, rows, .. } => {
                for cell in headers.iter() {
                    out.push(cell.plain_text());
                }
                for row in rows.iter() {
                    for cell in row.iter() {
                        out.push(cell.plain_text());
                    }
                }
            }
            BlockKind::Custom(custom) => {
                for (_, val) in custom.props.iter() {
                    val.collect_plain_text_block(out);
                }
                if let Some(slot) = &custom.default_slot {
                    slot.collect_plain_text_block(out);
                }
            }
            BlockKind::Divider => {}
            BlockKind::Section { heading, body } => {
                heading.collect_plain_text(out);
                body.collect_plain_text(out);
            }
        }
    }

    pub fn headings(&self) -> Vec<(u8, String)> {
        let mut out = Vec::new();
        self.collect_headings(&mut out);
        out
    }

    fn collect_headings(&self, out: &mut Vec<(u8, String)>) {
        match &self.0.kind {
            BlockKind::Fragment(children) => {
                for child in children.iter() {
                    child.collect_headings(out);
                }
            }
            BlockKind::Heading { level, title } => out.push((*level, title.plain_text())),
            BlockKind::Document(body)
            | BlockKind::Callout { body, .. }
            | BlockKind::ListItem(body)
            | BlockKind::Quote(body)
            | BlockKind::Div(body)
            | BlockKind::SectionBox(body) => body.collect_headings(out),
            BlockKind::List { items, .. } => {
                for item in items.iter() {
                    item.collect_headings(out);
                }
            }
            BlockKind::Custom(custom) => {
                for (_, val) in custom.props.iter() {
                    val.collect_headings(out);
                }
                if let Some(slot) = &custom.default_slot {
                    slot.collect_headings(out);
                }
            }
            BlockKind::Section { heading, body } => {
                heading.collect_headings(out);
                body.collect_headings(out);
            }
            BlockKind::Paragraph(_)
            | BlockKind::CodeBlock { .. }
            | BlockKind::Table { .. }
            | BlockKind::Math(_)
            | BlockKind::Divider => {}
        }
    }

    pub fn links(&self) -> Vec<(Arc<str>, Span)> {
        let mut out = Vec::new();
        self.collect_links(&mut out);
        out
    }

    fn collect_links(&self, out: &mut Vec<(Arc<str>, Span)>) {
        match &self.0.kind {
            BlockKind::Fragment(children) => {
                for child in children.iter() {
                    child.collect_links(out);
                }
            }
            BlockKind::Paragraph(inline) | BlockKind::Heading { title: inline, .. } => {
                inline.collect_links(out);
            }
            BlockKind::Document(body)
            | BlockKind::Callout { body, .. }
            | BlockKind::ListItem(body)
            | BlockKind::Quote(body)
            | BlockKind::Div(body)
            | BlockKind::SectionBox(body) => body.collect_links(out),
            BlockKind::List { items, .. } => {
                for item in items.iter() {
                    item.collect_links(out);
                }
            }
            BlockKind::Table { headers, rows, .. } => {
                for cell in headers.iter() {
                    cell.collect_links(out);
                }
                for row in rows.iter() {
                    for cell in row.iter() {
                        cell.collect_links(out);
                    }
                }
            }
            BlockKind::Custom(custom) => {
                for (_, val) in custom.props.iter() {
                    val.collect_links(out);
                }
                if let Some(slot) = &custom.default_slot {
                    slot.collect_links(out);
                }
            }
            BlockKind::Section { heading, body } => {
                heading.collect_links(out);
                body.collect_links(out);
            }
            BlockKind::CodeBlock { .. } | BlockKind::Math(_) | BlockKind::Divider => {}
        }
    }

    pub fn images(&self) -> Vec<(Arc<str>, Arc<str>, Span)> {
        let mut out = Vec::new();
        self.collect_images(&mut out);
        out
    }

    fn collect_images(&self, out: &mut Vec<(Arc<str>, Arc<str>, Span)>) {
        match &self.0.kind {
            BlockKind::Fragment(children) => {
                for child in children.iter() {
                    child.collect_images(out);
                }
            }
            BlockKind::Paragraph(inline) | BlockKind::Heading { title: inline, .. } => {
                inline.collect_images(out);
            }
            BlockKind::Document(body)
            | BlockKind::Callout { body, .. }
            | BlockKind::ListItem(body)
            | BlockKind::Quote(body)
            | BlockKind::Div(body)
            | BlockKind::SectionBox(body) => body.collect_images(out),
            BlockKind::List { items, .. } => {
                for item in items.iter() {
                    item.collect_images(out);
                }
            }
            BlockKind::Table { headers, rows, .. } => {
                for cell in headers.iter() {
                    cell.collect_images(out);
                }
                for row in rows.iter() {
                    for cell in row.iter() {
                        cell.collect_images(out);
                    }
                }
            }
            BlockKind::Custom(custom) => {
                for (_, val) in custom.props.iter() {
                    val.collect_images(out);
                }
                if let Some(slot) = &custom.default_slot {
                    slot.collect_images(out);
                }
            }
            BlockKind::Section { heading, body } => {
                heading.collect_images(out);
                body.collect_images(out);
            }
            BlockKind::CodeBlock { .. } | BlockKind::Math(_) | BlockKind::Divider => {}
        }
    }

    pub fn ids(&self) -> Vec<(Arc<str>, Span)> {
        let mut out = Vec::new();
        self.collect_ids(&mut out);
        out
    }

    fn collect_ids(&self, out: &mut Vec<(Arc<str>, Span)>) {
        if let Some(Data::String(id)) = self.0.attrs.get("id") {
            out.push((Arc::clone(id), self.0.span));
        }
        match &self.0.kind {
            BlockKind::Document(body) => body.collect_ids(out),
            BlockKind::Fragment(children) => {
                for child in children.iter() {
                    child.collect_ids(out);
                }
            }
            BlockKind::Paragraph(inline) | BlockKind::Heading { title: inline, .. } => {
                inline.collect_ids(out);
            }
            BlockKind::Callout { body, .. }
            | BlockKind::ListItem(body)
            | BlockKind::Quote(body)
            | BlockKind::Div(body)
            | BlockKind::SectionBox(body) => body.collect_ids(out),
            BlockKind::List { items, .. } => {
                for item in items.iter() {
                    item.collect_ids(out);
                }
            }
            BlockKind::Table { headers, rows, .. } => {
                for cell in headers.iter() {
                    cell.collect_ids(out);
                }
                for row in rows.iter() {
                    for cell in row.iter() {
                        cell.collect_ids(out);
                    }
                }
            }
            BlockKind::Custom(custom) => {
                for (_, val) in custom.props.iter() {
                    val.collect_ids(out);
                }
                if let Some(slot) = &custom.default_slot {
                    slot.collect_ids(out);
                }
            }
            BlockKind::Section { heading, body } => {
                heading.collect_ids(out);
                body.collect_ids(out);
            }
            BlockKind::CodeBlock { .. } | BlockKind::Math(_) | BlockKind::Divider => {}
        }
    }

    /// Fold flat headings and subsequent sibling blocks into nested `Section`
    /// nodes by heading level. Pure library operation decoupled from parsing.
    ///
    /// Preserves `BlockKind::Document` boundaries (even when document attrs are
    /// empty) and lifts only explicitly section-scoped anchor attributes (`id`
    /// in anonymous dict attrs) from `Heading` to `Section`, keeping all other
    /// heading annotations on the `Heading`.
    pub fn sectionize(&self) -> Block {
        if let BlockKind::Document(body) = &self.0.kind {
            let sectioned = body.sectionize();
            if sectioned.ptr_eq(body) {
                return self.clone();
            }
            return Block::document(sectioned, self.0.attrs.clone(), self.0.span);
        }

        let items = self
            .ungrouped_children()
            .unwrap_or(std::slice::from_ref(self));

        struct OpenSection {
            level: u8,
            heading: Block,
            body: Vec<Block>,
        }

        let mut root: Vec<Block> = Vec::new();
        let mut stack: Vec<OpenSection> = Vec::new();

        let close_top = |stack: &mut Vec<OpenSection>, root: &mut Vec<Block>| {
            let section = stack.pop().expect("non-empty section stack");
            let span = section.heading.0.span;
            let (section_attrs, heading_attrs) = section.heading.0.attrs.split_section_anchor();
            let clean_heading = if section_attrs.is_empty() {
                section.heading
            } else {
                Block::new(section.heading.0.kind.clone(), heading_attrs, span)
            };
            let body = Block::fragment(section.body, Attrs::empty(), span);
            let node = Block::new(
                BlockKind::Section {
                    heading: clean_heading,
                    body,
                },
                section_attrs,
                span,
            );
            if let Some(parent) = stack.last_mut() {
                parent.body.push(node);
            } else {
                root.push(node);
            }
        };

        for item in items.iter().cloned() {
            let item = match &item.0.kind {
                BlockKind::Div(body) => {
                    let s = body.sectionize();
                    if s.ptr_eq(body) {
                        item
                    } else {
                        Block::new(BlockKind::Div(s), item.0.attrs.clone(), item.0.span)
                    }
                }
                BlockKind::SectionBox(body) => {
                    let s = body.sectionize();
                    if s.ptr_eq(body) {
                        item
                    } else {
                        Block::new(BlockKind::SectionBox(s), item.0.attrs.clone(), item.0.span)
                    }
                }
                _ => item,
            };
            if let BlockKind::Heading { level, .. } = item.0.kind {
                while stack.last().is_some_and(|top| top.level >= level) {
                    close_top(&mut stack, &mut root);
                }
                stack.push(OpenSection {
                    level,
                    heading: item,
                    body: Vec::new(),
                });
            } else if let Some(parent) = stack.last_mut() {
                parent.body.push(item);
            } else {
                root.push(item);
            }
        }
        while !stack.is_empty() {
            close_top(&mut stack, &mut root);
        }

        Block::fragment(root, Attrs::empty(), self.0.span)
    }

    pub fn rewrite_inlines<E>(
        &self,
        f: &mut impl FnMut(Inline) -> Result<Inline, E>,
    ) -> Result<Block, E> {
        Ok(match &self.0.kind {
            BlockKind::Document(body) => {
                let rewritten = body.rewrite_inlines(f)?;
                if rewritten.ptr_eq(body) {
                    self.clone()
                } else {
                    Block::document(rewritten, self.0.attrs.clone(), self.0.span)
                }
            }
            BlockKind::Fragment(children) => {
                let mut changed = false;
                let mut next = Vec::with_capacity(children.len());
                for child in children.iter() {
                    let rewritten = child.rewrite_inlines(f)?;
                    if !rewritten.ptr_eq(child) {
                        changed = true;
                    }
                    next.push(rewritten);
                }
                if changed {
                    Block::fragment(next, self.0.attrs.clone(), self.0.span)
                } else {
                    self.clone()
                }
            }
            BlockKind::Paragraph(inline) => {
                let rewritten = inline.rewrite_bottom_up(f)?;
                if rewritten.ptr_eq(inline) {
                    self.clone()
                } else {
                    Block::new(
                        BlockKind::Paragraph(rewritten),
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                }
            }
            BlockKind::Heading { level, title } => {
                let rewritten = title.rewrite_bottom_up(f)?;
                if rewritten.ptr_eq(title) {
                    self.clone()
                } else {
                    Block::new(
                        BlockKind::Heading {
                            level: *level,
                            title: rewritten,
                        },
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                }
            }
            BlockKind::Callout { kind, body } => {
                let rewritten = body.rewrite_inlines(f)?;
                if rewritten.ptr_eq(body) {
                    self.clone()
                } else {
                    Block::new(
                        BlockKind::Callout {
                            kind: Arc::clone(kind),
                            body: rewritten,
                        },
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                }
            }
            BlockKind::List { ordered, start, items } => {
                let mut changed = false;
                let mut next = Vec::with_capacity(items.len());
                for item in items.iter() {
                    let rewritten = item.rewrite_inlines(f)?;
                    if !rewritten.ptr_eq(item) {
                        changed = true;
                    }
                    next.push(rewritten);
                }
                if changed {
                    Block::new(
                        BlockKind::List {
                            ordered: *ordered,
                            start: *start,
                            items: Arc::from(next),
                        },
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                } else {
                    self.clone()
                }
            }
            BlockKind::ListItem(body) => {
                let rewritten = body.rewrite_inlines(f)?;
                if rewritten.ptr_eq(body) {
                    self.clone()
                } else {
                    Block::new(
                        BlockKind::ListItem(rewritten),
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                }
            }
            BlockKind::Quote(body) => {
                let rewritten = body.rewrite_inlines(f)?;
                if rewritten.ptr_eq(body) {
                    self.clone()
                } else {
                    Block::new(
                        BlockKind::Quote(rewritten),
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                }
            }
            BlockKind::Div(body) => {
                let rewritten = body.rewrite_inlines(f)?;
                if rewritten.ptr_eq(body) {
                    self.clone()
                } else {
                    Block::new(
                        BlockKind::Div(rewritten),
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                }
            }
            BlockKind::SectionBox(body) => {
                let rewritten = body.rewrite_inlines(f)?;
                if rewritten.ptr_eq(body) {
                    self.clone()
                } else {
                    Block::new(
                        BlockKind::SectionBox(rewritten),
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                }
            }
            BlockKind::Section { heading, body } => {
                let h = heading.rewrite_inlines(f)?;
                let b = body.rewrite_inlines(f)?;
                if h.ptr_eq(heading) && b.ptr_eq(body) {
                    self.clone()
                } else {
                    Block::new(
                        BlockKind::Section { heading: h, body: b },
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                }
            }
            BlockKind::Table {
                headers,
                alignments,
                rows,
            } => {
                let mut changed = false;
                let mut next_headers = Vec::with_capacity(headers.len());
                for cell in headers.iter() {
                    let r = cell.rewrite_bottom_up(f)?;
                    if !r.ptr_eq(cell) {
                        changed = true;
                    }
                    next_headers.push(r);
                }
                let mut next_rows = Vec::with_capacity(rows.len());
                for row in rows.iter() {
                    let mut next_row = Vec::with_capacity(row.len());
                    for cell in row.iter() {
                        let r = cell.rewrite_bottom_up(f)?;
                        if !r.ptr_eq(cell) {
                            changed = true;
                        }
                        next_row.push(r);
                    }
                    next_rows.push(Arc::from(next_row));
                }
                if changed {
                    Block::new(
                        BlockKind::Table {
                            headers: Arc::from(next_headers),
                            alignments: Arc::clone(alignments),
                            rows: Arc::from(next_rows),
                        },
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                } else {
                    self.clone()
                }
            }
            BlockKind::Custom(custom) => {
                let mut changed = false;
                let mut next_props = Vec::with_capacity(custom.props.len());
                for (k, v) in custom.props.iter() {
                    let (nv, c) = v.rewrite_inlines(f)?;
                    changed |= c;
                    next_props.push((Arc::clone(k), nv));
                }
                let next_slot = match &custom.default_slot {
                    Some(slot) => {
                        let (ns, c) = slot.rewrite_inlines(f)?;
                        changed |= c;
                        Some(Box::new(ns))
                    }
                    None => None,
                };
                if changed {
                    Block::new(
                        BlockKind::Custom(CustomNode {
                            module: Arc::clone(&custom.module),
                            name: Arc::clone(&custom.name),
                            props: Arc::from(next_props),
                            default_slot: next_slot,
                        }),
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                } else {
                    self.clone()
                }
            }
            BlockKind::CodeBlock { .. } | BlockKind::Math(_) | BlockKind::Divider => self.clone(),
        })
    }

    pub fn rewrite_blocks<E>(
        &self,
        f: &mut impl FnMut(Block) -> Result<Block, E>,
    ) -> Result<Block, E> {
        let rebuilt = match &self.0.kind {
            BlockKind::Document(body) => {
                let rewritten = body.rewrite_blocks(f)?;
                if rewritten.ptr_eq(body) {
                    self.clone()
                } else {
                    Block::document(rewritten, self.0.attrs.clone(), self.0.span)
                }
            }
            BlockKind::Fragment(children) => {
                let mut changed = false;
                let mut next = Vec::with_capacity(children.len());
                for child in children.iter() {
                    let rewritten = child.rewrite_blocks(f)?;
                    if !rewritten.ptr_eq(child) {
                        changed = true;
                    }
                    next.push(rewritten);
                }
                if changed {
                    Block::fragment(next, self.0.attrs.clone(), self.0.span)
                } else {
                    self.clone()
                }
            }
            BlockKind::Callout { kind, body } => {
                let rewritten = body.rewrite_blocks(f)?;
                if rewritten.ptr_eq(body) {
                    self.clone()
                } else {
                    Block::new(
                        BlockKind::Callout {
                            kind: Arc::clone(kind),
                            body: rewritten,
                        },
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                }
            }
            BlockKind::List { ordered, start, items } => {
                let mut changed = false;
                let mut next = Vec::with_capacity(items.len());
                for item in items.iter() {
                    let rewritten = item.rewrite_blocks(f)?;
                    if !rewritten.ptr_eq(item) {
                        changed = true;
                    }
                    next.push(rewritten);
                }
                if changed {
                    Block::new(
                        BlockKind::List {
                            ordered: *ordered,
                            start: *start,
                            items: Arc::from(next),
                        },
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                } else {
                    self.clone()
                }
            }
            BlockKind::ListItem(body) => {
                let rewritten = body.rewrite_blocks(f)?;
                if rewritten.ptr_eq(body) {
                    self.clone()
                } else {
                    Block::new(
                        BlockKind::ListItem(rewritten),
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                }
            }
            BlockKind::Quote(body) => {
                let rewritten = body.rewrite_blocks(f)?;
                if rewritten.ptr_eq(body) {
                    self.clone()
                } else {
                    Block::new(
                        BlockKind::Quote(rewritten),
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                }
            }
            BlockKind::Div(body) => {
                let rewritten = body.rewrite_blocks(f)?;
                if rewritten.ptr_eq(body) {
                    self.clone()
                } else {
                    Block::new(
                        BlockKind::Div(rewritten),
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                }
            }
            BlockKind::SectionBox(body) => {
                let rewritten = body.rewrite_blocks(f)?;
                if rewritten.ptr_eq(body) {
                    self.clone()
                } else {
                    Block::new(
                        BlockKind::SectionBox(rewritten),
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                }
            }
            BlockKind::Custom(custom) => {
                let mut changed = false;
                let mut next_props = Vec::with_capacity(custom.props.len());
                for (k, v) in custom.props.iter() {
                    let (nv, c) = v.rewrite_blocks(f)?;
                    changed |= c;
                    next_props.push((Arc::clone(k), nv));
                }
                let next_slot = match &custom.default_slot {
                    Some(slot) => {
                        let (ns, c) = slot.rewrite_blocks(f)?;
                        changed |= c;
                        Some(Box::new(ns))
                    }
                    None => None,
                };
                if changed {
                    Block::new(
                        BlockKind::Custom(CustomNode {
                            module: Arc::clone(&custom.module),
                            name: Arc::clone(&custom.name),
                            props: Arc::from(next_props),
                            default_slot: next_slot,
                        }),
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                } else {
                    self.clone()
                }
            }
            BlockKind::Section { heading, body } => {
                let h = heading.rewrite_blocks(f)?;
                let b = body.rewrite_blocks(f)?;
                if h.ptr_eq(heading) && b.ptr_eq(body) {
                    self.clone()
                } else {
                    Block::new(
                        BlockKind::Section { heading: h, body: b },
                        self.0.attrs.clone(),
                        self.0.span,
                    )
                }
            }
            BlockKind::Paragraph(_)
            | BlockKind::Heading { .. }
            | BlockKind::CodeBlock { .. }
            | BlockKind::Table { .. }
            | BlockKind::Math(_)
            | BlockKind::Divider => self.clone(),
        };
        f(rebuilt)
    }
}

fn fmt_attrs(attrs: &Attrs, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    for item in attrs.items() {
        match item {
            Data::Dict(entries) => {
                write!(f, "@{{")?;
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{k}: {v}")?;
                }
                write!(f, "}}")?;
            }
            other => write!(f, "@{other}")?,
        }
    }
    Ok(())
}

impl fmt::Display for Inline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt_attrs(&self.0.attrs, f)?;
        match &self.0.kind {
            InlineKind::Fragment(children) => {
                write!(f, "Fragment[")?;
                for (i, child) in children.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{child}")?;
                }
                write!(f, "]")
            }
            InlineKind::Text(s) => write!(f, "Text({s:?})"),
            InlineKind::Strong(inner) => write!(f, "Strong({inner})"),
            InlineKind::Emph(inner) => write!(f, "Emph({inner})"),
            InlineKind::Strike(inner) => write!(f, "Strike({inner})"),
            InlineKind::Underline(inner) => write!(f, "Underline({inner})"),
            InlineKind::Raw(s) => write!(f, "Raw({s:?})"),
            InlineKind::Math(s) => write!(f, "Math({s:?})"),
            InlineKind::Link { target, label } => write!(f, "Link({target:?}, {label})"),
            InlineKind::WikiLink { target, label } => write!(f, "WikiLink({target:?}, {label})"),
            InlineKind::LinkPath { target, label } => write!(f, "LinkPath({target}, {label})"),
            InlineKind::Image { target, alt } => write!(f, "Image({target:?}, {alt:?})"),
            InlineKind::ImagePath { target, alt } => write!(f, "ImagePath({target}, {alt:?})"),
            InlineKind::Custom(c) => write!(f, "Custom({}::{})", c.module, c.name),
        }
    }
}

impl fmt::Display for Block {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt_attrs(&self.0.attrs, f)?;
        match &self.0.kind {
            BlockKind::Document(body) => write!(f, "Document({body})"),
            BlockKind::Fragment(children) => {
                write!(f, "BlockFragment[")?;
                for (i, child) in children.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{child}")?;
                }
                write!(f, "]")
            }
            BlockKind::Paragraph(inline) => write!(f, "Paragraph({inline})"),
            BlockKind::Heading { level, title } => write!(f, "Heading(h{level}, {title})"),
            BlockKind::Callout { kind, body } => write!(f, "Callout({kind:?}, {body})"),
            BlockKind::CodeBlock { lang, text } => write!(f, "CodeBlock({lang:?}, {text:?})"),
            BlockKind::List { ordered, items, .. } => {
                write!(f, "{}[", if *ordered { "OrderedList" } else { "List" })?;
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{item}")?;
                }
                write!(f, "]")
            }
            BlockKind::ListItem(body) => write!(f, "ListItem({body})"),
            BlockKind::Quote(body) => write!(f, "Quote({body})"),
            BlockKind::Divider => write!(f, "Divider"),
            BlockKind::Table { headers, rows, .. } => {
                write!(f, "Table({} cols, {} rows)", headers.len(), rows.len())
            }
            BlockKind::Math(s) => write!(f, "BlockMath({s:?})"),
            BlockKind::Custom(c) => write!(f, "CustomBlock({}::{})", c.module, c.name),
            BlockKind::Div(body) => write!(f, "Div({body})"),
            BlockKind::SectionBox(body) => write!(f, "SectionBox({body})"),
            BlockKind::Section { heading, body } => write!(f, "Section({heading}, {body})"),
        }
    }
}
