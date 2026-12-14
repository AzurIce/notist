//! Shared `notist_core::Block` / `Inline` to HTML renderer with host hooks.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

use notist_core::{
    Attrs, Block, BlockKind, CustomNode, CustomValue, Data, Inline, InlineKind, ResourcePath, Span,
    StructFields, TableAlign,
};

use crate::{code_language, escape_attribute, escape_text, is_safe_url};

/// Customization hooks for host-specific HTML rendering (SSG routing, deferred link slots,
/// Web Component tag resolution, editor math/asset handling, etc.).
pub trait RenderHooks {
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
    fn render_link(&mut self, target: &str, label: &Inline, attrs: &Attrs, out: &mut String)
    where
        Self: Sized,
    {
        if is_safe_url(target) {
            let _ = write!(out, "<a href=\"{}\"", escape_attribute(target));
            write_common_attrs(attrs, false, out);
            out.push('>');
            render_inline_to(label, self, out);
            out.push_str("</a>");
        } else {
            render_inline_to(label, self, out);
        }
    }

    /// Render a `LinkPath` inline node whose target is a typed [`ResourcePath`].
    /// Resolves `target` through [`Self::resolve_path`] + [`Self::is_safe_resolved_url`],
    /// never leaking raw internal paths when unmapped.
    fn render_link_path(
        &mut self,
        target: &ResourcePath,
        label: &Inline,
        attrs: &Attrs,
        out: &mut String,
    ) where
        Self: Sized,
    {
        if let Some(url) = resolve_safe_path(target, self) {
            let _ = write!(out, "<a href=\"{}\"", escape_attribute(&url));
            write_common_attrs(attrs, false, out);
            out.push('>');
            render_inline_to(label, self, out);
            out.push_str("</a>");
        } else {
            render_inline_to(label, self, out);
        }
    }

    /// Render an `Image` inline node with a `String` target.
    fn render_image(&mut self, target: &str, alt: &str, attrs: &Attrs, out: &mut String) {
        if is_safe_url(target) {
            let _ = write!(
                out,
                "<img src=\"{}\" alt=\"{}\" loading=\"lazy\" decoding=\"async\"",
                escape_attribute(target),
                escape_attribute(alt)
            );
            write_common_attrs(attrs, false, out);
            out.push('>');
        }
    }

    /// Render an `ImagePath` inline node whose target is a typed [`ResourcePath`].
    /// Resolves `target` through [`Self::resolve_path`] + [`Self::is_safe_resolved_url`],
    /// never leaking raw internal paths when unmapped.
    fn render_image_path(&mut self, target: &ResourcePath, alt: &str, attrs: &Attrs, out: &mut String)
    where
        Self: Sized,
    {
        if let Some(url) = resolve_safe_path(target, self) {
            let _ = write!(
                out,
                "<img src=\"{}\" alt=\"{}\" loading=\"lazy\" decoding=\"async\"",
                escape_attribute(&url),
                escape_attribute(alt)
            );
            write_common_attrs(attrs, false, out);
            out.push('>');
        }
    }

    /// Render a `BlockKind::Math` or `InlineKind::Math` node.
    fn render_math(&mut self, expr: &str, is_block: bool, attrs: &Attrs, out: &mut String) {
        let tag = if is_block { "div" } else { "span" };
        let _ = write!(out, "<{tag} class=\"notist-math\"");
        write_common_attrs(attrs, false, out);
        out.push('>');
        out.push_str(&escape_text(expr));
        let _ = write!(out, "</{tag}>");
    }

