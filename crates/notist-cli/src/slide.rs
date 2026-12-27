use anyhow::{Result, anyhow, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use notist::{
    BlockKind, FsResources, InputError, InputRead, ResourcePath, ResourceRoot, Resources,
    RootedDir,
    resources::{ResolvedPath, ResourceEntry, ResourceError, ResourceKind, ResourceReader},
};
use notist_core::{Data, FileTree, ResolveError, StructFields};
use notist_html::{self as html, RenderHooks};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};
use tiny_http::{Header, Response, Server};

use super::bundler::{FileStamp, ModuleBundler, ModuleEntry};

#[derive(clap::Subcommand)]
pub enum Command {
    /// Serve a saved document on loopback (port 0 selects a free port)
    Dev {
        file: PathBuf,
        #[arg(default_value_t = 8765)]
        port: u16,
    },
    /// Write a single offline HTML file
    Build {
        file: PathBuf,
        #[arg(default_value = "dist/slides.html")]
        output: PathBuf,
        /// Embed raw entry Notist source in the offline HTML for the source viewer (exposes original manuscript, %% comments, annotations, and @Note blocks; never embeds filesystem paths)
        #[arg(long)]
        embed_source: bool,
    },
}

pub fn run(command: Command, config: Option<&Path>) -> Result<()> {
    match command {
        Command::Build {
            file,
            output,
            embed_source,
        } => {
            ensure!(
                output.extension().is_some_and(|e| e == "html")
                    && !output.is_symlink()
                    && file.canonicalize()?.extension().is_none_or(|e| e != "html"),
                "expected separate .html output"
            );
            let (result, _) = build_deck(
                &file,
                config,
                None,
                None,
                BuildMode::Offline { embed_source },
            );
            let deck = result?;
            ensure!(!deck.empty, "empty document");
            let html = render_html(&deck, false)?;
            super::write_file_atomic(&output, html.as_bytes()).map_err(anyhow::Error::msg)?;
            println!("{}", output.display());
        }
        Command::Dev { file, port } => {
            run_dev(file, config.map(Path::to_path_buf), port)?;
        }
    }
    Ok(())
}

// ============================================================================
// Structured Deck & Caching
// ============================================================================

#[derive(Default)]
struct ResourceCache {
    entries: BTreeMap<PathBuf, (FileStamp, String)>,
}

impl ResourceCache {
    fn get_or_encode(
        &mut self,
        fs_path: Option<&Path>,
        rel: &str,
        read: impl FnOnce() -> Result<Vec<u8>>,
    ) -> Result<String> {
        if let Some(path) = fs_path {
            let stamp = FileStamp::of(path);
            if stamp.exists
                && let Some((cached_stamp, url)) = self.entries.get(path)
                && *cached_stamp == stamp
            {
                return Ok(url.clone());
            }
            let url = Renderer::asset(rel, read()?);
            if stamp.exists {
                self.entries.insert(path.to_path_buf(), (stamp, url.clone()));
            }
            return Ok(url);
        }
        Ok(Renderer::asset(rel, read()?))
    }
}

#[derive(Clone)]
struct DeckModule {
    tag: String,
    hash: String,
    code: String,
}

