//! The ownership boundary between evaluated `notist_core::Block` IR and whole-site
//! link resolution + HTML rendering.

use crate::{
    Diagnostic, Error, Page, Phase, Route, SourceDiagnostic, TextRange,
    document::{Document, diagnostic},
};
use notist_core::{
    Block, BlockKind, CustomNode, CustomValue, Data, Inline, InlineKind, ResourcePath, Span,
    StructFields,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    path::PathBuf,
    sync::Arc,
};

pub(crate) struct Reference {
    pub target: String,
    pub is_image: bool,
    pub is_wikilink: bool,
    pub origin: PathBuf,
    span: Span,
    source_text: Arc<str>,
}

impl Reference {
    pub fn issue(&self, message: String) -> SourceDiagnostic {
        let range = TextRange::new(self.span.start.into(), self.span.end.into());
        let d = Diagnostic::new(Phase::Semantic, range, message);
        diagnostic(&self.origin, &self.source_text, d)
    }
}

pub(crate) struct PathRef {
    pub path: ResourcePath,
    pub origin: PathBuf,
    span: Span,
    source_text: Arc<str>,
}

impl PathRef {
    pub fn issue(&self, message: String) -> SourceDiagnostic {
        let range = TextRange::new(self.span.start.into(), self.span.end.into());
        let d = Diagnostic::new(Phase::Semantic, range, message);
        diagnostic(&self.origin, &self.source_text, d)
    }
}

enum HtmlPlan {
    PreRendered {
        buffer: Box<str>,
        slots: Box<[HtmlSlot]>,
    },
    Deferred(Box<Block>),
}

struct HtmlSlot {
    offset: u32,
    ref_idx: u32,
    kind: HtmlSlotKind,
}

enum HtmlSlotKind {
    LinkOpen {
        fallback: Box<str>,
        attrs: Box<str>,
    },
    LinkClose {
        fallback_safe: bool,
    },
    Image {
        fallback: Box<str>,
        alt: Box<str>,
        attrs: Box<str>,
    },
}

pub(crate) struct PreparedPage {
    pub page: Page,
    plan: HtmlPlan,
    pub ids: BTreeSet<String>,
    heading_ids: Vec<String>,
    pub references: Vec<Reference>,
    pub path_refs: Vec<PathRef>,
    /// Unique `(module_virtual_path, name)` custom content declarations used on this page.
    /// Used strictly by SSG to resolve optional web-component JS modules by convention.
    pub custom_nodes: BTreeSet<(String, String)>,
}

impl PreparedPage {
    pub fn new(
        route: Route,
        source_text: Arc<str>,
        block: Block,
        site_title: &str,
        annotations: &notist_html::Annotations,
    ) -> Result<Self, Error> {
        let document = Document::from_block(route, block, site_title)?;
        let mut references = Vec::new();
        let mut path_refs = Vec::new();
        let mut custom_nodes = BTreeSet::new();
        collect_block_references(
            &document.root,
            &document.page.route.source,
            &source_text,
            &mut references,
            &mut path_refs,
            &mut custom_nodes,
        );
        let (plan, heading_ids) = if custom_nodes.is_empty() && path_refs.is_empty() {
            let mut buffer = String::new();
            let mut slots = Vec::with_capacity(references.len() * 2);
            let mut ctx = RenderCtx {
                annotations,
                heading_ids: &document.heading_ids,
                heading_cursor: 0,
                ref_cursor: 0,
                target: RenderTarget::Plan { slots: &mut slots },
            };
            notist_html::render_block_to(&document.root, &mut ctx, &mut buffer);
            // Drop `document.root` and `document.heading_ids` immediately so peak RSS stays bounded.
            (
                HtmlPlan::PreRendered {
                    buffer: buffer.into_boxed_str(),
                    slots: slots.into_boxed_slice(),
                },
                Vec::new(),
            )
        } else {
            (HtmlPlan::Deferred(Box::new(document.root)), document.heading_ids)
        };
        Ok(Self {
            page: document.page,
            plan,
            ids: document.ids,
            heading_ids,
            references,
            path_refs,
            custom_nodes,
        })
    }

