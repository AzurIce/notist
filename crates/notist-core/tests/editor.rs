use notist_core::{
    BlockKind, Decl, EvalLimits, InlineKind, NoDataHost, Utf16OffsetMap, WidgetSlotKind,
    WidgetValue, check_project, parse_markdown_document, parse_markdown_editor_decor,
};

#[test]
fn isolated_widget_eval_succeeds_despite_broken_siblings_and_missing_imports() {
    let ui_lib = r#"
fn badge(text: String) -> Inline {
    strong[text]
}

fn card(title: String)[body: Block] -> Block;
"#;

    let doc_src = r#"#import "ui.not" as ui
#import "missing.not" as nope

# 标题

状态：#ui.badge("beta")，公式 $x^2 + 1$。

#ui.card("架构")[
  内容 **加粗**
]

#broken_call(

| A | B |
| --- | ---: |
| 1 | 2 |

$$
E = mc^2
$$
"#;

    let project = check_project(&[("ui.not", ui_lib)]).expect("ui.not checks");
    let parsed_doc = parse_markdown_document(doc_src);
    let imports: Vec<_> = parsed_doc
        .program
        .root
        .declarations
        .iter()
        .filter_map(|d| match d {
            Decl::Import(imp) => Some(imp.clone()),
            _ => None,
        })
        .collect();

    let editor_doc = parse_markdown_editor_decor(doc_src);
    assert!(editor_doc.widget_slots.len() >= 5);

    let mut badge_ok = false;
    let mut math_inline_ok = false;
    let mut card_ok = false;
    let mut broken_failed = false;
    let mut table_ok = false;
    let mut math_block_ok = false;

    for slot in &editor_doc.widget_slots {
        let snippet = &doc_src[slot.span.start as usize..slot.span.end as usize];
        let res = project.eval_widget_snippet(
            "doc.md",
            &imports,
            snippet,
            slot.kind,
            &NoDataHost,
            EvalLimits::default(),
        );
        match slot.kind {
            WidgetSlotKind::NotistInlineExpr => {
                let WidgetValue::Inline(inl) = res.expect("inline call ok") else {
                    panic!("expected inline");
                };
                assert!(matches!(inl.node().kind, InlineKind::Strong(_)));
                badge_ok = true;
            }
            WidgetSlotKind::MathInline => {
                let WidgetValue::Inline(inl) = res.expect("inline math ok") else {
                    panic!("expected inline");
                };
                assert!(matches!(&inl.node().kind, InlineKind::Math(m) if m.as_ref() == "x^2 + 1"));
                math_inline_ok = true;
            }
            WidgetSlotKind::NotistBlockExpr if snippet.starts_with("#ui.card") => {
                let WidgetValue::Block(blk) = res.expect("card ok") else {
                    panic!("expected block");
                };
                assert!(matches!(&blk.node().kind, BlockKind::Custom(c) if c.name.as_ref() == "card"));
                card_ok = true;
            }
            WidgetSlotKind::NotistBlockExpr if snippet.starts_with("#broken_call") => {
                assert!(res.is_err(), "broken call should fail locally");
                broken_failed = true;
            }
            WidgetSlotKind::Table => {
                let WidgetValue::Block(blk) = res.expect("table ok") else {
                    panic!("expected block");
                };
                assert!(matches!(blk.node().kind, BlockKind::Table { .. }));
                table_ok = true;
            }
            WidgetSlotKind::MathBlock => {
                let WidgetValue::Block(blk) = res.expect("math block ok") else {
                    panic!("expected block");
                };
                assert!(matches!(&blk.node().kind, BlockKind::Math(m) if m.as_ref() == "E = mc^2"));
                math_block_ok = true;
            }
            _ => {}
        }
    }

    assert!(badge_ok && math_inline_ok && card_ok && broken_failed && table_ok && math_block_ok);

    // Ensure UTF-16 projection works cleanly on the full document with CJK.
    let utf16 = editor_doc.to_utf16(&Utf16OffsetMap::new(doc_src));
    assert_eq!(utf16.widget_slots.len(), editor_doc.widget_slots.len());
}

#[test]
fn tab_indented_and_nested_blocks_keep_exact_markers() {
    let cases = [
        ("indented-2", "类别 Category:\n\n  - **Rethink**：重新思考\n  - **Task**：需要完成的\n"),
        ("nested-2", "- 类别 Category:\n  - **Rethink**：重新思考\n  - **Task**：需要完成的\n"),
        ("nested-4", "- 类别 Category:\n    - **Rethink**：重新思考\n    - **Task**：需要完成的\n"),
        ("nested-tab", "- 类别 Category:\n\t- **Rethink**：重新思考\n\t- **Task**：需要完成的\n"),
        ("nested-tab-task", "- 类别 Category:\n\t- [x] **Rethink**：重新思考\n\t- [ ] **Task**：需要完成的\n"),
        ("same-line-double", "- - **Rethink**：重新思考\n"),
        ("blockquote-tab", "> - 类别 Category:\n> \t- **Rethink**：重新思考\n"),
    ];
    for (name, src) in cases {
        let doc = parse_markdown_editor_decor(src);
        let mut saw_strong = false;
        for d in &doc.decors {
            match &d.kind {
                notist_core::EditorDecorKind::ListItem { marker, .. } => {
                    assert_eq!(
                        &src[marker.start as usize..marker.end as usize],
                        "-",
                        "case {name}: list item marker must be `-`"
                    );
                }
                notist_core::EditorDecorKind::Strong => {
                    assert_eq!(&src[d.markers[0].start as usize..d.markers[0].end as usize], "**");
                    assert_eq!(&src[d.markers[1].start as usize..d.markers[1].end as usize], "**");
                    saw_strong = true;
                }
                _ => {}
            }
        }
        assert!(saw_strong, "case {name}: expected Strong decor");
    }

    // Tab-indented heading and fenced code block inside a list item
    let nested_blocks = "- Item\n\t## 嵌套标题\n\t```rust\n\tfn f() {}\n\t```\n";
    let doc = parse_markdown_editor_decor(nested_blocks);
    let heading = doc
        .decors
        .iter()
        .find(|d| matches!(d.kind, notist_core::EditorDecorKind::Heading { level: 2 }))
        .expect("nested heading");
    assert_eq!(
        &nested_blocks[heading.markers[0].start as usize..heading.markers[0].end as usize],
        "## "
    );
    let cb = doc
        .decors
        .iter()
        .find(|d| matches!(d.kind, notist_core::EditorDecorKind::CodeBlock { .. }))
        .expect("nested codeblock");
    if let notist_core::EditorDecorKind::CodeBlock { open_fence, close_fence, .. } = &cb.kind {
        assert_eq!(
            &nested_blocks[open_fence.start as usize..open_fence.end as usize],
            "```rust"
        );
        let cf = close_fence.expect("closing fence");
        assert_eq!(
            nested_blocks[cf.start as usize..cf.end as usize].trim(),
            "```"
        );
    }
}

