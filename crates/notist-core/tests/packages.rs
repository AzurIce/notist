use notist_core::{
    CheckedProject, Data, MemoryFileTree, Package, PackageId, PackageManifest, PackageResolver,
    ProjectDiagnosticKind, ResolveError, ResolvedImport, TypeError, Value, builtin_package_source,
    check_project_with_context, load_package_graph,
};
use std::collections::BTreeMap;
use std::sync::Arc;

struct MapResolver {
    packages: BTreeMap<PackageId, Arc<Package>>,
}

impl MapResolver {
    fn new(packages: impl IntoIterator<Item = Package>) -> Self {
        Self {
            packages: packages
                .into_iter()
                .map(|p| (p.id.clone(), Arc::new(p)))
                .collect(),
        }
    }
}

impl PackageResolver for MapResolver {
    fn resolve(&self, from: &PackageId, specifier: &str) -> Result<ResolvedImport, ResolveError> {
        let pkg = self.load_package(from)?;
        let (alias, sub) = match specifier.split_once('/') {
            Some((a, r)) => (a, Some(r)),
            None => (specifier, None),
        };
        let target_id = pkg
            .manifest
            .dependencies
            .get(alias)
            .ok_or_else(|| ResolveError::UnknownPackage {
                from: from.clone(),
                alias: alias.to_owned(),
            })?;
        let target_pkg = self.load_package(target_id)?;
        let rel_path = sub
            .unwrap_or(target_pkg.manifest.entry.as_str())
            .to_owned();
        Ok(ResolvedImport {
            package: target_id.clone(),
            rel_path,
        })
    }

    fn load_package(&self, id: &PackageId) -> Result<Arc<Package>, ResolveError> {
        self.packages
            .get(id)
            .cloned()
            .ok_or_else(|| ResolveError::Io(format!("missing test package `{id}`")))
    }
}

fn mem_pkg(
    id: PackageId,
    name: &str,
    entry: &str,
    deps: &[(&str, PackageId)],
    files: &[(&str, &str)],
) -> Package {
    let mut tree = MemoryFileTree::new();
    for (p, src) in files {
        tree.insert(p, *src);
    }
    Package {
        id,
        manifest: PackageManifest {
            name: name.to_owned(),
            version: Some("0.1.0".to_owned()),
            entry: entry.to_owned(),
            dependencies: deps
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect(),
            components: Vec::new(),
        },
        files: Arc::new(tree),
    }
}

fn compile_graph_with_doc(
    root: &PackageId,
    resolver: &dyn PackageResolver,
    doc: Option<(&str, &str)>,
) -> CheckedProject {
    let loaded =
        load_package_graph(resolver, root, &["lib.not"]).expect("package graph loads cleanly");
    let mut sources: Vec<(&str, &str)> = loaded
        .modules
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_ref()))
        .collect();
    if let Some((path, src)) = doc {
        sources.push((path, src));
    }
    check_project_with_context(&sources, Arc::new(loaded.context)).expect("graph typechecks cleanly")
}

