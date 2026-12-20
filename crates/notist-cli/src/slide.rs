use anyhow::{Result, anyhow, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use notist::{BlockKind, ResourcePath, ResourceRoot, RootedDir};
use notist_core::{Data, StructFields};
use notist_html::{self as html, RenderHooks};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
};
use tiny_http::{Header, Response, Server};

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
    },
}

pub fn run(command: Command, config: Option<&Path>) -> Result<()> {
    match command {
        Command::Build { file, output } => {
            ensure!(
                output.extension().is_some_and(|e| e == "html")
                    && !output.is_symlink()
                    && file.canonicalize()?.extension().is_none_or(|e| e != "html"),
                "expected separate .html output"
            );
            let html = render(&file, config, false)?;
            super::write_file_atomic(&output, html.as_bytes()).map_err(anyhow::Error::msg)?;
            println!("{}", output.display());
        }
        Command::Dev { file, port } => {
            let server = Server::http(("127.0.0.1", port)).map_err(anyhow::Error::msg)?;
            println!("http://{}/", server.server_addr());
            std::io::stdout().flush()?;
            for request in server.incoming_requests() {
                let path = request.url().split('?').next().unwrap_or_default();
                let (status, mime, body) = preview_response(&file, config, path);
                let response = Response::from_string(body)
                    .with_status_code(status)
                    .with_header(
                        Header::from_bytes("Content-Type", format!("{mime}; charset=utf-8"))
                            .unwrap(),
                    )
                    .with_header(Header::from_bytes("Cache-Control", "no-store").unwrap());
                let _ = request.respond(response);
            }
        }
    }
    Ok(())
}

fn preview_response(file: &Path, config: Option<&Path>, path: &str) -> (u16, &'static str, String) {
    if !matches!(path, "/" | "/revision") {
        return (404, "text/plain", String::new());
    }
    let mut html = match render(file, config, true) {
        Ok(html) => html,
        Err(error) => return (422, "text/plain", format!("{error:#}")),
    };
    let revision = format!("{:x}", Sha256::digest(html.as_bytes()));
    if path == "/revision" {
        return (200, "text/plain", revision);
    }
    html.insert_str(
        html.rfind("</body>")
            .expect("slide template must close body"),
        &include_str!("web/refresh.html").replace("REVISION", &revision),
    );
    (200, "text/html", html)
}

struct Renderer<'a> {
    annotations: notist_html::Annotations,
    packages: Option<&'a notist::packages::ResolvedPackageEnv>,
    root: RootedDir,
    doc_dir: PathBuf,
    tags: BTreeMap<(String, String), String>,
    paths: BTreeMap<ResourcePath, String>,
    error: Option<String>,
}

fn data_url(mime: &str, bytes: Vec<u8>) -> String {
    format!("data:{mime};base64,{}", STANDARD.encode(bytes))
}

impl Renderer<'_> {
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
    fn resource(&self, p: &ResourcePath) -> Result<String> {
        let bytes = match p.root() {
            ResourceRoot::Workspace => self.root.read_bounded(p.rel(), notist::MAX_READ_BYTES)?,
            ResourceRoot::Package(id) => self
                .packages
                .and_then(|env| env.read_package_resource(id, p.rel()))
                .ok_or_else(|| anyhow!("missing package resource {p}"))?
                .to_vec(),
        };
        Ok(Renderer::asset(p.rel(), bytes))
    }

    fn stylesheet(
        &self,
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

    fn image(&self, target: &str) -> Result<String> {
        let path = self.doc_dir.join(target);
        let rel = notist::resources::normalize(&path);
        let rel = rel.to_str().ok_or_else(|| anyhow!("invalid image path"))?;
        Ok(Self::asset(
            rel,
            self.root.read_bounded(rel, notist::MAX_READ_BYTES)?,
        ))
    }
}
impl RenderHooks for Renderer<'_> {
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

