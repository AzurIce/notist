use std::collections::BTreeMap;
use std::sync::Arc;

use notist_core::{
    Attrs, Block, BlockKind, CustomNode, CustomValue, Data, Inline, Span, StructFields, TypeId,
};
use notist_html::{
    Annotations, HtmlAttrPatch, RenderHooks, collect_code_blocks, render_block_to,
};

#[test]
fn collect_code_blocks_matches_render_block_to_order() {
    let custom = CustomNode {
        module: Arc::from("ui.not"),
        name: Arc::from("Tabs"),
        props: Arc::from([(
            Arc::from("header"),
            CustomValue::Block(Block::new(
                BlockKind::CodeBlock {
                    lang: Arc::from("ts"),
                    text: Arc::from("const prop = 1;"),
                },
                Attrs::empty(),
                Span::new(10, 20),
            )),
        )]),
        default_slot: Some(Box::new(CustomValue::Block(Block::new(
            BlockKind::CodeBlock {
                lang: Arc::from("rust,no_run"),
                text: Arc::from("fn slot() {}"),
            },
            Attrs::empty(),
            Span::new(21, 30),
        )))),
    };

    let doc = Block::document(
        Block::new(
            BlockKind::Fragment(Arc::from([
                Block::new(
                    BlockKind::CodeBlock {
                        lang: Arc::from("python"),
                        text: Arc::from("print(1)"),
                    },
                    Attrs::empty(),
                    Span::new(1, 9),
                ),
                Block::new(BlockKind::Custom(custom), Attrs::empty(), Span::new(10, 30)),
                Block::new(
                    BlockKind::Quote(Block::new(
                        BlockKind::CodeBlock {
                            lang: Arc::from(""),
                            text: Arc::from("plain"),
                        },
                        Attrs::empty(),
                        Span::new(31, 40),
                    )),
                    Attrs::empty(),
                    Span::new(31, 40),
                ),
            ])),
            Attrs::empty(),
            Span::new(0, 40),
        ),
        Attrs::empty(),
        Span::new(0, 40),
    );

    let collected = collect_code_blocks(&doc);
    assert_eq!(collected.len(), 4);
    assert_eq!(collected[0].index, 0);
    assert_eq!(collected[0].lang, "python");
    assert_eq!(collected[1].index, 1);
    assert_eq!(collected[1].lang, "ts");
    assert_eq!(collected[2].index, 2);
    assert_eq!(collected[2].lang, "rust");
    assert_eq!(collected[2].raw_lang, "rust,no_run");
    assert_eq!(collected[3].index, 3);
    assert_eq!(collected[3].lang, "");

    struct OrderRecorder(Vec<(String, String)>);
    impl RenderHooks for OrderRecorder {
        fn highlight_code(&mut self, lang: &str, text: &str) -> Option<String> {
            self.0.push((lang.to_owned(), text.to_owned()));
            None
        }
    }

    let mut recorder = OrderRecorder(Vec::new());
    let mut html = String::new();
    render_block_to(&doc, &mut recorder, &mut html);
    // `render_block_to` only invokes `highlight_code` when `code_language(lang)` is `Some`.
    let non_empty_collected: Vec<(String, String)> = collected
        .iter()
        .filter(|b| !b.lang.is_empty())
        .map(|b| (b.lang.clone(), b.text.clone()))
        .collect();
    assert_eq!(recorder.0, non_empty_collected);
}

#[test]
fn apply_patch_accepts_safe_attrs_and_rejects_events_and_dangerous_css() {
    struct PatchHooks {
        annotations: Annotations,
    }
    impl RenderHooks for PatchHooks {
        fn annotations(&self) -> Option<&Annotations> {
            Some(&self.annotations)
        }
    }

    let match_id = TypeId::new("slides/lib.not", "Match");
    let mut annotations = Annotations::default();
    annotations.register(match_id.clone(), |_, value, builder| {
        if let Data::Struct(_, StructFields::Tuple(fields)) = value
            && let [Data::String(key)] = fields.as_ref()
        {
            let mut patch = HtmlAttrPatch {
                id: Some("hero-id".into()),
                classes: vec!["slide-match".into()],
                data: BTreeMap::from([
                    ("match".into(), key.to_string()),
                    ("notist-evil".into(), "blocked".into()),
                ]),
                aria: BTreeMap::from([("label".into(), "Hero".into())]),
                css_vars: BTreeMap::from([("gap".into(), "12px".into())]),
                style: BTreeMap::from([
                    ("text-align".into(), "center".into()),
                    ("background-image".into(), "url(javascript:alert(1))".into()),
                    ("color".into(), "red; position:fixed".into()),
                    ("width".into(), "expression(alert(1))".into()),
                ]),
                attrs: BTreeMap::from([
                    ("onclick".into(), "alert(1)".into()),
                    ("onmouseover".into(), "evil()".into()),
                    ("href".into(), "javascript:alert(1)".into()),
                    ("data-extra".into(), "ok".into()),
                ]),
            };
            builder.apply_patch(&patch);
            patch.style.clear();
        }
    });

    let block = Block::new(
        BlockKind::Paragraph(Inline::text("Hi", Span::DUMMY)),
        Attrs::from_items(vec![Data::Struct(
            match_id,
            StructFields::Tuple(Arc::from([Data::String(Arc::from("hero"))])),
        )]),
        Span::DUMMY,
    );

    let mut hooks = PatchHooks { annotations };
    let mut html = String::new();
    render_block_to(&block, &mut hooks, &mut html);

    assert!(html.contains("id=\"hero-id\""), "{html}");
    assert!(html.contains("class=\"slide-match\""), "{html}");
    assert!(html.contains("data-match=\"hero\""), "{html}");
    assert!(html.contains("data-extra=\"ok\""), "{html}");
    assert!(html.contains("aria-label=\"Hero\""), "{html}");
    assert!(html.contains("--gap:12px"), "{html}");
    assert!(html.contains("text-align:center"), "{html}");

    assert!(!html.contains("onclick"), "{html}");
    assert!(!html.contains("onmouseover"), "{html}");
    assert!(!html.contains("href="), "{html}");
    assert!(!html.contains("data-notist-evil"), "{html}");
    assert!(!html.contains("javascript:"), "{html}");
    assert!(!html.contains("expression("), "{html}");
    assert!(!html.contains("position:fixed"), "{html}");
}
