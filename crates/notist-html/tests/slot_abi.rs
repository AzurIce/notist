use std::collections::BTreeMap;

use notist_core::check_project;
use notist_html::{collect_custom_nodes, render_document_with_components};

fn render_md(lib: &str, md: &str, tags: &[(&str, &str)]) -> String {
    let project = check_project(&[("ui.not", lib), ("doc.md", md)])
        .expect("project should type-check cleanly");
    let block = project
        .eval_document("doc.md")
        .expect("document should evaluate cleanly");
    let map: BTreeMap<(String, String), String> = tags
        .iter()
        .map(|(name, tag)| (("ui.not".to_owned(), (*name).to_owned()), (*tag).to_owned()))
        .collect();
    render_document_with_components(&block, &map)
}

#[test]
fn html_slot_abi_default_named_empty_bool_kebab_and_lists() {
    let lib = r#"
        fn panel(title: String, open: Bool = false)[body: Block = blocks(())] -> Block;
        fn card(header: Inline, max_width: Int, tags: List<String>, footer: Block = blocks(()))[body: Block] -> Block;
        fn split(left_pane: Block, right_pane: Block) -> Block;
        fn tabs(panes: List<Block>) -> Block;
        fn quote_bare[body: Block] -> Block;
        fn quote_parens()[body: Block] -> Block;
    "#;

    let md = r#"
#import "./ui.not" as ui

#ui.panel("Collapsed")[
    Body paragraph.
]

#ui.panel("Expanded", true)[
    Visible paragraph.
]

#ui.panel("EmptyOnly")

#ui.card([**Head**], 640, ("a", "b"))[
    Main content.
]

#ui.card([Head], 320, (), [
    Foot note.
])[
    Body two.
]

#ui.split([
    Left text.
], [
    Right text.
])

#ui.tabs(([
    Pane 1.
], blocks(()), [
    Pane 2.
]))

#ui.quote_bare[
    Bare slot.
]

#ui.quote_parens[
    Parens slot.
]
"#;

    let html = render_md(
        lib,
        md,
        &[
            ("panel", "notist-ui-panel"),
            ("card", "notist-ui-card"),
            ("split", "notist-ui-split"),
            ("tabs", "notist-ui-tabs"),
            ("quote_bare", "notist-ui-quote-bare"),
            ("quote_parens", "notist-ui-quote-parens"),
        ],
    );

    // No data-props double-writing anywhere.
    assert!(!html.contains("data-props="), "unexpected data-props in:\n{html}");

    // Bool false omitted, default slot unwrapped directly as child.
    assert!(
        html.contains(
            r#"<notist-ui-panel notist-content="block" notist-title="Collapsed"><p>Body paragraph.</p></notist-ui-panel>"#
        ),
        "collapsed panel mismatch:\n{html}"
    );

    // Bool true uses HTML boolean attribute syntax (presence only, no ="true").
    assert!(
        html.contains(
            r#"<notist-ui-panel notist-content="block" notist-title="Expanded" notist-open><p>Visible paragraph.</p></notist-ui-panel>"#
        ),
        "expanded panel mismatch:\n{html}"
    );

    // Empty default slot emits no child DOM (enables native <slot> fallback).
    assert!(
        html.contains(r#"<notist-ui-panel notist-content="block" notist-title="EmptyOnly"></notist-ui-panel>"#),
        "empty panel mismatch:\n{html}"
    );

    // Named Inline slot (<span slot="header">), omitted empty footer slot,
    // kebab-case int prop, scalar list JSON prop, and unwrapped default slot.
    assert!(
        html.contains(
            r#"<notist-ui-card notist-content="block" notist-max-width="640" notist-tags="[&quot;a&quot;,&quot;b&quot;]"><span slot="header"><strong>Head</strong></span><p>Main content.</p></notist-ui-card>"#
        ),
        "card without footer mismatch:\n{html}"
    );

    // Non-empty footer emits <div slot="footer">, empty scalar list emits [].
    assert!(
        html.contains(
            r#"<notist-ui-card notist-content="block" notist-max-width="320" notist-tags="[]"><span slot="header">Head</span><div slot="footer"><p>Foot note.</p></div><p>Body two.</p></notist-ui-card>"#
        ),
        "card with footer mismatch:\n{html}"
    );

    // Symmetric multi-slot without default slot uses kebab-case slot names.
    assert!(
        html.contains(
            r#"<notist-ui-split notist-content="block"><div slot="left-pane"><p>Left text.</p></div><div slot="right-pane"><p>Right text.</p></div></notist-ui-split>"#
        ),
        "split mismatch:\n{html}"
    );

    // Content list emits one named slot element per non-empty item and no notist-panes attribute.
    assert!(
        html.contains(
            r#"<notist-ui-tabs notist-content="block"><div slot="panes"><p>Pane 1.</p></div><div slot="panes"><p>Pane 2.</p></div></notist-ui-tabs>"#
        ),
        "tabs mismatch:\n{html}"
    );

    // Both `fn quote_bare[body: Block]` and `fn quote_parens()[body: Block]` work identically.
    assert!(
        html.contains(r#"<notist-ui-quote-bare notist-content="block"><p>Bare slot.</p></notist-ui-quote-bare>"#),
        "quote_bare mismatch:\n{html}"
    );
    assert!(
        html.contains(r#"<notist-ui-quote-parens notist-content="block"><p>Parens slot.</p></notist-ui-quote-parens>"#),
        "quote_parens mismatch:\n{html}"
    );
}

#[test]
fn nested_custom_nodes_and_heading_ids_inside_default_slot_are_collected() {
    let lib = r#"
        fn outer[body: Block] -> Block;
        fn inner(label: String) -> Inline;
    "#;
    let md = r#"
#import "./ui.not" as ui

#ui.outer[
    ## Nested Heading

    With #ui.inner("chip").
]
"#;
    let project = check_project(&[("ui.not", lib), ("doc.md", md)]).expect("checks");
    let block = project.eval_document("doc.md").expect("evals");

    let used = collect_custom_nodes(&block);
    assert!(used.contains(&("ui.not".to_owned(), "outer".to_owned())));
    assert!(used.contains(&("ui.not".to_owned(), "inner".to_owned())));

    let mut tags = BTreeMap::new();
    tags.insert(("ui.not".to_owned(), "outer".to_owned()), "notist-ui-outer".to_owned());
    tags.insert(("ui.not".to_owned(), "inner".to_owned()), "notist-ui-inner".to_owned());
    let html = render_document_with_components(&block, &tags);
    assert!(html.contains(r#"<h2 id="nested-heading">Nested Heading</h2>"#), "{html}");
    assert!(html.contains(r#"<notist-ui-inner notist-content="inline" notist-label="chip"></notist-ui-inner>"#), "{html}");
}