#[derive(Clone)]
struct DeckTransition {
    hash: String,
    code: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct SourceBlock {
    start_line: usize,
    end_line: usize,
    raw: String,
    lines_html: Vec<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SlideData {
    index: usize,
    hash: String,
    transition: String,
    duration: i64,
    name: String,
    layout: usize,
    content_html: String,
    notes_html: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<SourceBlock>,
}

#[derive(Clone)]
struct Deck {
    debug: Option<Arc<DebugDocument>>,
    source: Option<Arc<str>>,
    include_source: bool,
    source_header: Option<SourceBlock>,
    revision: String,
    empty: bool,
    title: String,
    styles_hash: String,
    styles: String,
    modules: Vec<DeckModule>,
    transitions: Vec<DeckTransition>,
    slides: Vec<SlideData>,
    build_ms: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ModulePayload {
    tag: String,
    hash: String,
    module: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TransitionPayload {
    hash: String,
    module: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DeckPayload {
    revision: String,
    empty: bool,
    title: String,
    styles_hash: String,
    styles: String,
    modules: Vec<ModulePayload>,
    transitions: Vec<TransitionPayload>,
    slides: Vec<SlideData>,
    build_ms: u64,
    source_available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_header: Option<SourceBlock>,
}

impl Deck {
    fn payload(&self, dev: bool) -> DeckPayload {
        let module_url = |hash: &str, code: &str| {
            if dev {
                format!("/_notist/module/{hash}.js")
            } else {
                data_url("text/javascript", code.as_bytes())
            }
        };
        let modules = self
            .modules
            .iter()
            .map(|m| ModulePayload {
                tag: m.tag.clone(),
                hash: m.hash.clone(),
                module: module_url(&m.hash, &m.code),
            })
            .collect();
        let transitions = self
            .transitions
            .iter()
            .map(|t| TransitionPayload {
                hash: t.hash.clone(),
                module: module_url(&t.hash, &t.code),
            })
            .collect();
        DeckPayload {
            revision: self.revision.clone(),
            empty: self.empty,
            title: self.title.clone(),
            styles_hash: self.styles_hash.clone(),
            styles: self.styles.clone(),
            modules,
            transitions,
            slides: self.slides.clone(),
            build_ms: self.build_ms,
            source_available: self.include_source,
            source_header: if self.include_source {
                self.source_header.clone()
            } else {
                None
            },
        }
    }
}

// ============================================================================
// Observed File Tracking (Workspace + Packages)
// ============================================================================

type ObservedSet = Arc<Mutex<BTreeSet<PathBuf>>>;

fn record_path(observed: &ObservedSet, path: &Path) {
    observed
        .lock()
        .unwrap()
        .insert(notist::resources::normalize(path));
}

struct ObservedResources {
    base: FsResources,
    observed: ObservedSet,
}

impl ObservedResources {
    fn new(root: &Path, observed: ObservedSet) -> Self {
        Self {
            base: FsResources::new(root),
            observed,
        }
    }

    fn inspect(&self, path: &Path) -> ResolvedPath {
        let resolved = self.base.resolve_path(path);
        record_path(&self.observed, resolved.as_path());
        resolved
    }
}

impl Resources for ObservedResources {
    fn root(&self) -> &Path {
        self.base.root()
    }
    fn read(&self, path: &Path) -> Result<Vec<u8>, ResourceError> {
        self.base.read_resolved(&self.inspect(path))
    }
    fn kind(&self, path: &Path) -> Result<Option<ResourceKind>, ResourceError> {
        self.base.kind_resolved(&self.inspect(path))
    }
    fn entries(&self, path: &Path) -> Result<Vec<PathBuf>, ResourceError> {
        self.base.entries_resolved(&self.inspect(path))
    }
    fn entries_with_kind(&self, path: &Path) -> Result<Vec<ResourceEntry>, ResourceError> {
        self.base.entries_with_kind_resolved(&self.inspect(path))
    }
    fn capture_file(&self, path: &Path) -> Result<Vec<u8>, ResourceError> {
        self.base.capture_file_resolved(&self.inspect(path))
    }
    fn read_root(&self, root: &Path) -> Result<Arc<dyn ResourceReader>, InputError> {
        let resolved = self.base.resolve_path(root);
        Ok(Arc::new(ObservedReader {
            root: resolved.as_path().to_path_buf(),
            base: self.base.read_root_resolved(&resolved)?,
            observed: self.observed.clone(),
        }))
    }
    fn observe_external(&self, path: &Path) {
        record_path(&self.observed, path);
    }
}

struct ObservedReader {
    root: PathBuf,
    base: Arc<dyn ResourceReader>,
    observed: ObservedSet,
}

impl ResourceReader for ObservedReader {
    fn read_bounded(&self, path: &Path, limit: usize) -> InputRead {
        record_path(&self.observed, &self.root.join(path));
        self.base.read_bounded(path, limit)
    }
}

struct ObservedFileTree {
    inner: Arc<dyn FileTree>,
    fs_root: PathBuf,
    observed: ObservedSet,
}

impl fmt::Debug for ObservedFileTree {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt(f)
    }
}

impl FileTree for ObservedFileTree {
    fn read(&self, rel_path: &str) -> Result<Arc<[u8]>, ResolveError> {
        if !rel_path.is_empty() {
            record_path(&self.observed, &self.fs_root.join(rel_path));
        }
        self.inner.read(rel_path)
    }
    fn exists(&self, rel_path: &str) -> bool {
        if !rel_path.is_empty() {
            record_path(&self.observed, &self.fs_root.join(rel_path));
        }
        self.inner.exists(rel_path)
    }
    fn dir_exists(&self, rel_dir: &str) -> bool {
        self.inner.dir_exists(rel_dir)
    }
    fn tree_identity(&self) -> Option<String> {
        self.inner.tree_identity()
    }
    fn list_files(&self) -> Vec<String> {
        self.inner.list_files()
    }
}

// ============================================================================
// Renderer & Deck Construction
// ============================================================================

struct Renderer<'a> {
    source: Option<(&'a str, notist::LineIndex)>,
    emit_span_attrs: bool,
    annotations: notist_html::Annotations,
    packages: Option<&'a notist::packages::ResolvedPackageEnv>,
    vroot: PathBuf,
    root: RootedDir,
    doc_dir: PathBuf,
    tags: BTreeMap<(String, String), String>,
    paths: BTreeMap<ResourcePath, String>,
    observed: ObservedSet,
    resources: Option<&'a mut ResourceCache>,
    error: Option<String>,
}

fn data_url(mime: &str, bytes: &[u8]) -> String {
    format!("data:{mime};base64,{}", STANDARD.encode(bytes))
}

impl Renderer<'_> {
    fn asset(rel: &str, bytes: Vec<u8>) -> String {
        if let Some(mime) = html::video_mime_type(rel).or_else(|| html::audio_mime_type(rel)) {
            return data_url(mime, &bytes);
        }
        let ext = rel.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        let mime = match ext.as_str() {
            "jpg" | "jpeg" => "image/jpeg",
            "png" => "image/png",
            "svg" => "image/svg+xml",
            "webp" => "image/webp",
            "gif" => "image/gif",
            "pdf" => "application/pdf",
            "json" => "application/json",
            _ => "application/octet-stream",
        };
        data_url(mime, &bytes)
    }

    fn resource(&mut self, p: &ResourcePath) -> Result<String> {
        match p.root() {
            ResourceRoot::Workspace => {
                let fs_path = notist::resources::normalize(&self.vroot.join(p.rel()));
                record_path(&self.observed, &fs_path);
                let root = &self.root;
                let rel = p.rel();
                if let Some(cache) = self.resources.as_deref_mut() {
                    cache.get_or_encode(Some(&fs_path), rel, || {
                        Ok(root.read_bounded(rel, notist::MAX_READ_BYTES)?)
                    })
                } else {
                    Ok(Self::asset(
                        rel,
                        root.read_bounded(rel, notist::MAX_READ_BYTES)?,
                    ))
                }
            }
            ResourceRoot::Package(id) => {
                let fs_path = self
                    .packages
                    .and_then(|env| env.package_fs_path(id, p.rel()))
                    .map(|path| notist::resources::normalize(&path));
                if let Some(path) = &fs_path {
                    record_path(&self.observed, path);
                }
                let packages = self.packages;
                let rel = p.rel();
                let read = || {
                    packages
                        .and_then(|env| env.read_package_resource(id, rel))
                        .ok_or_else(|| anyhow!("missing package resource {p}"))
                        .map(|bytes| bytes.to_vec())
                };
                if let Some(cache) = self.resources.as_deref_mut() {
                    cache.get_or_encode(fs_path.as_deref(), rel, read)
                } else {
                    Ok(Self::asset(rel, read()?))
                }
            }
        }
    }

    fn stylesheet(
        &mut self,
        descriptor: Option<&Data>,
        prefix: &str,
        selector: &str,
    ) -> Result<String> {
        let Some(style) = descriptor else {
            return Ok(String::new());
        };
        let css = string(Some(style), "css").ok_or_else(|| anyhow!("expected {prefix}.css"))?;
        let mut rules = String::new();
        if let Some(Data::List(assets)) = field(Some(style), "assets") {
            for (index, asset) in assets.iter().enumerate() {
                let Data::Path(path) = asset else {
                    bail!("expected Path in {prefix}.assets")
                };
                rules.push_str(&format!(
                    "--{prefix}-{index}: url('{}');",
                    self.resource(path)?
                ));
            }
        }
        Ok(format!(
            "@scope ({selector}) {{ :scope {{ {rules} }} {css} }}"
        ))
    }

    fn image(&mut self, target: &str) -> Result<String> {
        let clean_target = target.split(['?', '#']).next().unwrap_or(target);
        let path = self.doc_dir.join(clean_target);
        let rel = notist::resources::normalize(&path);
        let rel_str = rel.to_str().ok_or_else(|| anyhow!("invalid image path"))?;
        let fs_path = notist::resources::normalize(&self.vroot.join(rel_str));
        record_path(&self.observed, &fs_path);
        let root = &self.root;
        if let Some(cache) = self.resources.as_deref_mut() {
            cache.get_or_encode(Some(&fs_path), rel_str, || {
                Ok(root.read_bounded(rel_str, notist::MAX_READ_BYTES)?)
            })
        } else {
            Ok(Self::asset(
                rel_str,
                root.read_bounded(rel_str, notist::MAX_READ_BYTES)?,
            ))
        }
    }
}

impl RenderHooks for Renderer<'_> {
    fn write_block_span_attrs(&self, span: notist::Span, out: &mut String) {
        if !self.emit_span_attrs {
            return;
        }
        let Some((text, index)) = &self.source else {
            return;
        };
        let start = span.start as usize;
        let end = span.end as usize;
        if span.is_empty() || text.get(start..end).is_none() {
            return;
        }
        let first = index.position(text, start).line;
        let last = index.position(text, end - 1).line;
        out.push_str(&format!(
            r#" data-notist-line="{first}" data-notist-line-end="{last}""#
        ));
    }

    fn annotations(&self) -> Option<&notist_html::Annotations> {
        Some(&self.annotations)
    }
    fn web_component_tag(&self, c: &notist::CustomNode) -> Option<&str> {
        self.tags
            .get(&(c.module.to_string(), c.name.to_string()))
            .map(String::as_str)
    }
    fn resolve_path(&mut self, p: &ResourcePath) -> Option<String> {
        self.paths.get(p).cloned()
    }
    fn is_safe_resolved_url(&self, url: &str) -> bool {
        self.paths.values().any(|v| v == url)
    }
    fn render_image(
        &mut self,
        target: &str,
        alt: &str,
        attrs: &notist_html::HtmlAttrBuilder,
        out: &mut String,
    ) {
        match self.image(target) {
            Ok(src) => {
                if html::is_video_url(target) {
                    html::write_video_tag(&src, alt, attrs, out);
                } else if html::is_audio_url(target) {
                    html::write_audio_tag(&src, alt, attrs, out);
                } else {
                    out.push_str(&format!(
                        "<img src=\"{src}\" alt=\"{}\"",
                        html::escape_attribute(alt)
                    ));
                    attrs.write_to(out);
                    out.push('>');
                }
            }
            Err(e) => self.error = Some(format!("{target}: {e}")),
        }
    }
}

fn annotation<'a>(
    attrs: &'a notist_core::Attrs,
    module: Option<&str>,
    name: &str,
) -> Option<&'a Data> {
    let expected = notist_core::TypeId::new(module?, name);
    attrs
        .items()
        .iter()
        .rev()
        .find(|item| matches!(item, Data::Struct(id, _) if id == &expected))
}

fn field<'a>(value: Option<&'a Data>, name: &str) -> Option<&'a Data> {
    let Data::Struct(_, StructFields::Named(fields)) = value? else {
        return None;
    };
    fields
        .iter()
        .find(|(key, _)| key.as_ref() == name)
        .map(|(_, v)| v)
}

fn string<'a>(value: Option<&'a Data>, key: &str) -> Option<&'a str> {
    match field(value, key)? {
        Data::String(s) => Some(s),
        _ => None,
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn extract_deck_title(entry: &Path, slides: &[SlideData]) -> String {
    if let Some(first) = slides.first()
        && !first.name.trim().is_empty()
    {
        return first.name.trim().to_owned();
    }
    entry
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Notist Slides")
        .to_owned()
}

fn source_language_for(entry: &Path) -> &'static str {
    let ext = entry
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "not" | "notc" | "notist" => "notist",
        "typ" | "typst" => "typst",
        _ => "notist-markdown",
    }
}

fn line_start_offset(src: &str, offset: usize) -> usize {
    let bytes = src.as_bytes();
    let mut i = offset.min(bytes.len());
    while i > 0 && bytes[i - 1] != b'\n' {
        i -= 1;
    }
    i
}

