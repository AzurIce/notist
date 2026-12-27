//! Shared `notist_core::Block` / `Inline` to HTML renderer with host hooks.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

use notist_core::{
    Attrs, Block, BlockKind, CustomNode, CustomValue, Data, Inline, InlineKind, ResourcePath, Span,
    StructFields, TableAlign, heading_slug,
};

use crate::{
    Annotations, RenderNode, code_language, escape_attribute, escape_text, is_audio_url,
    is_safe_url, is_video_url,
};

/// Customization hooks for host-specific HTML rendering (SSG routing, deferred link slots,
/// Web Component tag resolution, editor math/asset handling, etc.).
pub trait RenderHooks {
    /// Optional nominal handlers applied before tag selection and host overrides.
    fn annotations(&self) -> Option<&Annotations> {
        None
    }

    /// Return the next heading/section `id` attribute (consumed in pre-order for `Section`
    /// and standalone `Heading` nodes). Defaults to `None`.
    fn next_heading_id(&mut self) -> Option<&str> {
        None
    }

    /// Resolve an optional Web Component custom element tag for a `CustomNode`.
    /// When `None`, falls back to `<div/span class="notist-component notist-{name}" ...>`.
    fn web_component_tag(&self, _custom: &CustomNode) -> Option<&str> {
        None
    }

    /// Resolve a workspace-relative [`ResourcePath`] into a host URL suitable for
    /// rendering inside `CustomNode` HTML attributes. Returns `None` when no
    /// public URL mapping is available (such as standalone rendering or private
    /// workspace paths).
    fn resolve_path(&mut self, _path: &ResourcePath) -> Option<String> {
        None
    }

    /// Validate a URL returned by [`Self::resolve_path`]. Defaults to [`is_safe_url`].
    /// Host preview environments with trusted custom asset schemes (such as
    /// `celestite-file://`) may override this while still rejecting dangerous
    /// schemes (`javascript:`, `vbscript:`, `data:`).
    fn is_safe_resolved_url(&self, url: &str) -> bool {
        is_safe_url(url)
    }

    /// Render a `Link` inline node with a `String` target. Implementations may call [`render_inline_to`] to render `label`.
    fn render_link(
        &mut self,
        target: &str,
        label: &Inline,
        attrs: &HtmlAttrBuilder,
        out: &mut String,
    ) where
        Self: Sized,
    {
        if is_safe_url(target) {
            let _ = write!(out, "<a href=\"{}\"", escape_attribute(target));
            attrs.write_to(out);
            out.push('>');
            render_inline_to(label, self, out);
            out.push_str("</a>");
        } else {
            render_inline_to(label, self, out);
        }
    }

    /// Render a `WikiLink` inline node (`[[target]]` / `[[target|label]]`).
    /// Defaults to delegating to [`Self::render_link`]; workspace-aware renderers
    /// (LSP preview, SSG) override this to resolve extensionless shortest-unique-suffix targets.
    fn render_wikilink(
        &mut self,
        target: &str,
        label: &Inline,
        attrs: &HtmlAttrBuilder,
        out: &mut String,
    ) where
        Self: Sized,
    {
        self.render_link(target, label, attrs, out);
    }

    /// Render a `LinkPath` inline node whose target is a typed [`ResourcePath`].
    /// Resolves `target` through [`Self::resolve_path`] + [`Self::is_safe_resolved_url`],
    /// never leaking raw internal paths when unmapped.
    fn render_link_path(
        &mut self,
        target: &ResourcePath,
        label: &Inline,
        attrs: &HtmlAttrBuilder,
        out: &mut String,
    ) where
        Self: Sized,
    {
        if let Some(url) = resolve_safe_path(target, self) {
            let _ = write!(out, "<a href=\"{}\"", escape_attribute(&url));
            attrs.write_to(out);
            out.push('>');
            render_inline_to(label, self, out);
            out.push_str("</a>");
        } else {
            render_inline_to(label, self, out);
        }
    }

    /// Render an `Image` inline node with a `String` target.
    fn render_image(&mut self, target: &str, alt: &str, attrs: &HtmlAttrBuilder, out: &mut String) {
        if is_safe_url(target) {
            if is_video_url(target) {
                write_video_tag(target, alt, attrs, out);
            } else if is_audio_url(target) {
                write_audio_tag(target, alt, attrs, out);
            } else {
                let _ = write!(
                    out,
                    "<img src=\"{}\" alt=\"{}\" loading=\"lazy\" decoding=\"async\"",
                    escape_attribute(target),
                    escape_attribute(alt)
                );
                attrs.write_to(out);
                out.push('>');
            }
        }
    }

    /// Render an `ImagePath` inline node whose target is a typed [`ResourcePath`].
    /// Resolves `target` through [`Self::resolve_path`] + [`Self::is_safe_resolved_url`],
    /// never leaking raw internal paths when unmapped.
    fn render_image_path(
        &mut self,
        target: &ResourcePath,
        alt: &str,
        attrs: &HtmlAttrBuilder,
        out: &mut String,
    ) where
        Self: Sized,
    {
        if let Some(url) = resolve_safe_path(target, self) {
            if is_video_url(target.rel()) || is_video_url(&url) {
                write_video_tag(&url, alt, attrs, out);
            } else if is_audio_url(target.rel()) || is_audio_url(&url) {
                write_audio_tag(&url, alt, attrs, out);
            } else {
                let _ = write!(
                    out,
                    "<img src=\"{}\" alt=\"{}\" loading=\"lazy\" decoding=\"async\"",
                    escape_attribute(&url),
                    escape_attribute(alt)
                );
                attrs.write_to(out);
                out.push('>');
            }
        }
    }

    /// Render a `BlockKind::Math` or `InlineKind::Math` node.
    fn render_math(
        &mut self,
        expr: &str,
        is_block: bool,
        attrs: &HtmlAttrBuilder,
        out: &mut String,
    ) {
        let tag = if is_block { "div" } else { "span" };
        let _ = write!(out, "<{tag}");
        let mut builder = HtmlAttrBuilder::new();
        builder.push_class("notist-math");
        builder.merge(attrs);
        builder.write_to(out);
        out.push('>');
        out.push_str(&escape_text(expr));
        let _ = write!(out, "</{tag}>");
    }

    /// Render a `BlockKind::Math` node with its source [`Span`].
    /// Defaults to forwarding to [`Self::render_math`].
    fn render_block_math(
        &mut self,
        expr: &str,
        attrs: &HtmlAttrBuilder,
        span: Span,
        out: &mut String,
    ) {
        let _ = span;
        self.render_math(expr, true, attrs, out);
    }

    /// Optional extra HTML attributes emitted on block elements for their source [`Span`]
    /// (e.g. `data-notist-line` / `data-notist-start` for editor preview synchronization).
    fn write_block_span_attrs(&self, _span: Span, _out: &mut String) {}

    /// Highlight a fenced code block for `lang`. Defaults to `notist_html::highlight::highlight_str`
    /// when the `highlight` feature is enabled, or `None` otherwise.
    fn highlight_code(&mut self, lang: &str, text: &str) -> Option<String> {
        #[cfg(feature = "highlight")]
        {
            crate::highlight::highlight_str(lang, text)
        }
        #[cfg(not(feature = "highlight"))]
        {
            let _ = (lang, text);
            None
        }
    }
}

/// Write a native HTML `<video>` element with standard playback attributes,
/// optional escaped `aria-label` (when `alt` is non-empty and not overridden by
/// `attrs`), and any additional projected `attrs`.
pub fn write_video_tag(src: &str, alt: &str, attrs: &HtmlAttrBuilder, out: &mut String) {
    let _ = write!(
        out,
        "<video controls preload=\"metadata\" playsinline src=\"{}\"",
        escape_attribute(src)
    );
    if !alt.is_empty() && !attrs.has_attr("aria-label") {
        let _ = write!(out, " aria-label=\"{}\"", escape_attribute(alt));
    }
    attrs.write_to(out);
    out.push_str("></video>");
}

/// Write a native HTML `<audio>` element with standard playback attributes,
/// optional escaped `aria-label` (when `alt` is non-empty and not overridden by
/// `attrs`), and any additional projected `attrs`.
pub fn write_audio_tag(src: &str, alt: &str, attrs: &HtmlAttrBuilder, out: &mut String) {
    let _ = write!(
        out,
        "<audio controls preload=\"metadata\" src=\"{}\"",
        escape_attribute(src)
    );
    if !alt.is_empty() && !attrs.has_attr("aria-label") {
        let _ = write!(out, " aria-label=\"{}\"", escape_attribute(alt));
    }
    attrs.write_to(out);
    out.push_str("></audio>");
}

/// Default no-op hooks for standalone `Block` / `Inline` HTML rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultRenderHooks;

