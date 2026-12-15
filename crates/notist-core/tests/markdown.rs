use notist_core::{
    BlockKind, Data, InlineKind, MarkdownFrontend, TableAlign, parse_file_with_frontends,
    parse_markdown_document,
};

#[test]
fn rushdown_markdown_supports_commonmark_gfm_preamble_imports_and_safe_hash_calls() {
    let ui = r#"
fn note[body: Block] -> Block {
    callout("note", body)
}
fn tag(label: String) -> Inline {
    strong(text(label))
}
"#;
    let md = r#"
@!{ title: "MD Title", draft: false }
#import "./ui.not" as ui

# Heading One

> Quoted link [line ref](https://github.com/org/repo/blob/main/a.rs#L1-L27) and _italic #not_a_call_.

Paragraph with #tag_plain, #ui.tag("ok"), [ref link][r1], [[guide|Guide]], and $a^2 + b^2$.

| Col A | Col B |
| ----- | ----- |
| 1 &amp; 2 | `code` |

$$
y = x^2
$$

#ui.note[
    Inside **Notist** callout.
]

[r1]: https://example.com#L10
"#;
    let parsed_ui = notist_core::parse(ui);
    assert!(parsed_ui.diagnostics.is_empty(), "{:?}", parsed_ui.diagnostics);
    let parsed_md = parse_markdown_document(md);
    assert!(parsed_md.diagnostics.is_empty(), "{:?}", parsed_md.diagnostics);

    let project = notist_core::check_parsed_modules(&[
        ("ui.not", &parsed_ui.program.root),
        ("post.md", &parsed_md.program.root),
    ])
    .expect("markdown + not project checks cleanly");
    let doc = project.eval_document("post.md").expect("evaluates");

    assert_eq!(
        doc.node().attrs.get("title"),
        Some(&Data::String("MD Title".into()))
    );
    assert_eq!(doc.node().attrs.get("draft"), Some(&Data::Bool(false)));

    let plain = doc.plain_text();
    assert!(plain.contains("Heading One"), "plain: {plain}");
    assert!(plain.contains("line ref"), "plain: {plain}");
    assert!(plain.contains("#not_a_call"), "plain: {plain}");
    assert!(plain.contains("#tag_plain"), "plain: {plain}");
    assert!(plain.contains("ok"), "plain: {plain}");
    assert!(plain.contains("ref link"), "plain: {plain}");
    assert!(plain.contains("Guide"), "plain: {plain}");
    assert!(plain.contains("1 & 2"), "plain: {plain}");
    assert!(plain.contains("y = x^2"), "plain: {plain}");
    assert!(plain.contains("Inside Notist callout."), "plain: {plain}");

    let links: Vec<String> = doc.links().into_iter().map(|(u, _)| u.to_string()).collect();
    assert!(links.iter().any(|u| u == "https://github.com/org/repo/blob/main/a.rs#L1-L27"));
    assert!(links.iter().any(|u| u == "https://example.com#L10"));
    assert!(links.iter().any(|u| u == "guide"));
}

#[test]
fn markdown_supports_inline_and_block_attrs_plus_mid_doc_import_and_ide_analysis() {
    let ui = "fn badge(s: String) -> Inline { strong(text(s)) }";
    let md = r#"
# Summary

- @{ collapsed: true }Section Group
  - [Intro](./intro.md)

#import "./ui.not" as ui

@{ id: "sec-1" }
## Details #ui.badge("v2")
"#;
    let parsed_md = parse_file_with_frontends("doc.md", md, &[&MarkdownFrontend]);
    assert!(parsed_md.diagnostics.is_empty(), "{:?}", parsed_md.diagnostics);

    let parsed_ui = notist_core::parse(ui);
    let project = notist_core::check_parsed_modules(&[
        ("ui.not", &parsed_ui.program.root),
        ("doc.md", &parsed_md.program.root),
    ])
    .expect("checks cleanly");
    let doc = project.eval_document("doc.md").expect("evaluates");
    let BlockKind::Fragment(children) = &doc.doc_body().node().kind else {
        panic!("expected fragment");
    };
    let BlockKind::List { items, .. } = &children[1].node().kind else {
        panic!("expected list");
    };
    let BlockKind::Fragment(item_blocks) = &items[0].node().kind else {
        panic!("expected item fragment");
    };
    let BlockKind::Paragraph(label) = &item_blocks[0].node().kind else {
        panic!("expected label paragraph");
    };
    assert_eq!(
        label.node().attrs.get("collapsed"),
        Some(&Data::Bool(true))
    );
    assert_eq!(label.plain_text().trim(), "Section Group");

    let analysis = notist_core::ide::WorkspaceAnalysis::analyze(&[("ui.not", ui), ("doc.md", md)]);
    assert!(
        analysis.diagnostics().is_empty(),
        "ide diagnostics: {:?}",
        analysis.diagnostics()
    );
    let syms = analysis.document_symbols("doc.md");
    assert!(!syms.is_empty(), "expected markdown headings in outline");
}