#[test]
fn image_widget_slots_handle_video_embeds_cleanly() {
    let src = "Before ![](video/demo.mp4) and ![Demo Clip](media/CLIP.WEBM?v=1#t=2) after.\n";
    let editor_doc = parse_markdown_editor_decor(src);
    let image_slots: Vec<_> = editor_doc
        .widget_slots
        .iter()
        .filter(|slot| slot.kind == WidgetSlotKind::Image)
        .collect();
    assert_eq!(image_slots.len(), 2, "slots: {:?}", editor_doc.widget_slots);

    let first_snippet = &src[image_slots[0].span.start as usize..image_slots[0].span.end as usize];
    let second_snippet = &src[image_slots[1].span.start as usize..image_slots[1].span.end as usize];
    assert_eq!(first_snippet, "![](video/demo.mp4)");
    assert_eq!(second_snippet, "![Demo Clip](media/CLIP.WEBM?v=1#t=2)");

    let project = check_project(&[]).expect("empty project checks");
    let first_val = project
        .eval_widget_snippet(
            "doc.md",
            &[],
            first_snippet,
            WidgetSlotKind::Image,
            &NoDataHost,
            EvalLimits::default(),
        )
        .expect("eval empty-alt video widget");
    let WidgetValue::Inline(first_inline) = first_val else {
        panic!("expected inline widget");
    };
    assert!(
        matches!(
            &first_inline.node().kind,
            InlineKind::Image { target, alt }
                if target.as_ref() == "video/demo.mp4" && alt.is_empty()
        ),
        "unexpected first inline: {first_inline:?}"
    );

    let second_val = project
        .eval_widget_snippet(
            "doc.md",
            &[],
            second_snippet,
            WidgetSlotKind::Image,
            &NoDataHost,
            EvalLimits::default(),
        )
        .expect("eval labeled video widget");
    let WidgetValue::Inline(second_inline) = second_val else {
        panic!("expected inline widget");
    };
    assert!(
        matches!(
            &second_inline.node().kind,
            InlineKind::Image { target, alt }
                if target.as_ref() == "media/CLIP.WEBM?v=1#t=2" && alt.as_ref() == "Demo Clip"
        ),
        "unexpected second inline: {second_inline:?}"
    );
}

#[test]
fn image_widget_slots_handle_audio_embeds_cleanly() {
    let src = "Before ![](audio/voice.wav) and ![Track Clip](media/CLIP.MP3?v=1#t=2) after.\n";
    let editor_doc = parse_markdown_editor_decor(src);
    let image_slots: Vec<_> = editor_doc
        .widget_slots
        .iter()
        .filter(|slot| slot.kind == WidgetSlotKind::Image)
        .collect();
    assert_eq!(image_slots.len(), 2, "slots: {:?}", editor_doc.widget_slots);

    let first_snippet = &src[image_slots[0].span.start as usize..image_slots[0].span.end as usize];
    let second_snippet = &src[image_slots[1].span.start as usize..image_slots[1].span.end as usize];
    assert_eq!(first_snippet, "![](audio/voice.wav)");
    assert_eq!(second_snippet, "![Track Clip](media/CLIP.MP3?v=1#t=2)");

    let project = check_project(&[]).expect("empty project checks");
    let first_val = project
        .eval_widget_snippet(
            "doc.md",
            &[],
            first_snippet,
            WidgetSlotKind::Image,
            &NoDataHost,
            EvalLimits::default(),
        )
        .expect("eval empty-alt audio widget");
    let WidgetValue::Inline(first_inline) = first_val else {
        panic!("expected inline widget");
    };
    assert!(
        matches!(
            &first_inline.node().kind,
            InlineKind::Image { target, alt }
                if target.as_ref() == "audio/voice.wav" && alt.is_empty()
        ),
        "unexpected first inline: {first_inline:?}"
    );

    let second_val = project
        .eval_widget_snippet(
            "doc.md",
            &[],
            second_snippet,
            WidgetSlotKind::Image,
            &NoDataHost,
            EvalLimits::default(),
        )
        .expect("eval labeled audio widget");
    let WidgetValue::Inline(second_inline) = second_val else {
        panic!("expected inline widget");
    };
    assert!(
        matches!(
            &second_inline.node().kind,
            InlineKind::Image { target, alt }
                if target.as_ref() == "media/CLIP.MP3?v=1#t=2" && alt.as_ref() == "Track Clip"
        ),
        "unexpected second inline: {second_inline:?}"
    );
}