fn render(entry: &Path, config: Option<&Path>, preview: bool) -> Result<String> {
    let entry = entry
        .canonicalize()
        .map_err(|e| anyhow!("{}: {e}", entry.display()))?;
    let project = notist::ProjectContext::resolve_for_path(
        &entry,
        config,
        notist::packages::ResolveMode::Offline,
    )
    .map_err(anyhow::Error::msg)?;
    let compiled = project
        .configure_engine(notist::Engine::fs())
        .compile_file(&entry)
        .map_err(|err| {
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
    let doc = compiled
        .eval_entry_doc()
        .map_err(|err| anyhow!("{err:?}"))?;
    let mut packages = project.packages.as_deref().cloned();
    if let Some(env) = &mut packages {
        env.bind_vroot(compiled.vroot());
    }
    let mut renderer = Renderer {
        annotations: notist_html::Annotations::layout(
            packages.as_ref().and_then(|e| e.dependency_entry("layout")),
        ),
        packages: packages.as_ref(),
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
    let mut modules = vec![];
    for (module, name) in html::collect_custom_nodes(&doc) {
        let component = super::components::build(&compiled, packages.as_ref(), &module, &name)?
            .ok_or_else(|| anyhow!("missing component {module}::{name}"))?;
        modules.push(serde_json::json!({"tag":component.tag,"module":data_url("text/javascript",component.code.into_bytes())}));
        renderer.tags.insert((module, name), component.tag);
    }
    for p in html::collect_resource_paths(&doc) {
        let url = renderer.resource(&p)?;
        renderer.paths.insert(p, url);
    }
    let slides = packages
        .as_ref()
        .and_then(|env| env.dependency_entry("slides"));
    let presentation = doc
        .doc_attrs()
        .and_then(|a| annotation(a, slides.as_deref(), "Presentation"));
    let mut styles = renderer.stylesheet(
        field(presentation, "theme"),
        "theme",
        "article[data-layout]",
    )?;
    let mut layouts = Vec::new();
    let default_layout = field(presentation, "layout");

    let body = doc.doc_body();
    let items = body
        .ungrouped_children()
        .unwrap_or(std::slice::from_ref(body));
    let mut articles = String::new();
    for page in items.split(|item| matches!(item.node().kind, BlockKind::Divider)) {
        let Some(first) = page.first() else { continue };
        let scene = annotation(&first.node().attrs, slides.as_deref(), "Scene");
        let effect = string(scene, "transition").unwrap_or("cut");
        ensure!(
            matches!(effect, "cut" | "fade"),
            "Scene.transition must be cut or fade"
        );
        let name = html::escape_attribute(string(scene, "name").unwrap_or(""));
        let layout = field(scene, "layout")
            .filter(|l| !matches!(field(Some(l), "inherit"), Some(Data::Bool(true))))
            .or(default_layout);
        // Share rules and embedded assets between pages and their thumbnails.
        let index = if let Some(index) = layouts.iter().position(|other| *other == layout) {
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
        articles.push_str(&format!(
            r#"<article data-effect="{effect}" data-name="{name}" data-layout="{index}"><div class="content">"#
        ));
        for item in page {
            html::render_block_to(item, &mut renderer, &mut articles);
            if let Some(err) = renderer.error {
                bail!(err)
            }
        }
        articles.push_str("</div></article>");
    }
    let styles = styles.replace('<', r"\3c ");
    if articles.is_empty() {
        ensure!(preview, "empty document");
        return Ok(include_str!("web/empty.html").trim().to_string());
    }
    let modules = serde_json::to_string(&modules)?.replace('<', "\\u003c");
    Ok(format!(
        r#"<!doctype html><html lang=zh-CN data-theme=light><meta charset=utf-8><meta name=viewport content='width=device-width,initial-scale=1'><link rel=icon href='data:,'><title>Notist Slides</title><style>{}{styles}</style><body>{}<main>{articles}</main><script type=module>{}
 const modules={modules};
 {}</script></body></html>"#,
        include_str!("web/style.css"),
        include_str!("web/shell.html"),
        include_str!("../../notist-html/runtime/component-protocol.js"),
        include_str!("web/app.js")
    ))
}