#[test]
fn canonical_type_id_equivalence_across_aliases_and_alias_isolation() {
    let pele_id = PackageId::git("https://github.com/acme/pele", "pele");
    let pele = mem_pkg(
        pele_id.clone(),
        "pele",
        "lib.not",
        &[],
        &[(
            "lib.not",
            "struct Card { title: String = \"untitled\" }\nfn render_card(c: Card) -> String { c.title }\n",
        )],
    );

    let wrapper_id = PackageId::path("wrapper");
    let wrapper = mem_pkg(
        wrapper_id.clone(),
        "wrapper",
        "lib.not",
        &[("diagram", pele_id.clone())],
        &[(
            "lib.not",
            "import \"diagram\" as diagram;\nfn accept(c: diagram.Card) -> String { diagram.render_card(c) }\n",
        )],
    );

    let root_id = PackageId::path(".");
    let root = mem_pkg(
        root_id.clone(),
        "root",
        "lib.not",
        &[("pele", pele_id.clone()), ("wrapper", wrapper_id.clone())],
        &[(
            "lib.not",
            "import \"pele\" as pele;\nimport \"wrapper\" as wrapper;\nfn run() -> String {\n    let card = pele.Card { title: \"Same Type\" };\n    wrapper.accept(card)\n}\n",
        )],
    );

    let resolver = MapResolver::new([pele, wrapper, root]);
    let doc_src = "#import \"pele\" as p\n\n@p.Card { title: \"Hi\" }\nHello\n";
    let project = compile_graph_with_doc(&root_id, &resolver, Some(("doc.md", doc_src)));
    let val = project.call("lib.not", "run", &[]).expect("calls cleanly");
    assert!(matches!(val, Value::String(ref s) if s.as_ref() == "Same Type"));

    // Struct TypeId uses canonical git PackageId regardless of local alias.
    let doc = project.eval_document("doc.md").unwrap();
    let body = doc.doc_body();
    let expected_mod = format!("{}/lib.not", pele_id.as_str());
    match body.node().attrs.items().first().unwrap() {
        Data::Struct(tid, _) => {
            assert_eq!(tid.module.as_ref(), expected_mod);
            assert_eq!(tid.name.as_ref(), "Card");
        }
        other => panic!("expected Data::Struct, got {other:?}"),
    }

    // Alias isolation: `root` cannot import `wrapper`'s `diagram` alias!
    let leak_id = PackageId::path("leak-root");
    let leak_root = mem_pkg(
        leak_id.clone(),
        "leak-root",
        "lib.not",
        &[("wrapper", wrapper_id.clone())],
        &[("lib.not", "import \"diagram\" as d;\n")],
    );
    let leak_pele = (*resolver.load_package(&pele_id).unwrap()).clone();
    let leak_wrapper = (*resolver.load_package(&wrapper_id).unwrap()).clone();
    let leak_resolver = MapResolver::new([leak_pele, leak_wrapper, leak_root]);
    let loaded = load_package_graph(&leak_resolver, &leak_id, &["lib.not"]).unwrap();
    let sources: Vec<(&str, &str)> = loaded
        .modules
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_ref()))
        .collect();
    let diags = check_project_with_context(&sources, Arc::new(loaded.context)).unwrap_err();
    assert!(diags.iter().any(|d| matches!(
        &d.kind,
        ProjectDiagnosticKind::Type {
            error: TypeError::MissingModule(_),
            ..
        }
    )));
}

#[test]
fn builtins_are_embedded_pure_in_memory_and_third_party_cannot_claim_notist_namespace() {
    assert!(builtin_package_source("notist/ssg/lib.not").is_some());
    assert!(builtin_package_source("notist/book/lib.not").is_some());

    let doc_source = r#"
@!ssg.Page { title: "Built-In Docs", draft: true }
#import "notist/ssg" as ssg
#import "notist/book" as book

- @book.Collapsed [Chapter](chap.md)
"#;
    let project = check_project_with_context(&[("doc.md", doc_source)], Default::default())
        .expect("builtins check purely in memory without Notist.toml");
    let block = project.eval_document("doc.md").expect("evals cleanly");
    assert!(
        block
            .doc_attrs()
            .unwrap()
            .has_typed(&notist_core::ssg_page_type_id())
    );

    // Reserved namespace guard: third-party package cannot declare `notist/custom`.
    let fake_id = PackageId::builtin("custom");
    let fake = mem_pkg(fake_id.clone(), "custom", "lib.not", &[], &[("lib.not", "")]);
    let resolver = MapResolver::new([fake]);
    let err = load_package_graph(&resolver, &fake_id, &["lib.not"]).unwrap_err();
    assert!(
        err.to_string().contains("reserved"),
        "expected reserved namespace error, got: {err}"
    );
}

#[test]
fn detects_cyclic_package_dependencies() {
    let a_id = PackageId::path("a");
    let b_id = PackageId::path("b");
    let a = mem_pkg(
        a_id.clone(),
        "a",
        "lib.not",
        &[("b", b_id.clone())],
        &[("lib.not", "fn a() -> Int { 1 }\n")],
    );
    let b = mem_pkg(
        b_id.clone(),
        "b",
        "lib.not",
        &[("a", a_id.clone())],
        &[("lib.not", "fn b() -> Int { 2 }\n")],
    );
    let resolver = MapResolver::new([a, b]);
    let err = load_package_graph(&resolver, &a_id, &["lib.not"]).unwrap_err();
    assert!(matches!(err, ResolveError::DependencyCycle { .. }), "{err}");
}
