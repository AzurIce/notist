use base64::{Engine as _, engine::general_purpose::STANDARD};
use notist::{ResourcePath, ResourceRoot, resources::RootedDir};
use notist_html::{self as html, RenderHooks};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

use napi_derive::napi;
use serde_json::{Value, json};

#[napi]
pub fn component_protocol() -> &'static str {
    include_str!("../../../crates/notist-html/runtime/component-protocol.js")
}

#[napi]
pub fn compile(entry: String) -> Value {
    build(Path::new(&entry)).unwrap_or_else(
        |err| json!({"ok":false,"diagnostics":[{"phase":"host","message":err.to_string()}]}),
    )
}

struct Renderer {
    annotations: notist_html::Annotations,
    root: RootedDir,
    doc_dir: PathBuf,
    tags: BTreeMap<(String, String), String>,
    paths: BTreeMap<ResourcePath, String>,
    error: Option<String>,
}
fn data_url(mime: &str, bytes: Vec<u8>) -> String {
    format!("data:{mime};base64,{}", STANDARD.encode(bytes))
}
impl Renderer {
    fn asset(rel: &str, bytes: Vec<u8>) -> String {
        let ext = rel.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        let mime = match ext.as_str() {
            "jpg" | "jpeg" => "image/jpeg",
            "png" => "image/png",
            "svg" => "image/svg+xml",
            "webp" => "image/webp",
            "gif" => "image/gif",
            "mp4" => "video/mp4",
            "pdf" => "application/pdf",
            "json" => "application/json",
            _ => "application/octet-stream",
        };
        data_url(mime, bytes)
    }
    fn image(&self, target: &str) -> Result<String> {
        let path = self.doc_dir.join(target);
        let rel = notist::resources::normalize(&path);
        let rel = rel.to_str().ok_or("invalid image path")?;
        Ok(Self::asset(
            rel,
            self.root.read_bounded(rel, notist::MAX_READ_BYTES)?,
        ))
    }
}
impl RenderHooks for Renderer {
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
                out.push_str(&format!(
                    "<img src=\"{src}\" alt=\"{}\"",
                    html::escape_attribute(alt)
                ));
                attrs.write_to(out);
                out.push('>');
            }
            Err(e) => self.error = Some(format!("{target}: {e}")),
        }
    }
}

fn build(entry: &Path) -> Result<Value> {
    let entry = entry.canonicalize()?;
    let project = notist::ProjectContext::resolve_for_path(
        &entry,
        None,
        notist::packages::ResolveMode::Offline,
    )?;
    let compiled = match project
        .configure_engine(notist::Engine::fs())
        .compile_file(&entry)
    {
        Ok(value) => value,
        Err(notist::CompileError::Diagnostics(ds)) => {
            let diagnostics: Vec<_> = ds
                .iter()
                .map(|d| {
                    let phase = match d.phase() {
                        notist::DiagnosticPhase::Parse => "syntax",
                        notist::DiagnosticPhase::Type => "type",
                    };
                    json!({
                        "module": d.module(), "phase": phase,
                        "start": d.span().start, "end": d.span().end,
                        "message": d.message()
                    })
                })
                .collect();
            return Ok(json!({"ok":false,"diagnostics":diagnostics}));
        }
        Err(err) => return Err(err.into()),
    };
    let doc = match compiled.eval_entry_doc() {
        Ok(doc) => doc,
        Err(err) => {
            return Ok(
                json!({"ok":false,"diagnostics":[{"phase":"eval","message":err.to_string()}]}),
            );
        }
    };
    let mut packages = project.packages.as_deref().cloned();
    if let Some(env) = &mut packages {
        env.bind_vroot(compiled.vroot());
    }
    let mut renderer = Renderer {
        annotations: notist_html::Annotations::layout(
            packages.as_ref().and_then(|e| e.dependency_entry("layout")),
        ),
        root: RootedDir::open(compiled.vroot())?,
        doc_dir: entry
            .parent()
            .unwrap()
            .strip_prefix(compiled.vroot())?
            .to_owned(),
        tags: BTreeMap::new(),
        paths: BTreeMap::new(),
        error: None,
    };
    let mut components = vec![];
    for (module, name) in html::collect_custom_nodes(&doc) {
        let (tag, file) = if let Some((_, component)) = packages
            .as_ref()
            .and_then(|env| env.resolve_component(&module, &name))
        {
            (
                component.tag.clone(),
                component
                    .fs_entry_path
                    .clone()
                    .ok_or_else(|| format!("no disk entry for {module} / {name}"))?,
            )
        } else {
            let file = html::web_component_script_candidates(&module, &name)
                .into_iter()
                .find(|p| renderer.root.exists_regular_file(p))
                .ok_or_else(|| format!("missing component {module} / {name}"))?;
            (
                html::web_component_tag(&module, &name),
                compiled.vroot().join(file),
            )
        };

        components.push(json!({"module":module,"name":name,"tag":tag,"file":file}));
        renderer.tags.insert((module, name), tag);
    }
    for p in html::collect_resource_paths(&doc) {
        let bytes = match p.root() {
            ResourceRoot::Workspace => renderer
                .root
                .read_bounded(p.rel(), notist::MAX_READ_BYTES)?,
            ResourceRoot::Package(id) => packages
                .as_ref()
                .and_then(|env| env.read_package_resource(id, p.rel()))
                .ok_or_else(|| format!("missing package resource {p}"))?
                .to_vec(),
        };
        renderer
            .paths
            .insert(p.clone(), Renderer::asset(p.rel(), bytes));
    }

    let source = compiled
        .entry()
        .and_then(|p| compiled.file(p))
        .ok_or("missing entry")?;
    let body = doc.doc_body();
    let items = body
        .ungrouped_children()
        .unwrap_or(std::slice::from_ref(body));
    let mut rendered = Vec::with_capacity(items.len());
    for item in items {
        let mut html = String::new();
        html::render_block_to(item, &mut renderer, &mut html);
        if let Some(err) = renderer.error {
            return Err(err.into());
        }
        rendered.push(html);
    }
    let resources: Vec<_> = renderer
        .paths
        .iter()
        .map(|(p, url)| json!({"path":notist::query::resource_path_json(p),"url":url}))
        .collect();
    Ok(json!({
        "ok": true, "diagnostics": [],
        "root": compiled.vroot(), "entry": compiled.entry(),
        "ir": notist::query::serialize_block(&doc, &source.source),
        "rendered": rendered, "split": body.ungrouped_children().is_some(),
        "components": components, "resources": resources
    }))
}