    pub fn render_html(
        &self,
        annotations: &notist_html::Annotations,
        resolved_urls: &[Option<String>],
        resolved_paths: &BTreeMap<ResourcePath, String>,
        web_components: &BTreeMap<(String, String), String>,
    ) -> String {
        match &self.plan {
            HtmlPlan::PreRendered { buffer, slots } => {
                if slots.is_empty() {
                    return buffer.to_string();
                }
                let mut out = String::with_capacity(buffer.len() + slots.len() * 32);
                let mut cursor = 0usize;
                for slot in slots.iter() {
                    let pos = slot.offset as usize;
                    out.push_str(&buffer[cursor..pos]);
                    cursor = pos;
                    let idx = slot.ref_idx as usize;
                    match &slot.kind {
                        HtmlSlotKind::LinkOpen { fallback, attrs } => {
                            let url = resolved_urls
                                .get(idx)
                                .and_then(|u| u.as_deref())
                                .unwrap_or(fallback.as_ref());
                            if notist_html::is_safe_url(url) {
                                let _ = write!(
                                    out,
                                    "<a href=\"{}\"{}>",
                                    notist_html::escape_attribute(url),
                                    attrs
                                );
                            }
                        }
                        HtmlSlotKind::LinkClose { fallback_safe } => {
                            let is_safe = resolved_urls
                                .get(idx)
                                .and_then(|u| u.as_deref())
                                .map(notist_html::is_safe_url)
                                .unwrap_or(*fallback_safe);
                            if is_safe {
                                out.push_str("</a>");
                            }
                        }
                        HtmlSlotKind::Image {
                            fallback,
                            alt,
                            attrs,
                        } => {
                            let url = resolved_urls
                                .get(idx)
                                .and_then(|u| u.as_deref())
                                .unwrap_or(fallback.as_ref());
                            if notist_html::is_safe_url(url) {
                                if notist_html::is_video_url(url) {
                                    let _ = write!(
                                        out,
                                        "<video controls preload=\"metadata\" playsinline src=\"{}\"",
                                        notist_html::escape_attribute(url),
                                    );
                                    if !alt.is_empty() && !attrs.contains(" aria-label=") {
                                        let _ = write!(out, " aria-label=\"{alt}\"");
                                    }
                                    out.push_str(attrs);
                                    out.push_str("></video>");
                                } else if notist_html::is_audio_url(url) {
                                    let _ = write!(
                                        out,
                                        "<audio controls preload=\"metadata\" src=\"{}\"",
                                        notist_html::escape_attribute(url),
                                    );
                                    if !alt.is_empty() && !attrs.contains(" aria-label=") {
                                        let _ = write!(out, " aria-label=\"{alt}\"");
                                    }
                                    out.push_str(attrs);
                                    out.push_str("></audio>");
                                } else {
                                    let _ = write!(
                                        out,
                                        "<img src=\"{}\" alt=\"{}\" loading=\"lazy\" decoding=\"async\"{}>",
                                        notist_html::escape_attribute(url),
                                        alt,
                                        attrs
                                    );
                                }
                            }
                        }
                    }
                }
                out.push_str(&buffer[cursor..]);
                out
            }
            HtmlPlan::Deferred(root) => {
                let mut html = String::new();
                let mut ctx = RenderCtx {
                    annotations,
                    heading_ids: &self.heading_ids,
                    heading_cursor: 0,
                    ref_cursor: 0,
                    target: RenderTarget::Direct {
                        resolved_urls,
                        resolved_paths,
                        web_components,
                    },
                };
                notist_html::render_block_to(root, &mut ctx, &mut html);
                html
            }
        }
    }
}

enum RenderTarget<'a> {
    Direct {
        resolved_urls: &'a [Option<String>],
        resolved_paths: &'a BTreeMap<ResourcePath, String>,
        web_components: &'a BTreeMap<(String, String), String>,
    },
    Plan {
        slots: &'a mut Vec<HtmlSlot>,
    },
}

