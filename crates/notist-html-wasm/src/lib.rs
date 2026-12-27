//! WebAssembly bindings and host hook bridge for rendering Notist lossless wire
//! IR (`notist_core::wire::BlockWire` / `InlineWire`) through `notist-html`.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

#[cfg(target_arch = "wasm32")]
use notist_core::wire::{DataStructWire, ResourcePathWire};
use notist_core::wire::{BlockWire, InlineWire, SpanWire};
#[cfg(target_arch = "wasm32")]
use notist_core::{Data, TypeId};
use notist_core::{
    Block, CustomNode, Inline, LineIndex, PackageId, ResourcePath, ResourceRoot, Span,
    Utf16OffsetMap,
};
#[cfg(target_arch = "wasm32")]
use notist_html::{HtmlAttrPatch, RenderNode};
use notist_html::{
    Annotations, DefaultRenderHooks, HtmlAttrBuilder, RenderHooks, collect_code_blocks,
    collect_document_headings, collect_visible_anchors, escape_attribute, escape_text, is_safe_url,
    render_block_to, render_inline_to,
};
use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;

/// Render preset controlling link/image preview attributes.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RenderPreset {
    #[default]
    Standard,
    Preview,
}

/// Built-in fallback math rendering mode when no JS `renderMath` hook returns HTML.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MathMode {
    Raw,
    Html,
}

/// Verified package asset mount entry from an LSP `RenderManifest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageMountEntry {
    pub package_id: String,
    pub rel: String,
    pub mount_rel: String,
}

/// Workspace resolution manifest supplied by LSP or host tooling.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderManifestInput {
    #[serde(default)]
    pub component_tags: BTreeMap<String, String>,
    #[serde(default)]
    pub verified_package_mounts: Vec<PackageMountEntry>,
    #[serde(default)]
    pub wikilink_hrefs: HashMap<String, String>,
    #[serde(default)]
    pub vroot_prefix: Option<String>,
    #[serde(default)]
    pub dependencies: BTreeMap<String, String>,
    #[serde(default)]
    pub layout_module_key: Option<String>,
}

/// JSON options passed to `render_document_json`, `render_block_json`, and `render_inline_json`.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderOptionsInput {
    #[serde(default)]
    pub manifest: RenderManifestInput,
    #[serde(default)]
    pub preset: RenderPreset,
    #[serde(default)]
    pub doc_path: String,
    #[serde(default)]
    pub asset_base_url: Option<String>,
    #[serde(default = "default_true")]
    pub enable_layout_annotations: bool,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub source_map: bool,
    #[serde(default)]
    pub math_mode: Option<MathMode>,
    #[serde(default = "default_true")]
    pub sectionize: bool,
    #[serde(default)]
    pub collect_code_blocks: bool,
    /// Pre-highlighted code blocks keyed by `"{lang}\0{text}"`.
    #[serde(default)]
    pub prehighlighted: HashMap<String, String>,
}

fn default_true() -> bool {
    true
}

#[cfg(target_arch = "wasm32")]
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HtmlAttrPatchInput {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    classes: Vec<String>,
    #[serde(default)]
    data: BTreeMap<String, String>,
    #[serde(default)]
    aria: BTreeMap<String, String>,
    #[serde(default)]
    css_vars: BTreeMap<String, String>,
    #[serde(default)]
    style: BTreeMap<String, String>,
    #[serde(default)]
    attrs: BTreeMap<String, String>,
}

