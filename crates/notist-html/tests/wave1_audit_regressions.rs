//! Wave 1 audit regression tests for `notist-html`:
//! `S3`, `D4`, `D8`, `O1`.

use std::collections::BTreeMap;
use std::sync::Arc;

use notist_core::{Attrs, Block, BlockKind, Data, Inline, Span, check_project};
use notist_html::{
    collect_visible_anchors, is_allowed_html_attr_name, render_block,
    render_document_with_components,
};

// ---------------------------------------------------------------------------
// S3 + D4: Strict HTML attribute validation, host namespace protection, class merging
// ---------------------------------------------------------------------------

#[test]
fn s3_malicious_quoted_aria_and_data_keys_are_rejected_in_markdown_and_attrs() {
    assert!(!is_allowed_html_attr_name("data-x onclick=alert(1)"));
    assert!(!is_allowed_html_attr_name("data-notist-line"));
    assert!(!is_allowed_html_attr_name("data-notist"));
    assert!(!is_allowed_html_attr_name("data-NOTIST-start"));
    assert!(!is_allowed_html_attr_name("aria-"));
    assert!(!is_allowed_html_attr_name("data-"));
    assert!(!is_allowed_html_attr_name("onclick"));
    assert!(is_allowed_html_attr_name("data-valid_key-1"));
    assert!(is_allowed_html_attr_name("aria-label"));

    // Markdown quoted attribute injection attempt:
    let md = "@{ \"data-x onclick=alert(1)\": \"v\", \"data-notist-line\": \"99\", \"aria-\": \"bad\", data-ok: \"safe\" }\nHello world.\n";
    let proj = check_project(&[("doc.md", md)]).unwrap();
    let blk = proj.eval_document("doc.md").unwrap();
    let html = render_block(&blk);
    assert!(!html.contains("onclick"), "attribute injection leaked: {html}");
    assert!(
        !html.contains("data-notist-line"),
        "reserved data-notist-* leaked: {html}"
    );
    assert!(!html.contains("aria-="), "empty aria- suffix leaked: {html}");
    assert!(html.contains("data-ok=\"safe\""), "valid data-ok missing: {html}");

    // Programmatic Attrs on inline span wrapper (must NOT even emit <span> if only malicious keys exist):
    let evil_attrs = Attrs::from_items(vec![Data::dict(vec![
        (Arc::from("data-x onmouseover=evil()"), Data::String(Arc::from("1"))),
        (Arc::from("data-notist-start"), Data::String(Arc::from("0"))),
    ])]);
    let inl = Inline::text(Arc::from("plain"), Span::DUMMY);
    let blk = Block::new(
        BlockKind::Paragraph(Inline::new(
            notist_core::InlineKind::Fragment(Arc::from([inl])),
            evil_attrs,
            Span::DUMMY,
        )),
        Attrs::default(),
        Span::DUMMY,
    );
    let rendered = render_block(&blk);
    assert_eq!(rendered, "<p>plain</p>", "malicious attrs must not emit wrapper: {rendered}");
}

#[test]
fn d4_class_attribute_merges_into_single_class_attribute_without_duplication() {
    let md = "@{ class: \"extra-note\" }\n#callout(\"note\")[\nCallout body\n]\n";
    let proj = check_project(&[("doc.md", md)]).unwrap();
    let blk = proj.eval_document("doc.md").unwrap();
    let html = render_block(&blk);
    let class_occurrences = html.matches("class=\"").count();
    assert_eq!(
        class_occurrences, 1,
        "expected a single merged class attribute, got: {html}"
    );
    assert!(
        html.contains("class=\"callout callout-note extra-note\""),
        "expected merged class value, got: {html}"
    );
}

// ---------------------------------------------------------------------------
// D8: `content` prop collision protection & typed empty `List<Inline>` omission
// ---------------------------------------------------------------------------

#[test]
fn d8_custom_component_content_prop_collision_and_empty_content_list() {
    let lib = r#"
fn card(content: String, labels: List<Inline>) -> Block;
"#;
    let doc = r#"#import "./lib.not" as lib

#lib.card("sample", ())
"#;
    let proj = check_project(&[("lib.not", lib), ("doc.md", doc)]).unwrap();
    let blk = proj.eval_document("doc.md").unwrap();

    let mut wc = BTreeMap::new();
    wc.insert(("lib.not".to_owned(), "card".to_owned()), "notist-lib-card".to_owned());
    let html = render_document_with_components(&blk, &wc);

    assert_eq!(
        html.matches("notist-content=\"").count(),
        1,
        "reserved notist-content must appear exactly once: {html}"
    );
    assert!(
        html.contains("notist-content=\"block\""),
        "expected notist-content=\"block\": {html}"
    );
    assert!(
        html.contains("notist-prop-content=\"sample\""),
        "colliding user prop `content` must be escaped to `notist-prop-content`: {html}"
    );
    assert!(
        !html.contains("notist-labels="),
        "empty List<Inline> must NOT be serialized as data attribute notist-labels=\"[]\": {html}"
    );
}

// ---------------------------------------------------------------------------
// O1: Transparent nodes (`Document`, `Divider`, `CodeBlock`, compact list `Paragraph`)
//     never claim DOM anchor slugs
// ---------------------------------------------------------------------------

#[test]
fn o1_transparent_nodes_do_not_claim_dom_anchors_or_shift_heading_slugs() {
    let doc = r#"@!{ id: "hello" }

# Hello

@{ id: "div-id" }
---

@{ id: "code-id" }
```txt
hi
```

- @{ id: "compact-p" }
  Item
"#;
    let proj = check_project(&[("doc.md", doc)]).unwrap();
    let blk = proj.eval_document("doc.md").unwrap().sectionize();
    let visible = collect_visible_anchors(&blk);

    // `# Hello` must get `"hello"`, NOT `"hello-2"`!
    assert_eq!(visible.headings.len(), 1);
    assert_eq!(visible.headings[0].id, "hello");
    assert!(visible.all_ids.contains("hello"));

    // None of the transparent node IDs are DOM-visible anchors.
    assert!(!visible.all_ids.contains("div-id"), "Divider id is transparent");
    assert!(!visible.all_ids.contains("code-id"), "CodeBlock id is transparent");
    assert!(
        !visible.all_ids.contains("compact-p"),
        "compact list-item Paragraph id is transparent"
    );
}
