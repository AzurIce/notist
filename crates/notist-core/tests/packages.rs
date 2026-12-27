use notist_core::{
    BlockKind, CheckedProject, Data, MemoryFileTree, Package, PackageId, PackageImportContext,
    PackageManifest, PackageResolver, ProjectDiagnosticKind, ResolveError, ResolvedImport,
    StructFields, TypeError, TypeId, Value, check_project, check_project_with_context,
    exp_agents_human_type_id, exp_agents_note_type_id, exp_agents_readonly_type_id,
    load_package_graph, load_package_graph_with_notist_modules,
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
        let rel_path = target_pkg.resolve_subpath(specifier, sub)?;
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
fn core_has_no_hardcoded_ssg_or_book_and_mounts_notist_virtual_modules_cleanly() {
    let doc_source = r#"
@!ssg.Page { title: "Built-In Docs", draft: true }
#import "notist/ssg" as ssg
#import "notist/ssg/book" as book

- @book.Collapsed [Chapter](chap.md)
"#;

    // 1. Without mounting virtual modules, `notist-core` has ZERO hardcoded `ssg`/`book` definitions.
    let unmounted_diags =
        check_project_with_context(&[("doc.md", doc_source)], Default::default()).unwrap_err();
    assert!(
        unmounted_diags.iter().any(|d| matches!(
            &d.kind,
            ProjectDiagnosticKind::Type {
                error: TypeError::MissingModule(m),
                ..
            } if m == "notist/ssg"
        )),
        "expected MissingModule(\"notist/ssg\"), got: {unmounted_diags:?}"
    );
    assert!(
        unmounted_diags.iter().any(|d| matches!(
            &d.kind,
            ProjectDiagnosticKind::Type {
                error: TypeError::MissingModule(m),
                ..
            } if m == "notist/ssg/book"
        )),
        "expected MissingModule(\"notist/ssg/book\"), got: {unmounted_diags:?}"
    );

    // 2. Mounting virtual `.not` files under `"notist"` resolves via the unified `<pkg>/<subpath>` rule.
    let mut ctx = PackageImportContext::default();
    ctx.mount_notist_modules([
        (
            "ssg/lib.not",
            "struct Page { title: String = \"\", template: String = \"\", draft: Bool = false }\n",
        ),
        ("ssg/book.not", "struct Collapsed;\n"),
    ]);
    assert!(ctx.notist_module_source("notist/ssg/lib.not").is_some());
    assert!(ctx.notist_module_source("notist/ssg/book.not").is_some());
    assert!(ctx.notist_module_source("notist/book/lib.not").is_none());

    let project = check_project_with_context(&[("doc.md", doc_source)], Arc::new(ctx.clone()))
        .expect("mounted notist virtual modules check cleanly");
    let block = project.eval_document("doc.md").expect("evals cleanly");
    assert!(
        block
            .doc_attrs()
            .unwrap()
            .has_typed(&TypeId::new("notist/ssg/lib.not", "Page"))
    );

    // 3. Legacy removed `"notist/book"` fails cleanly with `MissingModule`.
    let legacy_doc = "#import \"notist/book\": Collapsed\n\nHello\n";
    let legacy_diags =
        check_project_with_context(&[("legacy.md", legacy_doc)], Arc::new(ctx)).unwrap_err();
    assert!(
        legacy_diags.iter().any(|d| matches!(
            &d.kind,
            ProjectDiagnosticKind::Type {
                error: TypeError::MissingModule(m),
                ..
            } if m == "notist/book"
        )),
        "expected MissingModule(\"notist/book\"), got: {legacy_diags:?}"
    );

    // 4. Mounting via `load_package_graph_with_notist_modules` works identically.
    let root_id = PackageId::path(".");
    let root = mem_pkg(
        root_id.clone(),
        "root",
        "lib.not",
        &[],
        &[(
            "lib.not",
            "import \"notist/ssg\": Page;\nimport \"notist/ssg/book\": Collapsed;\nfn make_page() -> Page { Page { title: \"From Graph\" } }\n",
        )],
    );
    let resolver = MapResolver::new([root]);
    let loaded = load_package_graph_with_notist_modules(
        &resolver,
        &root_id,
        &["lib.not"],
        [
            (
                "ssg/lib.not",
                "struct Page { title: String = \"\", template: String = \"\", draft: Bool = false }\n",
            ),
            ("ssg/book.not", "struct Collapsed;\n"),
        ],
    )
    .expect("graph with mounted notist modules loads");
    let sources: Vec<(&str, &str)> = loaded
        .modules
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_ref()))
        .collect();
    let checked =
        check_project_with_context(&sources, Arc::new(loaded.context)).expect("graph checks");
    let page_val = checked.call("lib.not", "make_page", &[]).unwrap();
    match page_val {
        Value::Struct(sv) => {
            assert_eq!(sv.type_id, TypeId::new("notist/ssg/lib.not", "Page"));
        }
        other => panic!("expected Value::Struct(Page), got {other:?}"),
    }
}