impl RenderHooks for DefaultRenderHooks {}

/// Render a [`Block`] to an HTML string using [`DefaultRenderHooks`].
pub fn render_block(block: &Block) -> String {
    let mut out = String::new();
    let mut hooks = DefaultRenderHooks;
    render_block_to(block, &mut hooks, &mut out);
    out
}

/// Render an [`Inline`] to an HTML string using [`DefaultRenderHooks`].
pub fn render_inline(inline: &Inline) -> String {
    let mut out = String::new();
    let mut hooks = DefaultRenderHooks;
    render_inline_to(inline, &mut hooks, &mut out);
    out
}

/// Collect unique `(module_virtual_path, name)` custom component nodes used in `block`.
pub fn collect_custom_nodes(block: &Block) -> BTreeSet<(String, String)> {
    fn walk_custom_value(val: &CustomValue, out: &mut BTreeSet<(String, String)>) {
        match val {
            CustomValue::Inline(i) => walk_inline(i, out),
            CustomValue::Block(b) => walk_block(b, out),
            CustomValue::DataList(items) | CustomValue::ContentList(items) => {
                for item in items.iter() {
                    walk_custom_value(item, out);
                }
            }
            _ => {}
        }
    }

    fn walk_inline(inline: &Inline, out: &mut BTreeSet<(String, String)>) {
        match &inline.node().kind {
            InlineKind::Fragment(children) => {
                for child in children.iter() {
                    walk_inline(child, out);
                }
            }
            InlineKind::Strong(inner)
            | InlineKind::Emph(inner)
            | InlineKind::Strike(inner)
            | InlineKind::Underline(inner)
            | InlineKind::Link { label: inner, .. }
            | InlineKind::WikiLink { label: inner, .. }
            | InlineKind::LinkPath { label: inner, .. } => walk_inline(inner, out),
            InlineKind::Custom(custom) => {
                out.insert((custom.module.to_string(), custom.name.to_string()));
                for (_, val) in custom.props.iter() {
                    walk_custom_value(val, out);
                }
                if let Some(slot) = &custom.default_slot {
                    walk_custom_value(slot, out);
                }
            }
            InlineKind::Text(_)
            | InlineKind::Raw(_)
            | InlineKind::Math(_)
            | InlineKind::Image { .. }
            | InlineKind::ImagePath { .. } => {}
        }
    }

    fn walk_block(block: &Block, out: &mut BTreeSet<(String, String)>) {
        match &block.node().kind {
            BlockKind::Fragment(children) | BlockKind::List { items: children, .. } => {
                for child in children.iter() {
                    walk_block(child, out);
                }
            }
            BlockKind::Paragraph(inline) | BlockKind::Heading { title: inline, .. } => {
                walk_inline(inline, out);
            }
            BlockKind::Section { heading, body } => {
                walk_block(heading, out);
                walk_block(body, out);
            }
            BlockKind::Document(body)
            | BlockKind::Callout { body, .. }
            | BlockKind::ListItem(body)
            | BlockKind::Quote(body)
            | BlockKind::Div(body)
            | BlockKind::SectionBox(body) => walk_block(body, out),
            BlockKind::Table { headers, rows, .. } => {
                for cell in headers.iter() {
                    walk_inline(cell, out);
                }
                for row in rows.iter() {
                    for cell in row.iter() {
                        walk_inline(cell, out);
                    }
                }
            }
            BlockKind::Custom(custom) => {
                out.insert((custom.module.to_string(), custom.name.to_string()));
                for (_, val) in custom.props.iter() {
                    walk_custom_value(val, out);
                }
                if let Some(slot) = &custom.default_slot {
                    walk_custom_value(slot, out);
                }
            }
            BlockKind::Math(_) | BlockKind::CodeBlock { .. } | BlockKind::Divider => {}
        }
    }

    let mut out = BTreeSet::new();
    walk_block(block, &mut out);
    out
}

/// Collect all [`ResourcePath`] references in `block` together with their
/// owning AST node [`Span`] (in pre-order, deduplicating by `(path, span)`).
pub fn collect_resource_paths_with_spans(block: &Block) -> Vec<(ResourcePath, Span)> {
    fn walk_data(data: &Data, span: Span, out: &mut Vec<(ResourcePath, Span)>) {
        match data {
            Data::Path(p) => {
                out.push((p.clone(), span));
            }
            Data::List(items) => {
                for item in items.iter() {
                    walk_data(item, span, out);
                }
            }
            Data::Dict(entries) => {
                for (_, v) in entries.iter() {
                    walk_data(v, span, out);
                }
            }
            Data::Struct(_, fields) => match fields {
                StructFields::Unit => {}
                StructFields::Tuple(items) => {
                    for item in items.iter() {
                        walk_data(item, span, out);
                    }
                }
                StructFields::Named(entries) => {
                    for (_, v) in entries.iter() {
                        walk_data(v, span, out);
                    }
                }
            },
            Data::Unit | Data::Bool(_) | Data::Int(_) | Data::Float(_) | Data::String(_) => {}
        }
    }

    fn walk_attrs(attrs: &Attrs, span: Span, out: &mut Vec<(ResourcePath, Span)>) {
        for item in attrs.items() {
            walk_data(item, span, out);
        }
    }

    fn walk_custom_value(val: &CustomValue, span: Span, out: &mut Vec<(ResourcePath, Span)>) {
        match val {
            CustomValue::Path(p) => {
                out.push((p.clone(), span));
            }
            CustomValue::Data(d) => walk_data(d, span, out),
            CustomValue::Inline(i) => walk_inline(i, out),
            CustomValue::Block(b) => walk_block(b, out),
            CustomValue::DataList(items) | CustomValue::ContentList(items) => {
                for item in items.iter() {
                    walk_custom_value(item, span, out);
                }
            }
            _ => {}
        }
    }

    fn walk_inline(inline: &Inline, out: &mut Vec<(ResourcePath, Span)>) {
        let node = inline.node();
        let span = node.span;
        walk_attrs(&node.attrs, span, out);
        match &node.kind {
            InlineKind::Fragment(children) => {
                for child in children.iter() {
                    walk_inline(child, out);
                }
            }
            InlineKind::Strong(inner)
            | InlineKind::Emph(inner)
            | InlineKind::Strike(inner)
            | InlineKind::Underline(inner)
            | InlineKind::Link { label: inner, .. }
            | InlineKind::WikiLink { label: inner, .. } => walk_inline(inner, out),
            InlineKind::LinkPath { target, label } => {
                out.push((target.clone(), span));
                walk_inline(label, out);
            }
            InlineKind::ImagePath { target, .. } => {
                out.push((target.clone(), span));
            }
            InlineKind::Custom(custom) => {
                for (_, val) in custom.props.iter() {
                    walk_custom_value(val, span, out);
                }
                if let Some(slot) = &custom.default_slot {
                    walk_custom_value(slot, span, out);
                }
            }
            InlineKind::Text(_)
            | InlineKind::Raw(_)
            | InlineKind::Math(_)
            | InlineKind::Image { .. } => {}
        }
    }

    fn walk_block(block: &Block, out: &mut Vec<(ResourcePath, Span)>) {
        let node = block.node();
        let span = node.span;
        walk_attrs(&node.attrs, span, out);
        match &node.kind {
            BlockKind::Fragment(children) | BlockKind::List { items: children, .. } => {
                for child in children.iter() {
                    walk_block(child, out);
                }
            }
            BlockKind::Paragraph(inline) | BlockKind::Heading { title: inline, .. } => {
                walk_inline(inline, out);
            }
            BlockKind::Section { heading, body } => {
                walk_block(heading, out);
                walk_block(body, out);
            }
            BlockKind::Document(body)
            | BlockKind::Callout { body, .. }
            | BlockKind::ListItem(body)
            | BlockKind::Quote(body)
            | BlockKind::Div(body)
            | BlockKind::SectionBox(body) => walk_block(body, out),
            BlockKind::Table { headers, rows, .. } => {
                for cell in headers.iter() {
                    walk_inline(cell, out);
                }
                for row in rows.iter() {
                    for cell in row.iter() {
                        walk_inline(cell, out);
                    }
                }
            }
            BlockKind::Custom(custom) => {
                for (_, val) in custom.props.iter() {
                    walk_custom_value(val, span, out);
                }
                if let Some(slot) = &custom.default_slot {
                    walk_custom_value(slot, span, out);
                }
            }
            BlockKind::CodeBlock { .. } | BlockKind::Math(_) | BlockKind::Divider => {}
        }
    }

    let mut out = Vec::new();
    walk_block(block, &mut out);
    out
}

