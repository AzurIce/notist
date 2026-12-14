use crate::{Diagnostic, Error, Route, SourceDiagnostic};
use notist_core::{Block, BlockKind, Data, StructFields};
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

fn collect_headings(
    block: &Block,
    ids: &mut BTreeSet<String>,
    heading_ids: &mut Vec<String>,
    out: &mut Vec<Heading>,
) {
    match &block.node().kind {
        BlockKind::Document(body) => {
            collect_headings(body, ids, heading_ids, out);
        }
        BlockKind::Fragment(children) => {
            for child in children.iter() {
                collect_headings(child, ids, heading_ids, out);
            }
        }
        BlockKind::Heading { level, title } => {
            let title_text = title.plain_text();
            let explicit = match block.node().attrs.get("id") {
                Some(Data::String(id)) => Some(id.to_string()),
                _ => None,
            };
            let id = explicit.unwrap_or_else(|| {
                let base = notist_core::heading_slug(&title_text);
                let mut candidate = base.clone();
                let mut n = 2;
                while !ids.insert(candidate.clone()) {
                    candidate = format!("{base}-{n}");
                    n += 1;
                }
                candidate
            });
            ids.insert(id.clone());
            heading_ids.push(id.clone());
            out.push(Heading {
                title: title_text,
                anchor: crate::publication::url::fragment(&id),
                id,
                level: i64::from(*level),
            });
        }
        BlockKind::Section { heading, body } => {
            if let BlockKind::Heading { level, title } = &heading.node().kind {
                let title_text = title.plain_text();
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
                    let base = notist_core::heading_slug(&title_text);
                    let mut candidate = base.clone();
                    let mut n = 2;
                    while !ids.insert(candidate.clone()) {
                        candidate = format!("{base}-{n}");
                        n += 1;
                    }
                    candidate
                });
                ids.insert(id.clone());
                heading_ids.push(id.clone());
                out.push(Heading {
                    title: title_text,
                    anchor: crate::publication::url::fragment(&id),
                    id,
                    level: i64::from(*level),
                });
            } else {
                collect_headings(heading, ids, heading_ids, out);
            }
            collect_headings(body, ids, heading_ids, out);
        }
        BlockKind::Callout { body, .. }
        | BlockKind::Quote(body)
        | BlockKind::Div(body)
        | BlockKind::SectionBox(body) => {
            collect_headings(body, ids, heading_ids, out);
        }
        BlockKind::List { items, .. } => {
            for item in items.iter() {
                collect_headings(item, ids, heading_ids, out);
            }
        }
        BlockKind::Custom(custom) => {
            fn walk_cv(
                val: &notist_core::CustomValue,
                ids: &mut BTreeSet<String>,
                heading_ids: &mut Vec<String>,
                out: &mut Vec<Heading>,
            ) {
                match val {
                    notist_core::CustomValue::Block(b) => {
                        collect_headings(b, ids, heading_ids, out);
                    }
                    notist_core::CustomValue::List(items) => {
                        for item in items.iter() {
                            walk_cv(item, ids, heading_ids, out);
                        }
                    }
                    _ => {}
                }
            }
            for (_, val) in custom.props.iter() {
                walk_cv(val, ids, heading_ids, out);
            }
            if let Some(slot) = &custom.default_slot {
                walk_cv(slot, ids, heading_ids, out);
            }
        }
        BlockKind::Paragraph(_)
        | BlockKind::CodeBlock { .. }
        | BlockKind::Table { .. }
        | BlockKind::Math(_)
        | BlockKind::Divider => {}
    }
}

impl Document {
    pub(crate) fn from_block(
        route: Route,
        block: Block,
        site_title: &str,
    ) -> Result<Self, Error> {
        let root = block.sectionize();

        let mut attrs: BTreeMap<String, serde_json::Value> = BTreeMap::new();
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
                            if (k.as_ref() == "title" || k.as_ref() == "template")
                                && matches!(v, Data::String(s) if s.is_empty())
                            {
                                continue;
                            }
                            attrs.insert(k.to_string(), data_to_json(v));
                        }
                    }
                    _ => {}
                }
            }
        }
        for key in ["title", "template"] {
            if attrs.get(key).is_some_and(|v| !v.is_string()) {
                return Err(Error::Message(format!(
                    "{}: document `{key}` must be a string",
                    route.path.display()
                )));
            }
        }

        let mut ids = BTreeSet::new();
        for (id, _) in root.ids() {
            if !ids.insert(id.to_string()) {
                return Err(Error::Message(format!(
                    "{}: duplicate explicit id `{id}`",
                    route.path.display()
                )));
            }
        }
        let mut heading_ids = Vec::new();
        let mut outline = Vec::new();
        collect_headings(&root, &mut ids, &mut heading_ids, &mut outline);

        let title = attrs
            .get("title")
            .and_then(|v| v.as_str())
            .map(str::to_owned)
            .or_else(|| outline.first().map(|h| h.title.clone()))
            .or_else(|| (route.url == "/").then(|| site_title.to_owned()))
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
    use notist_core::check_project;
    use std::path::PathBuf;

    #[test]
    fn extracts_explicit_and_generated_heading_ids() {
        let doc = r#"
@!{ title: "Doc Title" }

@{ id: "custom" }
# Same title

## Same title

## Same title
"#;
        let project = check_project(&[("index.md", doc)]).unwrap();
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
}