struct RenderCtx<'a> {
    annotations: &'a notist_html::Annotations,
    heading_ids: &'a [String],
    heading_cursor: usize,
    ref_cursor: usize,
    target: RenderTarget<'a>,
}

impl notist_html::RenderHooks for RenderCtx<'_> {
    fn annotations(&self) -> Option<&notist_html::Annotations> {
        Some(self.annotations)
    }
    fn next_heading_id(&mut self) -> Option<&str> {
        let id = self.heading_ids.get(self.heading_cursor).map(String::as_str);
        self.heading_cursor += 1;
        id
    }

    fn web_component_tag(&self, custom: &CustomNode) -> Option<&str> {
        match &self.target {
            RenderTarget::Direct { web_components, .. } => web_components
                .get(&(custom.module.to_string(), custom.name.to_string()))
                .map(String::as_str),
            RenderTarget::Plan { .. } => None,
        }
    }

    fn resolve_path(&mut self, path: &ResourcePath) -> Option<String> {
        match &self.target {
            RenderTarget::Direct { resolved_paths, .. } => resolved_paths.get(path).cloned(),
            RenderTarget::Plan { .. } => None,
        }
    }

    fn render_link(
        &mut self,
        target: &str,
        label: &Inline,
        attrs: &notist_html::HtmlAttrBuilder,
        out: &mut String,
    ) {
        let idx = self.ref_cursor;
        self.ref_cursor += 1;
        match &mut self.target {
            RenderTarget::Direct { resolved_urls, .. } => {
                let url = resolved_urls
                    .get(idx)
                    .and_then(|u| u.as_deref())
                    .unwrap_or(target);
                if notist_html::is_safe_url(url) {
                    let _ = write!(out, "<a href=\"{}\"", notist_html::escape_attribute(url));
                    attrs.write_to(out);
                    out.push('>');
                    notist_html::render_inline_to(label, self, out);
                    out.push_str("</a>");
                } else {
                    notist_html::render_inline_to(label, self, out);
                }
            }
            RenderTarget::Plan { slots } => {
                let mut attrs_buf = String::new();
                attrs.write_to(&mut attrs_buf);
                slots.push(HtmlSlot {
                    offset: out.len() as u32,
                    ref_idx: idx as u32,
                    kind: HtmlSlotKind::LinkOpen {
                        fallback: target.into(),
                        attrs: attrs_buf.into_boxed_str(),
                    },
                });
                notist_html::render_inline_to(label, self, out);
                if let RenderTarget::Plan { slots } = &mut self.target {
                    slots.push(HtmlSlot {
                        offset: out.len() as u32,
                        ref_idx: idx as u32,
                        kind: HtmlSlotKind::LinkClose {
                            fallback_safe: notist_html::is_safe_url(target),
                        },
                    });
                }
            }
        }
    }

    fn render_image(
        &mut self,
        target: &str,
        alt: &str,
        attrs: &notist_html::HtmlAttrBuilder,
        out: &mut String,
    ) {
        let idx = self.ref_cursor;
        self.ref_cursor += 1;
        match &mut self.target {
            RenderTarget::Direct { resolved_urls, .. } => {
                let url = resolved_urls
                    .get(idx)
                    .and_then(|u| u.as_deref())
                    .unwrap_or(target);
                if notist_html::is_safe_url(url) {
                    if notist_html::is_video_url(url) {
                        notist_html::write_video_tag(url, alt, attrs, out);
                    } else if notist_html::is_audio_url(url) {
                        notist_html::write_audio_tag(url, alt, attrs, out);
                    } else {
                        let _ = write!(
                            out,
                            "<img src=\"{}\" alt=\"{}\" loading=\"lazy\" decoding=\"async\"",
                            notist_html::escape_attribute(url),
                            notist_html::escape_attribute(alt)
                        );
                        attrs.write_to(out);
                        out.push('>');
                    }
                }
            }
            RenderTarget::Plan { slots } => {
                let mut attrs_buf = String::new();
                attrs.write_to(&mut attrs_buf);
                slots.push(HtmlSlot {
                    offset: out.len() as u32,
                    ref_idx: idx as u32,
                    kind: HtmlSlotKind::Image {
                        fallback: target.into(),
                        alt: notist_html::escape_attribute(alt).into_boxed_str(),
                        attrs: attrs_buf.into_boxed_str(),
                    },
                });
            }
        }
    }
}