    /// Render a `BlockKind::Math` node with its source [`Span`].
    /// Defaults to forwarding to [`Self::render_math`].
    fn render_block_math(&mut self, expr: &str, attrs: &Attrs, span: Span, out: &mut String) {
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
            CustomValue::List(items) => {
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

/// Collect all distinct [`ResourcePath`] values referenced anywhere in `block`
/// (including `ImagePath`, `LinkPath`, `CustomValue::Path`, and `Data::Path`
/// inside `CustomNode` props and slots).
pub fn collect_resource_paths(block: &Block) -> BTreeSet<ResourcePath> {
    fn walk_data(data: &Data, out: &mut BTreeSet<ResourcePath>) {
        match data {
            Data::Path(p) => {
                out.insert(p.clone());
            }
            Data::List(items) => {
                for item in items.iter() {
                    walk_data(item, out);
                }
            }
            Data::Dict(entries) => {
                for (_, v) in entries.iter() {
                    walk_data(v, out);
                }
            }
            Data::Struct(_, fields) => match fields {
                StructFields::Unit => {}
                StructFields::Tuple(items) => {
                    for item in items.iter() {
                        walk_data(item, out);
                    }
                }
                StructFields::Named(entries) => {
                    for (_, v) in entries.iter() {
                        walk_data(v, out);
                    }
                }
            },
            Data::Unit | Data::Bool(_) | Data::Int(_) | Data::Float(_) | Data::String(_) => {}
        }
    }

    fn walk_custom_value(val: &CustomValue, out: &mut BTreeSet<ResourcePath>) {
        match val {
            CustomValue::Path(p) => {
                out.insert(p.clone());
            }
            CustomValue::Data(d) => walk_data(d, out),
            CustomValue::Inline(i) => walk_inline(i, out),
            CustomValue::Block(b) => walk_block(b, out),
            CustomValue::List(items) => {
                for item in items.iter() {
                    walk_custom_value(item, out);
                }
            }
            _ => {}
        }
    }

    fn walk_inline(inline: &Inline, out: &mut BTreeSet<ResourcePath>) {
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
            | InlineKind::Link { label: inner, .. } => walk_inline(inner, out),
            InlineKind::LinkPath { target, label } => {
                out.insert(target.clone());
                walk_inline(label, out);
            }
            InlineKind::ImagePath { target, .. } => {
                out.insert(target.clone());
            }
            InlineKind::Custom(custom) => {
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
            | InlineKind::Image { .. } => {}
        }
    }

    fn walk_block(block: &Block, out: &mut BTreeSet<ResourcePath>) {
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
                    walk_custom_value(val, out);
                }
                if let Some(slot) = &custom.default_slot {
                    walk_custom_value(slot, out);
                }
            }
            BlockKind::CodeBlock { .. } | BlockKind::Math(_) | BlockKind::Divider => {}
        }
    }

    let mut out = BTreeSet::new();
    walk_block(block, &mut out);
    out
}

fn heading_slug(text: &str) -> String {
    let mut result = String::new();
    for ch in text.chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() || ch == '_' {
            result.push(ch);
        } else if !result.is_empty() && !result.ends_with('-') {
            result.push('-');
        }
    }
    let result = result.trim_end_matches('-');
    if result.is_empty() {
        "section".into()
    } else {
        result.into()
    }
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
            } else {
                collect_headings_inner(heading, used, out);
            }
            collect_headings_inner(body, used, out);
        }
        BlockKind::Document(body)
        | BlockKind::Callout { body, .. }
        | BlockKind::Quote(body)
        | BlockKind::Div(body)
        | BlockKind::SectionBox(body) => collect_headings_inner(body, used, out),
        BlockKind::Custom(custom) => {
            fn walk_val(
                val: &CustomValue,
                used: &mut BTreeSet<String>,
                out: &mut Vec<DocumentHeading>,
            ) {
                match val {
                    CustomValue::Block(b) => collect_headings_inner(b, used, out),
                    CustomValue::List(items) => {
                        for item in items.iter() {
                            walk_val(item, used, out);
                        }
                    }
                    _ => {}
                }
            }
            for (_, val) in custom.props.iter() {
                walk_val(val, used, out);
            }
            if let Some(slot) = &custom.default_slot {
                walk_val(slot, used, out);
            }
        }
        BlockKind::Paragraph(_)
        | BlockKind::CodeBlock { .. }
        | BlockKind::Table { .. }
        | BlockKind::Math(_)
        | BlockKind::Divider => {}
    }
}