/// Collect all distinct [`ResourcePath`] values referenced anywhere in `block`
/// (including `doc_attrs`, `Block`/`Inline` `Attrs` with nested `Data::Struct` /
/// `Data::List` / `Data::Dict`, `ImagePath`, `LinkPath`, `CustomValue::Path`,
/// and `Data::Path` inside `CustomNode` props and slots).
pub fn collect_resource_paths(block: &Block) -> BTreeSet<ResourcePath> {
    collect_resource_paths_with_spans(block)
        .into_iter()
        .map(|(p, _)| p)
        .collect()
}

/// A fenced code block collected in exact [`render_block_to`] traversal order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeBlockInfo {
    pub index: usize,
    pub lang: String,
    pub raw_lang: String,
    pub text: String,
    pub span: Span,
}

/// Collect all fenced code blocks in `block` in the exact pre-order traversal
/// performed by [`render_block_to`].
pub fn collect_code_blocks(block: &Block) -> Vec<CodeBlockInfo> {
    fn walk_custom_value(val: &CustomValue, out: &mut Vec<CodeBlockInfo>) {
        match val {
            CustomValue::Inline(i) => walk_inline(i, out),
            CustomValue::Block(b) => walk_block(b, out),
            CustomValue::DataList(items) | CustomValue::ContentList(items) => {
                for item in items.iter() {
                    walk_custom_value(item, out);
                }
            }
            _ => {}
        }
    }

    fn walk_custom(custom: &CustomNode, out: &mut Vec<CodeBlockInfo>) {
        for (_, val) in custom.props.iter() {
            walk_custom_value(val, out);
        }
        if let Some(slot) = &custom.default_slot {
            walk_custom_value(slot, out);
        }
    }

    fn walk_inline(inline: &Inline, out: &mut Vec<CodeBlockInfo>) {
        match &inline.node().kind {
            InlineKind::Fragment(children) => {
                for child in children.iter() {
                    walk_inline(child, out);
                }
            }
            InlineKind::Strong(inner)
            | InlineKind::Emph(inner)
            | InlineKind::Strike(inner)
            | InlineKind::Underline(inner)
            | InlineKind::Link { label: inner, .. }
            | InlineKind::WikiLink { label: inner, .. }
            | InlineKind::LinkPath { label: inner, .. } => walk_inline(inner, out),
            InlineKind::Custom(custom) => walk_custom(custom, out),
            InlineKind::Text(_)
            | InlineKind::Raw(_)
            | InlineKind::Math(_)
            | InlineKind::Image { .. }
            | InlineKind::ImagePath { .. } => {}
        }
    }

    fn walk_block(block: &Block, out: &mut Vec<CodeBlockInfo>) {
        let node = block.node();
        match &node.kind {
            BlockKind::Document(body)
            | BlockKind::Callout { body, .. }
            | BlockKind::Quote(body)
            | BlockKind::Div(body)
            | BlockKind::SectionBox(body) => walk_block(body, out),
            BlockKind::Fragment(children) => {
                for child in children.iter() {
                    walk_block(child, out);
                }
            }
            BlockKind::Section { heading, body } => {
                if let BlockKind::Heading { title, .. } = &heading.node().kind {
                    walk_inline(title, out);
                } else {
                    walk_block(heading, out);
                }
                walk_block(body, out);
            }
            BlockKind::Heading { title, .. } | BlockKind::Paragraph(title) => {
                walk_inline(title, out);
            }
            BlockKind::List { items, .. } => {
                for item in items.iter() {
                    match &item.node().kind {
                        BlockKind::ListItem(inner) => {
                            if let BlockKind::Paragraph(inline) = &inner.node().kind {
                                walk_inline(inline, out);
                            } else {
                                walk_block(inner, out);
                            }
                        }
                        BlockKind::Paragraph(inline) => walk_inline(inline, out),
                        _ => walk_block(item, out),
                    }
                }
            }
            BlockKind::ListItem(inner) => {
                if let BlockKind::Paragraph(inline) = &inner.node().kind {
                    walk_inline(inline, out);
                } else {
                    walk_block(inner, out);
                }
            }
            BlockKind::Table { headers, rows, .. } => {
                for cell in headers.iter() {
                    walk_inline(cell, out);
                }
                for row in rows.iter() {
                    for cell in row.iter() {
                        walk_inline(cell, out);
                    }
                }
            }
            BlockKind::CodeBlock { lang, text } => {
                let index = out.len();
                out.push(CodeBlockInfo {
                    index,
                    lang: code_language(lang).unwrap_or("").to_owned(),
                    raw_lang: lang.to_string(),
                    text: text.to_string(),
                    span: node.span,
                });
            }
            BlockKind::Custom(custom) => walk_custom(custom, out),
            BlockKind::Math(_) | BlockKind::Divider => {}
        }
    }

    let mut out = Vec::new();
    walk_block(block, &mut out);
    out
}

/// A heading collected from an evaluated document block in pre-order with its
/// resolved HTML `id`, plain text, and source [`Span`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentHeading {
    pub level: u8,
    pub id: String,
    pub text: String,
    pub span: Span,
}

/// Complete DOM-visible anchor projection for a rendered document [`Block`].
#[derive(Debug, Clone, Default)]
pub struct VisibleAnchors {
    /// Explicit `id="..."` attributes that will actually be emitted into the DOM
    /// (excluding transparent nodes such as `Document`, `Divider`, `CodeBlock`,
    /// and compact list-item `Paragraph` wrappers).
    pub explicit_ids: Vec<(String, Span)>,
    /// Headings in pre-order with their final deduplicated DOM `id`s.
    pub headings: Vec<DocumentHeading>,
    /// Complete set of every DOM `id="..."` reachable via `#fragment` links.
    pub all_ids: BTreeSet<String>,
}

fn collect_visible_ids_inline(inline: &Inline, out: &mut Vec<(String, Span)>) {
    let node = inline.node();
    match &node.kind {
        InlineKind::Fragment(children) => {
            if let Some(Data::String(id)) = node.attrs.get("id") {
                out.push((id.to_string(), node.span));
            }
            for child in children.iter() {
                collect_visible_ids_inline(child, out);
            }
        }
        InlineKind::Text(_) | InlineKind::Raw(_) | InlineKind::Math(_) => {
            if let Some(Data::String(id)) = node.attrs.get("id") {
                out.push((id.to_string(), node.span));
            }
        }
        InlineKind::Strong(inner)
        | InlineKind::Emph(inner)
        | InlineKind::Strike(inner)
        | InlineKind::Underline(inner) => {
            if let Some(Data::String(id)) = node.attrs.get("id") {
                out.push((id.to_string(), node.span));
            }
            collect_visible_ids_inline(inner, out);
        }
        InlineKind::Link { target, label } | InlineKind::WikiLink { target, label } => {
            if is_safe_url(target)
                && let Some(Data::String(id)) = node.attrs.get("id")
            {
                out.push((id.to_string(), node.span));
            }
            collect_visible_ids_inline(label, out);
        }
        InlineKind::LinkPath { label, .. } => {
            if let Some(Data::String(id)) = node.attrs.get("id") {
                out.push((id.to_string(), node.span));
            }
            collect_visible_ids_inline(label, out);
        }
        InlineKind::Image { target, .. } => {
            if is_safe_url(target)
                && let Some(Data::String(id)) = node.attrs.get("id")
            {
                out.push((id.to_string(), node.span));
            }
        }
        InlineKind::ImagePath { .. } => {
            if let Some(Data::String(id)) = node.attrs.get("id") {
                out.push((id.to_string(), node.span));
            }
        }
        InlineKind::Custom(custom) => {
            if let Some(Data::String(id)) = node.attrs.get("id") {
                out.push((id.to_string(), node.span));
            }
            collect_visible_ids_custom(custom, out);
        }
    }
}

fn collect_visible_ids_custom_val(val: &CustomValue, out: &mut Vec<(String, Span)>) {
    match val {
        CustomValue::Inline(i) => collect_visible_ids_inline(i, out),
        CustomValue::Block(b) => collect_visible_ids_block(b, out),
        CustomValue::DataList(items) | CustomValue::ContentList(items) => {
            for item in items.iter() {
                collect_visible_ids_custom_val(item, out);
            }
        }
        _ => {}
    }
}

fn collect_visible_ids_custom(custom: &CustomNode, out: &mut Vec<(String, Span)>) {
    for (_, val) in custom.props.iter() {
        collect_visible_ids_custom_val(val, out);
    }
    if let Some(slot) = &custom.default_slot {
        collect_visible_ids_custom_val(slot, out);
    }
}

