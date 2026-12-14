use notist_core::check_project;
use notist_html::render_document;

#[test]
fn html_projects_only_anonymous_dict_attrs_and_never_leaks_typed_structs_or_doc_wrapper() {
    let meta = r#"
struct Wide;
struct Tag(String);
struct Agent {
    human: Bool = false,
    id: String = "must-not-leak",
    class: String = "must-not-leak",
}
"#;
    let doc = r#"
@!{ title: "Doc", id: "doc-root-id", class: "doc-root-class" }
@!meta.Wide
#import "./meta.not" as meta
#import "./meta.not": Wide, Agent

@Wide
@Agent { human: true }
@{ id: "intro", class: "hero-h", data-level: "1" }
# Welcome

@Wide
@meta.Tag("rust")
@Agent { human: true }
@{ class: "lead", aria-label: "Lead Paragraph" }
Hello @Wide@meta.Tag("v")@{ class: "hi", data-k: "1" }**bold**!
"#;
    let project = check_project(&[("meta.not", meta), ("index.md", doc)]).expect("checks");
    let block = project.eval_document("index.md").expect("evaluates");
    let html = render_document(&block);

    // Document attrs must NOT emit a wrapper `<div id="doc-root-id" ...>`
    assert!(!html.contains("doc-root-id"), "doc id leaked into HTML: {html}");
    assert!(!html.contains("doc-root-class"), "doc class leaked into HTML: {html}");

    // Typed struct annotations must NEVER leak as HTML attributes
    assert!(!html.contains("must-not-leak"), "struct field leaked into HTML: {html}");
    assert!(!html.contains("human"), "struct field leaked into HTML: {html}");
    assert!(!html.contains("Wide"), "unit struct leaked into HTML: {html}");
    assert!(!html.contains("Tag"), "tuple struct leaked into HTML: {html}");

    // Section gets lifted `id="intro"`, Heading retains `class="hero-h" data-level="1"`
    assert!(
        html.contains(r#"<section id="intro"><h1 class="hero-h" data-level="1">Welcome</h1>"#),
        "unexpected section/heading HTML: {html}"
    );

    // Paragraph & Strong get explicit anonymous dict projection only
    assert!(
        html.contains(r#"<p class="lead" aria-label="Lead Paragraph">"#),
        "unexpected paragraph HTML: {html}"
    );
    assert!(
        html.contains(r#"<strong class="hi" data-k="1">bold</strong>"#),
        "unexpected inline HTML: {html}"
    );
}

#[cfg(feature = "highlight")]
#[test]
fn native_highlighter_covers_struct_data_and_nextgen_annotations() {
    let notc_code = "struct Agent { human: Bool = false }\nfn f() -> Data { Data {} }";
    let highlighted_code = notist_html::highlight::highlight_str("notc", notc_code)
        .expect("notc highlights");
    assert!(highlighted_code.contains(">struct<"), "{highlighted_code}");
    assert!(highlighted_code.contains(">Data<"), "{highlighted_code}");

    let not_doc = "fn doc() -> Block { [\n@Wide\n@Tag(\"x\")\n@Agent { human: true }\n@{ id: \"a\" }\n# Title\n] }";
    let highlighted_doc = notist_html::highlight::highlight_str("not", not_doc)
        .expect("not highlights");
    assert!(highlighted_doc.contains("z-support z-type\">Wide<"), "{highlighted_doc}");
    assert!(highlighted_doc.contains("z-support z-type\">Tag<"), "{highlighted_doc}");
    assert!(highlighted_doc.contains("z-support z-type\">Agent<"), "{highlighted_doc}");
}