fn line_end_after_eol(src: &str, offset: usize) -> usize {
    let bytes = src.as_bytes();
    let mut i = offset.min(bytes.len());
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

fn tag_name(open_tag: &str) -> &str {
    let inner = open_tag
        .strip_prefix('<')
        .unwrap_or(open_tag)
        .trim_start();
    inner
        .split(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
        .next()
        .unwrap_or("span")
}

/// Split highlighted HTML (containing only inline `<span>` tags and escaped text)
/// into per-line HTML fragments with balanced tags on every line.
fn split_highlighted_lines(highlighted: &str) -> Vec<String> {
    let bytes = highlighted.as_bytes();
    let mut open_tags: Vec<&str> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut i = 0;

    while i < bytes.len() {
        match bytes[i] {
            b'<' => {
                if let Some(rel_gt) = bytes[i..].iter().position(|&b| b == b'>') {
                    let end = i + rel_gt + 1;
                    let tag = &highlighted[i..end];
                    if tag.starts_with("</") {
                        open_tags.pop();
                    } else if !tag.ends_with("/>") {
                        open_tags.push(tag);
                    }
                    cur.push_str(tag);
                    i = end;
                } else {
                    cur.push_str(&highlighted[i..]);
                    i = bytes.len();
                }
            }
            b'\n' => {
                for tag in open_tags.iter().rev() {
                    cur.push_str("</");
                    cur.push_str(tag_name(tag));
                    cur.push('>');
                }
                lines.push(std::mem::take(&mut cur));
                for tag in &open_tags {
                    cur.push_str(tag);
                }
                i += 1;
            }
            _ => {
                let start = i;
                while i < bytes.len() && bytes[i] != b'<' && bytes[i] != b'\n' {
                    i += 1;
                }
                cur.push_str(&highlighted[start..i]);
            }
        }
    }
    for tag in open_tags.iter().rev() {
        cur.push_str("</");
        cur.push_str(tag_name(tag));
        cur.push('>');
    }
    lines.push(cur);
    lines
}

fn build_source_block(
    src: &str,
    line_index: &notist::LineIndex,
    start: usize,
    end: usize,
    lang: &str,
) -> Option<SourceBlock> {
    let start = start.min(src.len());
    let end = end.min(src.len()).max(start);
    let slice = src.get(start..end)?;
    if slice.is_empty() {
        return None;
    }

    let mut raw_lines: Vec<(usize, &str)> = Vec::new();
    let mut offset = 0usize;
    for part in slice.split('\n') {
        let line_text = part.strip_suffix('\r').unwrap_or(part);
        raw_lines.push((start + offset, line_text));
        offset += part.len() + 1;
    }

    let first_non_blank = raw_lines.iter().position(|(_, l)| !l.trim().is_empty())?;
    let last_non_blank = raw_lines
        .iter()
        .rposition(|(_, l)| !l.trim().is_empty())
        .unwrap_or(first_non_blank);
    let kept = &raw_lines[first_non_blank..=last_non_blank];

    let start_line = line_index.position(src, kept[0].0).line as usize + 1;
    let end_line = start_line + kept.len() - 1;
    let raw = kept
        .iter()
        .map(|(_, l)| *l)
        .collect::<Vec<_>>()
        .join("\n");

    let highlighted = html::highlight::highlight_str(lang, &raw)
        .unwrap_or_else(|| html::escape_text(&raw));
    let mut lines_html = split_highlighted_lines(&highlighted);
    if lines_html.len() != kept.len() {
        lines_html = kept.iter().map(|(_, l)| html::escape_text(l)).collect();
    }

    Some(SourceBlock {
        start_line,
        end_line,
        raw,
        lines_html,
    })
}

fn block_piece_first_offset(piece: &notist_core::BlockPiece) -> usize {
    let (attrs, span, first_item_attrs) = match piece {
        notist_core::BlockPiece::List {
            items, attrs, span, ..
        } => (
            attrs.as_slice(),
            *span,
            items.first().map_or(&[][..], |it| it.attrs.as_slice()),
        ),
        notist_core::BlockPiece::Attr { attrs, span }
        | notist_core::BlockPiece::Paragraph { attrs, span, .. }
        | notist_core::BlockPiece::Heading { attrs, span, .. }
        | notist_core::BlockPiece::CodeBlock { attrs, span, .. }
        | notist_core::BlockPiece::Quote { attrs, span, .. }
        | notist_core::BlockPiece::Divider { attrs, span }
        | notist_core::BlockPiece::Table { attrs, span, .. }
        | notist_core::BlockPiece::Math { attrs, span, .. }
        | notist_core::BlockPiece::Expr { attrs, span, .. } => (attrs.as_slice(), *span, &[][..]),
    };
    attrs
        .iter()
        .chain(first_item_attrs.iter())
        .fold(span.start, |acc, attr| acc.min(attr.span.start)) as usize
}

fn rendered_pages(items: &[notist::Block]) -> impl Iterator<Item = &[notist::Block]> {
    items
        .split(|item| matches!(item.node().kind, BlockKind::Divider))
        .filter(|page| !page.is_empty())
}

struct DebugDocument {
    module: notist_core::Module,
    program: notist_core::CheckedProgram,
    doc: notist::Block,
    // Multiple rendered pages may come from one expression.
    segments: Vec<std::ops::Range<usize>>,
    line_byte_ranges: Vec<[usize; 2]>,
    source_byte_len: usize,
}

fn compute_line_byte_ranges(src: &str) -> Vec<[usize; 2]> {
    let mut ranges = Vec::new();
    let mut offset = 0usize;
    for part in src.split('\n') {
        let line_len = part.strip_suffix('\r').map_or(part.len(), str::len);
        ranges.push([offset, offset + line_len]);
        offset += part.len() + 1;
    }
    ranges
}

impl DebugDocument {
    fn symbols(&self) -> BTreeMap<String, String> {
        self.program
            .function_symbols()
            .into_iter()
            .enumerate()
            .map(|(idx, sym)| (idx.to_string(), sym))
            .collect()
    }

    fn trees(&self, index: usize) -> Result<serde_json::Value> {
        use notist_core::Decl;
        let (attrs, pieces) =
            document_parts(&self.module).ok_or_else(|| anyhow!("无法定位文档入口"))?;
        let segment = self
            .segments
            .get(index)
            .ok_or_else(|| anyhow!("无法定位源码段"))?;
        let blocks = &pieces[segment.clone()];
        let (lowered_attrs, lowered) = self
            .program
            .document_parts(segment.clone())
            .ok_or_else(|| anyhow!("无法定位求值前的文档块"))?;
        let declarations: Vec<_> = self
            .module
            .declarations
            .iter()
            .filter(|d| !matches!(d, Decl::Function(f) if f.name == notist_core::DOC_ENTRY))
            .collect();
        let body = self.doc.doc_body();
        let page = rendered_pages(
            body.ungrouped_children()
                .unwrap_or(std::slice::from_ref(body)),
        )
        .nth(index)
        .ok_or_else(|| anyhow!("无法定位求值后的页面"))?;
        let shared: Vec<_> = self
            .segments
            .iter()
            .enumerate()
            .filter_map(|(i, s)| (s == segment).then_some(i + 1))
            .collect();
        Ok(serde_json::json!({
            "shared": shared,
            "ast": {"blocks": blocks, "attrs": attrs, "declarations": declarations},
            "lowered": {"blocks": lowered, "attrs": lowered_attrs},
            "evaluated": {"blocks": page, "attrs": self.doc.doc_attrs()},
        }))
    }
}

struct AstDivider {
    index: usize,
    span: notist::Span,
    cut_start: usize,
    cut_end: usize,
}

struct EntrySources {
    header: Option<SourceBlock>,
    pages: Vec<Option<SourceBlock>>,
    segments: Vec<std::ops::Range<usize>>,
}

fn document_parts(
    module: &notist_core::Module,
) -> Option<(&[notist_core::AttrExpr], &[notist_core::BlockPiece])> {
    module.declarations.iter().find_map(|decl| {
        if let notist_core::Decl::Function(func) = decl
            && func.name == notist_core::DOC_ENTRY
            && let Some(body) = &func.body
            && let notist_core::ExprKind::Document { attrs, body } = &body.kind
            && let notist_core::ExprKind::BlockLiteral(pieces) = &body.kind
        {
            Some((attrs.as_slice(), pieces.as_slice()))
        } else {
            None
        }
    })
}

fn extract_entry_sources(
    entry: &Path,
    src: &str,
    items: &[notist::Block],
    module: &notist_core::Module,
) -> EntrySources {
    let lang = source_language_for(entry);
    let line_index = notist::LineIndex::new(src);
    let Some((doc_attrs, pieces)) = document_parts(module) else {
        // Non-Markdown entry (e.g. a `.not` module): expose the entry source as a whole.
        let whole = build_source_block(src, &line_index, 0, src.len(), lang);
        let page_count = rendered_pages(items).count();
        return EntrySources {
            header: None,
            pages: vec![whole; page_count],
            segments: vec![],
        };
    };

    let first_body_start = pieces
        .first()
        .map(block_piece_first_offset)
        .unwrap_or(src.len());
    let first_body_line_start = line_start_offset(src, first_body_start);

    let mut preamble_end = 0usize;
    for decl in &module.declarations {
        if let notist_core::Decl::Import(imp) = decl
            && (imp.span.start as usize) < first_body_start
        {
            let end = line_end_after_eol(src, imp.span.end.saturating_sub(1) as usize);
            preamble_end = preamble_end.max(end);
        }
    }
    for attr in doc_attrs {
        if (attr.span.start as usize) < first_body_start {
            let end = line_end_after_eol(src, attr.span.end.saturating_sub(1) as usize);
            preamble_end = preamble_end.max(end);
        }
    }
    preamble_end = preamble_end.min(first_body_line_start);

    let source_header = if preamble_end > 0 {
        build_source_block(src, &line_index, 0, preamble_end, lang)
    } else {
        None
    };

    let mut ast_divs = Vec::new();
    for (index, piece) in pieces.iter().enumerate() {
        if let notist_core::BlockPiece::Divider { attrs, span } = piece {
            let raw_start = attrs
                .first()
                .map_or(span.start, |attr| attr.span.start.min(span.start))
                as usize;
            let cut_start = line_start_offset(src, raw_start);
            let cut_end = line_end_after_eol(src, span.start as usize);
            ast_divs.push(AstDivider {
                index,
                span: *span,
                cut_start,
                cut_end,
            });
        }
    }

    let mut raw_segments = Vec::with_capacity(ast_divs.len() + 1);
    let mut seg_start = preamble_end;
    let mut piece_start = 0;
    for div in &ast_divs {
        let seg_end = div.cut_start.max(seg_start);
        raw_segments.push((seg_start, seg_end, piece_start..div.index));
        piece_start = div.index + 1;
        seg_start = div.cut_end.max(seg_end);
    }
    raw_segments.push((seg_start, src.len(), piece_start..pieces.len()));

    let mut slide_sources = Vec::new();
    let mut segments = Vec::new();
    let mut seg_idx = 0usize;
    // A generated Divider ends the rendered page but only an entry-level
    // Divider advances the source segment. Nested dividers never reach here.
    let mut at_page_start = true;
    for item in items {
        if matches!(item.node().kind, BlockKind::Divider) {
            at_page_start = true;
            if let Some(rel) = ast_divs[seg_idx..]
                .iter()
                .position(|div| item.node().span == div.span)
            {
                seg_idx += rel + 1;
            }
        } else if at_page_start {
            let (s, e, range) = &raw_segments[seg_idx];
            segments.push(range.clone());
            slide_sources.push(build_source_block(src, &line_index, *s, *e, lang));
            at_page_start = false;
        }
    }
    EntrySources {
        header: source_header,
        pages: slide_sources,
        segments,
    }
}

enum BuildMode {
    Dev { sync_source: bool },
    Offline { embed_source: bool },
}

fn build_deck(
    entry: &Path,
    config: Option<&Path>,
    bundler: Option<&mut ModuleBundler>,
    resource_cache: Option<&mut ResourceCache>,
    mode: BuildMode,
) -> (Result<Deck>, BTreeSet<PathBuf>) {
    let started = Instant::now();
    let observed: ObservedSet = Arc::default();
    if let Ok(abs) = entry.canonicalize() {
        record_path(&observed, &abs);
    } else if entry.is_absolute() {
        record_path(&observed, entry);
    } else if let Ok(cwd) = std::env::current_dir() {
        record_path(&observed, &cwd.join(entry));
    }
    if let Some(cfg) = config {
        if let Ok(abs) = cfg.canonicalize() {
            record_path(&observed, &abs);
        } else {
            record_path(&observed, cfg);
        }
    }
    if let Some(map) = std::env::var_os("NOTIST_IMPORT_MAP") {
        let path = PathBuf::from(map);
        record_path(&observed, &path.canonicalize().unwrap_or(path));
    }

    let result = build_deck_inner(
        entry,
        config,
        observed.clone(),
        bundler,
        resource_cache,
        mode,
        started,
    );
    let paths = observed.lock().unwrap().clone();
    (result, paths)
}

fn build_deck_inner(
    entry: &Path,
    config: Option<&Path>,
    observed: ObservedSet,
    mut bundler: Option<&mut ModuleBundler>,
    resource_cache: Option<&mut ResourceCache>,
    mode: BuildMode,
    started: Instant,
) -> Result<Deck> {
    let entry = entry
        .canonicalize()
        .map_err(|e| anyhow!("{}: {e}", entry.display()))?;
    record_path(&observed, &entry);

    let project = notist::ProjectContext::resolve_for_path(
        &entry,
        config,
        notist::packages::ResolveMode::Offline,
    )
    .map_err(anyhow::Error::msg)?;

    if let Some(manifest) = &project.manifest_path {
        record_path(&observed, manifest);
    }
    for path in project.local_replacement_seeds() {
        record_path(&observed, &path);
    }

    let mut packages = project.packages.as_deref().cloned();
    if let Some(env) = &mut packages {
        record_path(&observed, &env.root_manifest);
        record_path(&observed, &env.lock_path);
        if let Some(entry_fs) = &env.root_entry_fs {
            record_path(&observed, entry_fs);
        }
        for manifest in env.package_manifests.values() {
            record_path(&observed, manifest);
        }
        for dep in &env.dep_modules {
            record_path(&observed, &dep.fs_path);
        }
        // Wrap disk-backed package file trees so lazy `read_text(p"./ink.css")`
        // and package asset reads are automatically tracked as watch dependencies.
        let pkg_roots: BTreeMap<_, PathBuf> = env
            .package_manifests
            .iter()
            .filter_map(|(id, manifest)| {
                manifest
                    .parent()
                    .map(|dir| (id.clone(), dir.to_path_buf()))
            })
            .chain(env.package_components.iter().filter_map(|(id, comps)| {
                comps
                    .fs_root
                    .as_ref()
                    .map(|root| (id.clone(), root.clone()))
            }))
            .collect();
        for (pkg_id, tree) in env.import_context.package_trees.iter_mut() {
            if let Some(fs_root) = pkg_roots.get(pkg_id) {
                let wrapped: Arc<dyn FileTree> = Arc::new(ObservedFileTree {
                    inner: tree.clone(),
                    fs_root: fs_root.clone(),
                    observed: observed.clone(),
                });
                *tree = wrapped;
            }
        }
    }

    let obs_resources: Arc<dyn Resources + Send + Sync> =
        Arc::new(ObservedResources::new(&project.logical_root, observed.clone()));
    let mut engine = notist::Engine::with_resources(obs_resources.clone())
        .with_logical_root(&project.logical_root)
        .with_data_host(Arc::new(notist::ResourcesDataHost::new(obs_resources)));
    if let Some(pkg_env) = &packages {
        engine = engine.with_resolved_packages(pkg_env);
    }
    if !project.replacements.is_empty() {
        engine = engine.with_resolved_replacements(project.replacements.clone());
    }

    let compiled = engine.compile_file(&entry).map_err(|err| {
        for d in err.diagnostics() {
            let candidate = project.logical_root.join(d.module());
            if candidate.exists() {
                record_path(&observed, &candidate);
            }
        }
        if err.diagnostics().is_empty() {
            return anyhow!("{err}");
        }
        anyhow!(
            "{}",
            err.diagnostics()
                .iter()
                .map(|d| format!(
                    "{}@{} [{:?}] {}",
                    d.module(),
                    d.span().start,
                    d.phase(),
                    d.message()
                ))
                .collect::<Vec<_>>()
                .join("\n")
        )
    })?;

    for loaded in compiled.files() {
        record_path(&observed, &loaded.path);
    }

    let (sync_source, include_source) = match mode {
        BuildMode::Dev { sync_source } => (sync_source, true),
        BuildMode::Offline { embed_source } => (false, embed_source),
    };
    let entry_name = compiled
        .entry()
        .ok_or_else(|| anyhow!("missing document entry"))?;
    let prepared = compiled
        .prepare(entry_name, notist_core::DOC_ENTRY)
        .map_err(|err| anyhow!("{err:?}"))?;
    let doc: notist::Block = prepared.call(()).map_err(|err| anyhow!("{err:?}"))?;

    if let Some(env) = &mut packages {
        env.bind_vroot(compiled.vroot());
    }

    let entry_source = if sync_source || include_source {
        compiled
            .files()
            .iter()
            .find(|f| f.path == entry)
            .map(|f| f.source.clone())
    } else {
        None
    };
    let source = if sync_source {
        entry_source.clone()
    } else {
        None
    };
    let mut renderer = Renderer {
        source: source
            .as_deref()
            .map(|text| (text, notist::LineIndex::new(text))),
        emit_span_attrs: sync_source,
        annotations: notist_html::Annotations::layout(
            packages.as_ref().and_then(|e| e.dependency_entry("layout")),
        ),
        packages: packages.as_ref(),
        vroot: compiled.vroot().to_owned(),
        root: RootedDir::open(compiled.vroot())?,
        doc_dir: entry
            .parent()
            .unwrap()
            .strip_prefix(compiled.vroot())?
            .to_owned(),
        tags: BTreeMap::new(),
        paths: BTreeMap::new(),
        observed: observed.clone(),
        resources: resource_cache,
        error: None,
    };

    let mut owned_bundler: Option<ModuleBundler> = None;
    let custom_nodes = html::collect_custom_nodes(&doc);
    let mut modules = Vec::new();
    for (module, name) in custom_nodes {
        // Record candidate component entry path even if bundling fails, so fixing a broken JS file recovers cleanly.
        if let Some((_, c)) = packages
            .as_ref()
            .and_then(|p| p.resolve_component(&module, &name))
            && let Some(entry_path) = &c.fs_entry_path
        {
            record_path(&observed, entry_path);
        } else {
            for rel in html::web_component_script_candidates(&module, &name) {
                record_path(&observed, &compiled.vroot().join(&rel));
            }
        }

        let active_bundler = match bundler.as_deref_mut() {
            Some(b) => b,
            None => {
                if owned_bundler.is_none() {
                    owned_bundler = Some(ModuleBundler::new()?);
                }
                owned_bundler.as_mut().unwrap()
            }
        };
        let component = super::components::build_with(
            active_bundler,
            &compiled,
            packages.as_ref(),
            &module,
            &name,
        )?
        .ok_or_else(|| anyhow!("missing component {module}::{name}"))?;

        record_path(&observed, &component.entry);
        for input in &component.inputs {
            record_path(&observed, input);
        }
        renderer.tags.insert((module, name), component.tag.clone());
        modules.push(DeckModule {
            tag: component.tag,
            hash: component.hash,
            code: component.code,
        });
    }

    for p in html::collect_resource_paths(&doc) {
        let url = renderer.resource(&p)?;
        renderer.paths.insert(p, url);
    }
    let slides_entry = packages
        .as_ref()
        .and_then(|env| env.dependency_entry("slides"));
    let empty_match_key = Arc::new(Mutex::new(None::<bool>));
    if let Some(module) = slides_entry.as_deref() {
        let empty = Arc::clone(&empty_match_key);
        renderer.annotations.register(
            notist_core::TypeId::new(module, "Match"),
            move |_, value, attrs| {
                if let Data::Struct(_, StructFields::Tuple(fields)) = value
                    && let [Data::String(key)] = fields.as_ref()
                    && let Some(found) = empty.lock().unwrap().as_mut()
                {
                    *found |= key.trim().is_empty();
                    attrs.data("match", key);
                }
            },
        );
    }
    let presentation = doc
        .doc_attrs()
        .and_then(|a| annotation(a, slides_entry.as_deref(), "Presentation"));
    let mut styles = renderer.stylesheet(
        field(presentation, "theme"),
        "theme",
        "article[data-layout]",
    )?;
    let mut layouts = Vec::new();
    let default_layout = field(presentation, "layout");
    let default_transition = field(presentation, "transition");

    let body = doc.doc_body();
    let items = body
        .ungrouped_children()
        .unwrap_or(std::slice::from_ref(body));
    let mut debug = None;
    let mut source_header = None;
    let mut slide_sources = Vec::new();
    if include_source && let Some(src) = entry_source.as_deref() {
        let module = notist_core::parse_file(entry_name, src).program.root;
        let sources = extract_entry_sources(&entry, src, items, &module);
        source_header = sources.header;
        slide_sources = sources.pages;
        if matches!(mode, BuildMode::Dev { .. }) {
            debug = Some(Arc::new(DebugDocument {
                module,
                program: prepared.into_program(),
                doc: doc.clone(),
                segments: sources.segments,
                line_byte_ranges: compute_line_byte_ranges(src),
                source_byte_len: src.len(),
            }));
        }
    }
    let mut slide_source_iter = slide_sources.drain(..);
    let note_type = slides_entry
        .as_deref()
        .map(|module| notist_core::TypeId::new(module, "Note"));

    struct PendingSlide<'a> {
        index: usize,
        name: String,
        layout: usize,
        content_html: String,
        notes_html: String,
        source: Option<SourceBlock>,
        transition: Option<(String, i64, &'a Data)>,
    }

    let mut pending_slides = Vec::new();
    let mut transition_entries: Vec<ModuleEntry> = Vec::new();

    for page in rendered_pages(items) {
        let first = &page[0];
        let mut visible_items = Vec::with_capacity(page.len());
        let mut note_items = Vec::new();
        for item in page {
            if note_type
                .as_ref()
                .is_some_and(|id| item.node().attrs.has_typed(id))
            {
                note_items.push(item);
            } else {
                visible_items.push(item);
            }
        }
        let scene = annotation(&first.node().attrs, slides_entry.as_deref(), "Scene").or_else(
            || {
                visible_items.first().and_then(|item| {
                    annotation(&item.node().attrs, slides_entry.as_deref(), "Scene")
                })
            },
        );
        let transition_data = field(scene, "transition")
            .filter(|t| !matches!(field(Some(t), "inherit"), Some(Data::Bool(true))))
            .or(default_transition);
        let transition_spec = if let Some(t) = transition_data {
            let Some(Data::Path(module_path)) = field(Some(t), "module") else {
                bail!("Scene.transition.module must be a Path");
            };
            let duration = match field(Some(t), "duration") {
                Some(Data::Int(ms)) => {
                    ensure!(*ms >= 0, "Scene.transition.duration must be non-negative");
                    *ms
                }
                None => 400,
                Some(_) => bail!("Scene.transition.duration must be an Int"),
            };
            let entry = ModuleBundler::resolve_resource(
                &compiled,
                packages.as_ref(),
                module_path,
                format!("transition ({module_path})"),
            )?;
            if let Some(fs_path) = entry.entry_path() {
                record_path(&observed, fs_path);
            }
            let key = entry.key.clone();
            transition_entries.push(entry);
            Some((key, duration, t))
        } else {
            None
        };

        let name = string(scene, "name").unwrap_or("").to_owned();
        let layout = field(scene, "layout")
            .filter(|l| !matches!(field(Some(l), "inherit"), Some(Data::Bool(true))))
            .or(default_layout);
        // Share rules and embedded assets between pages and their thumbnails.
        let layout_index = if let Some(index) = layouts.iter().position(|other| *other == layout) {
            index
        } else {
            let index = layouts.len();
            layouts.push(layout);
            styles.push_str(&renderer.stylesheet(
                layout,
                "layout",
                &format!("article[data-layout='{index}']"),
            )?);
            index
        };

        let mut content_html = String::new();
        renderer.emit_span_attrs = sync_source;
        // Enable Match only for canvas content, never for speaker notes.
        *empty_match_key.lock().unwrap() = Some(false);
        for item in visible_items {
            html::render_block_to(item, &mut renderer, &mut content_html);
            if let Some(err) = renderer.error.take() {
                bail!(err);
            }
        }

        ensure!(
            !empty_match_key.lock().unwrap().take().unwrap(),
            "slide {}: empty @Match key",
            pending_slides.len() + 1
        );

        let mut notes_html = String::new();
        renderer.emit_span_attrs = false;
        for item in note_items {
            html::render_block_to(item, &mut renderer, &mut notes_html);
            if let Some(err) = renderer.error.take() {
                bail!(err);
            }
        }
        renderer.emit_span_attrs = sync_source;

        pending_slides.push(PendingSlide {
            index: pending_slides.len(),
            name,
            layout: layout_index,
            content_html,
            notes_html,
            source: if include_source {
                slide_source_iter.next().flatten()
            } else {
                None
            },
            transition: transition_spec,
        });
    }

    let mut transitions = Vec::new();
    let mut transition_hash_by_key: BTreeMap<String, String> = BTreeMap::new();
    let mut seen_transition_hashes: BTreeSet<String> = BTreeSet::new();
    if !transition_entries.is_empty() {
        let active_bundler = match bundler {
            Some(b) => b,
            None => {
                if owned_bundler.is_none() {
                    owned_bundler = Some(ModuleBundler::new()?);
                }
                owned_bundler.as_mut().unwrap()
            }
        };
        for bundled in active_bundler.bundle_many(&transition_entries)? {
            if let Some(fs_path) = &bundled.entry {
                record_path(&observed, fs_path);
            }
            for input in &bundled.inputs {
                record_path(&observed, input);
            }
            transition_hash_by_key.insert(bundled.key.clone(), bundled.hash.clone());
            if seen_transition_hashes.insert(bundled.hash.clone()) {
                transitions.push(DeckTransition {
                    hash: bundled.hash,
                    code: bundled.code,
                });
            }
        }
    }

    let mut styled_transitions: Vec<(String, &Data)> = Vec::new();
    let mut slides = Vec::with_capacity(pending_slides.len());
    for pending in pending_slides {
        let (transition_hash, duration) = if let Some((key, duration, t)) = pending.transition {
            let hash = transition_hash_by_key
                .get(&key)
                .cloned()
                .ok_or_else(|| anyhow!("missing bundled transition for {key}"))?;
            let css_empty = string(Some(t), "css").is_none_or(|c| c.trim().is_empty());
            let assets_empty = match field(Some(t), "assets") {
                Some(Data::List(items)) => items.is_empty(),
                _ => true,
            };
            if (!css_empty || !assets_empty)
                && !styled_transitions
                    .iter()
                    .any(|(h, other)| h == &hash && *other == t)
            {
                styled_transitions.push((hash.clone(), t));
                styles.push_str(&renderer.stylesheet(
                    Some(t),
                    "transition",
                    &format!("main[data-transition='{hash}']"),
                )?);
            }
            (hash, duration)
        } else {
            (String::new(), 0)
        };

        let mut slide_hasher = Sha256::new();
        slide_hasher.update(transition_hash.as_bytes());
        slide_hasher.update(b"\0");
        slide_hasher.update(duration.to_string().as_bytes());
        slide_hasher.update(b"\0");
        slide_hasher.update(pending.name.as_bytes());
        slide_hasher.update(b"\0");
        slide_hasher.update(pending.layout.to_string().as_bytes());
        slide_hasher.update(b"\0");
        slide_hasher.update(pending.content_html.as_bytes());
        let slide_hash = format!("{:x}", slide_hasher.finalize());

        slides.push(SlideData {
            index: pending.index,
            hash: slide_hash,
            transition: transition_hash,
            duration,
            name: pending.name,
            layout: pending.layout,
            content_html: pending.content_html,
            notes_html: pending.notes_html,
            source: pending.source,
        });
    }

    let build_ms = started.elapsed().as_millis() as u64;
    if slides.is_empty() {
        return Ok(Deck {
            debug,
            source,
            include_source,
            source_header: None,
            revision: sha256_hex(b"notist-slides-empty-v1"),
            empty: true,
            title: extract_deck_title(&entry, &slides),
            styles_hash: sha256_hex(b""),
            styles: String::new(),
            modules: Vec::new(),
            transitions: Vec::new(),
            slides: Vec::new(),
            build_ms,
        });
    }

    let styles_hash = sha256_hex(styles.as_bytes());
    let mut rev_hasher = Sha256::new();
    rev_hasher.update(b"notist-slides-v2\0");
    if let Some(text) = &source {
        rev_hasher.update(text.as_bytes());
    }
    rev_hasher.update(styles_hash.as_bytes());
    for m in &modules {
        rev_hasher.update(b"\0m:");
        rev_hasher.update(m.tag.as_bytes());
        rev_hasher.update(b"=");
        rev_hasher.update(m.hash.as_bytes());
    }
    for t in &transitions {
        rev_hasher.update(b"\0t:");
        rev_hasher.update(t.hash.as_bytes());
    }
    for s in &slides {
        rev_hasher.update(b"\0s:");
        rev_hasher.update(s.hash.as_bytes());
        rev_hasher.update(b"\0n:");
        rev_hasher.update(s.notes_html.as_bytes());
        if let Some(src) = &s.source {
            rev_hasher.update(b"\0src:");
            rev_hasher.update(src.start_line.to_string().as_bytes());
            rev_hasher.update(b":");
            rev_hasher.update(src.raw.as_bytes());
        }
    }
    if let Some(hdr) = &source_header {
        rev_hasher.update(b"\0hdr:");
        rev_hasher.update(hdr.start_line.to_string().as_bytes());
        rev_hasher.update(b":");
        rev_hasher.update(hdr.raw.as_bytes());
    }
    let revision = format!("{:x}", rev_hasher.finalize());
    let title = extract_deck_title(&entry, &slides);

    Ok(Deck {
        debug,
        source,
        include_source,
        source_header,
        revision,
        empty: false,
        title,
        styles_hash,
        styles,
        modules,
        transitions,
        slides,
        build_ms,
    })
}

fn empty_dev_deck() -> Deck {
    Deck {
        debug: None,
        source: None,
        include_source: true,
        source_header: None,
        revision: String::new(),
        empty: true,
        title: String::new(),
        styles_hash: String::new(),
        styles: String::new(),
        modules: Vec::new(),
        transitions: Vec::new(),
        slides: Vec::new(),
        build_ms: 0,
    }
}

fn render_html(deck: &Deck, dev: bool) -> Result<String> {
    render_html_with_options(deck, dev, None, None)
}

fn render_html_with_options(
    deck: &Deck,
    dev: bool,
    initial_view: Option<&str>,
    initial_error: Option<&str>,
) -> Result<String> {
    let mut articles = String::new();
    for slide in &deck.slides {
        articles.push_str(&format!(
            r#"<article data-transition="{}" data-duration="{}" data-name="{}" data-layout="{}" data-hash="{}"><div class="content">{}</div></article>"#,
            html::escape_attribute(&slide.transition),
            slide.duration,
            html::escape_attribute(&slide.name),
            slide.layout,
            html::escape_attribute(&slide.hash),
            slide.content_html,
        ));
    }

    let styles = deck.styles.replace('<', r"\3c ");
    let payload = deck.payload(dev);
    let modules_json = serde_json::to_string(&payload.modules)?.replace('<', "\\u003c");
    let transitions_json = serde_json::to_string(&payload.transitions)?.replace('<', "\\u003c");
    let notes: Vec<&str> = deck
        .slides
        .iter()
        .map(|slide| slide.notes_html.as_str())
        .collect();
    let mut bootstrap_value = serde_json::json!({
        "dev": dev,
        "empty": deck.empty,
        "title": deck.title,
        "revision": deck.revision,
        "stylesHash": deck.styles_hash,
        "buildMs": if dev { deck.build_ms } else { 0 },
        "notes": notes,
        "sourceAvailable": deck.include_source,
    });
    if let Some(view) = initial_view {
        bootstrap_value["initialView"] = serde_json::json!(view);
    }
    if let Some(err) = initial_error {
        bootstrap_value["initialError"] = serde_json::json!(err);
    }
    if deck.include_source {
        let sources: Vec<Option<&SourceBlock>> = deck
            .slides
            .iter()
            .map(|slide| slide.source.as_ref())
            .collect();
        bootstrap_value["sourceHeader"] = serde_json::to_value(&deck.source_header)?;
        bootstrap_value["sources"] = serde_json::to_value(&sources)?;
    }
    let bootstrap_json = serde_json::to_string(&bootstrap_value)?.replace('<', "\\u003c");

    let dev_css = if dev {
        include_str!("web/debug.css")
    } else {
        ""
    };
    let dev_script = if dev {
        concat!(include_str!("web/dev.js"), "\n", include_str!("web/debug.js"))
    } else {
        ""
    };
    let body_attrs = match (dev, deck.empty) {
        (true, true) => r#" data-dev="true" data-empty="true""#,
        (true, false) => r#" data-dev="true""#,
        (false, true) => r#" data-empty="true""#,
        (false, false) => "",
    };

    Ok(format!(
        r#"<!doctype html><html lang="zh-CN" data-theme="light"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><link rel="icon" href="data:,"><title>{title}</title><script>(function(){{try{{var s=localStorage.getItem("notist-slides-ui-theme");if(s==="light"||s==="dark")document.documentElement.dataset.uiTheme=s;}}catch(e){{}}}})();</script><style>{highlight_css}
{app_css}
{dev_css}</style><style id="notist-deck-styles">{styles}</style></head><body{body_attrs}>{shell}<main>{articles}</main><script type="module">{protocol}
{transition_helpers}
const modules = {modules_json};
const transitions = {transitions_json};
const bootstrap = {bootstrap_json};
{thumbnail_js}
{app_js}
{dev_script}</script></body></html>"#,
        title = html::escape_text(&deck.title),
        highlight_css = html::highlight::CSS,
        app_css = include_str!("web/style.css"),
        dev_css = dev_css,
        styles = styles,
        body_attrs = body_attrs,
        shell = include_str!("web/shell.html"),
        articles = articles,
        protocol = include_str!("../../notist-html/runtime/component-protocol.js"),
        transition_helpers = include_str!("../../../packages/slides/transitions/helpers.js"),
        modules_json = modules_json,
        transitions_json = transitions_json,
        bootstrap_json = bootstrap_json,
        thumbnail_js = include_str!("web/thumbnails.js"),
        app_js = include_str!("web/app.js"),
        dev_script = dev_script,
    ))
}

// ============================================================================
// Event-Driven Dev Server (notify + SSE + Component/Resource Cache)
// ============================================================================

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusEvent {
    seq: u64,
    status: &'static str,
    revision: String,
    empty: bool,
    build_count: u64,
    build_ms: u64,
    error: Option<String>,
    recovered: bool,
}

struct DevSnapshot {
    advertised: bool,
    cursor: Option<(u64, String, u32)>,
    last_good: Option<Deck>,
    last_error: Option<String>,
    had_error: bool,
    building: bool,
    build_count: u64,
    last_build_ms: u64,
    event_seq: u64,
    status_event: StatusEvent,
    modules_by_hash: BTreeMap<String, String>,
    observed: BTreeSet<PathBuf>,
    input_stamps: BTreeMap<PathBuf, FileStamp>,
}

struct DevEngine {
    editor_session: Option<String>,
    entry: PathBuf,
    config: Option<PathBuf>,
    build_lock: Mutex<DevCaches>,
    state: Mutex<DevSnapshot>,
    events_cv: Condvar,
    watch_sync_tx: Mutex<Option<mpsc::Sender<BTreeSet<PathBuf>>>>,
}

struct DevCaches {
    bundler: ModuleBundler,
    resources: ResourceCache,
}

impl DevEngine {
    fn new(entry: PathBuf, config: Option<PathBuf>) -> Result<Arc<Self>> {
        let initial_event = StatusEvent {
            seq: 0,
            status: "building",
            revision: String::new(),
            empty: true,
            build_count: 0,
            build_ms: 0,
            error: None,
            recovered: false,
        };
        Ok(Arc::new(Self {
            editor_session: editor_session(),
            entry,
            config,
            build_lock: Mutex::new(DevCaches {
                bundler: ModuleBundler::new()?,
                resources: ResourceCache::default(),
            }),
            state: Mutex::new(DevSnapshot {
                advertised: false,
                cursor: None,
                last_good: None,
                last_error: None,
                had_error: false,
                building: false,
                build_count: 0,
                last_build_ms: 0,
                event_seq: 0,
                status_event: initial_event,
                modules_by_hash: BTreeMap::new(),
                observed: BTreeSet::new(),
                input_stamps: BTreeMap::new(),
            }),
            events_cv: Condvar::new(),
            watch_sync_tx: Mutex::new(None),
        }))
    }

    fn attach_watch_sync(&self, tx: mpsc::Sender<BTreeSet<PathBuf>>) {
        let observed = self.state.lock().unwrap().observed.clone();
        *self.watch_sync_tx.lock().unwrap() = Some(tx.clone());
        let _ = tx.send(observed);
    }

    fn inputs_dirty(&self) -> bool {
        let state = self.state.lock().unwrap();
        if state.build_count == 0 {
            return true;
        }
        state
            .input_stamps
            .iter()
            .any(|(path, stamp)| FileStamp::of(path) != *stamp)
    }

    fn ensure_fresh(&self) {
        if self.inputs_dirty() {
            self.rebuild(false);
        }
    }

    fn rebuild(&self, notify_building: bool) {
        let mut caches = self.build_lock.lock().unwrap();
        // Re-check under build_lock so concurrent triggers never double-build identical disk state.
        if !self.inputs_dirty() {
            return;
        }

        if notify_building {
            let mut state = self.state.lock().unwrap();
            state.building = true;
            state.event_seq += 1;
            let revision = state
                .last_good
                .as_ref()
                .map(|d| d.revision.clone())
                .unwrap_or_default();
            let empty = state.last_good.as_ref().is_none_or(|d| d.empty);
            state.status_event = StatusEvent {
                seq: state.event_seq,
                status: "building",
                revision,
                empty,
                build_count: state.build_count,
                build_ms: state.last_build_ms,
                error: state.last_error.clone(),
                recovered: false,
            };
            self.events_cv.notify_all();
        }

        let caches = &mut *caches;
        let started = Instant::now();
        let (result, observed_now) = build_deck(
            &self.entry,
            self.config.as_deref(),
            Some(&mut caches.bundler),
            Some(&mut caches.resources),
            BuildMode::Dev {
                sync_source: self.editor_session.is_some(),
            },
        );
        let elapsed_ms = started.elapsed().as_millis() as u64;

        let new_observed = {
            let mut state = self.state.lock().unwrap();
            state.building = false;
            state.build_count += 1;
            state.last_build_ms = elapsed_ms;
            state.event_seq += 1;

            match result {
                Ok(deck) => {
                    let recovered = state.had_error;
                    state.had_error = false;
                    state.last_error = None;
                    for m in &deck.modules {
                        state
                            .modules_by_hash
                            .insert(m.hash.clone(), m.code.clone());
                    }
                    for t in &deck.transitions {
                        state
                            .modules_by_hash
                            .insert(t.hash.clone(), t.code.clone());
                    }
                    state.observed = observed_now;
                    state.input_stamps = state
                        .observed
                        .iter()
                        .map(|p| (p.clone(), FileStamp::of(p)))
                        .collect();
                    state.status_event = StatusEvent {
                        seq: state.event_seq,
                        status: "ready",
                        revision: deck.revision.clone(),
                        empty: deck.empty,
                        build_count: state.build_count,
                        build_ms: deck.build_ms,
                        error: None,
                        recovered,
                    };
                    if state.advertised {
                        publish_snapshot(&deck);
                    }
                    state.last_good = Some(deck);
                }
                Err(err) => {
                    let message = format!("{err:#}");
                    state.had_error = true;
                    state.last_error = Some(message.clone());
                    // Keep union of previous and newly observed paths so fixing any file recovers.
                    state.observed.extend(observed_now);
                    state.input_stamps = state
                        .observed
                        .iter()
                        .map(|p| (p.clone(), FileStamp::of(p)))
                        .collect();
                    let revision = state
                        .last_good
                        .as_ref()
                        .map(|d| d.revision.clone())
                        .unwrap_or_default();
                    let empty = state.last_good.as_ref().is_none_or(|d| d.empty);
                    state.status_event = StatusEvent {
                        seq: state.event_seq,
                        status: "error",
                        revision,
                        empty,
                        build_count: state.build_count,
                        build_ms: elapsed_ms,
                        error: Some(message),
                        recovered: false,
                    };
                }
            }
            self.events_cv.notify_all();
            state.observed.clone()
        };

        if let Some(tx) = self.watch_sync_tx.lock().unwrap().as_ref() {
            let _ = tx.send(new_observed);
        }
    }
}

fn closest_regular_dir(path: &Path) -> Option<PathBuf> {
    let mut closest = None;
    for ancestor in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if !std::fs::symlink_metadata(ancestor).is_ok_and(|m| m.file_type().is_dir()) {
            break;
        }
        closest = Some(ancestor.to_path_buf());
    }
    closest
}

fn watch_directories(observed: &BTreeSet<PathBuf>) -> BTreeSet<PathBuf> {
    let mut dirs = BTreeSet::new();
    for path in observed {
        if let Some(parent) = path.parent()
            && let Some(dir) = closest_regular_dir(parent)
        {
            dirs.insert(dir);
        }
    }
    dirs
}

fn start_watcher(dev: Arc<DevEngine>) -> Result<()> {
    let (fs_tx, fs_rx) = mpsc::channel::<notify::Result<Event>>();
    let mut watcher: RecommendedWatcher = notify::recommended_watcher(move |res| {
        let _ = fs_tx.send(res);
    })
    .map_err(anyhow::Error::msg)?;

    let (sync_tx, sync_rx) = mpsc::channel::<BTreeSet<PathBuf>>();
    dev.attach_watch_sync(sync_tx);

    thread::spawn(move || {
        let mut active_dirs: BTreeSet<PathBuf> = BTreeSet::new();
        let sync_watches = |watcher: &mut RecommendedWatcher,
                            active: &mut BTreeSet<PathBuf>,
                            observed: &BTreeSet<PathBuf>| {
            let desired = watch_directories(observed);
            for dir in active.clone() {
                if !desired.contains(&dir) {
                    let _ = watcher.unwatch(&dir);
                    active.remove(&dir);
                }
            }
            for dir in desired {
                if !active.contains(&dir)
                    && watcher.watch(&dir, RecursiveMode::NonRecursive).is_ok()
                {
                    active.insert(dir);
                }
            }
        };

        // Drain initial watch set before entering loop.
        while let Ok(observed) = sync_rx.try_recv() {
            sync_watches(&mut watcher, &mut active_dirs, &observed);
        }

        let debounce = Duration::from_millis(35);
        loop {
            match fs_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Ok(_event)) => {
                    // Coalesce burst saves (truncate + write, temp + rename).
                    let deadline = Instant::now() + debounce;
                    loop {
                        let remaining = deadline.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            break;
                        }
                        match fs_rx.recv_timeout(remaining) {
                            Ok(Ok(_)) => continue,
                            _ => break,
                        }
                    }
                    while let Ok(observed) = sync_rx.try_recv() {
                        sync_watches(&mut watcher, &mut active_dirs, &observed);
                    }
                    if dev.inputs_dirty() {
                        dev.rebuild(true);
                    }
                    while let Ok(observed) = sync_rx.try_recv() {
                        sync_watches(&mut watcher, &mut active_dirs, &observed);
                    }
                }
                Ok(Err(_)) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    while let Ok(observed) = sync_rx.try_recv() {
                        sync_watches(&mut watcher, &mut active_dirs, &observed);
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });

    Ok(())
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name, value).unwrap()
}

