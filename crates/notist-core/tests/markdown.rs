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
    let BlockKind::ListItem(item_body) = &items[0].node().kind else {
        panic!("expected list item");
    };
    let BlockKind::Fragment(item_blocks) = &item_body.node().kind else {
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

#[test]
fn markdown_obsidian_comments_inline_single_line_and_multiline_blocks() {
    let md = "\
%% 独立单行注释 %%

正文 %% 隐藏备注 %% 继续，以及 A %% x %% B %% y %% C。

%% a %% %% b %%

Hello %% multi-line
inline comment %% world

%%
跨空行块级注释

# 被隐藏的标题

@!{ title: \"ignored\" }
#import \"./missing.not\" as nope
@UnknownStruct { bad: 1 }
#bad_call(1, 2, 3)
[[broken-wikilink]]

```rust
fn ignored() {}
```
%%

%% 首行带文字的多行注释
第二行闭合 %%

@{ id: \"sec-real\" }
%% 注解与目标块之间的注释 %%
# 真实标题 %% 标题内注释 %%

> %%
> 引用内隐藏
> %%
> 引用内可见

- 列表项 %% 项内注释 %%
  %% 缩进块注释 %%

| 列 A | 列 B |
| --- | --- |
| 值 %% 表格内注释 %% | ok |

<!-- HTML 块注释保持兼容 -->

保留 <!-- HTML 行内注释 --> 兼容。
";
    let parsed = parse_markdown_document(md);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let project = notist_core::check_parsed_modules(&[("doc.md", &parsed.program.root)])
        .expect("comments with invalid Notist syntax inside must not fail type-check");
    let doc = project.eval_document("doc.md").expect("evaluates");

    // `@!{ title: "ignored" }` inside block comment must NOT attach to document
    assert_eq!(doc.node().attrs.get("title"), None);
    // `[[broken-wikilink]]` inside block comment must NOT appear in links
    assert!(doc.links().is_empty(), "links: {:?}", doc.links());
    // Only the real heading should exist
    assert_eq!(doc.headings().len(), 1);
    assert_eq!(doc.headings()[0].0, 1);
    assert_eq!(doc.headings()[0].1.trim(), "真实标题");
    // Block attr before comment must still attach to `# 真实标题`
    assert_eq!(doc.ids().len(), 1);
    assert_eq!(doc.ids()[0].0.as_ref(), "sec-real");

    let plain = doc.plain_text();
    for forbidden in [
        "独立单行注释",
        "隐藏备注",
        "multi-line",
        "inline comment",
        "跨空行块级注释",
        "被隐藏的标题",
        "bad_call",
        "UnknownStruct",
        "broken-wikilink",
        "首行带文字的多行注释",
        "注解与目标块之间的注释",
        "标题内注释",
        "引用内隐藏",
        "项内注释",
        "缩进块注释",
        "表格内注释",
        "HTML 块注释",
        "HTML 行内注释",
    ] {
        assert!(
            !plain.contains(forbidden),
            "comment text `{forbidden}` leaked into plain_text: {plain}"
        );
    }

    for expected in [
        "正文",
        "继续",
        "Hello",
        "world",
        "真实标题",
        "引用内可见",
        "列表项",
        "值",
        "保留",
        "兼容",
    ] {
        assert!(
            plain.contains(expected),
            "expected visible text `{expected}` missing from plain_text: {plain}"
        );
    }

    // No empty paragraphs created by standalone comments or `%% a %% %% b %%`
    let BlockKind::Fragment(children) = &doc.doc_body().node().kind else {
        panic!("expected root fragment");
    };
    for child in children.iter() {
        if let BlockKind::Paragraph(inl) = &child.node().kind {
            assert!(
                !inl.plain_text().trim().is_empty(),
                "unexpected empty paragraph: {child}"
            );
        }
    }
    // Exact block sequence: para1, para2, heading, quote, list, table, para_html_compat
    assert_eq!(children.len(), 7, "unexpected block count: {children:?}");
}

#[test]
fn markdown_obsidian_comments_isolation_escapes_non_nesting_and_not_literals() {
    let md = "\
```markdown
%% fenced backticks %%
```

~~~
%%
fenced tildes
%%
~~~

    %% indented code block %%

Inline code `%%` and `%%manim` and `` `%%` `` stay literal.

Math $a %% b %% c$ and $%%$ stay literal.

$$
%% display math %%
$$

$$x %% y$$

\\%% escaped at line start

Escaped inline \\%% literal and \\%% before %% hidden %% end.

Escaped backslash before comment: \\\\%% hidden %%!

Escaped closing inside comment: left %% keep \\%% inside %% right.

Non-nesting: %% first %% middle %%

Empty comments: a %%%% b

%%%%
";
    let parsed = parse_markdown_document(md);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let project = notist_core::check_parsed_modules(&[("doc.md", &parsed.program.root)])
        .expect("checks cleanly");
    let doc = project.eval_document("doc.md").expect("evaluates");

    let BlockKind::Fragment(children) = &doc.doc_body().node().kind else {
        panic!("expected fragment");
    };

    // 0: fenced backtick code block
    let BlockKind::CodeBlock { text, .. } = &children[0].node().kind else {
        panic!("expected backtick code block, got {}", children[0]);
    };
    assert_eq!(text.as_ref(), "%% fenced backticks %%\n");

    // 1: fenced tilde code block
    let BlockKind::CodeBlock { text, .. } = &children[1].node().kind else {
        panic!("expected tilde code block, got {}", children[1]);
    };
    assert_eq!(text.as_ref(), "%%\nfenced tildes\n%%\n");

    // 2: indented code block
    let BlockKind::CodeBlock { text, .. } = &children[2].node().kind else {
        panic!("expected indented code block, got {}", children[2]);
    };
    assert_eq!(text.as_ref(), "%% indented code block %%\n");

    // 3: inline code spans
    let p3 = children[3].plain_text();
    assert!(p3.contains("%%") && p3.contains("%%manim") && p3.contains("`%%`"), "p3: {p3}");

    // 4: inline math
    let BlockKind::Paragraph(p4_inl) = &children[4].node().kind else {
        panic!("expected math paragraph");
    };
    let InlineKind::Fragment(p4_parts) = &p4_inl.node().kind else {
        panic!("expected inline fragment");
    };
    assert!(p4_parts.iter().any(|p| matches!(&p.node().kind, InlineKind::Math(m) if m.as_ref() == "a %% b %% c")));
    assert!(p4_parts.iter().any(|p| matches!(&p.node().kind, InlineKind::Math(m) if m.as_ref() == "%%")));

    // 5 & 6: display math blocks
    assert!(matches!(&children[5].node().kind, BlockKind::Math(m) if m.as_ref() == "%% display math %%"));
    assert!(matches!(&children[6].node().kind, BlockKind::Math(m) if m.as_ref() == "x %% y"));

    // 7: escaped at line start
    assert_eq!(children[7].plain_text(), "%% escaped at line start");

    // 8: escaped inline + real comment
    let p8 = children[8].plain_text();
    assert_eq!(p8, "Escaped inline %% literal and %% before  end.");

    // 9: escaped backslash before comment
    assert_eq!(children[9].plain_text(), "Escaped backslash before comment: \\!");

    // 10: escaped closing inside comment
    assert_eq!(children[10].plain_text(), "Escaped closing inside comment: left  right.");

    // 11: non-nesting (`%% first %%` closes, leaving ` middle %%`)
    assert_eq!(children[11].plain_text(), "Non-nesting:  middle %%");

    // 12: empty inline comment `a %%%% b` (and standalone `%%%%` produces no paragraph)
    assert_eq!(children[12].plain_text(), "Empty comments: a  b");
    assert_eq!(children.len(), 13, "standalone %%%% must not emit a paragraph");

    // Also verify `%% ... %%` works inside `.not` inline and block content literals
    let not_src = r#"
fn demo() -> Block {
    [
        %% hidden block in .not literal %%
        Visible %% hidden inline %% text.
    ]
}
"#;
    let not_proj = notist_core::check_project(&[("lib.not", not_src)]).expect("checks");
    let notist_core::Value::Block(blk) = not_proj.call("lib.not", "demo", &[]).expect("eval")
    else {
        panic!("expected block");
    };
    assert_eq!(blk.plain_text().trim(), "Visible  text.");
}

#[test]
fn markdown_obsidian_comments_preserve_exact_spans_and_line_numbers() {
    let md = "\
%%
第一行注释
第二行注释
# 被注释掉的标题
%%

正文 %% 行内注释 %% 后的 [[target-note]]

## 真实标题

#missing_fn(1)
";
    let analysis = notist_core::ide::WorkspaceAnalysis::analyze(&[("doc.md", md)]);

    // 1. Heading symbol span & line number after multiline + inline comments
    let syms = analysis.document_symbols("doc.md");
    assert_eq!(syms.len(), 1, "only real heading should be in outline: {syms:?}");
    let heading_sym = &syms[0];
    let expected_heading_start = md.find("## 真实标题").unwrap() as u32;
    assert_eq!(heading_sym.span.start, expected_heading_start);
    let lines = notist_core::LineIndex::new(md);
    // Line 0: %%, 1: 第一行, 2: 第二行, 3: # 被注释, 4: %%, 5: blank, 6: 正文, 7: blank, 8: ## 真实标题
    assert_eq!(lines.position(md, heading_sym.span.start as usize).line, 8);

    // 2. Diagnostic span & line number for `#missing_fn(1)` on line 10 (0-based)
    let diags = analysis.diagnostics();
    let call_diag = diags
        .iter()
        .find(|d| d.message().contains("missing_fn"))
        .expect("expected diagnostic for #missing_fn");
    let expected_call_start = md.find("missing_fn").unwrap() as u32;
    assert_eq!(call_diag.span().start, expected_call_start);
    assert_eq!(lines.position(md, call_diag.span().start as usize).line, 10);

    // 3. Wikilink span after inline comment on line 6 (0-based)
    let expected_wiki_start = md.find("[[target-note]]").unwrap() as u32;
    assert_eq!(lines.position(md, expected_wiki_start as usize).line, 6);
    let parsed = parse_markdown_document(md);
    let notist_core::ast::Decl::Function(doc_fn) = &parsed.program.root.declarations[0] else {
        panic!("expected __doc__");
    };
    let notist_core::ast::ExprKind::Document { body, .. } = &doc_fn.body.as_ref().unwrap().kind
    else {
        panic!("expected document expr");
    };
    let notist_core::ast::ExprKind::BlockLiteral(blocks) = &body.kind else {
        panic!("expected block literal");
    };
    let notist_core::ast::BlockPiece::Paragraph { inlines, .. } = &blocks[0] else {
        panic!("expected paragraph");
    };
    let wiki_span = inlines
        .iter()
        .find_map(|p| match p {
            notist_core::ast::InlinePiece::Link { target, span, .. }
                if target == "target-note" =>
            {
                Some(*span)
            }
            _ => None,
        })
        .expect("expected wikilink piece");
    assert_eq!(wiki_span.start, expected_wiki_start);
    assert_eq!(
        &md[wiki_span.start as usize..wiki_span.end as usize],
        "[[target-note]]"
    );
}

#[test]
fn markdown_obsidian_comments_unclosed_behavior() {
    // 1. Unclosed inline `%%` degrades safely to literal text without diagnostics.
    for case in ["CPU reached 100%% today", "Hello %% unclosed inline"] {
        let parsed = parse_markdown_document(case);
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        let proj = notist_core::check_parsed_modules(&[("a.md", &parsed.program.root)]).unwrap();
        let doc = proj.eval_document("a.md").unwrap();
        assert_eq!(doc.plain_text(), case);
    }

    // 2. Unclosed block `%%` consumes to EOF without diagnostics (consistent with `<!--` / `$$`
    //    and real-world Excalidraw `.excalidraw.md` files ending with lone `%%`).
    let block_unclosed = "Visible before\n\n%%\nhidden line\n#bad_call()\n";
    let parsed = parse_markdown_document(block_unclosed);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let proj = notist_core::check_parsed_modules(&[("b.md", &parsed.program.root)]).unwrap();
    let doc = proj.eval_document("b.md").unwrap();
    assert_eq!(doc.plain_text().trim(), "Visible before");

    let trailing_eof = "## Drawing\n```json\n{}\n```\n%%";
    let parsed = parse_markdown_document(trailing_eof);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let proj = notist_core::check_parsed_modules(&[("c.md", &parsed.program.root)]).unwrap();
    let doc = proj.eval_document("c.md").unwrap();
    assert!(!doc.plain_text().contains("%%"));
}

#[test]
fn markdown_list_item_attrs_leading_interleaved_nested_and_distinguished_from_inner_block() {
    let timeline = r#"
struct Stack;
struct Time {
    at: String = "",
    duration: String = "",
}
"#;
    let md = r#"
#import "./tl.not": Stack, Time

@Stack
- a
- b

---

- first
@Time { at: "+0.6s" }
- second

---

@Stack
- parent
  - c1
  @Time { at: "+0.6s" }
  - c2

---

@Stack
- item-level
  - sub1

---

- @Time { duration: "2s" }
  inner-block
  - sub2

---

- parent-ambig
  @Stack
  - child-gets-stack
  - child-sibling
"#;

    let project = notist_core::check_project(&[("tl.not", timeline), ("doc.md", md)])
        .expect("list item attrs document should check");
    let doc = project.eval_document("doc.md").expect("evaluates");
    let stack_id = notist_core::TypeId::new("tl.not", "Stack");
    let time_id = notist_core::TypeId::new("tl.not", "Time");

    let BlockKind::Fragment(raw_children) = &doc.doc_body().node().kind else {
        panic!("expected root fragment");
    };
    let children: Vec<_> = raw_children
        .iter()
        .filter(|b| !matches!(b.node().kind, BlockKind::Divider))
        .collect();
    assert_eq!(children.len(), 6, "expected 6 top-level lists: {children:?}");

    // 1. Leading `@Stack` before `- a\n- b` attaches to items[0], leaving List.attrs empty.
    let BlockKind::List { items, .. } = &children[0].node().kind else {
        panic!("expected list 0");
    };
    assert!(children[0].node().attrs.is_empty(), "List.attrs must be empty");
    assert_eq!(items.len(), 2);
    assert!(matches!(items[0].node().kind, BlockKind::ListItem(_)));
    assert!(items[0].node().attrs.has_typed(&stack_id));
    assert!(items[1].node().attrs.is_empty());
    // List span covers leading `@Stack`.
    let list0_src = &md[children[0].node().span.start as usize..children[0].node().span.end as usize];
    assert!(list0_src.starts_with("@Stack"), "list0 span should cover leading @Stack: {list0_src:?}");

    // 2. Interleaved `@Time` merges into a single List and attaches to items[1].
    let BlockKind::List { items, .. } = &children[1].node().kind else {
        panic!("expected list 1");
    };
    assert!(children[1].node().attrs.is_empty());
    assert_eq!(items.len(), 2, "interleaved @Time must not split same-marker list");
    assert!(items[0].node().attrs.is_empty());
    assert!(items[1].node().attrs.has_typed(&time_id));

    // 3. Nested list: outer item has `@Stack`, inner list merges `- c1` and `@Time\n- c2`.
    let BlockKind::List { items, .. } = &children[2].node().kind else {
        panic!("expected list 2");
    };
    assert_eq!(items.len(), 1);
    assert!(items[0].node().attrs.has_typed(&stack_id));
    let BlockKind::ListItem(parent_body) = &items[0].node().kind else {
        panic!("expected list item");
    };
    let BlockKind::Fragment(parent_parts) = &parent_body.node().kind else {
        panic!("expected parent fragment");
    };
    assert_eq!(parent_parts.len(), 2);
    let BlockKind::List { items: inner_items, .. } = &parent_parts[1].node().kind else {
        panic!("expected nested list");
    };
    assert_eq!(inner_items.len(), 2);
    assert!(inner_items[0].node().attrs.is_empty());
    assert!(inner_items[1].node().attrs.has_typed(&time_id));

    // 4 vs 5. Item-level `@Stack\n- item-level\n  - sub1` vs inner-block `- @Time\n  inner-block\n  - sub2`.
    let BlockKind::List { items: l4, .. } = &children[3].node().kind else {
        panic!("expected list 3");
    };
    assert!(l4[0].node().attrs.has_typed(&stack_id));
    let BlockKind::ListItem(l4_body) = &l4[0].node().kind else {
        panic!("expected list item");
    };
    let BlockKind::Fragment(l4_parts) = &l4_body.node().kind else {
        panic!("expected fragment");
    };
    assert!(l4_parts[0].node().attrs.is_empty(), "inner paragraph must not inherit item-level @Stack");

    let BlockKind::List { items: l5, .. } = &children[4].node().kind else {
        panic!("expected list 4");
    };
    assert!(l5[0].node().attrs.is_empty(), "inner-block @Time must not attach to ListItem");
    let BlockKind::ListItem(l5_body) = &l5[0].node().kind else {
        panic!("expected list item");
    };
    let BlockKind::Fragment(l5_parts) = &l5_body.node().kind else {
        panic!("expected fragment");
    };
    assert!(l5_parts[0].node().attrs.has_typed(&time_id), "inner-block @Time attaches to first Paragraph");

    // 6. Indented `@Stack` inside parent above first child list item attaches to that child item.
    let BlockKind::List { items: l6, .. } = &children[5].node().kind else {
        panic!("expected list 5");
    };
    assert!(l6[0].node().attrs.is_empty(), "parent item must not get indented @Stack");
    let BlockKind::ListItem(l6_body) = &l6[0].node().kind else {
        panic!("expected list item");
    };
    let BlockKind::Fragment(l6_parts) = &l6_body.node().kind else {
        panic!("expected fragment");
    };
    let BlockKind::List { items: l6_children, .. } = &l6_parts[1].node().kind else {
        panic!("expected child list");
    };
    assert!(l6_parts[1].node().attrs.is_empty(), "child List must not get @Stack");
    assert_eq!(l6_children.len(), 2);
    assert!(l6_children[0].node().attrs.has_typed(&stack_id));
    assert!(l6_children[1].node().attrs.is_empty());
}

#[test]
fn markdown_list_merging_handles_loose_comments_stacked_multiline_markers_and_ordered_start() {
    let defs = r#"
struct Stack;
struct Time {
    at: String = "",
    duration: String = "",
}
"#;
    let md = r#"
#import "./defs.not": Stack, Time

- loose1

%% comment before attr %%
@Stack
@Time {
  at: "+0.5s",
  duration: "2s",
}
%% comment after attr %%

- loose2

---

- dash-item
@Stack
* star-item
@Time { at: "+1s" }
* star-item-2

5. fifth
@Time { at: "+2s" }
6. sixth
7. seventh
"#;

    let project = notist_core::check_project(&[("defs.not", defs), ("doc.md", md)])
        .expect("edge cases should check");
    let doc = project.eval_document("doc.md").expect("evaluates");
    let stack_id = notist_core::TypeId::new("defs.not", "Stack");
    let time_id = notist_core::TypeId::new("defs.not", "Time");

    let BlockKind::Fragment(raw_children) = &doc.doc_body().node().kind else {
        panic!("expected root fragment");
    };
    let children: Vec<_> = raw_children
        .iter()
        .filter(|b| !matches!(b.node().kind, BlockKind::Divider))
        .collect();
    // Expect 4 lists:
    // 0: merged loose `-` list (2 items)
    // 1: `- dash-item` (1 item)
    // 2: merged `*` list (2 items)
    // 3: merged ordered `5.` list (3 items, start = 5)
    assert_eq!(children.len(), 4, "unexpected block count: {children:?}");

    // 0: loose list + comments + stacked + multiline attrs
    let BlockKind::List { ordered: false, items: l0, .. } = &children[0].node().kind else {
        panic!("expected list 0");
    };
    assert_eq!(l0.len(), 2);
    assert!(l0[1].node().attrs.has_typed(&stack_id));
    assert!(l0[1].node().attrs.has_typed(&time_id));

    // 1 & 2: `-` and `*` do NOT merge; `@Stack` attaches to first `*` item, `@Time` merges second `*` item
    let BlockKind::List { ordered: false, items: l1, .. } = &children[1].node().kind else {
        panic!("expected list 1");
    };
    assert_eq!(l1.len(), 1);
    assert!(l1[0].node().attrs.is_empty());

    let BlockKind::List { ordered: false, items: l2, .. } = &children[2].node().kind else {
        panic!("expected list 2");
    };
    assert_eq!(l2.len(), 2);
    assert!(l2[0].node().attrs.has_typed(&stack_id));
    assert!(l2[1].node().attrs.has_typed(&time_id));

    // 3: ordered list preserves `start = 5` across merge
    let BlockKind::List { ordered: true, start, items: l3 } = &children[3].node().kind else {
        panic!("expected ordered list 3");
    };
    assert_eq!(*start, 5);
    assert_eq!(l3.len(), 3);
    assert!(l3[0].node().attrs.is_empty());
    assert!(l3[1].node().attrs.has_typed(&time_id));
    assert!(l3[2].node().attrs.is_empty());
}
