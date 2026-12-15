use notist_core::{
    CustomValue, Data, DataHost, ExecutionError, ProjectDiagnosticKind, ResourcePath, Type,
    TypeError, Value, check_project, eval_expr, parse,
};
use std::collections::HashMap;

struct MapHost {
    texts: HashMap<String, String>,
    jsons: HashMap<String, Data>,
}

impl MapHost {
    fn new(texts: &[(&str, &str)], jsons: &[(&str, &str)]) -> Self {
        Self {
            texts: texts
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            jsons: jsons
                .iter()
                .map(|(k, v)| ((*k).to_owned(), Data::parse(v).expect("valid json")))
                .collect(),
        }
    }
}

impl DataHost for MapHost {
    fn read_json(&self, path: &ResourcePath) -> Result<Data, String> {
        self.jsons
            .get(path.as_str())
            .cloned()
            .ok_or_else(|| format!("missing json `{path}`"))
    }

    fn read_text(&self, path: &ResourcePath) -> Result<String, String> {
        self.texts
            .get(path.as_str())
            .cloned()
            .ok_or_else(|| format!("missing text `{path}`"))
    }
}

#[test]
fn lexes_and_validates_path_literals_while_keeping_p_non_reserved() {
    // `p` is NOT a reserved keyword: variables, parameters, and functions named `p` work.
    let ok = r#"
fn p(p: Path) -> Path {
    let other_p = p"./a.json";
    let special = p"./dir/数据 #1?v=2 100% \"quoted\".json";
    if p == other_p { special } else { p }
}
"#;
    let parsed = parse(ok);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);

    // Static rejection of invalid path literals at parse time.
    for (bad_lit, needle) in [
        (r#"p"""#, "empty"),
        (r#"p"a\\b.json""#, "backslash"),
        (r#"p"a\nb.json""#, "control"),
        (r#"p"a\tb.json""#, "control"),
        (r#"p"https://example.com/a.json""#, "URL scheme"),
        (r#"p"http://example.com/a.json""#, "URL scheme"),
        (r#"p"mailto:user@example.com""#, "URL scheme"),
        (r#"p"file:///etc/passwd""#, "URL scheme"),
        (r#"p"C:/Users/a.json""#, "Windows drive"),
        (r#"p"d:relative.json""#, "Windows drive"),
    ] {
        let src = format!("fn bad() -> Path {{ {bad_lit} }}");
        let res = parse(&src);
        assert!(
            !res.diagnostics.is_empty(),
            "expected parse error for {bad_lit}"
        );
        assert!(
            res.diagnostics
                .iter()
                .any(|d| d.message.to_lowercase().contains(&needle.to_lowercase())),
            "for {bad_lit}, got {:?}",
            res.diagnostics
        );
    }

    // Multiline / unclosed path literal rejected.
    let unclosed = parse("fn bad() -> Path { p\"line1\nline2\" }");
    assert!(!unclosed.diagnostics.is_empty());
}

#[test]
fn path_anchoring_forwarding_defaults_and_escape_rejection() {
    let lib = r#"
struct Config {
    source: Path = p"./default-from-struct.json",
}

fn identity(src: Path) -> Path {
    src
}

fn from_module_body() -> Path {
    p"./body.json"
}

fn with_default(src: Path = p"./default.json") -> Path {
    identity(src)
}

fn struct_default() -> Path {
    let c = Config {};
    c.source
}

fn root_relative() -> Path {
    p"/assets//sub/../logo.png"
}

fn view(source: Path) -> Block;
"#;
    let caller = r#"
#import "../components/lib.not" as lib

#lib.view(lib.identity(p"./item-assembly.json.gz"))
#lib.view(lib.from_module_body())
#lib.view(lib.with_default())
#lib.view(lib.with_default(p"../shared/custom.json"))
#lib.view(lib.struct_default())
#lib.view(lib.root_relative())
"#;

    let project = check_project(&[
        ("components/lib.not", lib),
        ("docs/render-inventory.md", caller),
    ])
    .expect("checks");

    let block = project
        .eval_document("docs/render-inventory.md")
        .expect("evals");

    let mut seen = Vec::new();
    if let notist_core::BlockKind::Fragment(children) = &block.doc_body().node().kind {
        for child in children.iter() {
            if let notist_core::BlockKind::Custom(custom) = &child.node().kind
                && let Some((_, CustomValue::Path(p))) = custom.props.first()
            {
                seen.push(p.as_str().to_owned());
            }
        }
    }
    assert_eq!(
        seen,
        vec![
            "docs/item-assembly.json.gz",
            "components/body.json",
            "components/default.json",
            "shared/custom.json",
            "components/default-from-struct.json",
            "assets/logo.png",
        ]
    );

    // Escaping workspace logical root via `..` fails statically at check time.
    let esc_doc = check_project(&[
        ("components/lib.not", lib),
        (
            "docs/bad.md",
            "#import \"../components/lib.not\" as lib\n#lib.view(p\"../../escape.json\")\n",
        ),
    ])
    .expect_err("relative escape must fail statically");
    assert!(
        esc_doc.iter().any(|d| matches!(
            &d.kind,
            ProjectDiagnosticKind::Type {
                error: TypeError::InvalidPath { .. },
                ..
            }
        )),
        "got {esc_doc:?}"
    );

    let esc_root = check_project(&[(
        "mod.not",
        "fn bad() -> Path { p\"/../escape.json\" }",
    )])
    .expect_err("root-relative escape must fail statically");
    assert!(
        esc_root.iter().any(|d| matches!(
            &d.kind,
            ProjectDiagnosticKind::Type {
                error: TypeError::InvalidPath { .. },
                ..
            }
        )),
        "got {esc_root:?}"
    );
}

#[test]
fn path_equality_join_and_strict_isolation_from_string() {
    let src = r#"
fn check_eq() -> Bool {
    let a = p"./sub/../item.json";
    let b = p"/docs/item.json";
    let c = p"./other.json";
    a == b && a != c
}

fn check_join(name: String) -> Path {
    p".".join(name + ".json")
}

fn check_join_nested() -> Path {
    p"/assets/icons".join("../logo.png")
}

fn bad_join_abs() -> Path {
    p".".join("/abs.json")
}

fn bad_join_escape() -> Path {
    p".".join("../../escape.json")
}

fn bad_join_url() -> Path {
    p".".join("https://example.com/a.json")
}
"#;
    let project = check_project(&[("docs/mod.not", src)]).expect("checks");

    assert!(matches!(
        project.run("docs/mod.not", "check_eq").unwrap(),
        Value::Bool(true)
    ));
    let joined: ResourcePath = project
        .call("docs/mod.not", "check_join", &[Value::from("assembly")])
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(joined.as_str(), "docs/assembly.json");

    let nested: ResourcePath = project
        .run("docs/mod.not", "check_join_nested")
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(nested.as_str(), "assets/logo.png");

    for entry in ["bad_join_abs", "bad_join_escape", "bad_join_url"] {
        let err = project
            .run("docs/mod.not", entry)
            .expect_err("invalid join must error");
        assert!(
            matches!(err, ExecutionError::InvalidPath { .. }),
            "for {entry}: {err:?}"
        );
    }

    // Strict zero implicit conversion between Path and String.
    for bad in [
        "fn f() -> String { p\"./a.json\" }",
        "fn f() -> Path { \"./a.json\" }",
        "fn f() -> String { p\"./a.json\" + \".bak\" }",
        "fn f() -> Bool { p\"./a.json\" < p\"./b.json\" }",
        "fn f() -> Bool { p\"./a.json\" == \"./a.json\" }",
        "fn f() -> String { read_text(\"./a.txt\") }",
        "fn f() -> Data { read_json(\"./a.json\") }",
    ] {
        let errs = check_project(&[("bad.not", bad)])
            .expect_err(&format!("expected type error for: {bad}"));
        assert!(
            errs.iter().any(|d| matches!(d.kind, ProjectDiagnosticKind::Type { .. })),
            "expected Type error for {bad}, got {errs:?}"
        );
    }

    // Verify exact mismatch error on read_text(String) / read_json(String).
    let errs = check_project(&[("bad.not", "fn f() -> String { read_text(\"./a.txt\") }")])
        .unwrap_err();
    assert!(matches!(
        &errs[0].kind,
        ProjectDiagnosticKind::Type {
            error: TypeError::Mismatch {
                expected: Type::Path,
                actual: Type::String,
            },
            ..
        }
    ));

    // Root `p"."` join works at workspace root.
    let root_joined: ResourcePath = eval_expr("p\".\".join(\"root-file.json\")")
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(root_joined.as_str(), "root-file.json");
}

#[test]
fn data_path_serialization_annotations_structs_and_read_host_anchoring() {
    let lib = r#"
struct Asset {
    source: Path,
    extras: List<Path>,
}

fn load_from_module() -> String {
    read_text(p"./module-local.txt")
}

fn load_from_arg(src: Path) -> String {
    read_json(src).get("label").as_string("")
}

fn check_data_path() -> Data {
    let p = p"./data.json";
    let a = Asset { source: p, extras: (p"/root.bin",) };
    Data {
        direct: data(p),
        asset: data(a),
        as_str_fallback: data(p).as_string("no-implicit-string"),
    }
}
"#;
    let doc = r#"@!{ cover: p"./cover.png" }
#import "../lib/assets.not" as assets

@{ source: p"./item-assembly.json.gz" }
# Hello

#para(text(assets.load_from_module() + "|" + assets.load_from_arg(p"./doc-local.json")))
"#;

    let project = check_project(&[("lib/assets.not", lib), ("docs/page.md", doc)]).expect("checks");

    // 1. Data::Path JSON serialization (direct canonical path string, no `$path` wrapper)
    let Value::Data(d) = project.run("lib/assets.not", "check_data_path").unwrap() else {
        panic!("expected Data");
    };
    assert_eq!(d.get("as_str_fallback").as_string("").as_ref(), "no-implicit-string");
    let json_text = d.to_json_string();
    let parsed = Data::parse(&json_text).expect("valid json");
    assert_eq!(parsed.get("direct").as_string("").as_ref(), "lib/data.json");
    assert_eq!(
        parsed.get("asset").get("fields").get("source").as_string("").as_ref(),
        "lib/data.json"
    );
    assert_eq!(
        parsed.get("asset").get("fields").get("extras").at(0).as_string("").as_ref(),
        "root.bin"
    );
    assert!(!json_text.contains("$path"));

    // 2. read_text in module body anchors to `lib/`, while read_json(arg) anchors to `docs/`!
    let host = MapHost::new(
        &[("lib/module-local.txt", "from-lib")],
        &[("docs/doc-local.json", r#"{"label": "from-doc"}"#)],
    );
    let block = project
        .eval_document_with_host("docs/page.md", &host)
        .expect("evals");
    assert!(block.plain_text().contains("from-lib|from-doc"));

    // 3. Document `@!{ cover: p"./cover.png" }` preserves Data::Path in Attrs.
    let doc_attrs = block.doc_attrs().expect("doc attrs");
    assert_eq!(
        doc_attrs.get("cover"),
        Some(&Data::Path(ResourcePath::from_canonical("docs/cover.png").unwrap()))
    );

    // 4. read_json never produces Data::Path (strings stay Data::String).
    let parsed_json = Data::parse(r#"{"p": "docs/cover.png"}"#).unwrap();
    assert!(matches!(parsed_json.get("p"), Data::String(_)));
}

#[test]
fn path_in_typed_annotations_data_literals_and_packages_seams() {
    use notist_core::{
        MemoryFileTree, Package, PackageId, PackageImportContext, PackageManifest, PackageResolver,
        ResolveError, ResolvedImport, TypeId, check_project_with_context,
        load_package_graph_with_notist_modules,
    };
    use std::collections::BTreeMap;
    use std::sync::Arc;

    // 1. Typed `@!PageMeta { cover: p"..." }`, `@AssetTag(p"...")`, direct `Data { k: p"..." }`
    //    (without `data(...)`), and `data(p"...")` preserve `Data::Path` in-memory while keeping
    //    JSON serialization consistent across `to_json_string()`.
    let meta_mod = r#"
struct PageMeta {
    cover: Path,
    fallback: Path = p"/shared/default.png",
}

struct AssetTag(Path);

fn make_dict() -> Data {
    Data {
        direct_path: p"./direct.json",
        wrapped_path: data(p"./wrapped.json"),
        raw_str: "lib/direct.json",
    }
}
"#;
    let doc_src = r#"@!meta.PageMeta { cover: p"./banner.png" }
@!{ src: p"./data.json" }
#import "../lib/meta.not" as meta

@meta.AssetTag(p"./hero.svg")
@{ link_path: p"./guide.md" }
# Hello
"#;
    let project = check_project(&[("lib/meta.not", meta_mod), ("docs/page.md", doc_src)])
        .expect("typed & dict Path annotations should check");

    let Value::Data(dict_val) = project.run("lib/meta.not", "make_dict").unwrap() else {
        panic!("expected Data");
    };
    assert_eq!(
        dict_val.get("direct_path"),
        Data::Path(ResourcePath::from_canonical("lib/direct.json").unwrap())
    );
    assert_eq!(
        dict_val.get("wrapped_path"),
        Data::Path(ResourcePath::from_canonical("lib/wrapped.json").unwrap())
    );
    assert_eq!(
        dict_val.get("raw_str"),
        Data::String(Arc::from("lib/direct.json"))
    );
    assert_ne!(dict_val.get("direct_path"), dict_val.get("raw_str"));

    let block = project.eval_document("docs/page.md").expect("evals");
    let doc_attrs = block.doc_attrs().expect("doc attrs");
    let page_meta_id = TypeId::new("lib/meta.not", "PageMeta");
    let page_meta = doc_attrs
        .last_typed(&page_meta_id)
        .expect("PageMeta struct annotation preserved");
    assert_eq!(
        page_meta.field("cover"),
        Some(&Data::Path(ResourcePath::from_canonical("docs/banner.png").unwrap()))
    );
    assert_eq!(
        page_meta.field("fallback"),
        Some(&Data::Path(
            ResourcePath::from_canonical("shared/default.png").unwrap()
        ))
    );
    assert_eq!(
        doc_attrs.get("src"),
        Some(&Data::Path(ResourcePath::from_canonical("docs/data.json").unwrap()))
    );

    // 2. External `git+...` package with `Path` params & root-relative `p"/..."` default works,
    //    while relative `p"./..."` inside a canonical package module fails statically.
    struct MapResolver {
        packages: BTreeMap<PackageId, Arc<Package>>,
    }
    impl PackageResolver for MapResolver {
        fn resolve(
            &self,
            from: &PackageId,
            specifier: &str,
        ) -> Result<ResolvedImport, ResolveError> {
            let pkg = self.packages.get(from).ok_or_else(|| ResolveError::Io("missing pkg".into()))?;
            let (alias, sub) = match specifier.split_once('/') {
                Some((a, s)) => (a, Some(s)),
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
                .ok_or_else(|| ResolveError::Io(format!("missing package {id}")))
        }
    }

    let root_id = PackageId::path(".");
    let media_id = PackageId::git("https://example.com/org/media", "media");

    let mut media_files = MemoryFileTree::new();
    media_files.insert(
        "lib.not",
        r#"
struct Cover {
    src: Path,
    fallback: Path = p"/assets/fallback.png",
}

fn show(src: Path, cover: Cover) -> Block;
"#,
    );
    let media_pkg = Arc::new(Package {
        id: media_id.clone(),
        manifest: PackageManifest {
            name: "media".into(),
            entry: "lib.not".into(),
            ..PackageManifest::default()
        },
        files: Arc::new(media_files),
    });

    let mut root_files = MemoryFileTree::new();
    root_files.insert(
        "docs/post.md",
        r#"#import "media" as media

#media.show(p"./hero.png", media.Cover { src: p"./thumb.png" })
"#,
    );
    let mut root_deps = BTreeMap::new();
    root_deps.insert("media".into(), media_id.clone());
    let root_pkg = Arc::new(Package {
        id: root_id.clone(),
        manifest: PackageManifest {
            name: "site".into(),
            entry: "lib.not".into(),
            dependencies: root_deps,
            ..PackageManifest::default()
        },
        files: Arc::new(root_files),
    });

    let mut packages = BTreeMap::new();
    packages.insert(root_id.clone(), root_pkg);
    packages.insert(media_id.clone(), media_pkg);
    let resolver = MapResolver { packages };

    let graph = load_package_graph_with_notist_modules(
        &resolver,
        &root_id,
        &["docs/post.md"],
        Vec::<(&str, &str)>::new(),
    )
    .expect("package graph loads");
    let file_refs: Vec<(&str, &str)> = graph
        .modules
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_ref()))
        .collect();
    let pkg_project = check_project_with_context(&file_refs, Arc::new(graph.context))
        .expect("package project with Path checks");
    let pkg_block = pkg_project.eval_document("docs/post.md").expect("evals");
    let notist_core::BlockKind::Custom(custom) = &pkg_block.doc_body().node().kind else {
        panic!("expected Custom block, got {:?}", pkg_block.doc_body().node().kind);
    };
    assert_eq!(custom.module.as_ref(), "git+https://example.com/org/media#media/lib.not");
    assert_eq!(
        custom.props[0].1,
        CustomValue::Path(ResourcePath::from_canonical("docs/hero.png").unwrap())
    );
    let CustomValue::Data(Data::Struct(tid, notist_core::StructFields::Named(fields))) = &custom.props[1].1 else {
        panic!("expected Cover struct prop");
    };
    assert_eq!(tid.canonical(), "git+https://example.com/org/media#media/lib.not::Cover");
    assert_eq!(
        fields[0],
        (Arc::from("src"), Data::Path(ResourcePath::from_canonical("docs/thumb.png").unwrap()))
    );
    assert_eq!(
        fields[1],
        (
            Arc::from("fallback"),
            Data::Path(
                ResourcePath::from_package_canonical(media_id.clone(), "assets/fallback.png")
                    .unwrap()
            )
        )
    );

    // 3. Package-anchored `p"./..."` and `p"/..."` work inside git/path/builtin packages:
    //    `read_json` / `read_text` read directly from the package's in-memory `FileTree`
    //    (even with `NoDataHost`), `image(Path, ...)` / `link(Path)[...]` / `CustomNode`
    //    preserve `ResourcePath::Package`, `Workspace != Package` equality holds, and
    //    escaping the package root fails statically.
    let foo_id = PackageId::git("https://example.com/org/foo", "foo");
    let mut foo_files = MemoryFileTree::new();
    foo_files.insert("data.json", r#"{"title": "From Foo JSON"}"#);
    foo_files.insert("text.txt", "From Foo Text");
    foo_files.insert("logo.png", b"png-bytes");
    foo_files.insert("doc.pdf", b"pdf-bytes");
    foo_files.insert("asset.bin", b"bin-bytes");
    foo_files.insert("sub/icon.svg", b"<svg/>");
    foo_files.insert(
        "sub/mod.not",
        r#"
fn sub_icon() -> Path {
    p"./icon.svg"
}

fn root_logo() -> Path {
    p"/logo.png"
}

fn joined_asset() -> Path {
    p".".join("../asset.bin")
}
"#,
    );
    foo_files.insert(
        "lib.not",
        r#"
import "./sub/mod.not" as sub;

fn widget(asset: Path, meta: Data) -> Block;

fn render_card(caller_logo: Path) -> Block {
    let title = read_json(p"./data.json").get("title").as_string("");
    let snippet = read_text(p"./text.txt");
    let same_as_caller = p"./logo.png" == caller_logo;
    let same_as_root = p"./logo.png" == sub.root_logo();
    blocks((
        para(inlines((
            text(title + "|" + snippet + "|" + same_as_caller.to_string() + "|" + same_as_root.to_string() + " "),
            image(p"./logo.png", "logo"),
            text(" "),
            link(p"./doc.pdf")[Manual],
        ))),
        widget(
            sub.joined_asset(),
            Data {
                icon: sub.sub_icon(),
                caller: caller_logo,
            },
        ),
    ))
}
"#,
    );
    let foo_pkg = Arc::new(Package {
        id: foo_id.clone(),
        manifest: PackageManifest {
            name: "foo".into(),
            entry: "lib.not".into(),
            ..PackageManifest::default()
        },
        files: Arc::new(foo_files),
    });

    let mut consumer_files = MemoryFileTree::new();
    consumer_files.insert(
        "page.md",
        r#"#import "foo" as foo

#foo.render_card(p"./logo.png")
"#,
    );
    let mut consumer_deps = BTreeMap::new();
    consumer_deps.insert("foo".into(), foo_id.clone());
    let consumer_pkg = Arc::new(Package {
        id: root_id.clone(),
        manifest: PackageManifest {
            name: "consumer".into(),
            entry: "lib.not".into(),
            dependencies: consumer_deps,
            ..PackageManifest::default()
        },
        files: Arc::new(consumer_files),
    });

    let mut foo_packages = BTreeMap::new();
    foo_packages.insert(root_id.clone(), consumer_pkg);
    foo_packages.insert(foo_id.clone(), foo_pkg);
    let foo_resolver = MapResolver {
        packages: foo_packages,
    };

    let foo_graph = load_package_graph_with_notist_modules(
        &foo_resolver,
        &root_id,
        &["page.md"],
        Vec::<(&str, &str)>::new(),
    )
    .expect("foo package graph loads");
    let foo_refs: Vec<(&str, &str)> = foo_graph
        .modules
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_ref()))
        .collect();
    let foo_project = check_project_with_context(&foo_refs, Arc::new(foo_graph.context))
        .expect("foo package project checks");

    // Evaluates with NoDataHost (zero filesystem IO!): package read_json/read_text read from FileTree.
    let rendered = foo_project.eval_document("page.md").expect("evals without host");
    let plain = rendered.plain_text();
    // Workspace("logo.png") != Package(foo, "logo.png"), while Package(foo, "logo.png") == Package(foo, "logo.png")!
    assert!(
        plain.contains("From Foo JSON|From Foo Text|false|true"),
        "plain text: {plain}"
    );

    let notist_core::BlockKind::Fragment(blocks) = &rendered.doc_body().node().kind else {
        panic!("expected Fragment, got {:?}", rendered.doc_body().node().kind);
    };
    let notist_core::BlockKind::Paragraph(para_inline) = &blocks[0].node().kind else {
        panic!("expected Paragraph");
    };
    let notist_core::InlineKind::Fragment(inlines) = &para_inline.node().kind else {
        panic!("expected Inline Fragment");
    };
    assert!(matches!(
        &inlines[1].node().kind,
        notist_core::InlineKind::ImagePath { target, alt }
            if target == &ResourcePath::from_package_canonical(foo_id.clone(), "logo.png").unwrap()
                && alt.as_ref() == "logo"
    ));
    assert!(matches!(
        &inlines[3].node().kind,
        notist_core::InlineKind::LinkPath { target, .. }
            if target == &ResourcePath::from_package_canonical(foo_id.clone(), "doc.pdf").unwrap()
    ));
    let notist_core::BlockKind::Custom(widget) = &blocks[1].node().kind else {
        panic!("expected Custom widget");
    };
    assert_eq!(
        widget.props[0].1,
        CustomValue::Path(ResourcePath::from_package_canonical(foo_id.clone(), "asset.bin").unwrap())
    );
    let CustomValue::Data(meta_data) = &widget.props[1].1 else {
        panic!("expected Data prop");
    };
    assert_eq!(
        meta_data.get("icon"),
        Data::Path(ResourcePath::from_package_canonical(foo_id.clone(), "sub/icon.svg").unwrap())
    );
    assert_eq!(
        meta_data.get("caller"),
        Data::Path(ResourcePath::from_canonical("logo.png").unwrap())
    );
    // Data::Path JSON serialization: Workspace stays plain string, Package is unambiguous object.
    let meta_json = meta_data.to_json_string();
    let parsed_meta = Data::parse(&meta_json).expect("valid json");
    assert_eq!(parsed_meta.get("caller").as_string("").as_ref(), "logo.png");
    assert_eq!(
        parsed_meta.get("icon").get("package").as_string("").as_ref(),
        foo_id.as_str()
    );
    assert_eq!(
        parsed_meta.get("icon").get("path").as_string("").as_ref(),
        "sub/icon.svg"
    );

    // 4. Builtin `"notist"` package mounted via `mount_notist_tree` also supports package reads.
    let mut notist_tree = MemoryFileTree::new();
    notist_tree.insert(
        "demo/lib.not",
        r#"
fn greeting() -> String {
    read_json(p"./meta.json").get("msg").as_string("") + ":" + read_text(p"/shared.txt")
}
"#,
    );
    notist_tree.insert("demo/meta.json", r#"{"msg": "builtin"}"#);
    notist_tree.insert("shared.txt", "ok");
    let mut builtin_ctx = PackageImportContext::default();
    builtin_ctx.mount_notist_tree(&notist_tree);
    let builtin_project = check_project_with_context(
        &[(
            "doc.md",
            "#import \"notist/demo\" as demo\n\n#para(text(demo.greeting()))\n",
        )],
        Arc::new(builtin_ctx),
    )
    .expect("builtin package project checks");
    let builtin_block = builtin_project.eval_document("doc.md").expect("evals");
    assert!(builtin_block.plain_text().contains("builtin:ok"));

    // 5. Escaping package root inside a package module fails statically with InvalidPath.
    let bad_errs = check_project_with_context(
        &[(
            "git+https://example.com/org/bad#bad/sub/mod.not",
            "fn broken() -> Path { p\"../../outside.json\" }\n",
        )],
        Arc::new(PackageImportContext::default()),
    )
    .expect_err("escaping package root must fail statically");
    assert!(
        bad_errs.iter().any(|d| matches!(
            &d.kind,
            ProjectDiagnosticKind::Type {
                error: TypeError::InvalidPath { message, .. },
                ..
            } if message.contains("escapes")
        )),
        "expected package root escape error, got {bad_errs:?}"
    );
}
