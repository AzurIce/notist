use notist_core::{CustomNode, CustomValue, Data, ResourcePath, check_project};
use notist_html::{DefaultRenderHooks, RenderHooks, render_block_to, render_document};

struct CustomPathHooks {
    map: Vec<(&'static str, &'static str)>,
}

impl RenderHooks for CustomPathHooks {
    fn web_component_tag(&self, custom: &CustomNode) -> Option<&str> {
        if custom.name.as_ref() == "view" {
            Some("notist-assembly-view")
        } else {
            None
        }
    }

    fn resolve_path(&mut self, path: &ResourcePath) -> Option<String> {
        self.map
            .iter()
            .find(|(k, _)| *k == path.as_str())
            .map(|(_, v)| (*v).to_owned())
    }
}

#[test]
fn resolve_path_renders_top_level_and_nested_paths_and_never_leaks_unmapped_or_unsafe_urls() {
    let lib = r#"
struct Bundle {
    primary: Path,
    secret: Path,
    unsafe_url: Path,
}

fn view(
    source: Path,
    missing: Path,
    unsafe_prop: Path,
    list_paths: List<Path>,
    bundle: Bundle,
    raw_data: Data,
) -> Block;
"#;
    let doc = r#"
#import "../components/assembly.not" as assembly

#assembly.view(
    p"./item-assembly.json.gz",
    p"../private/secret.json",
    p"./evil.json",
    (p"./item-assembly.json.gz", p"../private/secret.json", p"./evil.json"),
    assembly.Bundle {
        primary: p"./item-assembly.json.gz",
        secret: p"../private/secret.json",
        unsafe_url: p"./evil.json",
    },
    Data {
        direct: data(p"./item-assembly.json.gz"),
        hidden: data(p"../private/secret.json"),
    },
)
"#;

    let project = check_project(&[
        ("components/assembly.not", lib),
        ("docs/render-inventory.md", doc),
    ])
    .expect("checks");
    let block = project
        .eval_document("docs/render-inventory.md")
        .expect("evals");

    // 1. DefaultRenderHooks (no host) must NEVER leak raw ResourcePath anywhere.
    let default_html = render_document(&block);
    assert!(!default_html.contains("notist-source="), "{default_html}");
    assert!(!default_html.contains("item-assembly.json.gz"), "{default_html}");
    assert!(!default_html.contains("secret.json"), "{default_html}");
    assert!(!default_html.contains("evil.json"), "{default_html}");
    assert!(
        default_html.contains(r#"notist-list-paths="[null,null,null]""#),
        "{default_html}"
    );

    // 2. Custom RenderHooks resolves safe URLs, omits None & unsafe top-level props,
    //    and emits null for None & unsafe nested paths inside List / Dict / Struct JSON.
    let mut hooks = CustomPathHooks {
        map: vec![
            ("docs/item-assembly.json.gz", "../item-assembly.json.gz"),
            ("docs/evil.json", "javascript:alert(1)"),
        ],
    };
    let mut html = String::new();
    render_block_to(&block, &mut hooks, &mut html);

    assert!(
        html.contains(r#"<notist-assembly-view notist-content="block" notist-source="../item-assembly.json.gz""#),
        "{html}"
    );
    // Unmapped (`missing`) and unsafe (`unsafe_prop`) top-level props are omitted.
    assert!(!html.contains("notist-missing="), "{html}");
    assert!(!html.contains("notist-unsafe-prop="), "{html}");
    assert!(!html.contains("secret.json"), "{html}");
    assert!(!html.contains("javascript:"), "{html}");
    assert!(!html.contains("docs/item-assembly"), "{html}");

    // Nested List<Path>: safe resolved, None -> null, unsafe -> null.
    assert!(
        html.contains(r#"notist-list-paths="[&quot;../item-assembly.json.gz&quot;,null,null]""#),
        "{html}"
    );
    // Nested Struct fields: primary resolved, secret & unsafe_url -> null.
    assert!(
        html.contains(r#"&quot;primary&quot;:&quot;../item-assembly.json.gz&quot;"#),
        "{html}"
    );
    assert!(
        html.contains(r#"&quot;secret&quot;:null,&quot;unsafe_url&quot;:null"#),
        "{html}"
    );
    // Nested Dict fields: direct resolved, hidden -> null.
    assert!(
        html.contains(r#"notist-raw-data="{&quot;direct&quot;:&quot;../item-assembly.json.gz&quot;,&quot;hidden&quot;:null}""#),
        "{html}"
    );

    // 3. Direct Data::Path top-level prop behaves identically to CustomValue::Path.
    let direct_data_block = notist_core::Block::new(
        notist_core::BlockKind::Custom(CustomNode {
            module: "components/assembly.not".into(),
            name: "view".into(),
            props: vec![
                (
                    "source".into(),
                    CustomValue::Data(Data::Path(
                        ResourcePath::from_canonical("docs/item-assembly.json.gz").unwrap(),
                    )),
                ),
                (
                    "blocked".into(),
                    CustomValue::Data(Data::Path(
                        ResourcePath::from_canonical("docs/evil.json").unwrap(),
                    )),
                ),
            ]
            .into(),
            default_slot: None,
        }),
        notist_core::Attrs::empty(),
        notist_core::Span::DUMMY,
    );
    let mut direct_html = String::new();
    render_block_to(&direct_data_block, &mut hooks, &mut direct_html);
    assert!(direct_html.contains(r#"notist-source="../item-assembly.json.gz""#), "{direct_html}");
    assert!(!direct_html.contains("notist-blocked="), "{direct_html}");
    assert!(!direct_html.contains("javascript:"), "{direct_html}");

    let mut default_only = String::new();
    render_block_to(&direct_data_block, &mut DefaultRenderHooks, &mut default_only);
    assert!(!default_only.contains("notist-source="), "{default_only}");
    assert!(!default_only.contains("item-assembly.json.gz"), "{default_only}");
}

#[test]
fn image_and_link_path_resolve_via_hooks_and_never_leak_without_host() {
    let doc = r#"
#para(inlines((
    image(p"./logo.png", "Logo"),
    text(" "),
    link(p"./doc.pdf")[Manual],
    text(" "),
    image(p"./evil.png", "Evil"),
    link(p"./evil.pdf")[BadLink],
)))
"#;
    let project = check_project(&[("docs/page.md", doc)]).expect("checks");
    let block = project.eval_document("docs/page.md").expect("evals");

    // DefaultRenderHooks omits unmapped ImagePath and renders LinkPath label without <a href>.
    let default_html = render_document(&block);
    assert!(!default_html.contains("<img"), "{default_html}");
    assert!(!default_html.contains("<a "), "{default_html}");
    assert!(!default_html.contains("logo.png"), "{default_html}");
    assert!(!default_html.contains("doc.pdf"), "{default_html}");
    assert!(default_html.contains("Manual"), "{default_html}");

    let mut hooks = CustomPathHooks {
        map: vec![
            ("docs/logo.png", "/assets/logo.png"),
            ("docs/doc.pdf", "/assets/doc.pdf"),
            ("docs/evil.png", "javascript:alert(1)"),
            ("docs/evil.pdf", "javascript:alert(2)"),
        ],
    };
    let mut html = String::new();
    render_block_to(&block, &mut hooks, &mut html);
    assert!(
        html.contains(r#"<img src="/assets/logo.png" alt="Logo""#),
        "{html}"
    );
    assert!(html.contains(r#"<a href="/assets/doc.pdf">Manual</a>"#), "{html}");
    assert!(!html.contains("javascript:"), "{html}");
    assert!(!html.contains("Evil"), "{html}");
    assert!(html.contains("BadLink"), "{html}");
}

#[test]
fn collect_resource_paths_walks_doc_attrs_block_attrs_inline_attrs_and_structs() {
    let lib = r#"
struct Inner {
    data_path: Path,
}

struct DocMeta {
    entry: Path,
    nested: List<Path>,
    inner: Inner,
}

struct BlockTag {
    asset: Path,
}

struct InlineTag {
    badge: Path,
}

fn widget(src: Path) -> Block;
"#;
    let doc = r#"
#import "./lib.not" as lib

@!lib.DocMeta {
    entry: p"./dist/doc.js",
    nested: (p"./dist/nested.css",),
    inner: lib.Inner { data_path: p"./dist/data.json" },
}
@!{ doc_dict: p"./dist/doc_dict.txt" }

@lib.BlockTag { asset: p"./dist/block.svg" }
@{ blk_dict: p"./dist/blk_dict.png" }
Hello @lib.InlineTag { badge: p"./dist/inline.svg" }@{ inl_dict: p"./dist/inl_dict.png" }**world**!

#lib.widget(p"./dist/widget.wasm")
"#;

    let project = check_project(&[("lib.not", lib), ("note.md", doc)]).expect("checks");
    let block = project.eval_document("note.md").expect("evals");

    let collected: Vec<String> = notist_html::collect_resource_paths(&block)
        .into_iter()
        .map(|p| p.as_str().to_owned())
        .collect();

    for expected in [
        "dist/doc.js",
        "dist/nested.css",
        "dist/data.json",
        "dist/doc_dict.txt",
        "dist/block.svg",
        "dist/blk_dict.png",
        "dist/inline.svg",
        "dist/inl_dict.png",
        "dist/widget.wasm",
    ] {
        assert!(
            collected.iter().any(|p| p == expected),
            "expected `{expected}` in collected resource paths, got: {collected:?}"
        );
    }
}