fn collect_visible_ids_block(block: &Block, out: &mut Vec<(String, Span)>) {
    let node = block.node();
    match &node.kind {
        // Transparent nodes: do NOT emit an HTML `id` attribute.
        BlockKind::Document(body) => collect_visible_ids_block(body, out),
        BlockKind::Divider | BlockKind::CodeBlock { .. } => {}
        BlockKind::Fragment(children) => {
            if let Some(Data::String(id)) = node.attrs.get("id") {
                out.push((id.to_string(), node.span));
            }
            for child in children.iter() {
                collect_visible_ids_block(child, out);
            }
        }
        BlockKind::Section { heading, body } => {
            if let BlockKind::Heading { title, .. } = &heading.node().kind {
                if let Some(Data::String(id)) = node
                    .attrs
                    .get("id")
                    .or_else(|| heading.node().attrs.get("id"))
                {
                    out.push((id.to_string(), heading.node().span));
                }
                collect_visible_ids_inline(title, out);
            } else {
                if let Some(Data::String(id)) = node.attrs.get("id") {
                    out.push((id.to_string(), node.span));
                }
                collect_visible_ids_block(heading, out);
            }
            collect_visible_ids_block(body, out);
        }
        BlockKind::Heading { title, .. } => {
            if let Some(Data::String(id)) = node.attrs.get("id") {
                out.push((id.to_string(), node.span));
            }
            collect_visible_ids_inline(title, out);
        }
        BlockKind::Paragraph(inline) => {
            if let Some(Data::String(id)) = node.attrs.get("id") {
                out.push((id.to_string(), node.span));
            }
            collect_visible_ids_inline(inline, out);
        }
        BlockKind::List { items, .. } => {
            if let Some(Data::String(id)) = node.attrs.get("id") {
                out.push((id.to_string(), node.span));
            }
            for item in items.iter() {
                // Compact list items unwrap `Paragraph(inline)` directly inside `<li>`
                // without emitting a `<p>` tag or the Paragraph's own attrs.
                if let BlockKind::Paragraph(inline) = &item.node().kind {
                    collect_visible_ids_inline(inline, out);
                } else {
                    collect_visible_ids_block(item, out);
                }
            }
        }
        BlockKind::ListItem(body) => {
            if let Some(Data::String(id)) = node.attrs.get("id") {
                out.push((id.to_string(), node.span));
            }
            if let BlockKind::Paragraph(inline) = &body.node().kind {
                collect_visible_ids_inline(inline, out);
            } else {
                collect_visible_ids_block(body, out);
            }
        }
        BlockKind::Quote(body)
        | BlockKind::Div(body)
        | BlockKind::SectionBox(body)
        | BlockKind::Callout { body, .. } => {
            if let Some(Data::String(id)) = node.attrs.get("id") {
                out.push((id.to_string(), node.span));
            }
            collect_visible_ids_block(body, out);
        }
        BlockKind::Table { headers, rows, .. } => {
            if let Some(Data::String(id)) = node.attrs.get("id") {
                out.push((id.to_string(), node.span));
            }
            for cell in headers.iter() {
                collect_visible_ids_inline(cell, out);
            }
            for row in rows.iter() {
                for cell in row.iter() {
                    collect_visible_ids_inline(cell, out);
                }
            }
        }
        BlockKind::Math(_) => {
            if let Some(Data::String(id)) = node.attrs.get("id") {
                out.push((id.to_string(), node.span));
            }
        }
        BlockKind::Custom(custom) => {
            if let Some(Data::String(id)) = node.attrs.get("id") {
                out.push((id.to_string(), node.span));
            }
            collect_visible_ids_custom(custom, out);
        }
    }
}

/// Collect all DOM-visible explicit `id` attributes (with source spans) that
/// will actually be emitted into HTML by [`render_block_to`].
///
/// Unlike raw IR [`Block::ids`], transparent nodes (`Document`, `Divider`,
/// `CodeBlock`, compact list-item `Paragraph` wrappers) are excluded.
pub fn collect_visible_explicit_ids(block: &Block) -> Vec<(String, Span)> {
    let mut out = Vec::new();
    collect_visible_ids_block(block, &mut out);
    out
}

fn collect_headings_inline(
    inline: &Inline,
    used: &mut BTreeSet<String>,
    out: &mut Vec<DocumentHeading>,
) {
    match &inline.node().kind {
        InlineKind::Fragment(children) => {
            for child in children.iter() {
                collect_headings_inline(child, used, out);
            }
        }
        InlineKind::Strong(inner)
        | InlineKind::Emph(inner)
        | InlineKind::Strike(inner)
        | InlineKind::Underline(inner)
        | InlineKind::Link { label: inner, .. }
        | InlineKind::WikiLink { label: inner, .. }
        | InlineKind::LinkPath { label: inner, .. } => {
            collect_headings_inline(inner, used, out);
        }
        InlineKind::Custom(custom) => {
            collect_headings_custom(custom, used, out);
        }
        InlineKind::Text(_)
        | InlineKind::Raw(_)
        | InlineKind::Math(_)
        | InlineKind::Image { .. }
        | InlineKind::ImagePath { .. } => {}
    }
}

fn collect_headings_custom_val(
    val: &CustomValue,
    used: &mut BTreeSet<String>,
    out: &mut Vec<DocumentHeading>,
) {
    match val {
        CustomValue::Inline(i) => collect_headings_inline(i, used, out),
        CustomValue::Block(b) => collect_headings_inner(b, used, out),
        CustomValue::DataList(items) | CustomValue::ContentList(items) => {
            for item in items.iter() {
                collect_headings_custom_val(item, used, out);
            }
        }
        _ => {}
    }
}

fn collect_headings_custom(
    custom: &CustomNode,
    used: &mut BTreeSet<String>,
    out: &mut Vec<DocumentHeading>,
) {
    for (_, val) in custom.props.iter() {
        collect_headings_custom_val(val, used, out);
    }
    if let Some(slot) = &custom.default_slot {
        collect_headings_custom_val(slot, used, out);
    }
}

fn collect_headings_inner(
    block: &Block,
    used: &mut BTreeSet<String>,
    out: &mut Vec<DocumentHeading>,
) {
    match &block.node().kind {
        BlockKind::Fragment(children) | BlockKind::List { items: children, .. } => {
            for child in children.iter() {
                collect_headings_inner(child, used, out);
            }
        }
        BlockKind::Heading { level, title } => {
            let text = title.plain_text();
            let explicit = match block.node().attrs.get("id") {
                Some(Data::String(id)) => Some(id.to_string()),
                _ => None,
            };
            let id = explicit.unwrap_or_else(|| {
                let base = heading_slug(&text);
                let mut candidate = base.clone();
                let mut n = 2;
                while !used.insert(candidate.clone()) {
                    candidate = format!("{base}-{n}");
                    n += 1;
                }
                candidate
            });
            used.insert(id.clone());
            out.push(DocumentHeading {
                level: *level,
                id,
                text,
                span: block.node().span,
            });
            collect_headings_inline(title, used, out);
        }
        BlockKind::Section { heading, body } => {
            if let BlockKind::Heading { level, title } = &heading.node().kind {
                let text = title.plain_text();
                let explicit = match block
                    .node()
                    .attrs
                    .get("id")
                    .or_else(|| heading.node().attrs.get("id"))
                {
                    Some(Data::String(id)) => Some(id.to_string()),
                    _ => None,
                };
                let id = explicit.unwrap_or_else(|| {
                    let base = heading_slug(&text);
                    let mut candidate = base.clone();
                    let mut n = 2;
                    while !used.insert(candidate.clone()) {
                        candidate = format!("{base}-{n}");
                        n += 1;
                    }
                    candidate
                });
                used.insert(id.clone());
                out.push(DocumentHeading {
                    level: *level,
                    id,
                    text,
                    span: heading.node().span,
                });
                collect_headings_inline(title, used, out);
            } else {
                collect_headings_inner(heading, used, out);
            }
            collect_headings_inner(body, used, out);
        }
        BlockKind::Document(body)
        | BlockKind::Callout { body, .. }
        | BlockKind::ListItem(body)
        | BlockKind::Quote(body)
        | BlockKind::Div(body)
        | BlockKind::SectionBox(body) => collect_headings_inner(body, used, out),
        BlockKind::Paragraph(inline) => collect_headings_inline(inline, used, out),
        BlockKind::Table { headers, rows, .. } => {
            for cell in headers.iter() {
                collect_headings_inline(cell, used, out);
            }
            for row in rows.iter() {
                for cell in row.iter() {
                    collect_headings_inline(cell, used, out);
                }
            }
        }
        BlockKind::Custom(custom) => collect_headings_custom(custom, used, out),
        BlockKind::CodeBlock { .. } | BlockKind::Math(_) | BlockKind::Divider => {}
    }
}

/// Collect all DOM-visible anchors (explicit visible `id`s + deduplicated
/// heading slugs) matching [`render_block_to`] exactly.
pub fn collect_visible_anchors(block: &Block) -> VisibleAnchors {
    let explicit_ids = collect_visible_explicit_ids(block);
    let mut used: BTreeSet<String> = explicit_ids.iter().map(|(id, _)| id.clone()).collect();
    let mut headings = Vec::new();
    collect_headings_inner(block, &mut used, &mut headings);
    VisibleAnchors {
        explicit_ids,
        headings,
        all_ids: used,
    }
}