#[cfg(target_arch = "wasm32")]
impl From<HtmlAttrPatchInput> for HtmlAttrPatch {
    fn from(input: HtmlAttrPatchInput) -> Self {
        Self {
            id: input.id,
            classes: input.classes,
            data: input.data,
            aria: input.aria,
            css_vars: input.css_vars,
            style: input.style,
            attrs: input.attrs,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HeadingOutput {
    pub level: u8,
    pub id: String,
    pub text: String,
    pub span: SpanWire,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplicitIdOutput {
    pub id: String,
    pub span: SpanWire,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VisibleAnchorsOutput {
    pub explicit_ids: Vec<ExplicitIdOutput>,
    pub headings: Vec<HeadingOutput>,
    pub all_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeBlockOutput {
    pub index: usize,
    pub lang: String,
    pub raw_lang: String,
    pub text: String,
    pub span: SpanWire,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderDocumentOutput {
    pub html: String,
    pub headings: Vec<HeadingOutput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_blocks: Option<Vec<CodeBlockOutput>>,
}

#[cfg(target_arch = "wasm32")]
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct JsAnnotationContext {
    node_level: &'static str,
    node_kind: &'static str,
    data: DataStructWire,
}

#[derive(Default)]
struct JsCallbacks {
    #[cfg(target_arch = "wasm32")]
    annotations: Vec<(TypeId, js_sys::Function)>,
    #[cfg(target_arch = "wasm32")]
    highlight_code: Option<js_sys::Function>,
    #[cfg(target_arch = "wasm32")]
    render_math: Option<js_sys::Function>,
    #[cfg(target_arch = "wasm32")]
    resolve_path: Option<js_sys::Function>,
    #[cfg(target_arch = "wasm32")]
    is_safe_resolved_url: Option<js_sys::Function>,
    #[cfg(target_arch = "wasm32")]
    web_component_tag: Option<js_sys::Function>,
    #[cfg(target_arch = "wasm32")]
    resolve_wikilink: Option<js_sys::Function>,
}

#[cfg(target_arch = "wasm32")]
fn get_opt_fn(obj: &JsValue, key: &str) -> Option<js_sys::Function> {
    if obj.is_null() || obj.is_undefined() || !obj.is_object() {
        return None;
    }
    let val = js_sys::Reflect::get(obj, &JsValue::from_str(key)).ok()?;
    val.dyn_into::<js_sys::Function>().ok()
}

#[cfg(target_arch = "wasm32")]
fn parse_js_callbacks(raw: &JsValue) -> Result<JsCallbacks, String> {
    if raw.is_null() || raw.is_undefined() {
        return Ok(JsCallbacks::default());
    }
    if !raw.is_object() {
        return Err("callbacks argument must be an object or null/undefined".into());
    }
    let mut annotations = Vec::new();
    if let Ok(ann_val) = js_sys::Reflect::get(raw, &JsValue::from_str("annotations"))
        && !ann_val.is_null()
        && !ann_val.is_undefined()
        && ann_val.is_object()
    {
        let obj = js_sys::Object::from(ann_val);
        let keys = js_sys::Object::keys(&obj);
        for idx in 0..keys.length() {
            let key = keys.get(idx);
            let Some(type_str) = key.as_string() else {
                continue;
            };
            let Some(type_id) = TypeId::parse_canonical(&type_str) else {
                return Err(format!(
                    "invalid annotation TypeId `{type_str}` (expected `<module>::<Name>`)"
                ));
            };
            if let Ok(val) = js_sys::Reflect::get(&obj, &key)
                && let Ok(func) = val.dyn_into::<js_sys::Function>()
            {
                annotations.push((type_id, func));
            }
        }
    }
    Ok(JsCallbacks {
        annotations,
        highlight_code: get_opt_fn(raw, "highlightCode"),
        render_math: get_opt_fn(raw, "renderMath"),
        resolve_path: get_opt_fn(raw, "resolvePath"),
        is_safe_resolved_url: get_opt_fn(raw, "isSafeResolvedUrl"),
        web_component_tag: get_opt_fn(raw, "webComponentTag"),
        resolve_wikilink: get_opt_fn(raw, "resolveWikiLink"),
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn parse_js_callbacks(_raw: &JsValue) -> Result<JsCallbacks, String> {
    Ok(JsCallbacks::default())
}

struct WasmSourceMap {
    source: String,
    line_index: LineIndex,
    utf16_map: Utf16OffsetMap,
}

impl WasmSourceMap {
    fn new(source: String) -> Self {
        let line_index = LineIndex::new(&source);
        let utf16_map = Utf16OffsetMap::new(&source);
        Self {
            source,
            line_index,
            utf16_map,
        }
    }

    fn write_attrs(&self, span: Span, out: &mut String) {
        if span.is_empty() {
            return;
        }
        let start_line = self
            .line_index
            .position(&self.source, span.start as usize)
            .line;
        let end_byte = span.end.saturating_sub(1).max(span.start) as usize;
        let end_line = self.line_index.position(&self.source, end_byte).line;
        let utf16_start = self.utf16_map.byte_to_utf16(span.start);
        let utf16_end = self.utf16_map.byte_to_utf16(span.end);
        let _ = write!(
            out,
            " data-notist-line=\"{start_line}\" data-notist-line-end=\"{end_line}\" data-notist-start=\"{utf16_start}\" data-notist-end=\"{utf16_end}\""
        );
    }
}

struct WasmRenderHooks {
    annotations: Annotations,
    preset: RenderPreset,
    doc_path: String,
    vroot_prefix: Option<String>,
    wikilink_hrefs: HashMap<String, String>,
    tags: BTreeMap<(String, String), String>,
    verified_pkg_mounts: BTreeMap<ResourcePath, String>,
    asset_base_url: Option<String>,
    math_mode: MathMode,
    heading_ids: Vec<String>,
    heading_cursor: usize,
    source_map: Option<WasmSourceMap>,
    prehighlighted: HashMap<String, String>,
    #[cfg(target_arch = "wasm32")]
    callbacks: JsCallbacks,
    /// Temporary buffer for dynamically returned JS `webComponentTag` strings.
    dynamic_tags: HashMap<(String, String), String>,
}

impl WasmRenderHooks {
    fn new(
        options: RenderOptionsInput,
        heading_ids: Vec<String>,
        #[allow(unused_variables)] callbacks: JsCallbacks,
    ) -> Result<Self, String> {
        let asset_base_url = validate_asset_base_url_opt(options.asset_base_url)?;
        let layout_key = options
            .manifest
            .layout_module_key
            .or_else(|| options.manifest.dependencies.get("layout").cloned());

        #[allow(unused_mut)]
        let mut annotations = if options.enable_layout_annotations {
            Annotations::layout(layout_key)
        } else {
            Annotations::default()
        };

        #[cfg(target_arch = "wasm32")]
        for (type_id, func) in &callbacks.annotations {
            let func = func.clone();
            annotations.register(type_id.clone(), move |node, value, builder| {
                let Data::Struct(id, fields) = value else {
                    return;
                };
                let (node_level, node_kind) = render_node_descriptor(node);
                let ctx = JsAnnotationContext {
                    node_level,
                    node_kind,
                    data: DataStructWire::from_parts(id, fields),
                };
                let Ok(ctx_json) = serde_json::to_string(&ctx) else {
                    return;
                };
                let Ok(result) = func.call1(&JsValue::NULL, &JsValue::from_str(&ctx_json)) else {
                    return;
                };
                let Some(patch_json) = result.as_string() else {
                    return;
                };
                if let Ok(patch_input) = serde_json::from_str::<HtmlAttrPatchInput>(&patch_json) {
                    let patch = HtmlAttrPatch::from(patch_input);
                    builder.apply_patch(&patch);
                }
            });
        }

        let mut tags = BTreeMap::new();
        for (key, tag) in options.manifest.component_tags {
            if let Some((module, name)) = key.rsplit_once("::") {
                tags.insert((module.to_owned(), name.to_owned()), tag);
            }
        }

        let mut verified_pkg_mounts = BTreeMap::new();
        for mount in options.manifest.verified_package_mounts {
            if !mount.package_id.is_empty()
                && let Ok(rp) = ResourcePath::from_package_canonical(
                    PackageId::new(mount.package_id),
                    &mount.rel,
                )
            {
                verified_pkg_mounts.insert(rp, mount.mount_rel);
            }
        }

        let source_map = if options.source_map
            && let Some(source) = options.source
        {
            Some(WasmSourceMap::new(source))
        } else {
            None
        };

        let math_mode = options.math_mode.unwrap_or(match options.preset {
            RenderPreset::Preview => MathMode::Raw,
            RenderPreset::Standard => MathMode::Html,
        });

        Ok(Self {
            annotations,
            preset: options.preset,
            doc_path: options.doc_path,
            vroot_prefix: options.manifest.vroot_prefix,
            wikilink_hrefs: options.manifest.wikilink_hrefs,
            tags,
            verified_pkg_mounts,
            asset_base_url,
            math_mode,
            heading_ids,
            heading_cursor: 0,
            source_map,
            prehighlighted: options.prehighlighted,
            #[cfg(target_arch = "wasm32")]
            callbacks,
            dynamic_tags: HashMap::new(),
        })
    }

    /// Pre-populate `dynamic_tags` for all custom nodes in `block` when a JS
    /// `webComponentTag` hook is provided, because `RenderHooks::web_component_tag`
    /// takes `&self` and returns `Option<&str>`.
    #[cfg(target_arch = "wasm32")]
    fn precompute_dynamic_tags(&mut self, block: &Block) {
        let Some(func) = self.callbacks.web_component_tag.as_ref() else {
            return;
        };
        for (module, name) in notist_html::collect_custom_nodes(block) {
            if let Ok(val) = func.call2(
                &JsValue::NULL,
                &JsValue::from_str(&module),
                &JsValue::from_str(&name),
            ) && let Some(tag) = val.as_string()
                && !tag.is_empty()
            {
                self.dynamic_tags.insert((module, name), tag);
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn precompute_dynamic_tags(&mut self, _block: &Block) {}

    fn render_math_inner(
        &mut self,
        expr: &str,
        is_block: bool,
        attrs: &HtmlAttrBuilder,
        span: Span,
        out: &mut String,
    ) {
        #[cfg(target_arch = "wasm32")]
        if let Some(func) = self.callbacks.render_math.as_ref()
            && let Ok(val) = func.call2(
                &JsValue::NULL,
                &JsValue::from_str(expr),
                &JsValue::from_bool(is_block),
            )
            && let Some(rendered) = val.as_string()
        {
            out.push_str(&rendered);
            return;
        }

        match self.math_mode {
            MathMode::Raw => {
                let tag = if is_block { "div" } else { "span" };
                let _ = write!(out, "<{tag}");
                let mut merged = attrs.clone();
                merged.push_class("notist-math");
                merged.data("math-block", if is_block { "true" } else { "false" });
                merged.write_to(out);
                if is_block {
                    self.write_block_span_attrs(span, out);
                }
                out.push('>');
                out.push_str(&escape_text(expr));
                let _ = write!(out, "</{tag}>");
            }
            MathMode::Html => {
                if is_block && self.source_map.is_some() && !span.is_empty() {
                    out.push_str("<div");
                    let mut merged = attrs.clone();
                    merged.push_class("notist-math");
                    merged.write_to(out);
                    self.write_block_span_attrs(span, out);
                    out.push('>');
                    out.push_str(&escape_text(expr));
                    out.push_str("</div>");
                } else {
                    DefaultRenderHooks.render_math(expr, is_block, attrs, out);
                }
            }
        }
    }
}

impl RenderHooks for WasmRenderHooks {
    fn annotations(&self) -> Option<&Annotations> {
        Some(&self.annotations)
    }

    fn next_heading_id(&mut self) -> Option<&str> {
        let id = self.heading_ids.get(self.heading_cursor).map(String::as_str);
        self.heading_cursor += 1;
        id
    }

    fn web_component_tag(&self, custom: &CustomNode) -> Option<&str> {
        let key = (custom.module.to_string(), custom.name.to_string());
        if let Some(tag) = self.dynamic_tags.get(&key) {
            return Some(tag.as_str());
        }
        self.tags.get(&key).map(String::as_str)
    }

    fn resolve_path(&mut self, path: &ResourcePath) -> Option<String> {
        #[cfg(target_arch = "wasm32")]
        if let Some(func) = self.callbacks.resolve_path.as_ref()
            && let Ok(path_json) = serde_json::to_string(&ResourcePathWire::from(path))
            && let Ok(val) = func.call1(&JsValue::NULL, &JsValue::from_str(&path_json))
        {
            if let Some(url) = val.as_string() {
                return Some(url);
            }
            if val.is_null() {
                return None;
            }
        }

        let base = self.asset_base_url.as_deref()?;
        match path.root() {
            ResourceRoot::Workspace => {
                if path.is_root() {
                    return match self.vroot_prefix.as_deref() {
                        Some(prefix) if !prefix.is_empty() => {
                            Some(format!("{}/", join_asset_base_url(base, prefix)))
                        }
                        _ => Some(format!("{}/", base.trim_end_matches('/'))),
                    };
                }
                let ws_rel = prefix_workspace_rel(self.vroot_prefix.as_deref(), path.rel());
                Some(join_asset_base_url(base, &ws_rel))
            }
            ResourceRoot::Package(_) => {
                if path.is_root() {
                    return None;
                }
                let mount_rel = self.verified_pkg_mounts.get(path)?;
                Some(join_asset_base_url(base, mount_rel))
            }
        }
    }

    fn is_safe_resolved_url(&self, url: &str) -> bool {
        #[cfg(target_arch = "wasm32")]
        if let Some(func) = self.callbacks.is_safe_resolved_url.as_ref()
            && let Ok(val) = func.call1(&JsValue::NULL, &JsValue::from_str(url))
            && let Some(allowed) = val.as_bool()
        {
            return allowed;
        }

        if is_safe_url(url) {
            return true;
        }
        if let Some(base) = self.asset_base_url.as_deref() {
            let trimmed = base.trim_end_matches('/');
            return url == trimmed
                || url
                    .strip_prefix(trimmed)
                    .is_some_and(|rest| rest.starts_with('/'));
        }
        false
    }

    fn write_block_span_attrs(&self, span: Span, out: &mut String) {
        if let Some(map) = &self.source_map {
            map.write_attrs(span, out);
        }
    }

    fn render_link(
        &mut self,
        target: &str,
        label: &Inline,
        attrs: &HtmlAttrBuilder,
        out: &mut String,
    ) where
        Self: Sized,
    {
        if self.preset == RenderPreset::Standard {
            if is_safe_url(target) {
                let _ = write!(out, "<a href=\"{}\"", escape_attribute(target));
                attrs.write_to(out);
                out.push('>');
                render_inline_to(label, self, out);
                out.push_str("</a>");
            } else {
                render_inline_to(label, self, out);
            }
            return;
        }

        if is_safe_url(target) {
            let _ = write!(
                out,
                "<a href=\"{0}\" data-notist-href=\"{0}\"",
                escape_attribute(target)
            );
            let mut merged = attrs.clone();
            merged.push_class("notist-link");
            merged.write_to(out);
            out.push('>');
            render_inline_to(label, self, out);
            out.push_str("</a>");
        } else {
            render_inline_to(label, self, out);
        }
    }

    fn render_wikilink(
        &mut self,
        target: &str,
        label: &Inline,
        attrs: &HtmlAttrBuilder,
        out: &mut String,
    ) where
        Self: Sized,
    {
        #[cfg(target_arch = "wasm32")]
        if let Some(func) = self.callbacks.resolve_wikilink.as_ref()
            && let Ok(val) = func.call1(&JsValue::NULL, &JsValue::from_str(target))
            && let Some(resolved) = val.as_string()
        {
            self.render_link(&resolved, label, attrs, out);
            return;
        }

        let resolved = self.wikilink_hrefs.get(target).cloned();
        let effective = resolved.as_deref().unwrap_or(target);
        self.render_link(effective, label, attrs, out);
    }

    fn render_link_path(
        &mut self,
        target: &ResourcePath,
        label: &Inline,
        attrs: &HtmlAttrBuilder,
        out: &mut String,
    ) where
        Self: Sized,
    {
        let resolved = self
            .resolve_path(target)
            .filter(|u| self.is_safe_resolved_url(u));
        if let Some(url) = resolved {
            if self.preset == RenderPreset::Standard {
                let _ = write!(out, "<a href=\"{}\"", escape_attribute(&url));
                attrs.write_to(out);
                out.push('>');
                render_inline_to(label, self, out);
                out.push_str("</a>");
            } else {
                let _ = write!(
                    out,
                    "<a href=\"{0}\" data-notist-href=\"{0}\"",
                    escape_attribute(&url)
                );
                let mut merged = attrs.clone();
                merged.push_class("notist-link");
                merged.write_to(out);
                out.push('>');
                render_inline_to(label, self, out);
                out.push_str("</a>");
            }
        } else {
            render_inline_to(label, self, out);
        }
    }

    fn render_image(&mut self, target: &str, alt: &str, attrs: &HtmlAttrBuilder, out: &mut String) {
        if self.preset == RenderPreset::Standard {
            DefaultRenderHooks.render_image(target, alt, attrs, out);
            return;
        }
        if !is_safe_url(target) {
            return;
        }
        let local_rel = if is_external_url(target) {
            None
        } else {
            let vroot_rel = resolve_relative_asset(&self.doc_path, target);
            Some(prefix_workspace_rel(
                self.vroot_prefix.as_deref(),
                &vroot_rel,
            ))
        };
        let resolved_src = match (&local_rel, &self.asset_base_url) {
            (Some(rel), Some(base)) => join_asset_base_url(base, rel),
            _ => target.to_owned(),
        };
        if notist_html::is_video_url(target) {
            let _ = write!(
                out,
                "<video controls preload=\"metadata\" playsinline src=\"{}\" data-notist-src=\"{}\"",
                escape_attribute(&resolved_src),
                escape_attribute(target)
            );
            if let Some(rel) = &local_rel {
                let _ = write!(out, " data-notist-asset=\"{}\"", escape_attribute(rel));
            }
            if !alt.is_empty() && !attrs.has_attr("aria-label") {
                let _ = write!(out, " aria-label=\"{}\"", escape_attribute(alt));
            }
            attrs.write_to(out);
            out.push_str("></video>");
            return;
        }
        if notist_html::is_audio_url(target) {
            let _ = write!(
                out,
                "<audio controls preload=\"metadata\" src=\"{}\" data-notist-src=\"{}\"",
                escape_attribute(&resolved_src),
                escape_attribute(target)
            );
            if let Some(rel) = &local_rel {
                let _ = write!(out, " data-notist-asset=\"{}\"", escape_attribute(rel));
            }
            if !alt.is_empty() && !attrs.has_attr("aria-label") {
                let _ = write!(out, " aria-label=\"{}\"", escape_attribute(alt));
            }
            attrs.write_to(out);
            out.push_str("></audio>");
            return;
        }
        let _ = write!(
            out,
            "<img src=\"{}\" alt=\"{}\" data-notist-src=\"{}\"",
            escape_attribute(&resolved_src),
            escape_attribute(alt),
            escape_attribute(target)
        );
        if let Some(rel) = &local_rel {
            let _ = write!(out, " data-notist-asset=\"{}\"", escape_attribute(rel));
        }
        out.push_str(" loading=\"lazy\" decoding=\"async\"");
        attrs.write_to(out);
        out.push('>');
    }

    fn render_math(
        &mut self,
        expr: &str,
        is_block: bool,
        attrs: &HtmlAttrBuilder,
        out: &mut String,
    ) {
        self.render_math_inner(expr, is_block, attrs, Span::DUMMY, out);
    }

    fn render_block_math(
        &mut self,
        expr: &str,
        attrs: &HtmlAttrBuilder,
        span: Span,
        out: &mut String,
    ) {
        self.render_math_inner(expr, true, attrs, span, out);
    }

    fn highlight_code(&mut self, lang: &str, text: &str) -> Option<String> {
        let cache_key = format!("{lang}\0{text}");
        if let Some(hit) = self.prehighlighted.get(&cache_key) {
            return Some(hit.clone());
        }
        #[cfg(target_arch = "wasm32")]
        if let Some(func) = self.callbacks.highlight_code.as_ref()
            && let Ok(val) = func.call2(
                &JsValue::NULL,
                &JsValue::from_str(lang),
                &JsValue::from_str(text),
            )
            && let Some(highlighted) = val.as_string()
        {
            return Some(highlighted);
        }
        #[cfg(feature = "highlight")]
        {
            notist_html::highlight::highlight_str(lang, text)
        }
        #[cfg(not(feature = "highlight"))]
        {
            let _ = (lang, text);
            None
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn render_node_descriptor(node: RenderNode<'_>) -> (&'static str, &'static str) {
    match node {
        RenderNode::Block(b) => {
            use notist_core::BlockKind;
            let kind = match &b.node().kind {
                BlockKind::Document(_) => "document",
                BlockKind::Fragment(_) => "fragment",
                BlockKind::Paragraph(_) => "paragraph",
                BlockKind::Heading { .. } => "heading",
                BlockKind::Callout { .. } => "callout",
                BlockKind::CodeBlock { .. } => "codeBlock",
                BlockKind::List { .. } => "list",
                BlockKind::ListItem(_) => "listItem",
                BlockKind::Quote(_) => "quote",
                BlockKind::Divider => "divider",
                BlockKind::Table { .. } => "table",
                BlockKind::Math(_) => "math",
                BlockKind::Custom(_) => "custom",
                BlockKind::Div(_) => "div",
                BlockKind::SectionBox(_) => "sectionBox",
                BlockKind::Section { .. } => "section",
            };
            ("block", kind)
        }
        RenderNode::Inline(i) => {
            use notist_core::InlineKind;
            let kind = match &i.node().kind {
                InlineKind::Fragment(_) => "fragment",
                InlineKind::Text(_) => "text",
                InlineKind::Strong(_) => "strong",
                InlineKind::Emph(_) => "emph",
                InlineKind::Strike(_) => "strike",
                InlineKind::Underline(_) => "underline",
                InlineKind::Raw(_) => "raw",
                InlineKind::Math(_) => "math",
                InlineKind::Link { .. } => "link",
                InlineKind::WikiLink { .. } => "wikiLink",
                InlineKind::LinkPath { .. } => "linkPath",
                InlineKind::Image { .. } => "image",
                InlineKind::ImagePath { .. } => "imagePath",
                InlineKind::Custom(_) => "custom",
            };
            ("inline", kind)
        }
    }
}

fn headings_with_lines(block: &Block, source: Option<&str>) -> Vec<HeadingOutput> {
    let line_index = source.map(LineIndex::new);
    collect_document_headings(block)
        .into_iter()
        .map(|h| {
            let line = if !h.span.is_empty()
                && let (Some(src), Some(idx)) = (source, line_index.as_ref())
            {
                Some(idx.position(src, h.span.start as usize).line)
            } else {
                None
            };
            HeadingOutput {
                level: h.level,
                id: h.id,
                text: h.text,
                span: SpanWire::from(h.span),
                line,
            }
        })
        .collect()
}

fn code_blocks_output(block: &Block) -> Vec<CodeBlockOutput> {
    collect_code_blocks(block)
        .into_iter()
        .map(|cb| CodeBlockOutput {
            index: cb.index,
            lang: cb.lang,
            raw_lang: cb.raw_lang,
            text: cb.text,
            span: SpanWire::from(cb.span),
        })
        .collect()
}

// ============================================================================
// Pure Rust entrypoints (shared by wasm-bindgen exports and native tests)
// ============================================================================

pub fn sectionize_core(ir_json: &str) -> Result<String, String> {
    let wire: BlockWire = serde_json::from_str(ir_json).map_err(|e| e.to_string())?;
    let block = Block::from_wire(wire).map_err(|e| e.to_string())?;
    let sectioned = block.sectionize();
    serde_json::to_string(&sectioned.to_wire()).map_err(|e| e.to_string())
}

pub fn collect_headings_core(ir_json: &str, source: Option<&str>) -> Result<String, String> {
    let wire: BlockWire = serde_json::from_str(ir_json).map_err(|e| e.to_string())?;
    let block = Block::from_wire(wire).map_err(|e| e.to_string())?;
    let out = headings_with_lines(&block, source);
    serde_json::to_string(&out).map_err(|e| e.to_string())
}

pub fn collect_visible_anchors_core(
    ir_json: &str,
    source: Option<&str>,
) -> Result<String, String> {
    let wire: BlockWire = serde_json::from_str(ir_json).map_err(|e| e.to_string())?;
    let block = Block::from_wire(wire).map_err(|e| e.to_string())?;
    let anchors = collect_visible_anchors(&block);
    let line_index = source.map(LineIndex::new);
    let headings = anchors
        .headings
        .into_iter()
        .map(|h| {
            let line = if !h.span.is_empty()
                && let (Some(src), Some(idx)) = (source, line_index.as_ref())
            {
                Some(idx.position(src, h.span.start as usize).line)
            } else {
                None
            };
            HeadingOutput {
                level: h.level,
                id: h.id,
                text: h.text,
                span: SpanWire::from(h.span),
                line,
            }
        })
        .collect();
    let explicit_ids = anchors
        .explicit_ids
        .into_iter()
        .map(|(id, span)| ExplicitIdOutput {
            id,
            span: SpanWire::from(span),
        })
        .collect();
    let out = VisibleAnchorsOutput {
        explicit_ids,
        headings,
        all_ids: anchors.all_ids.into_iter().collect(),
    };
    serde_json::to_string(&out).map_err(|e| e.to_string())
}

pub fn collect_code_blocks_core(ir_json: &str) -> Result<String, String> {
    let wire: BlockWire = serde_json::from_str(ir_json).map_err(|e| e.to_string())?;
    let block = Block::from_wire(wire).map_err(|e| e.to_string())?;
    let out = code_blocks_output(&block);
    serde_json::to_string(&out).map_err(|e| e.to_string())
}

fn render_document_impl(
    ir_json: &str,
    options_json: &str,
    callbacks: JsCallbacks,
) -> Result<String, String> {
    let wire: BlockWire = serde_json::from_str(ir_json).map_err(|e| e.to_string())?;
    let options: RenderOptionsInput = if options_json.trim().is_empty() {
        RenderOptionsInput::default()
    } else {
        serde_json::from_str(options_json).map_err(|e| e.to_string())?
    };
    let raw_block = Block::from_wire(wire).map_err(|e| e.to_string())?;
    let block = if options.sectionize {
        raw_block.sectionize()
    } else {
        raw_block
    };
    let headings = headings_with_lines(&block, options.source.as_deref());
    let heading_ids: Vec<String> = headings.iter().map(|h| h.id.clone()).collect();
    let code_blocks = options
        .collect_code_blocks
        .then(|| code_blocks_output(&block));

    let mut hooks = WasmRenderHooks::new(options, heading_ids, callbacks)?;
    hooks.precompute_dynamic_tags(&block);

    let mut html = String::new();
    render_block_to(&block, &mut hooks, &mut html);

    let out = RenderDocumentOutput {
        html,
        headings,
        code_blocks,
    };
    serde_json::to_string(&out).map_err(|e| e.to_string())
}

fn render_block_impl(
    ir_json: &str,
    options_json: &str,
    callbacks: JsCallbacks,
) -> Result<String, String> {
    let wire: BlockWire = serde_json::from_str(ir_json).map_err(|e| e.to_string())?;
    let options: RenderOptionsInput = if options_json.trim().is_empty() {
        RenderOptionsInput::default()
    } else {
        serde_json::from_str(options_json).map_err(|e| e.to_string())?
    };
    let block = Block::from_wire(wire).map_err(|e| e.to_string())?;
    let mut hooks = WasmRenderHooks::new(options, Vec::new(), callbacks)?;
    hooks.precompute_dynamic_tags(&block);
    let mut html = String::new();
    render_block_to(&block, &mut hooks, &mut html);
    Ok(html)
}

fn render_inline_impl(
    ir_json: &str,
    options_json: &str,
    callbacks: JsCallbacks,
) -> Result<String, String> {
    let wire: InlineWire = serde_json::from_str(ir_json).map_err(|e| e.to_string())?;
    let options: RenderOptionsInput = if options_json.trim().is_empty() {
        RenderOptionsInput::default()
    } else {
        serde_json::from_str(options_json).map_err(|e| e.to_string())?
    };
    let inline = Inline::from_wire(wire).map_err(|e| e.to_string())?;
    let mut hooks = WasmRenderHooks::new(options, Vec::new(), callbacks)?;
    let tmp_block = Block::new(
        notist_core::BlockKind::Paragraph(inline.clone()),
        notist_core::Attrs::empty(),
        Span::DUMMY,
    );
    hooks.precompute_dynamic_tags(&tmp_block);
    let mut html = String::new();
    render_inline_to(&inline, &mut hooks, &mut html);
    Ok(html)
}

pub fn render_document_core(ir_json: &str, options_json: &str) -> Result<String, String> {
    render_document_impl(ir_json, options_json, JsCallbacks::default())
}

pub fn render_block_core(ir_json: &str, options_json: &str) -> Result<String, String> {
    render_block_impl(ir_json, options_json, JsCallbacks::default())
}

pub fn render_inline_core(ir_json: &str, options_json: &str) -> Result<String, String> {
    render_inline_impl(ir_json, options_json, JsCallbacks::default())
}

// ============================================================================
// wasm-bindgen exports
// ============================================================================

#[wasm_bindgen]
pub fn sectionize_json(ir_json: &str) -> Result<String, JsValue> {
    sectionize_core(ir_json).map_err(|e| JsValue::from_str(&e))
}

#[wasm_bindgen]
pub fn collect_headings_json(ir_json: &str, source: Option<String>) -> Result<String, JsValue> {
    collect_headings_core(ir_json, source.as_deref()).map_err(|e| JsValue::from_str(&e))
}

#[wasm_bindgen]
pub fn collect_visible_anchors_json(
    ir_json: &str,
    source: Option<String>,
) -> Result<String, JsValue> {
    collect_visible_anchors_core(ir_json, source.as_deref()).map_err(|e| JsValue::from_str(&e))
}

#[wasm_bindgen]
pub fn collect_code_blocks_json(ir_json: &str) -> Result<String, JsValue> {
    collect_code_blocks_core(ir_json).map_err(|e| JsValue::from_str(&e))
}

#[wasm_bindgen]
pub fn render_document_json(
    ir_json: &str,
    options_json: &str,
    callbacks: JsValue,
) -> Result<String, JsValue> {
    let cbs = parse_js_callbacks(&callbacks).map_err(|e| JsValue::from_str(&e))?;
    render_document_impl(ir_json, options_json, cbs).map_err(|e| JsValue::from_str(&e))
}

#[wasm_bindgen]
pub fn render_block_json(
    ir_json: &str,
    options_json: &str,
    callbacks: JsValue,
) -> Result<String, JsValue> {
    let cbs = parse_js_callbacks(&callbacks).map_err(|e| JsValue::from_str(&e))?;
    render_block_impl(ir_json, options_json, cbs).map_err(|e| JsValue::from_str(&e))
}

#[wasm_bindgen]
pub fn render_inline_json(
    ir_json: &str,
    options_json: &str,
    callbacks: JsValue,
) -> Result<String, JsValue> {
    let cbs = parse_js_callbacks(&callbacks).map_err(|e| JsValue::from_str(&e))?;
    render_inline_impl(ir_json, options_json, cbs).map_err(|e| JsValue::from_str(&e))
}

#[wasm_bindgen]
pub fn get_status_css() -> String {
    notist_html::STATUS_CSS.to_owned()
}

#[wasm_bindgen]
pub fn heading_slug(text: &str) -> String {
    notist_core::heading_slug(text)
}

#[wasm_bindgen]
pub fn web_component_tag(module_rel: &str, name: &str) -> String {
    notist_html::web_component_tag(module_rel, name)
}

#[wasm_bindgen]
pub fn package_component_tag(pkg_slug: &str, name: &str) -> String {
    notist_html::package_component_tag(pkg_slug, name)
}

#[wasm_bindgen]
pub fn is_safe_url_str(url: &str) -> bool {
    is_safe_url(url)
}

// ============================================================================
// URL / path normalization helpers (matching LspRenderHooks)
// ============================================================================

fn normalize_rel(path: &str) -> String {
    let owned = path.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for seg in owned.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

fn prefix_workspace_rel(vroot_prefix: Option<&str>, vroot_rel: &str) -> String {
    let clean = normalize_rel(vroot_rel);
    match vroot_prefix {
        Some(prefix) if !prefix.is_empty() => {
            if clean.is_empty() {
                prefix.to_owned()
            } else {
                format!("{prefix}/{clean}")
            }
        }
        _ => clean,
    }
}

fn is_external_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("data:")
        || lower.contains("://")
}

fn resolve_relative_asset(doc_path: &str, rel_target: &str) -> String {
    let clean_target = rel_target.split(['?', '#']).next().unwrap_or(rel_target);
    if let Some(stripped) = clean_target.strip_prefix('/') {
        return normalize_rel(stripped);
    }
    let norm_doc = normalize_rel(doc_path);
    let base_dir = norm_doc.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    if base_dir.is_empty() {
        normalize_rel(clean_target)
    } else {
        normalize_rel(&format!("{base_dir}/{clean_target}"))
    }
}

fn percent_encode_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for byte in seg.as_bytes() {
        let safe = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
        if safe {
            out.push(*byte as char);
        } else {
            let _ = write!(out, "%{:02X}", byte);
        }
    }
    out
}

fn encode_url_path(rel: &str) -> String {
    rel.split('/')
        .map(percent_encode_segment)
        .collect::<Vec<_>>()
        .join("/")
}

fn join_asset_base_url(base: &str, rel_path: &str) -> String {
    let encoded = encode_url_path(rel_path);
    let trimmed = base.trim_end_matches('/');
    format!("{trimmed}/{encoded}")
}

fn validate_asset_base_url_opt(base: Option<String>) -> Result<Option<String>, String> {
    match base {
        None => Ok(None),
        Some(raw) => {
            if is_safe_asset_base_url(&raw) {
                Ok(Some(raw))
            } else {
                Err(format!(
                    "unsafe or unsupported assetBaseUrl `{raw}` (allowed schemes: http, https, celestite-file, celestite, vscode-webview-resource, vscode-resource, tauri, asset, notist-asset, or root-relative `/...`)"
                ))
            }
        }
    }
}

fn is_safe_asset_base_url(base: &str) -> bool {
    if base.is_empty()
        || base.chars().any(|c| c.is_control() || c.is_whitespace())
        || base.contains(['?', '#'])
    {
        return false;
    }
    if let Some(rest) = base.strip_prefix('/') {
        if rest.starts_with('/') {
            return false;
        }
        return !rest.split('/').any(|seg| seg == ".." || seg.contains(':'));
    }
    let Some((scheme, rest)) = base.split_once("://") else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    matches!(
        scheme.to_ascii_lowercase().as_str(),
        "http"
            | "https"
            | "celestite-file"
            | "celestite"
            | "vscode-webview-resource"
            | "vscode-resource"
            | "tauri"
            | "asset"
            | "notist-asset"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_preview_document_with_source_map_and_layout() {
        let source = "# Hello\n\nSee [[guide#intro|Guide]] and ![pic](./a.png).\n";
        let project = notist_core::check_project(&[("docs/page.md", source)]).expect("checks");
        let block = project.eval_document("docs/page.md").expect("evals");
        let ir_json = serde_json::to_string(&block.to_wire()).unwrap();
        let options_json = serde_json::json!({
            "preset": "preview",
            "docPath": "docs/page.md",
            "assetBaseUrl": "celestite-file:///ws",
            "source": source,
            "sourceMap": true,
            "collectCodeBlocks": true,
            "manifest": {
                "wikilinkHrefs": {
                    "guide#intro": "../guide.md#intro"
                }
            }
        })
        .to_string();
        let rendered_json = render_document_core(&ir_json, &options_json).expect("renders");
        let parsed: serde_json::Value = serde_json::from_str(&rendered_json).unwrap();
        let html = parsed["html"].as_str().unwrap();
        assert!(html.contains("<section id=\"hello\""), "{html}");
        assert!(html.contains("data-notist-line=\"0\""), "{html}");
        assert!(
            html.contains("href=\"../guide.md#intro\" data-notist-href=\"../guide.md#intro\""),
            "{html}"
        );
        assert!(
            html.contains("src=\"celestite-file:///ws/docs/a.png\""),
            "{html}"
        );
        assert_eq!(parsed["headings"][0]["id"], "hello");
        assert_eq!(parsed["headings"][0]["line"], 0);
    }

    #[test]
    fn asset_base_url_allowlist_rejects_unsafe_and_unknown_schemes() {
        assert!(is_safe_asset_base_url("https://webview.local/root"));
        assert!(is_safe_asset_base_url("http://127.0.0.1:8080/preview"));
        assert!(is_safe_asset_base_url("celestite-file://workspace/"));
        assert!(is_safe_asset_base_url("vscode-webview-resource://authority/root"));
        assert!(is_safe_asset_base_url("/preview"));
        assert!(!is_safe_asset_base_url("javascript:alert(1)"));
        assert!(!is_safe_asset_base_url("javascript://evil/"));
        assert!(!is_safe_asset_base_url("data:text/html,hi"));
        assert!(!is_safe_asset_base_url("vbscript://foo"));
        assert!(!is_safe_asset_base_url("file:///etc/passwd"));
        assert!(!is_safe_asset_base_url("custom-unknown://foo/bar"));
        assert!(!is_safe_asset_base_url("//evil.example/root"));
    }

    #[test]
    fn standard_preset_matches_native_notist_html_byte_for_byte() {
        let source = "\
# Title

Paragraph with **bold**, *emph*, `code`, [link](https://example.com), and ![pic](./a.png).

## Title

> Quote

| A | B | C |
| :--- | :---: | ---: |
| 1 | 2 | 3 |

```plaintext
line <1>
```

$$
x^2 + y^2 = z^2
$$
";
        let project = notist_core::check_project(&[("doc.md", source)]).expect("checks");
        let block = project.eval_document("doc.md").expect("evals");

        let native_html = notist_html::render_document(&block);
        let ir_json = serde_json::to_string(&block.to_wire()).unwrap();
        let wasm_out: serde_json::Value = serde_json::from_str(
            &render_document_core(&ir_json, r#"{"preset":"standard"}"#).expect("wasm renders"),
        )
        .unwrap();
        assert_eq!(wasm_out["html"].as_str().unwrap(), native_html);
    }
}