fn respond_text(request: tiny_http::Request, status: u16, mime: &str, body: String) {
    let response = Response::from_string(body)
        .with_status_code(status)
        .with_header(header("Content-Type", &format!("{mime}; charset=utf-8")))
        .with_header(header("Cache-Control", "no-store"));
    let _ = request.respond(response);
}

// Editor transport is opt-in. Only the parent pipe receives the source snapshot.
fn editor_session() -> Option<String> {
    std::env::var("NOTIST_SLIDE_SESSION")
        .ok()
        .filter(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
}

fn publish_snapshot(deck: &Deck) {
    if let Some(text) = &deck.source {
        println!(
            "{}",
            serde_json::json!({"revision":deck.revision,"source":text})
        );
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    revision: String,
    line: u32,
}

impl DevSnapshot {
    fn accepts(&self, cursor: &Cursor) -> bool {
        !self.building
            && self.last_error.is_none()
            && self.last_good.as_ref().is_some_and(|deck| {
                deck.revision == cursor.revision
                    && deck.source.as_ref().is_some_and(|text| {
                        (cursor.line as usize) <= text.bytes().filter(|&b| b == b'\n').count()
                    })
            })
    }
}

fn read_editor(dev: Arc<DevEngine>) {
    for line in std::io::stdin().lines().map_while(Result::ok) {
        let Ok(cursor) = serde_json::from_str::<Cursor>(&line) else {
            continue;
        };
        let mut state = dev.state.lock().unwrap();
        if state.accepts(&cursor) {
            let seq = state.cursor.as_ref().map_or(1, |c| c.0 + 1);
            state.cursor = Some((seq, cursor.revision, cursor.line));
            dev.events_cv.notify_all();
        }
    }
}

fn serve_sse(request: tiny_http::Request, dev: Arc<DevEngine>) {
    let mut writer = request.into_writer();
    if writer
        .write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: close\r\nX-Accel-Buffering: no\r\n\r\n",
        )
        .and_then(|_| writer.flush())
        .is_err()
    {
        return;
    }

    if let Some(token) = &dev.editor_session {
        let _ = write!(writer, "event: editor\ndata: {token}\n\n");
    }
    let mut seen = dev.state.lock().unwrap().cursor.as_ref().map(|c| c.0);
    let mut last_seq: Option<u64> = None;
    loop {
        let message = {
            let mut state = dev.state.lock().unwrap();
            if last_seq == Some(state.event_seq) && seen == state.cursor.as_ref().map(|c| c.0) {
                let (next_state, _) = dev
                    .events_cv
                    .wait_timeout(state, Duration::from_secs(15))
                    .unwrap();
                state = next_state;
            }
            if let Some((seq, revision, line)) = &state.cursor
                && Some(*seq) != seen
            {
                seen = Some(*seq);
                let data = serde_json::json!({"revision":revision,"line":line});
                format!("event: cursor\ndata: {data}\n\n")
            } else if last_seq != Some(state.event_seq) {
                last_seq = Some(state.event_seq);
                let data = serde_json::to_string(&state.status_event).unwrap_or_default();
                format!("event: status\ndata: {data}\n\n")
            } else {
                ": keepalive\n\n".to_owned()
            }
        };

        if writer
            .write_all(message.as_bytes())
            .and_then(|_| writer.flush())
            .is_err()
        {
            return;
        }
    }
}

fn run_dev(file: PathBuf, config: Option<PathBuf>, port: u16) -> Result<()> {
    let server = Server::http(("127.0.0.1", port)).map_err(anyhow::Error::msg)?;
    let dev = DevEngine::new(file, config)?;
    // Perform initial build and arm file watcher before advertising the port.
    dev.rebuild(false);
    let _ = start_watcher(dev.clone());

    println!("http://{}/", server.server_addr());
    std::io::stdout().flush()?;

    let host = server.server_addr().to_string();
    let origin = format!("http://{host}");
    let session = &dev.editor_session;
    if session.is_some() {
        let mut state = dev.state.lock().unwrap();
        state.advertised = true;
        if let Some(deck) = &state.last_good {
            publish_snapshot(deck);
        }
        let engine = dev.clone();
        thread::spawn(move || read_editor(engine));
    }

    for request in server.incoming_requests() {
        let path = request
            .url()
            .split('?')
            .next()
            .unwrap_or_default()
            .to_owned();

        let matches_header = |name: &'static str, value: &str| {
            request
                .headers()
                .iter()
                .any(|h| h.field.equiv(name) && h.value.as_str() == value)
        };
        if session.is_some() && !matches_header("Host", &host) {
            respond_text(request, 403, "text/plain", String::new());
            continue;
        }
        if path == "/_notist/cursor" {
            let allowed = request.method() == &tiny_http::Method::Post
                && matches_header("Origin", &origin)
                && session
                    .as_ref()
                    .is_some_and(|s| matches_header("X-Notist-Session", s));
            let cursor = request
                .url()
                .split_once('?')
                .and_then(|(_, query)| query.split_once('/'))
                .and_then(|(revision, line)| {
                    Some(Cursor {
                        revision: revision.to_owned(),
                        line: line.parse().ok()?,
                    })
                });
            let status = if !allowed {
                403
            } else if let Some(c) = cursor
                && dev.state.lock().unwrap().accepts(&c)
            {
                println!(
                    "{}",
                    serde_json::json!({"revision":c.revision,"line":c.line})
                );
                204
            } else {
                409
            };
            respond_text(request, status, "text/plain", String::new());
            continue;
        }
        if path == "/events" {
            let dev = dev.clone();
            thread::spawn(move || serve_sse(request, dev));
            continue;
        }

        if let Some(rest) = path.strip_prefix("/_notist/module/")
            && let Some(hash) = rest.strip_suffix(".js")
        {
            let code = dev
                .state
                .lock()
                .unwrap()
                .modules_by_hash
                .get(hash)
                .cloned();
            match code {
                Some(code) => {
                    let response = Response::from_string(code)
                        .with_status_code(200)
                        .with_header(header("Content-Type", "text/javascript; charset=utf-8"))
                        .with_header(header(
                            "Cache-Control",
                            "public, max-age=31536000, immutable",
                        ));
                    let _ = request.respond(response);
                }
                None => respond_text(request, 404, "text/plain", String::new()),
            }
            continue;
        }

        if path == "/debug" {
            dev.ensure_fresh();
            let state = dev.state.lock().unwrap();
            let err = state.last_error.clone();
            let deck = state.last_good.clone().unwrap_or_else(empty_dev_deck);
            drop(state);
            match render_html_with_options(&deck, true, Some("debug"), err.as_deref()) {
                Ok(html) => respond_text(request, 200, "text/html", html),
                Err(e) => respond_text(request, 500, "text/plain", format!("{e:#}")),
            }
            continue;
        }
        if let Some(number) = path.strip_prefix("/_notist/debug/") {
            let Ok(page) = number.parse::<usize>() else {
                respond_text(request, 404, "application/json", "{}".into());
                continue;
            };
            dev.ensure_fresh();
            let state = dev.state.lock().unwrap();
            let status = state.status_event.clone();
            if let Some(deck) = &state.last_good
                && status.status == "ready"
                && !deck.empty
            {
                let count = deck.slides.len();
                let page = page.clamp(1, count);
                let raw = |block: &SourceBlock| {
                    serde_json::json!({
                        "raw": block.raw, "startLine": block.start_line, "endLine": block.end_line
                    })
                };
                let source = deck.slides[page - 1].source.as_ref().map(raw);
                let header = deck.source_header.as_ref().map(raw);
                let debug = deck.debug.clone();
                drop(state);
                let result = debug.ok_or_else(|| anyhow!("缺少入口源码")).and_then(|d| {
                    let trees = d.trees(page - 1)?;
                    Ok((trees, d.symbols(), d.line_byte_ranges.clone(), d.source_byte_len))
                });
                let (code, payload) = match result {
                    Ok((trees, symbols, line_byte_ranges, source_byte_len)) => (
                        200,
                        serde_json::json!({
                            "status": status,
                            "page": page,
                            "count": count,
                            "source": source,
                            "header": header,
                            "trees": trees,
                            "symbols": symbols,
                            "lineByteRanges": line_byte_ranges,
                            "sourceByteLen": source_byte_len,
                        }),
                    ),
                    Err(e) => (500, serde_json::json!({"error": e.to_string()})),
                };
                respond_text(request, code, "application/json", payload.to_string());
            } else {
                drop(state);
                respond_text(
                    request,
                    if status.error.is_some() { 422 } else { 200 },
                    "application/json",
                    serde_json::json!({"status":status}).to_string(),
                );
            }
            continue;
        }

        if path == "/_notist/status.json" {
            let status = dev.state.lock().unwrap().status_event.clone();
            let json = serde_json::to_string(&status).unwrap_or_default();
            respond_text(request, 200, "application/json", json);
            continue;
        }

        if path == "/_notist/deck.json" {
            dev.ensure_fresh();
            let state = dev.state.lock().unwrap();
            if let Some(err) = &state.last_error {
                let json = serde_json::to_string(&serde_json::json!({
                    "error": err,
                    "revision": state.last_good.as_ref().map(|d| d.revision.as_str()).unwrap_or(""),
                    "buildCount": state.build_count,
                    "buildMs": state.last_build_ms,
                }))
                .unwrap_or_default();
                respond_text(request, 422, "application/json", json);
            } else if let Some(deck) = &state.last_good {
                let json = serde_json::to_string(&deck.payload(true)).unwrap_or_default();
                respond_text(request, 200, "application/json", json);
            } else {
                respond_text(request, 503, "application/json", r#"{"error":"not ready"}"#.into());
            }
            continue;
        }

        if matches!(path.as_str(), "/" | "/revision") {
            dev.ensure_fresh();
            let state = dev.state.lock().unwrap();
            if let Some(err) = &state.last_error {
                respond_text(request, 422, "text/plain", err.clone());
                continue;
            }
            let Some(deck) = &state.last_good else {
                respond_text(request, 503, "text/plain", "preview not ready".into());
                continue;
            };
            if path == "/revision" {
                respond_text(request, 200, "text/plain", deck.revision.clone());
            } else {
                match render_html(deck, true) {
                    Ok(html) => respond_text(request, 200, "text/html", html),
                    Err(err) => respond_text(request, 500, "text/plain", format!("{err:#}")),
                }
            }
            continue;
        }

        respond_text(request, 404, "text/plain", String::new());
    }
    Ok(())
}