/// Collect every heading in `block` in pre-order with deterministic, deduplicated
/// HTML anchor IDs matching [`render_document`].
pub fn collect_document_headings(block: &Block) -> Vec<DocumentHeading> {
    collect_visible_anchors(block).headings
}

struct DocumentRenderHooks<'a> {
    heading_ids: &'a [String],
    cursor: usize,
    web_components: &'a BTreeMap<(String, String), String>,
}

impl RenderHooks for DocumentRenderHooks<'_> {
    fn next_heading_id(&mut self) -> Option<&str> {
        let id = self.heading_ids.get(self.cursor).map(String::as_str);
        self.cursor += 1;
        id
    }

    fn web_component_tag(&self, custom: &CustomNode) -> Option<&str> {
        self.web_components
            .get(&(custom.module.to_string(), custom.name.to_string()))
            .map(String::as_str)
    }
}

/// Render an evaluated document [`Block`] to standalone HTML (sectionized, with
/// auto-generated heading IDs).
pub fn render_document(block: &Block) -> String {
    render_document_with_components(block, &BTreeMap::new())
}

/// Render an evaluated document [`Block`] to standalone HTML with an optional
/// `(module_virtual_path, name) -> custom_element_tag` map for Web Components.
pub fn render_document_with_components(
    block: &Block,
    web_components: &BTreeMap<(String, String), String>,
) -> String {
    let sectioned = block.sectionize();
    let heading_ids: Vec<String> = collect_document_headings(&sectioned)
        .into_iter()
        .map(|h| h.id)
        .collect();

    let mut hooks = DocumentRenderHooks {
        heading_ids: &heading_ids,
        cursor: 0,
        web_components,
    };
    let mut out = String::new();
    render_block_to(&sectioned, &mut hooks, &mut out);
    out
}

/// Validate an HTML attribute name originating from an anonymous `Data::Dict`
/// annotation.
///
/// Permits `"id"`, `"class"`, `"aria-<suffix>"`, and `"data-<suffix>"` where
/// `<suffix>` is non-empty, consists solely of ASCII `[a-zA-Z0-9_-]`, and does
/// not claim the host-reserved `data-notist` / `data-notist-*` namespace.
pub fn is_allowed_html_attr_name(name: &str) -> bool {
    if name == "id" || name == "class" {
        return true;
    }
    let suffix = if let Some(rest) = name.strip_prefix("aria-") {
        rest
    } else if let Some(rest) = name.strip_prefix("data-") {
        if rest.eq_ignore_ascii_case("notist")
            || (rest.len() >= 7 && rest.as_bytes()[..7].eq_ignore_ascii_case(b"notist-"))
        {
            return false;
        }
        rest
    } else {
        return false;
    };
    !suffix.is_empty()
        && suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Structured HTML attribute patch returned by external/JS annotation handlers.
///
/// Every field is validated when applied through [`HtmlAttrBuilder::apply_patch`]:
/// event handler attributes (`on*`), non-allowlisted attributes, host-reserved
/// `data-notist*` attributes, and dangerous CSS values (`url(`, `expression(`,
/// `javascript:`, `vbscript:`, `@import`, etc.) are rejected.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct HtmlAttrPatch {
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub data: BTreeMap<String, String>,
    pub aria: BTreeMap<String, String>,
    pub css_vars: BTreeMap<String, String>,
    pub style: BTreeMap<String, String>,
    pub attrs: BTreeMap<String, String>,
}

/// Validate a CSS property name and value for safe inline style patching.
///
/// Rejects `url(`, `expression(`, `javascript:`, `vbscript:`, `@import`,
/// `-moz-binding`, `behavior`, control characters, and declaration/rule
/// delimiters (`;`, `{`, `}`, `<`, `>`, `"`, `'`, `\`, `/*`).
pub fn is_safe_css_declaration(property: &str, value: &str) -> bool {
    let prop = property.trim();
    if prop.is_empty() {
        return false;
    }
    let valid_prop = if let Some(var_name) = prop.strip_prefix("--") {
        !var_name.is_empty()
            && var_name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    } else {
        prop.bytes()
            .all(|b| b.is_ascii_lowercase() || b == b'-')
            && !prop.starts_with('-')
            && !prop.ends_with('-')
    };
    if !valid_prop {
        return false;
    }

    let val = value.trim();
    if val.is_empty() {
        return false;
    }
    if val.chars().any(|c| {
        c.is_control()
            || matches!(c, ';' | '{' | '}' | '<' | '>' | '"' | '\'' | '\\')
    }) {
        return false;
    }
    if val.contains("/*") || val.contains("*/") {
        return false;
    }
    // Strip ASCII whitespace before checking forbidden schemes/functions so
    // obfuscations like `j a v a s c r i p t :` or `u r l (` cannot slip past.
    let compact: String = val
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .flat_map(char::to_lowercase)
        .collect();
    for forbidden in [
        "url(",
        "image-set(",
        "expression(",
        "javascript:",
        "vbscript:",
        "data:",
        "@import",
        "-moz-binding",
        "behavior:",
    ] {
        if compact.contains(forbidden) {
            return false;
        }
    }
    true
}

/// Unified HTML opening-tag attribute builder that validates attribute names,
/// merges multiple `class` values into a single `class="..."` attribute, and
/// deduplicates attribute names case-insensitively.
#[derive(Debug, Default, Clone)]
pub struct HtmlAttrBuilder {
    pub(crate) style: BTreeMap<String, String>,
    pub(crate) grid: bool,
    id: Option<String>,
    classes: Vec<String>,
    extra: Vec<(String, Option<String>)>,
}

impl HtmlAttrBuilder {
    fn new() -> Self {
        Self::default()
    }

    pub fn set_id(&mut self, id: String) {
        self.id = Some(id);
    }

    pub fn push_class(&mut self, class: &str) {
        let trimmed = class.trim();
        if !trimmed.is_empty() {
            self.classes.push(trimmed.to_owned());
        }
    }

    /// Insert or overwrite an attribute case-insensitively (`None` = boolean presence attr).
    fn set_attr(&mut self, name: &str, value: Option<String>) {
        if name.eq_ignore_ascii_case("id") {
            if let Some(v) = value {
                self.set_id(v);
            }
            return;
        }
        if name.eq_ignore_ascii_case("class") {
            if let Some(v) = value {
                self.push_class(&v);
            }
            return;
        }
        let lower = name.to_ascii_lowercase();
        if let Some(existing) = self.extra.iter_mut().find(|(k, _)| k == &lower) {
            existing.1 = value;
        } else {
            self.extra.push((lower, value));
        }
    }

    /// Add an escaped data-* attribute, rejecting invalid and host-reserved suffixes.
    pub fn data(&mut self, suffix: &str, value: &str) -> bool {
        let name = format!("data-{suffix}");
        if !is_allowed_html_attr_name(&name) {
            return false;
        }
        self.set_attr(&name, Some(value.to_owned()));
        true
    }

    /// Supply a suffix without the leading -- and a single CSS dimension.
    pub fn css_var(&mut self, suffix: &str, value: &str) -> bool {
        if suffix.is_empty()
            || !suffix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            || !crate::annotations::dimension(value, true)
        {
            return false;
        }
        self.style.insert(format!("--{suffix}"), value.to_owned());
        true
    }

    /// Add an escaped `aria-*` attribute, rejecting invalid suffixes.
    pub fn aria(&mut self, suffix: &str, value: &str) -> bool {
        let name = format!("aria-{suffix}");
        if !is_allowed_html_attr_name(&name) {
            return false;
        }
        self.set_attr(&name, Some(value.to_owned()));
        true
    }

    /// Add an inline CSS declaration after validating property name and value
    /// against unsafe CSS functions and URL schemes.
    pub fn safe_style(&mut self, property: &str, value: &str) -> bool {
        if !is_safe_css_declaration(property, value) {
            return false;
        }
        self.style
            .insert(property.trim().to_owned(), value.trim().to_owned());
        true
    }