fn collect_block_references(
    block: &Block,
    origin: &PathBuf,
    source_text: &Arc<str>,
    out: &mut Vec<Reference>,
    path_refs: &mut Vec<PathRef>,
    customs: &mut BTreeSet<(String, String)>,
) {
    match &block.node().kind {
        BlockKind::Fragment(children) => {
            for child in children.iter() {
                collect_block_references(child, origin, source_text, out, path_refs, customs);
            }
        }
        BlockKind::Paragraph(inline) | BlockKind::Heading { title: inline, .. } => {
            collect_inline_references(inline, origin, source_text, out, path_refs, customs);
        }
        BlockKind::Section { heading, body } => {
            collect_block_references(heading, origin, source_text, out, path_refs, customs);
            collect_block_references(body, origin, source_text, out, path_refs, customs);
        }
        BlockKind::Document(body)
        | BlockKind::Callout { body, .. }
        | BlockKind::ListItem(body)
        | BlockKind::Quote(body)
        | BlockKind::Div(body)
        | BlockKind::SectionBox(body) => {
            collect_block_references(body, origin, source_text, out, path_refs, customs);
        }
        BlockKind::List { items, .. } => {
            for item in items.iter() {
                collect_block_references(item, origin, source_text, out, path_refs, customs);
            }
        }
        BlockKind::Table { headers, rows, .. } => {
            for cell in headers.iter() {
                collect_inline_references(cell, origin, source_text, out, path_refs, customs);
            }
            for row in rows.iter() {
                for cell in row.iter() {
                    collect_inline_references(cell, origin, source_text, out, path_refs, customs);
                }
            }
        }
        BlockKind::Custom(custom) => {
            customs.insert((custom.module.to_string(), custom.name.to_string()));
            let span = block.node().span;
            for (_, val) in custom.props.iter() {
                collect_custom_value_references(
                    val,
                    origin,
                    span,
                    source_text,
                    out,
                    path_refs,
                    customs,
                );
            }
            if let Some(slot) = &custom.default_slot {
                collect_custom_value_references(
                    slot,
                    origin,
                    span,
                    source_text,
                    out,
                    path_refs,
                    customs,
                );
            }
        }
        BlockKind::Math(_) | BlockKind::CodeBlock { .. } | BlockKind::Divider => {}
    }
}