/// Collect every heading in `block` in pre-order with deterministic, deduplicated
/// HTML anchor IDs matching [`render_document`].
pub fn collect_document_headings(block: &Block) -> Vec<DocumentHeading> {
    let mut used: BTreeSet<String> = block.ids().into_iter().map(|(id, _)| id.to_string()).collect();
    let mut headings = Vec::new();
    collect_headings_inner(block, &mut used, &mut headings);
    headings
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

/// Returns true if `attrs` contains any HTML-renderable wrapper attribute (`id`, `class`, `aria-*`, `data-*`)
/// in anonymous `Data::Dict` annotations. Typed `Data::Struct` annotations are never auto-projected.
pub fn has_html_wrapper_attrs(attrs: &Attrs) -> bool {
    attrs.dict_entries().iter().any(|(k, v)| {
        matches!(v, Data::String(_))
            && (k.as_ref() == "id"
                || k.as_ref() == "class"
                || k.starts_with("aria-")
                || k.starts_with("data-"))
    })
}

/// Append common HTML attributes (`id`, `class`, `aria-*`, `data-*`) from anonymous dict
/// annotations in `attrs` into `out`. Typed `Data::Struct` annotations are never emitted.
pub fn write_common_attrs(attrs: &Attrs, skip_id: bool, out: &mut String) {
    if !skip_id
        && let Some(Data::String(id)) = attrs.get("id")
    {
        let _ = write!(out, " id=\"{}\"", escape_attribute(id));
    }
    if let Some(Data::String(class)) = attrs.get("class") {
        let _ = write!(out, " class=\"{}\"", escape_attribute(class));
    }
    for (k, v) in attrs.dict_entries() {
        if (k.starts_with("aria-") || k.starts_with("data-"))
            && let Data::String(s) = v
        {
            let _ = write!(out, " {k}=\"{}\"", escape_attribute(&s));
        }
    }
}

/// Render a [`Block`] into `out` using custom [`RenderHooks`].
pub fn render_block_to<H: RenderHooks>(block: &Block, hooks: &mut H, out: &mut String) {
    let node = block.node();
    match &node.kind {
        BlockKind::Document(body) => {
            // Document-level attributes are page metadata, never HTML wrapper attributes.
            render_block_to(body, hooks, out);
        }
        BlockKind::Fragment(children) => {
            let has_wrapper_attr = has_html_wrapper_attrs(&node.attrs);
            if has_wrapper_attr {
                out.push_str("<div");
                write_common_attrs(&node.attrs, false, out);
                out.push('>');
            }
            for child in children.iter() {
                render_block_to(child, hooks, out);
            }
            if has_wrapper_attr {
                out.push_str("</div>");
            }
        }
        BlockKind::Section { heading, body } => {
            let id = hooks.next_heading_id().unwrap_or("").to_owned();
            out.push_str("<section");
            if !id.is_empty() {
                let _ = write!(out, " id=\"{}\"", escape_attribute(&id));
            }
            write_common_attrs(&node.attrs, true, out);
            hooks.write_block_span_attrs(node.span, out);
            out.push('>');
            if let BlockKind::Heading { level, title } = &heading.node().kind {
                let _ = write!(out, "<h{level}");
                write_common_attrs(&heading.node().attrs, true, out);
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
            write_common_attrs(&node.attrs, !id.is_empty(), out);
            hooks.write_block_span_attrs(node.span, out);
            out.push('>');
            render_inline_to(title, hooks, out);
            let _ = write!(out, "</h{level}>");
        }
        BlockKind::Paragraph(inline) => {
            out.push_str("<p");
            write_common_attrs(&node.attrs, false, out);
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
            write_common_attrs(&node.attrs, false, out);
            hooks.write_block_span_attrs(node.span, out);
            out.push('>');
            for item in items.iter() {
                out.push_str("<li");
                hooks.write_block_span_attrs(item.node().span, out);
                out.push('>');
                if let BlockKind::Paragraph(inline) = &item.node().kind {
                    render_inline_to(inline, hooks, out);
                } else {
                    render_block_to(item, hooks, out);
                }
                out.push_str("</li>");
            }
            let _ = write!(out, "</{tag}>");
        }
        BlockKind::Quote(body) => {
            out.push_str("<blockquote");
            write_common_attrs(&node.attrs, false, out);
            hooks.write_block_span_attrs(node.span, out);
            out.push('>');
            render_block_to(body, hooks, out);
            out.push_str("</blockquote>");
        }
        BlockKind::Div(body) => {
            out.push_str("<div");
            write_common_attrs(&node.attrs, false, out);
            hooks.write_block_span_attrs(node.span, out);
            out.push('>');
            render_block_to(body, hooks, out);
            out.push_str("</div>");
        }
        BlockKind::SectionBox(body) => {
            out.push_str("<section");
            write_common_attrs(&node.attrs, false, out);
            hooks.write_block_span_attrs(node.span, out);
            out.push('>');
            render_block_to(body, hooks, out);
            out.push_str("</section>");
        }
        BlockKind::Divider => {
            out.push_str("<hr");
            hooks.write_block_span_attrs(node.span, out);
            out.push('>');
        }
        BlockKind::Table {
            headers,
            alignments,
            rows,
        } => {
            out.push_str("<table");
            write_common_attrs(&node.attrs, false, out);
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
            hooks.render_block_math(expr, &node.attrs, node.span, out);
        }
        BlockKind::Custom(custom) => {
            render_custom_node(custom, true, &node.attrs, node.span, hooks, out);
        }
        BlockKind::Callout { kind, body } => {
            let escaped_kind = escape_attribute(kind);
            let _ = write!(out, "<aside class=\"callout callout-{escaped_kind}\"");
            if let Some(Data::String(id)) = node.attrs.get("id") {
                let _ = write!(out, " id=\"{}\"", escape_attribute(id));
            }
            hooks.write_block_span_attrs(node.span, out);
            out.push('>');
            render_block_to(body, hooks, out);
            out.push_str("</aside>");
        }
        BlockKind::CodeBlock { lang, text } => {
            let language = code_language(lang);
            out.push_str("<pre");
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
    let node = inline.node();
    match &node.kind {
        InlineKind::Fragment(children) => {
            let has_wrapper_attr = has_html_wrapper_attrs(&node.attrs);
            if has_wrapper_attr {
                out.push_str("<span");
                write_common_attrs(&node.attrs, false, out);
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
            let has_wrapper_attr = has_html_wrapper_attrs(&node.attrs);
            if has_wrapper_attr {
                out.push_str("<span");
                write_common_attrs(&node.attrs, false, out);
                out.push('>');
            }
            out.push_str(&escape_text(text));
            if has_wrapper_attr {
                out.push_str("</span>");
            }
        }
        InlineKind::Strong(inner) => {
            out.push_str("<strong");
            write_common_attrs(&node.attrs, false, out);
            out.push('>');
            render_inline_to(inner, hooks, out);
            out.push_str("</strong>");
        }
        InlineKind::Emph(inner) => {
            out.push_str("<em");
            write_common_attrs(&node.attrs, false, out);
            out.push('>');
            render_inline_to(inner, hooks, out);
            out.push_str("</em>");
        }
        InlineKind::Strike(inner) => {
            out.push_str("<del");
            write_common_attrs(&node.attrs, false, out);
            out.push('>');
            render_inline_to(inner, hooks, out);
            out.push_str("</del>");
        }
        InlineKind::Underline(inner) => {
            out.push_str("<u");
            write_common_attrs(&node.attrs, false, out);
            out.push('>');
            render_inline_to(inner, hooks, out);
            out.push_str("</u>");
        }
        InlineKind::Raw(code) => {
            out.push_str("<code");
            write_common_attrs(&node.attrs, false, out);
            out.push('>');
            out.push_str(&escape_text(code));
            out.push_str("</code>");
        }
        InlineKind::Math(expr) => {
            hooks.render_math(expr, false, &node.attrs, out);
        }
        InlineKind::Link { target, label } => {
            hooks.render_link(target, label, &node.attrs, out);
        }
        InlineKind::LinkPath { target, label } => {
            hooks.render_link_path(target, label, &node.attrs, out);
        }
        InlineKind::Image { target, alt } => {
            hooks.render_image(target, alt, &node.attrs, out);
        }
        InlineKind::ImagePath { target, alt } => {
            hooks.render_image_path(target, alt, &node.attrs, out);
        }
        InlineKind::Custom(custom) => {
            render_custom_node(custom, false, &node.attrs, node.span, hooks, out);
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
    match align {
        TableAlign::None => {}
        TableAlign::Left => out.push_str(" style=\"text-align:left\""),
        TableAlign::Center => out.push_str(" style=\"text-align:center\""),
        TableAlign::Right => out.push_str(" style=\"text-align:right\""),
    }
    let lift_attrs = matches!(node.kind, InlineKind::Text(_) | InlineKind::Fragment(_))
        && has_html_wrapper_attrs(&node.attrs);
    if lift_attrs {
        write_common_attrs(&node.attrs, false, out);
    }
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
        CustomValue::Inline(_) | CustomValue::Block(_) => true,
        CustomValue::List(items) => items.iter().any(custom_value_is_content),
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
        CustomValue::List(items) => {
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
        CustomValue::List(items) => {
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
        CustomValue::List(items) => {
            for item in items.iter() {
                render_default_slot_value(item, hooks, out);
            }
        }
        _ => {}
    }
}

fn write_custom_prop_attrs<H: RenderHooks>(custom: &CustomNode, hooks: &mut H, out: &mut String) {
    for (k, v) in custom.props.iter() {
        let attr_name = format!("notist-{}", to_kebab_case(k));
        match v {
            CustomValue::Bool(true) => {
                let _ = write!(out, " {attr_name}");
            }
            CustomValue::Bool(false) | CustomValue::Unit => {}
            CustomValue::Int(n) => {
                let _ = write!(out, " {attr_name}=\"{n}\"");
            }
            CustomValue::Float(f) => {
                let _ = write!(out, " {attr_name}=\"{f}\"");
            }
            CustomValue::String(s) => {
                let _ = write!(out, " {attr_name}=\"{}\"", escape_attribute(s));
            }
            CustomValue::Path(p) | CustomValue::Data(Data::Path(p)) => {
                if let Some(url) = resolve_safe_path(p, hooks) {
                    let _ = write!(out, " {attr_name}=\"{}\"", escape_attribute(&url));
                }
            }
            CustomValue::Data(d) => {
                let mut encoded = String::new();
                write_resolved_data_json(d, hooks, &mut encoded);
                let _ = write!(out, " {attr_name}=\"{}\"", escape_attribute(&encoded));
            }
            CustomValue::List(_) => {
                if !custom_value_is_content(v) {
                    let mut encoded = String::new();
                    write_resolved_custom_json(v, hooks, &mut encoded);
                    let _ = write!(out, " {attr_name}=\"{}\"", escape_attribute(&encoded));
                }
            }
            CustomValue::Inline(_) | CustomValue::Block(_) => {}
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
    attrs: &Attrs,
    span: Span,
    hooks: &mut H,
    out: &mut String,
) {
    let content_mode = if is_block { "block" } else { "inline" };
    let tag_opt = hooks.web_component_tag(custom).map(str::to_owned);
    if let Some(tag) = tag_opt {
        let _ = write!(out, "<{tag} notist-content=\"{content_mode}\"");
        write_custom_prop_attrs(custom, hooks, out);
        write_common_attrs(attrs, false, out);
        if is_block {
            hooks.write_block_span_attrs(span, out);
        }
        out.push('>');
        render_custom_slots(custom, hooks, out);
        let _ = write!(out, "</{tag}>");
    } else {
        let fallback_tag = if is_block { "div" } else { "span" };
        let _ = write!(
            out,
            "<{fallback_tag} class=\"notist-component notist-{}\" data-component=\"{}::{}\"",
            escape_attribute(&custom.name),
            escape_attribute(&custom.module),
            escape_attribute(&custom.name),
        );
        write_custom_prop_attrs(custom, hooks, out);
        write_common_attrs(attrs, false, out);
        if is_block {
            hooks.write_block_span_attrs(span, out);
        }
        out.push('>');
        render_custom_slots(custom, hooks, out);
        let _ = write!(out, "</{fallback_tag}>");
    }
}
