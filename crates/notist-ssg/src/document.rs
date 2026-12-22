use crate::{Diagnostic, Error, Route, SourceDiagnostic};
use notist_core::{Block, Data, StructFields};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct Heading {
    pub title: String,
    pub id: String,
    pub anchor: String,
    pub level: i64,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct Page {
    pub route: Route,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    #[serde(default)]
    pub draft: bool,
    pub attrs: BTreeMap<String, serde_json::Value>,
    pub headings: Vec<Heading>,
    pub html: String,
    /// Relative URL prefix from this page's output file to the output root.
    pub root: String,
    /// Content-relative directory; the root is the empty string.
    pub directory: String,
    pub ancestors: Vec<String>,
}

pub(crate) struct Document {
    pub page: Page,
    pub root: Block,
    pub ids: BTreeSet<String>,
    pub heading_ids: Vec<String>,
}

pub(crate) fn diagnostic(path: &Path, source: &str, d: Diagnostic) -> SourceDiagnostic {
    SourceDiagnostic::locate(path, source, d)
}

fn data_to_json(value: &Data) -> serde_json::Value {
    match value {
        Data::Unit => serde_json::Value::Null,
        Data::Bool(b) => serde_json::Value::Bool(*b),
        Data::Int(n) => serde_json::Value::Number((*n).into()),
        Data::Float(f) => serde_json::Number::from_f64(*f)
            .map_or(serde_json::Value::Null, serde_json::Value::Number),
        Data::String(s) => serde_json::Value::String(s.to_string()),
        Data::Path(p) => match p.root() {
            notist_core::ResourceRoot::Workspace => serde_json::Value::String(p.rel().to_owned()),
            notist_core::ResourceRoot::Package(pkg) => {
                let mut map = serde_json::Map::new();
                map.insert(
                    "package".to_owned(),
                    serde_json::Value::String(pkg.as_str().to_owned()),
                );
                map.insert("path".to_owned(), serde_json::Value::String(p.rel().to_owned()));
                serde_json::Value::Object(map)
            }
        },
        Data::List(items) => serde_json::Value::Array(items.iter().map(data_to_json).collect()),
        Data::Dict(entries) => {
            let mut map = serde_json::Map::new();
            for (k, v) in entries.iter() {
                map.insert(k.to_string(), data_to_json(v));
            }
            serde_json::Value::Object(map)
        }
        Data::Struct(type_id, fields) => {
            let mut map = serde_json::Map::new();
            map.insert(
                "$type".to_owned(),
                serde_json::Value::String(type_id.canonical()),
            );
            match fields {
                StructFields::Unit => {
                    map.insert("kind".to_owned(), serde_json::Value::String("unit".into()));
                    map.insert("fields".to_owned(), serde_json::Value::Null);
                }
                StructFields::Tuple(items) => {
                    map.insert("kind".to_owned(), serde_json::Value::String("tuple".into()));
                    map.insert(
                        "fields".to_owned(),
                        serde_json::Value::Array(items.iter().map(data_to_json).collect()),
                    );
                }
                StructFields::Named(entries) => {
                    map.insert("kind".to_owned(), serde_json::Value::String("named".into()));
                    let mut f = serde_json::Map::new();
                    for (k, v) in entries.iter() {
                        f.insert(k.to_string(), data_to_json(v));
                    }
                    map.insert("fields".to_owned(), serde_json::Value::Object(f));
                }
            }
            serde_json::Value::Object(map)
        }
    }
}

/// Pure typed SSG page metadata extracted exclusively from `@!Page` (`notist/ssg`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageMetadata {
    pub title: Option<String>,
    pub description: Option<String>,
    pub template: Option<String>,
    pub draft: bool,
}