    /// Apply a structured [`HtmlAttrPatch`] safely, rejecting `on*` event
    /// attributes, non-allowlisted attribute names, host-reserved `data-notist*`
    /// attributes, and dangerous CSS values/URLs.
    pub fn apply_patch(&mut self, patch: &HtmlAttrPatch) {
        if let Some(id) = &patch.id {
            let trimmed = id.trim();
            if !trimmed.is_empty() && !trimmed.chars().any(char::is_control) {
                self.set_id(trimmed.to_owned());
            }
        }
        for class in &patch.classes {
            self.push_class(class);
        }
        for (suffix, value) in &patch.data {
            self.data(suffix, value);
        }
        for (suffix, value) in &patch.aria {
            self.aria(suffix, value);
        }
        for (suffix, value) in &patch.css_vars {
            self.css_var(suffix, value);
        }
        for (prop, value) in &patch.style {
            self.safe_style(prop, value);
        }
        for (name, value) in &patch.attrs {
            let lower = name.trim().to_ascii_lowercase();
            // Reject `on*` event handlers, `style`, `href`, `src`, and anything
            // outside the `id` / `class` / `aria-*` / `data-*` allowlist.
            if lower.starts_with("on") || !is_allowed_html_attr_name(&lower) {
                continue;
            }
            self.set_attr(&lower, Some(value.clone()));
        }
    }

    fn project(node: RenderNode<'_>, hooks: &impl RenderHooks) -> Self {
        let attrs = match node {
            RenderNode::Block(b) => &b.node().attrs,
            RenderNode::Inline(i) => &i.node().attrs,
        };
        let mut builder = Self::new();
        if attrs.is_empty() {
            return builder;
        }
        // Code fences and dividers do not contribute anonymous DOM anchors.
        if !matches!(node, RenderNode::Block(b) if matches!(b.node().kind, BlockKind::CodeBlock{..} | BlockKind::Divider))
        {
            builder.apply_dict(attrs);
        }
        builder.apply_annotations(node, attrs, hooks);
        builder
    }

    fn apply_dict(&mut self, attrs: &notist_core::Attrs) {
        if let Some(Data::String(id)) = attrs.get("id") {
            self.set_id(id.to_string());
        }
        if let Some(Data::String(class)) = attrs.get("class") {
            self.push_class(class);
        }
        for (k, v) in attrs.dict_entries() {
            if (k.starts_with("aria-") || k.starts_with("data-"))
                && is_allowed_html_attr_name(&k)
                && let Data::String(s) = v
            {
                self.set_attr(&k, Some(s.to_string()));
            }
        }
    }

    fn apply_annotations(
        &mut self,
        node: RenderNode<'_>,
        attrs: &notist_core::Attrs,
        hooks: &impl RenderHooks,
    ) {
        if let Some(registry) = hooks.annotations() {
            for value in attrs.items() {
                registry.apply(node, value, self);
            }
        }
    }

    fn merge(&mut self, attrs: &Self) {
        self.id.clone_from(&attrs.id);
        self.classes.extend_from_slice(&attrs.classes);
        self.style.extend(attrs.style.clone());
        for (key, value) in &attrs.extra {
            self.set_attr(key, value.clone());
        }
    }

    fn is_empty(&self) -> bool {
        self.id.is_none()
            && self.classes.is_empty()
            && self.extra.is_empty()
            && self.style.is_empty()
    }

    /// Whether an attribute with `name` (matched ASCII case-insensitively) is already set.
    pub fn has_attr(&self, name: &str) -> bool {
        if name.eq_ignore_ascii_case("id") {
            self.id.is_some()
        } else if name.eq_ignore_ascii_case("class") {
            !self.classes.is_empty()
        } else if name.eq_ignore_ascii_case("style") {
            !self.style.is_empty()
        } else {
            self.extra.iter().any(|(k, _)| k.eq_ignore_ascii_case(name))
        }
    }

    /// Append the merged attributes, including leading spaces, inside an opening tag.
    pub fn write_to(&self, out: &mut String) {
        self.write(out, false)
    }

    fn write(&self, out: &mut String, skip_id: bool) {
        if !self.style.is_empty() {
            out.push_str(" style=\"");
            for (index, (k, v)) in self.style.iter().enumerate() {
                if index > 0 {
                    out.push(';');
                }
                let _ = write!(out, "{k}:{}", escape_attribute(v));
            }
            out.push('"');
        }
        if !skip_id && let Some(id) = &self.id {
            let _ = write!(out, " id=\"{}\"", escape_attribute(id));
        }
        if !self.classes.is_empty() {
            let joined = self.classes.join(" ");
            let _ = write!(out, " class=\"{}\"", escape_attribute(&joined));
        }
        for (name, value) in &self.extra {
            match value {
                Some(v) => {
                    let _ = write!(out, " {name}=\"{}\"", escape_attribute(v));
                }
                None => {
                    let _ = write!(out, " {name}");
                }
            }
        }
    }
}

/// Render a [`Block`] into `out` using custom [`RenderHooks`].
pub fn render_block_to<H: RenderHooks>(block: &Block, hooks: &mut H, out: &mut String) {
    // Page metadata belongs to the host, never to an HTML wrapper.
    if let BlockKind::Document(body) = &block.node().kind {
        return render_block_to(body, hooks, out);
    }
    let attrs = HtmlAttrBuilder::project(RenderNode::Block(block), hooks);
    if attrs.grid {
        // IR normalization can collapse a one-item fragment to any block.
        // Render that block once, without re-dispatching the same annotations.
        out.push_str("<div");
        attrs.write_to(out);
        out.push('>');
        const CELL: &str = "<div style=\"min-width:0;overflow-wrap:anywhere\">";
        if let BlockKind::Fragment(children) = &block.node().kind {
            for child in children.iter() {
                out.push_str(CELL);
                render_block_to(child, hooks, out);
                out.push_str("</div>");
            }
        } else {
            out.push_str(CELL);
            render_block_element(block, &HtmlAttrBuilder::default(), hooks, out);
            out.push_str("</div>");
        }
        out.push_str("</div>");
    } else {
        render_block_element(block, &attrs, hooks, out);
    }
}