#[test]
fn third_party_cannot_claim_reserved_notist_package_name_or_alias() {
    // Package ID `"notist"` is reserved.
    let fake_id = PackageId::notist();
    let fake = mem_pkg(fake_id.clone(), "notist", "lib.not", &[], &[("lib.not", "")]);
    let resolver = MapResolver::new([fake]);
    let err = load_package_graph(&resolver, &fake_id, &["lib.not"]).unwrap_err();
    assert!(
        err.to_string().contains("reserved"),
        "expected reserved package error, got: {err}"
    );

    // Package manifest name `"notist"` is reserved even with a path PackageId.
    let named_id = PackageId::path("fake-notist");
    let named = mem_pkg(
        named_id.clone(),
        "notist",
        "lib.not",
        &[],
        &[("lib.not", "")],
    );
    let resolver = MapResolver::new([named]);
    let err = load_package_graph(&resolver, &named_id, &["lib.not"]).unwrap_err();
    assert!(
        err.to_string().contains("reserved"),
        "expected reserved name error, got: {err}"
    );

    // Dependency alias `"notist"` is reserved.
    let dep_id = PackageId::path("dep");
    let dep = mem_pkg(dep_id.clone(), "dep", "lib.not", &[], &[("lib.not", "")]);
    let root_id = PackageId::path("root");
    let root = mem_pkg(
        root_id.clone(),
        "root",
        "lib.not",
        &[("notist", dep_id)],
        &[("lib.not", "")],
    );
    let resolver = MapResolver::new([dep, root]);
    let err = load_package_graph(&resolver, &root_id, &["lib.not"]).unwrap_err();
    assert!(
        err.to_string().contains("reserved"),
        "expected reserved alias error, got: {err}"
    );
}