/// Extract typed SSG `@!Page` metadata from `block`'s document attributes
/// (`notist/ssg::Page`). Legacy anonymous `@!{ title, description, template, draft }`
/// keys are intentionally ignored so SSG builds and LSP preview agree 100% (`D5`).
pub fn extract_page_metadata(block: &Block) -> PageMetadata {
    let mut meta = PageMetadata::default();
    if let Some(doc_attrs) = block.doc_attrs() {
        let page_type = crate::ssg_page_type_id();
        for item in doc_attrs.items() {
            if let Data::Struct(id, StructFields::Named(fields)) = item
                && id == &page_type
            {
                for (k, v) in fields.iter() {
                    match (k.as_ref(), v) {
                        ("title", Data::String(s)) if !s.is_empty() => {
                            meta.title = Some(s.to_string());
                        }
                        ("description", Data::String(s)) if !s.is_empty() => {
                            meta.description = Some(s.to_string());
                        }
                        ("template", Data::String(s)) if !s.is_empty() => {
                            meta.template = Some(s.to_string());
                        }
                        ("draft", Data::Bool(b)) => {
                            meta.draft = *b;
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    meta
}

impl Document {
    pub(crate) fn from_block(
        route: Route,
        block: Block,
        site_title: &str,
    ) -> Result<Self, Error> {
        let root = block.sectionize();

        // SSG protocol fields (`title`, `description`, `template`, `draft`) are read
        // EXCLUSIVELY from typed `@!Page` (`notist/ssg`). Legacy anonymous
        // `@!{ title, description, template, draft }` keys are NOT interpreted by SSG.
        // Non-SSG anonymous metadata remains available in `page.attrs` for custom templates.
        let mut attrs: BTreeMap<String, serde_json::Value> = BTreeMap::new();
        let page_meta = extract_page_metadata(&root);

        if let Some(doc_attrs) = root.doc_attrs() {
            let page_type = crate::ssg_page_type_id();
            for item in doc_attrs.items() {
                match item {
                    Data::Dict(entries) => {
                        for (k, v) in entries.iter() {
                            attrs.insert(k.to_string(), data_to_json(v));
                        }
                    }
                    Data::Struct(id, StructFields::Named(fields)) if id == &page_type => {
                        for (k, v) in fields.iter() {
                            match (k.as_ref(), v) {
                                ("title" | "description" | "template", Data::String(s))
                                    if s.is_empty() => {}
                                _ => {
                                    attrs.insert(k.to_string(), data_to_json(v));
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        let typed_title = page_meta.title;
        let typed_description = page_meta.description.unwrap_or_default();
        let typed_template = page_meta.template;
        let typed_draft = page_meta.draft;

        // Collect ONLY DOM-visible anchors (`notist_html::collect_visible_anchors`).
        // Transparent nodes (`Document`, `Divider`, `CodeBlock`, compact list `Paragraph`)
        // never emit DOM `id` attributes and therefore never reserve heading slugs or
        // hide broken `#fragment` links.
        let visible = notist_html::collect_visible_anchors(&root);
        let mut seen_explicit = BTreeSet::new();
        for (id, _) in &visible.explicit_ids {
            if !seen_explicit.insert(id.as_str()) {
                return Err(Error::Message(format!(
                    "{}: duplicate explicit id `{id}`",
                    route.path.display()
                )));
            }
        }
        let heading_ids: Vec<String> = visible.headings.iter().map(|h| h.id.clone()).collect();
        let outline: Vec<Heading> = visible
            .headings
            .into_iter()
            .map(|h| Heading {
                title: h.text,
                anchor: crate::publication::url::fragment(&h.id),
                id: h.id,
                level: i64::from(h.level),
            })
            .collect();
        let ids = visible.all_ids;

        let title = typed_title
            .or_else(|| outline.first().map(|h| h.title.clone()))
            .or_else(|| {
                (route.url == "/" || route.output == Path::new("index.html"))
                    .then(|| site_title.to_owned())
            })
            .unwrap_or_else(|| {
                route
                    .path
                    .file_stem()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            });

        let directory = route
            .path
            .parent()
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let mut ancestors: Vec<_> = route
            .path
            .parent()
            .unwrap()
            .ancestors()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .collect();
        ancestors.reverse();

        let page_root = crate::templates::page_root(&route.output);
        Ok(Self {
            page: Page {
                route,
                title,
                description: typed_description,
                template: typed_template,
                draft: typed_draft,
                attrs,
                headings: outline,
                html: String::new(),
                root: page_root,
                directory,
                ancestors,
            },
            root,
            ids,
            heading_ids,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notist_core::{MemoryFileTree, PackageImportContext, check_project_with_context};
    use std::path::PathBuf;

    #[test]
    fn extracts_explicit_and_generated_heading_ids() {
        let doc = r#"
#import "notist/ssg": Page
@!Page { title: "Doc Title" }

@{ id: "custom" }
# Same title

## Same title

## Same title
"#;
        let mut ctx = PackageImportContext::default();
        let mut tree = MemoryFileTree::new();
        for (rel, src) in crate::virtual_modules() {
            tree.insert(rel, src);
        }
        ctx.mount_notist_tree(&tree);
        let project = check_project_with_context(&[("index.md", doc)], std::sync::Arc::new(ctx)).unwrap();
        let block = project.eval_document("index.md").unwrap();
        let route =
            Route::plan(PathBuf::from("content/index.md"), Path::new("content"), true).unwrap();
        let document = Document::from_block(route, block, "Site").unwrap();
        assert_eq!(document.page.title, "Doc Title");
        assert_eq!(
            document
                .page
                .headings
                .iter()
                .map(|h| h.id.as_str())
                .collect::<Vec<_>>(),
            ["custom", "same-title", "same-title-2"]
        );
    }

    #[test]
    fn extracts_typed_page_description_and_ignores_anonymous_description() {
        let mut ctx = PackageImportContext::default();
        crate::mount_virtual_modules(&mut ctx);
        let ctx = std::sync::Arc::new(ctx);

        // 1. Typed `@!Page { description }` populates `PageMetadata.description` and `Page.description`.
        let typed_doc = r#"
#import "notist/ssg": Page
@!Page { title: "First", description: "Initial summary" }
@!Page { title: "Final" }

Body.
"#;
        let project = check_project_with_context(&[("typed.md", typed_doc)], ctx.clone()).unwrap();
        let block = project.eval_document("typed.md").unwrap();
        let meta = extract_page_metadata(&block);
        assert_eq!(meta.title.as_deref(), Some("Final"));
        assert_eq!(meta.description.as_deref(), Some("Initial summary"));
        let route =
            Route::plan(PathBuf::from("content/typed.md"), Path::new("content"), true).unwrap();
        let document = Document::from_block(route, block, "Site").unwrap();
        assert_eq!(document.page.title, "Final");
        assert_eq!(document.page.description, "Initial summary");

        // 2. Omitted description defaults cleanly to empty string and does not pollute `page.attrs`.
        let omitted_doc = r#"
#import "notist/ssg": Page
@!Page { title: "No Desc" }

Body.
"#;
        let project =
            check_project_with_context(&[("omitted.md", omitted_doc)], ctx.clone()).unwrap();
        let block = project.eval_document("omitted.md").unwrap();
        let route =
            Route::plan(PathBuf::from("content/omitted.md"), Path::new("content"), true).unwrap();
        let document = Document::from_block(route, block, "Site").unwrap();
        assert_eq!(document.page.description, "");
        assert!(!document.page.attrs.contains_key("description"));

        // 3. Anonymous `@!{ description: "..." }` is ignored for `Page.description` (typed-only rule).
        let anon_doc = r#"
@!{ description: "Legacy anonymous description" }

# Plain Heading
"#;
        let project = check_project_with_context(&[("anon.md", anon_doc)], ctx).unwrap();
        let block = project.eval_document("anon.md").unwrap();
        assert_eq!(extract_page_metadata(&block).description, None);
        let route =
            Route::plan(PathBuf::from("content/anon.md"), Path::new("content"), true).unwrap();
        let document = Document::from_block(route, block, "Site").unwrap();
        assert_eq!(document.page.description, "");
        assert_eq!(
            document.page.attrs.get("description"),
            Some(&serde_json::json!("Legacy anonymous description"))
        );
    }
}