fn render_block_element(
    block: &Block,
    attrs: &HtmlAttrBuilder,
    hooks: &mut impl RenderHooks,
    out: &mut String,
) {
    let node = block.node();
    match &node.kind {
        BlockKind::Document(_) => unreachable!(),
        BlockKind::Fragment(children) => {
            if !attrs.is_empty() {
                out.push_str("<div");
                attrs.write_to(out);
                out.push('>');
            }
            for child in children.iter() {
                render_block_to(child, hooks, out);
            }
            if !attrs.is_empty() {
                out.push_str("</div>");
            }
        }
        BlockKind::Section { heading, body } => {
            let id = hooks
                .next_heading_id()
                .map(str::to_owned)
                .or_else(|| match node.attrs.get("id") {
                    Some(Data::String(id)) => Some(id.to_string()),
                    _ => None,
                })
                .unwrap_or_default();
            out.push_str("<section");
            if !id.is_empty() {
                let _ = write!(out, " id=\"{}\"", escape_attribute(&id));
            }
            attrs.write(out, true);
            hooks.write_block_span_attrs(node.span, out);
            out.push('>');
            if let BlockKind::Heading { level, title } = &heading.node().kind {
                let _ = write!(out, "<h{level}");
                HtmlAttrBuilder::project(RenderNode::Block(heading), hooks).write(out, true);
                hooks.write_block_span_attrs(heading.node().span, out);
                out.push('>');
                render_inline_to(title, hooks, out);
                let _ = write!(out, "</h{level}>");
            } else {
                render_block_to(heading, hooks, out);
            }
            render_block_to(body, hooks, out);
            out.push_str("</section>");
        }
        BlockKind::Heading { level, title } => {
            let id = hooks.next_heading_id().unwrap_or("").to_owned();
            let _ = write!(out, "<h{level}");
            if !id.is_empty() {
                let _ = write!(out, " id=\"{}\"", escape_attribute(&id));
            }
            attrs.write(out, !id.is_empty());
            hooks.write_block_span_attrs(node.span, out);
            out.push('>');
            render_inline_to(title, hooks, out);
            let _ = write!(out, "</h{level}>");
        }
        BlockKind::Paragraph(inline) => {
            out.push_str("<p");
            attrs.write_to(out);
            hooks.write_block_span_attrs(node.span, out);
            out.push('>');
            render_inline_to(inline, hooks, out);
            out.push_str("</p>");
        }
        BlockKind::List {
            ordered,
            start,
            items,
        } => {
            let tag = if *ordered { "ol" } else { "ul" };
            let _ = write!(out, "<{tag}");
            if *ordered && *start != 1 {
                let _ = write!(out, " start=\"{start}\"");
            }
            attrs.write_to(out);
            hooks.write_block_span_attrs(node.span, out);
            out.push('>');
            for item in items.iter() {
                out.push_str("<li");
                match &item.node().kind {
                    BlockKind::ListItem(inner) => {
                        let item_attrs = HtmlAttrBuilder::project(RenderNode::Block(item), hooks);
                        item_attrs.write_to(out);
                        hooks.write_block_span_attrs(item.node().span, out);
                        out.push('>');
                        if let BlockKind::Paragraph(inline) = &inner.node().kind {
                            render_inline_to(inline, hooks, out);
                        } else {
                            render_block_to(inner, hooks, out);
                        }
                    }
                    BlockKind::Paragraph(inline) => {
                        let mut item_attrs = HtmlAttrBuilder::new();
                        item_attrs.apply_annotations(
                            RenderNode::Block(item),
                            &item.node().attrs,
                            hooks,
                        );
                        item_attrs.write_to(out);
                        hooks.write_block_span_attrs(item.node().span, out);
                        out.push('>');
                        render_inline_to(inline, hooks, out);
                    }
                    _ => {
                        hooks.write_block_span_attrs(item.node().span, out);
                        out.push('>');
                        render_block_to(item, hooks, out);
                    }
                }
                out.push_str("</li>");
            }
            let _ = write!(out, "</{tag}>");
        }
        BlockKind::ListItem(inner) => {
            out.push_str("<li");
            attrs.write_to(out);
            hooks.write_block_span_attrs(node.span, out);
            out.push('>');
            if let BlockKind::Paragraph(inline) = &inner.node().kind {
                render_inline_to(inline, hooks, out);
            } else {
                render_block_to(inner, hooks, out);
            }
            out.push_str("</li>");
        }
        BlockKind::Quote(body) => {
            out.push_str("<blockquote");
            attrs.write_to(out);
            hooks.write_block_span_attrs(node.span, out);
            out.push('>');
            render_block_to(body, hooks, out);
            out.push_str("</blockquote>");
        }
        BlockKind::Div(body) => {
            out.push_str("<div");
            attrs.write_to(out);
            hooks.write_block_span_attrs(node.span, out);
            out.push('>');
            render_block_to(body, hooks, out);
            out.push_str("</div>");
        }
        BlockKind::SectionBox(body) => {
            out.push_str("<section");
            attrs.write_to(out);
            hooks.write_block_span_attrs(node.span, out);
            out.push('>');
            render_block_to(body, hooks, out);
            out.push_str("</section>");
        }
        BlockKind::Divider => {
            out.push_str("<hr");
            attrs.write_to(out);
            hooks.write_block_span_attrs(node.span, out);
            out.push('>');
        }
        BlockKind::Table {
            headers,
            alignments,
            rows,
        } => {
            out.push_str("<table");
            attrs.write_to(out);
            hooks.write_block_span_attrs(node.span, out);
            out.push_str("><thead><tr>");
            for (idx, cell) in headers.iter().enumerate() {
                let align = alignments.get(idx).copied().unwrap_or(TableAlign::None);
                render_table_cell("th", cell, align, hooks, out);
            }
            out.push_str("</tr></thead><tbody>");
            for row in rows.iter() {
                out.push_str("<tr>");
                for (idx, cell) in row.iter().enumerate() {
                    let align = alignments.get(idx).copied().unwrap_or(TableAlign::None);
                    render_table_cell("td", cell, align, hooks, out);
                }
                out.push_str("</tr>");
            }
            out.push_str("</tbody></table>");
        }
        BlockKind::Math(expr) => {
            hooks.render_block_math(expr, attrs, node.span, out);
        }
        BlockKind::Custom(custom) => {
            render_custom_node(custom, true, attrs, node.span, hooks, out);
        }
        BlockKind::Callout { kind, body } => {
            out.push_str("<aside");
            let mut builder = HtmlAttrBuilder::new();
            builder.push_class(&format!("callout callout-{kind}"));
            builder.merge(attrs);
            builder.write_to(out);
            hooks.write_block_span_attrs(node.span, out);
            out.push('>');
            render_block_to(body, hooks, out);
            out.push_str("</aside>");
        }
        BlockKind::CodeBlock { lang, text } => {
            let language = code_language(lang);
            out.push_str("<pre");
            attrs.write_to(out);
            hooks.write_block_span_attrs(node.span, out);
            out.push_str("><code");
            if let Some(l) = language {
                let _ = write!(out, " class=\"language-{}\"", escape_attribute(l));
            }
            out.push('>');
            if let Some(highlighted) = language.and_then(|l| hooks.highlight_code(l, text)) {
                out.push_str(&highlighted);
            } else {
                out.push_str(&escape_text(text));
            }
            out.push_str("</code></pre>");
        }
    }
}

/// Render an [`Inline`] into `out` using custom [`RenderHooks`].
pub fn render_inline_to<H: RenderHooks>(inline: &Inline, hooks: &mut H, out: &mut String) {
    let attrs = HtmlAttrBuilder::project(RenderNode::Inline(inline), hooks);
    let node = inline.node();
    match &node.kind {
        InlineKind::Fragment(children) => {
            let has_wrapper_attr = !attrs.is_empty();
            if has_wrapper_attr {
                out.push_str("<span");
                attrs.write_to(out);
                out.push('>');
            }
            for child in children.iter() {
                render_inline_to(child, hooks, out);
            }
            if has_wrapper_attr {
                out.push_str("</span>");
            }
        }
        InlineKind::Text(text) => {
            let has_wrapper_attr = !attrs.is_empty();
            if has_wrapper_attr {
                out.push_str("<span");
                attrs.write_to(out);
                out.push('>');
            }
            out.push_str(&escape_text(text));
            if has_wrapper_attr {
                out.push_str("</span>");
            }
        }
        InlineKind::Strong(inner) => {
            out.push_str("<strong");
            attrs.write_to(out);
            out.push('>');
            render_inline_to(inner, hooks, out);
            out.push_str("</strong>");
        }
        InlineKind::Emph(inner) => {
            out.push_str("<em");
            attrs.write_to(out);
            out.push('>');
            render_inline_to(inner, hooks, out);
            out.push_str("</em>");
        }
        InlineKind::Strike(inner) => {
            out.push_str("<del");
            attrs.write_to(out);
            out.push('>');
            render_inline_to(inner, hooks, out);
            out.push_str("</del>");
        }
        InlineKind::Underline(inner) => {
            out.push_str("<u");
            attrs.write_to(out);
            out.push('>');
            render_inline_to(inner, hooks, out);
            out.push_str("</u>");
        }
        InlineKind::Raw(code) => {
            out.push_str("<code");
            attrs.write_to(out);
            out.push('>');
            out.push_str(&escape_text(code));
            out.push_str("</code>");
        }
        InlineKind::Math(expr) => {
            hooks.render_math(expr, false, &attrs, out);
        }
        InlineKind::Link { target, label } => {
            hooks.render_link(target, label, &attrs, out);
        }
        InlineKind::WikiLink { target, label } => {
            hooks.render_wikilink(target, label, &attrs, out);
        }
        InlineKind::LinkPath { target, label } => {
            hooks.render_link_path(target, label, &attrs, out);
        }
        InlineKind::Image { target, alt } => {
            hooks.render_image(target, alt, &attrs, out);
        }
        InlineKind::ImagePath { target, alt } => {
            hooks.render_image_path(target, alt, &attrs, out);
        }
        InlineKind::Custom(custom) => {
            render_custom_node(custom, false, &attrs, node.span, hooks, out);
        }
    }
}

fn render_table_cell<H: RenderHooks>(
    tag: &str,
    cell: &Inline,
    align: TableAlign,
    hooks: &mut H,
    out: &mut String,
) {
    let node = cell.node();
    let _ = write!(out, "<{tag}");
    let lift_attrs = matches!(node.kind, InlineKind::Text(_) | InlineKind::Fragment(_));
    let mut attrs = if lift_attrs {
        HtmlAttrBuilder::project(RenderNode::Inline(cell), hooks)
    } else {
        HtmlAttrBuilder::new()
    };
    let alignment = match align {
        TableAlign::None => None,
        TableAlign::Left => Some("left"),
        TableAlign::Center => Some("center"),
        TableAlign::Right => Some("right"),
    };
    if let Some(value) = alignment {
        attrs.style.insert("text-align".into(), value.into());
    }
    attrs.write_to(out);
    out.push('>');
    if lift_attrs {
        match &node.kind {
            InlineKind::Text(text) => out.push_str(&escape_text(text)),
            InlineKind::Fragment(children) => {
                for child in children.iter() {
                    render_inline_to(child, hooks, out);
                }
            }
            _ => unreachable!(),
        }
    } else {
        render_inline_to(cell, hooks, out);
    }
    let _ = write!(out, "</{tag}>");
}

fn resolve_safe_path<H: RenderHooks>(path: &ResourcePath, hooks: &mut H) -> Option<String> {
    let url = hooks.resolve_path(path)?;
    if hooks.is_safe_resolved_url(&url) {
        Some(url)
    } else {
        None
    }
}