#[test]
fn unified_extensionless_package_submodule_resolution_and_ambiguity() {
    let ui_id = PackageId::git("https://github.com/acme/ui", "ui");
    let ui = mem_pkg(
        ui_id.clone(),
        "ui",
        "lib.not",
        &[],
        &[
            ("lib.not", "fn root_name() -> String { \"root\" }\n"),
            ("card.not", "fn kind() -> String { \"card-file\" }\n"),
            (
                "layout/grid/lib.not",
                "fn kind() -> String { \"grid-dir\" }\n",
            ),
            ("dup.not", "fn which() -> String { \"file\" }\n"),
            ("dup/lib.not", "fn which() -> String { \"dir\" }\n"),
        ],
    );

    let root_id = PackageId::path(".");
    let root = mem_pkg(
        root_id.clone(),
        "root",
        "lib.not",
        &[("ui", ui_id.clone())],
        &[(
            "lib.not",
            r#"
import "ui" as ui;
import "ui/card" as card;
import "ui/layout/grid" as grid;
import "ui/dup.not" as dup_file;
import "ui/dup/lib.not" as dup_dir;

fn summary() -> String {
    ui.root_name() + ":" + card.kind() + ":" + grid.kind() + ":" + dup_file.which() + ":" + dup_dir.which()
}
"#,
        )],
    );

    let resolver = MapResolver::new([ui.clone(), root]);
    let project = compile_graph_with_doc(&root_id, &resolver, None);
    let val = project.call("lib.not", "summary", &[]).expect("calls cleanly");
    assert!(
        matches!(val, Value::String(ref s) if s.as_ref() == "root:card-file:grid-dir:file:dir"),
        "unexpected result: {val:?}"
    );

    // Ambiguous extensionless import (`dup.not` AND `dup/lib.not` both exist) emits clear error.
    let amb_root_id = PackageId::path("amb");
    let amb_root = mem_pkg(
        amb_root_id.clone(),
        "amb",
        "lib.not",
        &[("ui", ui_id.clone())],
        &[("lib.not", "import \"ui/dup\" as dup;\n")],
    );
    let amb_resolver = MapResolver::new([ui.clone(), amb_root]);
    let resolve_err = amb_resolver.resolve(&amb_root_id, "ui/dup").unwrap_err();
    assert!(
        matches!(resolve_err, ResolveError::AmbiguousSubmodule { .. }),
        "expected AmbiguousSubmodule, got: {resolve_err:?}"
    );

    let loaded = load_package_graph(&amb_resolver, &amb_root_id, &["lib.not"]).unwrap();
    let sources: Vec<(&str, &str)> = loaded
        .modules
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_ref()))
        .collect();
    let diags = check_project_with_context(&sources, Arc::new(loaded.context)).unwrap_err();
    assert!(
        diags.iter().any(|d| matches!(
            &d.kind,
            ProjectDiagnosticKind::Type {
                error: TypeError::PackageResolve(msg),
                ..
            } if msg.contains("ambiguous") && msg.contains("dup.not") && msg.contains("dup/lib.not")
        )),
        "expected ambiguity diagnostic, got: {diags:?}"
    );

    // Missing submodule emits `MissingModule`.
    let miss_root_id = PackageId::path("miss");
    let miss_root = mem_pkg(
        miss_root_id.clone(),
        "miss",
        "lib.not",
        &[("ui", ui_id)],
        &[("lib.not", "import \"ui/nonexistent\" as n;\n")],
    );
    let miss_resolver = MapResolver::new([ui, miss_root]);
    let loaded = load_package_graph(&miss_resolver, &miss_root_id, &["lib.not"]).unwrap();
    let sources: Vec<(&str, &str)> = loaded
        .modules
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_ref()))
        .collect();
    let diags = check_project_with_context(&sources, Arc::new(loaded.context)).unwrap_err();
    assert!(
        diags.iter().any(|d| matches!(
            &d.kind,
            ProjectDiagnosticKind::Type {
                error: TypeError::MissingModule(m),
                ..
            } if m == "ui/nonexistent"
        )),
        "expected MissingModule(\"ui/nonexistent\"), got: {diags:?}"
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

#[test]
fn builtin_notist_exp_agents_is_mounted_by_default_and_coexists_with_host_modules() {
    // 1. Named imports (`Human`, `Readonly`, `Note`) work out of the box via `check_project`
    //    without any manual virtual module mounting.
    let named_doc = r#"
#import "notist/exp/agents": Human, Readonly, Note
@!Human
@!Note("Document owned by human reviewer")

@Readonly
# Locked Section

@Note("Do not auto-edit this paragraph")
Protected body text.
"#;
    let project = check_project(&[("named.md", named_doc)]).expect("notist/exp/agents checks");
    let block = project.eval_document("named.md").expect("evals cleanly");

    let doc_attrs = block.doc_attrs().expect("expected doc attrs");
    let human_id = TypeId::new("notist/exp/agents.not", "Human");
    let readonly_id = TypeId::new("notist/exp/agents.not", "Readonly");
    let note_id = TypeId::new("notist/exp/agents.not", "Note");
    assert_eq!(human_id, exp_agents_human_type_id());
    assert_eq!(readonly_id, exp_agents_readonly_type_id());
    assert_eq!(note_id, exp_agents_note_type_id());
    assert!(doc_attrs.has_typed(&human_id));
    assert!(doc_attrs.has_typed(&note_id));

    let note_doc_item = doc_attrs
        .items()
        .iter()
        .find(|item| matches!(item, Data::Struct(id, _) if id == &note_id))
        .expect("expected @!Note in doc attrs");
    assert_eq!(
        note_doc_item,
        &Data::Struct(
            note_id.clone(),
            StructFields::Tuple(Arc::from([Data::String(Arc::from(
                "Document owned by human reviewer"
            ))]))
        )
    );

    let BlockKind::Document(body) = &block.node().kind else {
        panic!("expected Document root, got {:?}", block.node().kind);
    };
    let BlockKind::Fragment(children) = &body.node().kind else {
        panic!("expected Fragment body, got {:?}", body.node().kind);
    };
    assert!(
        children
            .iter()
            .any(|b| b.node().attrs.has_typed(&readonly_id)),
        "expected @Readonly on heading block"
    );
    assert!(
        children.iter().any(|b| {
            b.node().attrs.items().iter().any(|item| {
                item == &Data::Struct(
                    note_id.clone(),
                    StructFields::Tuple(Arc::from([Data::String(Arc::from(
                        "Do not auto-edit this paragraph"
                    ))])),
                )
            })
        }),
        "expected @Note(\"...\") on paragraph block"
    );

    // 2. Namespace alias import (`as agents`) works identically.
    let alias_doc = r#"
#import "notist/exp/agents" as agents
@!agents.Human
@!agents.Note("Alias note")

@agents.Readonly
Hello from alias.
"#;
    let alias_project = check_project(&[("alias.md", alias_doc)]).expect("alias import checks");
    let alias_block = alias_project.eval_document("alias.md").expect("evals");
    let alias_doc_attrs = alias_block.doc_attrs().expect("expected doc attrs");
    assert!(alias_doc_attrs.has_typed(&human_id));
    assert!(alias_doc_attrs.has_typed(&note_id));

    // 3. Mounting additional virtual modules (`ssg/lib.not`, `ssg/book.not`) onto the default
    //    context merges cleanly into `PackageId::notist()` without dropping `exp/agents.not`.
    let mut merged_ctx = PackageImportContext::default();
    let mut ssg_tree = MemoryFileTree::new();
    ssg_tree.insert(
        "ssg/lib.not",
        "struct Page { title: String = \"\", description: String = \"\", template: String = \"\", draft: Bool = false }\n",
    );
    ssg_tree.insert("ssg/book.not", "struct Collapsed;\n");
    merged_ctx.mount_notist_tree(&ssg_tree);

    assert!(merged_ctx.notist_module_source("notist/exp/agents.not").is_some());
    assert!(merged_ctx.notist_module_source("notist/ssg/lib.not").is_some());
    assert!(merged_ctx.notist_module_source("notist/ssg/book.not").is_some());
    assert!(merged_ctx.package_path_exists(&PackageId::notist(), "exp/agents.not"));
    assert!(merged_ctx.package_path_exists(&PackageId::notist(), "ssg/lib.not"));
    assert!(merged_ctx.package_path_exists(&PackageId::notist(), "ssg/book.not"));

    let combined_doc = r#"
#import "notist/ssg": Page
#import "notist/exp/agents": Human, Note
@!Page { title: "Combined", description: "Both builtins" }
@!Human
@!Note("Keep intact")

Body.
"#;
    let combined = check_project_with_context(&[("combined.md", combined_doc)], Arc::new(merged_ctx))
        .expect("combined ssg + exp/agents checks cleanly");
    let combined_block = combined.eval_document("combined.md").expect("evals");
    let combined_attrs = combined_block.doc_attrs().unwrap();
    assert!(combined_attrs.has_typed(&TypeId::new("notist/ssg/lib.not", "Page")));
    assert!(combined_attrs.has_typed(&human_id));
    assert!(combined_attrs.has_typed(&note_id));
}

#[test]
fn builtin_notist_view_is_mounted_by_default_and_coexists_with_ssg() {
    let mut ctx = PackageImportContext::default();
    let mut ssg_tree = MemoryFileTree::new();
    ssg_tree.insert(
        "ssg/lib.not",
        "struct Page { title: String = \"\", description: String = \"\", template: String = \"\", draft: Bool = false }\n",
    );
    ctx.mount_notist_tree(&ssg_tree);

    let doc = r#"
#import "notist/view": View
#import "notist/ssg": Page
@!Page { title: "Timeline Note" }
@!View { title: "Timeline", entry: p"./dist/timeline.js" }
@!View { id: "slides", title: "Slides", entry: p"/views/slides.js" }

# Body
"#;
    let project = check_project_with_context(&[("docs/demo.md", doc)], Arc::new(ctx))
        .expect("notist/view + notist/ssg check cleanly");
    let block = project.eval_document("docs/demo.md").expect("evals cleanly");
    let doc_attrs = block.doc_attrs().expect("expected doc attrs");

    let view_id = notist_core::view_type_id();
    assert_eq!(view_id, TypeId::new("notist/view/lib.not", "View"));
    assert!(doc_attrs.has_typed(&TypeId::new("notist/ssg/lib.not", "Page")));

    let views = doc_attrs.typed(&view_id);
    assert_eq!(views.len(), 2);
    assert_eq!(views[0].field("id"), Some(&Data::String(Arc::from(""))));
    assert_eq!(
        views[0].field("title"),
        Some(&Data::String(Arc::from("Timeline")))
    );
    assert_eq!(
        views[0].field("entry"),
        Some(&Data::Path(
            notist_core::ResourcePath::from_canonical("docs/dist/timeline.js").unwrap()
        ))
    );
    assert_eq!(
        views[1].field("id"),
        Some(&Data::String(Arc::from("slides")))
    );
    assert_eq!(
        views[1].field("title"),
        Some(&Data::String(Arc::from("Slides")))
    );
    assert_eq!(
        views[1].field("entry"),
        Some(&Data::Path(
            notist_core::ResourcePath::from_canonical("views/slides.js").unwrap()
        ))
    );
}