#[test]
fn markdown_preserves_gfm_strikethrough_ordered_list_start_and_table_alignments() {
    let md = r#"
Some ~~removed~~ text.

5. Fifth
6. Sixth

| L | C | R | D |
| :--- | :---: | ---: | --- |
| 1 | 2 | 3 | 4 |
"#;
    let parsed = parse_markdown_document(md);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let project = notist_core::check_parsed_modules(&[("post.md", &parsed.program.root)])
        .expect("checks cleanly");
    let doc = project.eval_document("post.md").expect("evaluates");
    let BlockKind::Fragment(children) = &doc.doc_body().node().kind else {
        panic!("expected fragment");
    };
    let BlockKind::Paragraph(inl) = &children[0].node().kind else {
        panic!("expected paragraph");
    };
    let InlineKind::Fragment(parts) = &inl.node().kind else {
        panic!("expected inline fragment");
    };
    assert!(
        parts
            .iter()
            .any(|p| matches!(p.node().kind, InlineKind::Strike(_))),
        "expected GFM strikethrough in {inl}"
    );

    let BlockKind::List {
        ordered: true,
        start,
        items,
    } = &children[1].node().kind
    else {
        panic!("expected ordered list, got {}", children[1]);
    };
    assert_eq!(*start, 5);
    assert_eq!(items.len(), 2);

    let BlockKind::Table { alignments, .. } = &children[2].node().kind else {
        panic!("expected table, got {}", children[2]);
    };
    assert_eq!(
        alignments.as_ref(),
        &[
            TableAlign::Left,
            TableAlign::Center,
            TableAlign::Right,
            TableAlign::None,
        ]
    );
}

#[test]
fn markdown_supports_hash_content_literals_for_block_and_inline_grouping() {
    let md = r#"
@{ agents: "keep" }
#[
First paragraph.

Second paragraph.
]

Inline @{ class: "badge" }#[**hi**] and #[chained].with_attr("role", "note").
"#;
    let parsed = parse_markdown_document(md);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let project = notist_core::check_parsed_modules(&[("doc.md", &parsed.program.root)])
        .expect("checks cleanly");
    let doc = project.eval_document("doc.md").expect("evaluates");

    let BlockKind::Fragment(children) = &doc.doc_body().node().kind else {
        panic!("expected root fragment, got {doc}");
    };
    assert_eq!(children.len(), 2);

    // 1. Block-level `#[...]` preserves its annotated fragment shell.
    assert_eq!(
        children[0].node().attrs.get("agents"),
        Some(&Data::String("keep".into()))
    );
    let BlockKind::Fragment(grouped) = &children[0].node().kind else {
        panic!("expected grouped block fragment, got {}", children[0]);
    };
    assert_eq!(grouped.len(), 2);

    // 2. Inline-level `#[...]` with `@{ ... }` and chained `.with_attr(...)`.
    let BlockKind::Paragraph(para) = &children[1].node().kind else {
        panic!("expected paragraph, got {}", children[1]);
    };
    let InlineKind::Fragment(inlines) = &para.node().kind else {
        panic!("expected inline fragment, got {para}");
    };
    assert!(
        inlines
            .iter()
            .any(|node| node.node().attrs.get("class") == Some(&Data::String("badge".into()))),
        "expected inline badge group in {para}"
    );
    assert!(
        inlines
            .iter()
            .any(|node| node.node().attrs.get("role") == Some(&Data::String("note".into()))),
        "expected chained .with_attr inline group in {para}"
    );
}