fn collect_inline_references(
    inline: &Inline,
    origin: &PathBuf,
    source_text: &Arc<str>,
    out: &mut Vec<Reference>,
    path_refs: &mut Vec<PathRef>,
    customs: &mut BTreeSet<(String, String)>,
) {
    match &inline.node().kind {
        InlineKind::Fragment(children) => {
            for child in children.iter() {
                collect_inline_references(child, origin, source_text, out, path_refs, customs);
            }
        }
        InlineKind::Strong(inner)
        | InlineKind::Emph(inner)
        | InlineKind::Strike(inner)
        | InlineKind::Underline(inner) => {
            collect_inline_references(inner, origin, source_text, out, path_refs, customs);
        }
        InlineKind::Link { target, label } => {
            out.push(Reference {
                target: target.to_string(),
                is_image: false,
                is_wikilink: false,
                origin: origin.clone(),
                span: inline.node().span,
                source_text: Arc::clone(source_text),
            });
            collect_inline_references(label, origin, source_text, out, path_refs, customs);
        }
        InlineKind::WikiLink { target, label } => {
            out.push(Reference {
                target: target.to_string(),
                is_image: false,
                is_wikilink: true,
                origin: origin.clone(),
                span: inline.node().span,
                source_text: Arc::clone(source_text),
            });
            collect_inline_references(label, origin, source_text, out, path_refs, customs);
        }
        InlineKind::LinkPath { target, label } => {
            path_refs.push(PathRef {
                path: target.clone(),
                origin: origin.clone(),
                span: inline.node().span,
                source_text: Arc::clone(source_text),
            });
            collect_inline_references(label, origin, source_text, out, path_refs, customs);
        }
        InlineKind::Image { target, .. } => {
            out.push(Reference {
                target: target.to_string(),
                is_image: true,
                is_wikilink: false,
                origin: origin.clone(),
                span: inline.node().span,
                source_text: Arc::clone(source_text),
            });
        }
        InlineKind::ImagePath { target, .. } => {
            path_refs.push(PathRef {
                path: target.clone(),
                origin: origin.clone(),
                span: inline.node().span,
                source_text: Arc::clone(source_text),
            });
        }
        InlineKind::Custom(custom) => {
            customs.insert((custom.module.to_string(), custom.name.to_string()));
            let span = inline.node().span;
            for (_, val) in custom.props.iter() {
                collect_custom_value_references(
                    val,
                    origin,
                    span,
                    source_text,
                    out,
                    path_refs,
                    customs,
                );
            }
            if let Some(slot) = &custom.default_slot {
                collect_custom_value_references(
                    slot,
                    origin,
                    span,
                    source_text,
                    out,
                    path_refs,
                    customs,
                );
            }
        }
        InlineKind::Math(_) | InlineKind::Text(_) | InlineKind::Raw(_) => {}
    }
}

fn collect_data_paths(
    data: &Data,
    origin: &PathBuf,
    span: Span,
    source_text: &Arc<str>,
    path_refs: &mut Vec<PathRef>,
) {
    match data {
        Data::Path(path) => {
            path_refs.push(PathRef {
                path: path.clone(),
                origin: origin.clone(),
                span,
                source_text: Arc::clone(source_text),
            });
        }
        Data::List(items) => {
            for item in items.iter() {
                collect_data_paths(item, origin, span, source_text, path_refs);
            }
        }
        Data::Dict(entries) => {
            for (_, v) in entries.iter() {
                collect_data_paths(v, origin, span, source_text, path_refs);
            }
        }
        Data::Struct(_, fields) => match fields {
            StructFields::Unit => {}
            StructFields::Tuple(items) => {
                for item in items.iter() {
                    collect_data_paths(item, origin, span, source_text, path_refs);
                }
            }
            StructFields::Named(entries) => {
                for (_, v) in entries.iter() {
                    collect_data_paths(v, origin, span, source_text, path_refs);
                }
            }
        },
        Data::Unit | Data::Bool(_) | Data::Int(_) | Data::Float(_) | Data::String(_) => {}
    }
}

fn collect_custom_value_references(
    val: &CustomValue,
    origin: &PathBuf,
    span: Span,
    source_text: &Arc<str>,
    out: &mut Vec<Reference>,
    path_refs: &mut Vec<PathRef>,
    customs: &mut BTreeSet<(String, String)>,
) {
    match val {
        CustomValue::Path(path) => {
            path_refs.push(PathRef {
                path: path.clone(),
                origin: origin.clone(),
                span,
                source_text: Arc::clone(source_text),
            });
        }
        CustomValue::Data(d) => {
            collect_data_paths(d, origin, span, source_text, path_refs);
        }
        CustomValue::Inline(i) => {
            collect_inline_references(i, origin, source_text, out, path_refs, customs);
        }
        CustomValue::Block(b) => {
            collect_block_references(b, origin, source_text, out, path_refs, customs);
        }
        CustomValue::DataList(items) | CustomValue::ContentList(items) => {
            for item in items.iter() {
                collect_custom_value_references(
                    item,
                    origin,
                    span,
                    source_text,
                    out,
                    path_refs,
                    customs,
                );
            }
        }
        _ => {}
    }
}