fn write_json_string(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_resolved_data_json<H: RenderHooks>(data: &Data, hooks: &mut H, out: &mut String) {
    match data {
        Data::Unit => out.push_str("null"),
        Data::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Data::Int(n) => {
            let _ = write!(out, "{n}");
        }
        Data::Float(f) => {
            if f.is_finite() {
                let _ = write!(out, "{f}");
            } else {
                out.push_str("null");
            }
        }
        Data::String(s) => write_json_string(s, out),
        Data::Path(p) => match resolve_safe_path(p, hooks) {
            Some(url) => write_json_string(&url, out),
            None => out.push_str("null"),
        },
        Data::List(items) => {
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                write_resolved_data_json(item, hooks, out);
            }
            out.push(']');
        }
        Data::Dict(entries) => {
            out.push('{');
            for (idx, (k, v)) in entries.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                write_json_string(k, out);
                out.push(':');
                write_resolved_data_json(v, hooks, out);
            }
            out.push('}');
        }
        Data::Struct(type_id, fields) => {
            out.push_str("{\"$type\":");
            write_json_string(&type_id.canonical(), out);
            out.push_str(",\"kind\":");
            match fields {
                StructFields::Unit => {
                    out.push_str("\"unit\",\"fields\":null");
                }
                StructFields::Tuple(items) => {
                    out.push_str("\"tuple\",\"fields\":[");
                    for (idx, item) in items.iter().enumerate() {
                        if idx > 0 {
                            out.push(',');
                        }
                        write_resolved_data_json(item, hooks, out);
                    }
                    out.push(']');
                }
                StructFields::Named(entries) => {
                    out.push_str("\"named\",\"fields\":{");
                    for (idx, (k, v)) in entries.iter().enumerate() {
                        if idx > 0 {
                            out.push(',');
                        }
                        write_json_string(k, out);
                        out.push(':');
                        write_resolved_data_json(v, hooks, out);
                    }
                    out.push('}');
                }
            }
            out.push('}');
        }
    }
}

fn custom_value_is_content(val: &CustomValue) -> bool {
    match val {
        CustomValue::Inline(_) | CustomValue::Block(_) | CustomValue::ContentList(_) => true,
        CustomValue::DataList(items) => items.iter().any(custom_value_is_content),
        _ => false,
    }
}

fn write_resolved_custom_json<H: RenderHooks>(val: &CustomValue, hooks: &mut H, out: &mut String) {
    match val {
        CustomValue::Unit => out.push_str("null"),
        CustomValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        CustomValue::Int(n) => {
            let _ = write!(out, "{n}");
        }
        CustomValue::Float(f) => {
            if f.is_finite() {
                let _ = write!(out, "{f}");
            } else {
                out.push_str("null");
            }
        }
        CustomValue::String(s) => write_json_string(s, out),
        CustomValue::Path(p) => match resolve_safe_path(p, hooks) {
            Some(url) => write_json_string(&url, out),
            None => out.push_str("null"),
        },
        CustomValue::Data(d) => write_resolved_data_json(d, hooks, out),
        CustomValue::DataList(items) | CustomValue::ContentList(items) => {
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                write_resolved_custom_json(item, hooks, out);
            }
            out.push(']');
        }
        CustomValue::Inline(_) | CustomValue::Block(_) => out.push_str("null"),
    }
}

fn to_kebab_case(name: &str) -> String {
    name.replace('_', "-")
}

fn render_named_slot_value<H: RenderHooks>(
    slot_name: &str,
    val: &CustomValue,
    hooks: &mut H,
    out: &mut String,
) {
    match val {
        CustomValue::Inline(i) => {
            let mut buf = String::new();
            render_inline_to(i, hooks, &mut buf);
            if !buf.is_empty() {
                let _ = write!(out, "<span slot=\"{}\">{buf}</span>", escape_attribute(slot_name));
            }
        }
        CustomValue::Block(b) => {
            let mut buf = String::new();
            render_block_to(b, hooks, &mut buf);
            if !buf.is_empty() {
                let _ = write!(out, "<div slot=\"{}\">{buf}</div>", escape_attribute(slot_name));
            }
        }
        CustomValue::DataList(items) | CustomValue::ContentList(items) => {
            for item in items.iter() {
                render_named_slot_value(slot_name, item, hooks, out);
            }
        }
        _ => {}
    }
}

fn render_default_slot_value<H: RenderHooks>(val: &CustomValue, hooks: &mut H, out: &mut String) {
    match val {
        CustomValue::Inline(i) => {
            let mut buf = String::new();
            render_inline_to(i, hooks, &mut buf);
            if !buf.is_empty() {
                out.push_str(&buf);
            }
        }
        CustomValue::Block(b) => {
            let mut buf = String::new();
            render_block_to(b, hooks, &mut buf);
            if !buf.is_empty() {
                out.push_str(&buf);
            }
        }
        CustomValue::DataList(items) | CustomValue::ContentList(items) => {
            for item in items.iter() {
                render_default_slot_value(item, hooks, out);
            }
        }
        _ => {}
    }
}

fn custom_prop_attr_name(raw_name: &str) -> Option<String> {
    let kebab = to_kebab_case(raw_name).to_ascii_lowercase();
    if kebab.is_empty()
        || !kebab
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    // Protect host-reserved `notist-content` attribute from colliding with a
    // user component parameter named `content`.
    if kebab == "content" {
        Some("notist-prop-content".to_owned())
    } else {
        Some(format!("notist-{kebab}"))
    }
}

fn apply_custom_prop_attrs<H: RenderHooks>(
    custom: &CustomNode,
    hooks: &mut H,
    builder: &mut HtmlAttrBuilder,
) {
    for (k, v) in custom.props.iter() {
        let Some(attr_name) = custom_prop_attr_name(k) else {
            continue;
        };
        match v {
            CustomValue::Bool(true) => {
                builder.set_attr(&attr_name, None);
            }
            CustomValue::Bool(false) | CustomValue::Unit => {}
            CustomValue::Int(n) => {
                builder.set_attr(&attr_name, Some(n.to_string()));
            }
            CustomValue::Float(f) => {
                builder.set_attr(&attr_name, Some(f.to_string()));
            }
            CustomValue::String(s) => {
                builder.set_attr(&attr_name, Some(s.to_string()));
            }
            CustomValue::Path(p) | CustomValue::Data(Data::Path(p)) => {
                if let Some(url) = resolve_safe_path(p, hooks) {
                    builder.set_attr(&attr_name, Some(url));
                }
            }
            CustomValue::Data(d) => {
                let mut encoded = String::new();
                write_resolved_data_json(d, hooks, &mut encoded);
                builder.set_attr(&attr_name, Some(encoded));
            }
            CustomValue::DataList(_) => {
                if !custom_value_is_content(v) {
                    let mut encoded = String::new();
                    write_resolved_custom_json(v, hooks, &mut encoded);
                    builder.set_attr(&attr_name, Some(encoded));
                }
            }
            CustomValue::Inline(_) | CustomValue::Block(_) | CustomValue::ContentList(_) => {}
        }
    }
}

fn render_custom_slots<H: RenderHooks>(custom: &CustomNode, hooks: &mut H, out: &mut String) {
    for (k, v) in custom.props.iter() {
        let slot_name = to_kebab_case(k);
        render_named_slot_value(&slot_name, v, hooks, out);
    }
    if let Some(slot) = &custom.default_slot {
        render_default_slot_value(slot, hooks, out);
    }
}

fn render_custom_node<H: RenderHooks>(
    custom: &CustomNode,
    is_block: bool,
    attrs: &HtmlAttrBuilder,
    span: Span,
    hooks: &mut H,
    out: &mut String,
) {
    let content_mode = if is_block { "block" } else { "inline" };
    let tag_opt = hooks.web_component_tag(custom).map(str::to_owned);
    if let Some(tag) = tag_opt {
        let _ = write!(out, "<{tag}");
        let mut builder = HtmlAttrBuilder::new();
        builder.set_attr("notist-content", Some(content_mode.to_owned()));
        apply_custom_prop_attrs(custom, hooks, &mut builder);
        builder.merge(attrs);
        builder.write_to(out);
        if is_block {
            hooks.write_block_span_attrs(span, out);
        }
        out.push('>');
        render_custom_slots(custom, hooks, out);
        let _ = write!(out, "</{tag}>");
    } else {
        let fallback_tag = if is_block { "div" } else { "span" };
        let _ = write!(out, "<{fallback_tag}");
        let mut builder = HtmlAttrBuilder::new();
        builder.push_class(&format!("notist-component notist-{}", custom.name));
        builder.set_attr(
            "data-component",
            Some(format!("{}::{}", custom.module, custom.name)),
        );
        apply_custom_prop_attrs(custom, hooks, &mut builder);
        builder.merge(attrs);
        builder.write_to(out);
        if is_block {
            hooks.write_block_span_attrs(span, out);
        }
        out.push('>');
        render_custom_slots(custom, hooks, out);
        let _ = write!(out, "</{fallback_tag}>");
    }
}
