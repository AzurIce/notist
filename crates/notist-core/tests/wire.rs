#![cfg(feature = "serde")]

use std::sync::Arc;

use notist_core::wire::{
    BlockWire, DataStructPayloadWire, DataStructWire, DataWire, InlineWire, ResourcePathWire,
    WIRE_IR_VERSION, WireError,
};
use notist_core::{
    Attrs, Block, BlockKind, CustomNode, CustomValue, Data, Inline, InlineKind, PackageId,
    ResourcePath, Span, StructFields, TableAlign, TypeId,
};

fn round_trip_block(block: &Block) -> (serde_json::Value, Block) {
    let wire = block.to_wire();
    let json_str = serde_json::to_string(&wire).expect("serialize BlockWire");
    let json_val: serde_json::Value = serde_json::from_str(&json_str).expect("parse JSON");
    let decoded_wire: BlockWire = serde_json::from_str(&json_str).expect("deserialize BlockWire");
    let decoded = Block::from_wire(decoded_wire).expect("reconstruct Block");
    (json_val, decoded)
}

fn round_trip_inline(inline: &Inline) -> (serde_json::Value, Inline) {
    let wire = inline.to_wire();
    let json_str = serde_json::to_string(&wire).expect("serialize InlineWire");
    let json_val: serde_json::Value = serde_json::from_str(&json_str).expect("parse JSON");
    let decoded_wire: InlineWire = serde_json::from_str(&json_str).expect("deserialize InlineWire");
    let decoded = Inline::from_wire(decoded_wire).expect("reconstruct Inline");
    (json_val, decoded)
}

#[test]
fn round_trips_all_inline_and_block_variants_with_spans_and_attrs() {
    assert_eq!(WIRE_IR_VERSION, 1);

    let ws_path = ResourcePath::from_canonical("assets/logo.png").unwrap();
    let pkg_id = PackageId::git("https://example.com/ui", "ui");
    let pkg_path = ResourcePath::from_package_canonical(pkg_id.clone(), "icons/star.svg").unwrap();

    let struct_unit = Data::Struct(TypeId::new("defs.not", "Pinned"), StructFields::Unit);
    let struct_empty_tuple = Data::Struct(
        TypeId::new("defs.not", "EmptyTuple"),
        StructFields::Tuple(Arc::from([])),
    );
    let struct_empty_named = Data::Struct(
        TypeId::new("defs.not", "EmptyNamed"),
        StructFields::Named(Arc::from([])),
    );
    let struct_named = Data::Struct(
        TypeId::new("defs.not", "Meta"),
        StructFields::Named(Arc::from([
            (Arc::from("flag"), Data::Bool(true)),
            (Arc::from("big"), Data::Int(i64::MAX)),
            (Arc::from("negBig"), Data::Int(i64::MIN)),
            (Arc::from("small"), Data::Int(42)),
            (Arc::from("ratio"), Data::Float(1.5)),
            (Arc::from("unit"), Data::Unit),
            (Arc::from("ws"), Data::Path(ws_path.clone())),
            (Arc::from("pkg"), Data::Path(pkg_path.clone())),
            (
                Arc::from("list"),
                Data::List(Arc::from([Data::String(Arc::from("a")), Data::Int(2)])),
            ),
            (
                Arc::from("dict"),
                Data::dict(vec![
                    (Arc::from("z"), Data::String(Arc::from("last"))),
                    (Arc::from("a"), Data::String(Arc::from("first"))),
                    // Looks like a struct JSON object, must stay a plain Dict!
                    (Arc::from("$type"), Data::String(Arc::from("fake::Type"))),
                ]),
            ),
        ])),
    );
    let struct_tuple = Data::Struct(
        TypeId::new("slides/lib.not", "Match"),
        StructFields::Tuple(Arc::from([Data::String(Arc::from("hero"))])),
    );

    // Preserve duplicate struct annotations and attachment order alongside dicts.
    let rich_attrs = Attrs::from_items(vec![
        struct_unit.clone(),
        Data::dict(vec![
            (Arc::from("id"), Data::String(Arc::from("sec-1"))),
            (Arc::from("class"), Data::String(Arc::from("lead"))),
        ]),
        struct_tuple.clone(),
        struct_unit.clone(),
        struct_empty_tuple.clone(),
        struct_empty_named.clone(),
        struct_named.clone(),
    ]);

    let custom_node = CustomNode {
        module: Arc::from("components/card.not"),
        name: Arc::from("Card"),
        props: Arc::from([
            (Arc::from("u"), CustomValue::Unit),
            (Arc::from("du"), CustomValue::Data(Data::Unit)),
            (Arc::from("bf"), CustomValue::Bool(false)),
            (Arc::from("dbf"), CustomValue::Data(Data::Bool(false))),
            (Arc::from("i"), CustomValue::Int(i64::MAX)),
            (Arc::from("f"), CustomValue::Float(2.25)),
            (Arc::from("s"), CustomValue::String(Arc::from("plain"))),
            (
                Arc::from("ds"),
                CustomValue::Data(Data::String(Arc::from("data-str"))),
            ),
            (Arc::from("p"), CustomValue::Path(ws_path.clone())),
            (
                Arc::from("dp"),
                CustomValue::Data(Data::Path(pkg_path.clone())),
            ),
            (
                Arc::from("empty_data_list"),
                CustomValue::DataList(Arc::from([])),
            ),
            (
                Arc::from("empty_content_list"),
                CustomValue::ContentList(Arc::from([])),
            ),
            (
                Arc::from("inline_slot"),
                CustomValue::Inline(Inline::text("slot-text", Span::new(10, 19))),
            ),
            (
                Arc::from("block_slot"),
                CustomValue::Block(Block::new(
                    BlockKind::Paragraph(Inline::text("p", Span::new(20, 21))),
                    Attrs::empty(),
                    Span::new(20, 21),
                )),
            ),
            (
                Arc::from("nested_list"),
                CustomValue::ContentList(Arc::from([CustomValue::Inline(Inline::text(
                    "item",
                    Span::new(22, 26),
                ))])),
            ),
        ]),
        default_slot: Some(Box::new(CustomValue::Block(Block::new(
            BlockKind::Divider,
            Attrs::empty(),
            Span::new(27, 30),
        )))),
    };

    let all_inlines = Inline::new(
        InlineKind::Fragment(Arc::from([
            Inline::text("hello", Span::new(1, 6)),
            Inline::new(
                InlineKind::Strong(Inline::text("b", Span::new(7, 8))),
                Attrs::empty(),
                Span::new(6, 9),
            ),
            Inline::new(
                InlineKind::Emph(Inline::text("i", Span::new(10, 11))),
                Attrs::empty(),
                Span::new(9, 12),
            ),
            Inline::new(
                InlineKind::Strike(Inline::text("s", Span::new(13, 14))),
                Attrs::empty(),
                Span::new(12, 15),
            ),
            Inline::new(
                InlineKind::Underline(Inline::text("u", Span::new(16, 17))),
                Attrs::empty(),
                Span::new(15, 18),
            ),
            Inline::new(InlineKind::Raw(Arc::from("code()")), Attrs::empty(), Span::new(18, 26)),
            Inline::new(InlineKind::Math(Arc::from("x^2")), Attrs::empty(), Span::new(26, 31)),
            Inline::new(
                InlineKind::Link {
                    target: Arc::from("guide.md"),
                    label: Inline::text("Guide", Span::new(32, 37)),
                },
                Attrs::empty(),
                Span::new(31, 48),
            ),
            Inline::new(
                InlineKind::WikiLink {
                    target: Arc::from("guide#intro"),
                    label: Inline::text("Guide", Span::new(49, 54)),
                },
                Attrs::empty(),
                Span::new(48, 66),
            ),
            Inline::new(
                InlineKind::LinkPath {
                    target: ws_path.clone(),
                    label: Inline::text("Logo", Span::new(67, 71)),
                },
                Attrs::empty(),
                Span::new(66, 85),
            ),
            Inline::new(
                InlineKind::Image {
                    target: Arc::from("./pic.png"),
                    alt: Arc::from("Pic"),
                },
                Attrs::empty(),
                Span::new(85, 100),
            ),
            Inline::new(
                InlineKind::ImagePath {
                    target: pkg_path.clone(),
                    alt: Arc::from("Star"),
                },
                Attrs::empty(),
                Span::new(100, 120),
            ),
            Inline::new(
                InlineKind::Custom(custom_node.clone()),
                Attrs::empty(),
                Span::new(120, 140),
            ),
        ])),
        rich_attrs.clone(),
        Span::new(1, 140),
    );

    let (inline_json, decoded_inline) = round_trip_inline(&all_inlines);
    assert_eq!(decoded_inline, all_inlines);
    assert_eq!(decoded_inline.node().span, Span::new(1, 140));
    // Verify distinct wire discriminants for Link / WikiLink / LinkPath / Image / ImagePath.
    let children = inline_json["children"].as_array().unwrap();
    assert_eq!(children[7]["kind"], "link");
    assert_eq!(children[8]["kind"], "wikiLink");
    assert_eq!(children[9]["kind"], "linkPath");
    assert_eq!(children[9]["target"]["root"], "workspace");
    assert_eq!(children[10]["kind"], "image");
    assert_eq!(children[11]["kind"], "imagePath");
    assert_eq!(children[11]["target"]["root"], "package");

    let doc = Block::document(
        Block::new(
            BlockKind::Fragment(Arc::from([
                Block::new(
                    BlockKind::Paragraph(all_inlines.clone()),
                    Attrs::empty(),
                    Span::new(1, 140),
                ),
                Block::new(
                    BlockKind::Heading {
                        level: 2,
                        title: Inline::text("Heading", Span::new(142, 149)),
                    },
                    Attrs::empty(),
                    Span::new(140, 150),
                ),
                Block::new(
                    BlockKind::Callout {
                        kind: Arc::from("warning"),
                        body: Block::new(
                            BlockKind::Paragraph(Inline::text("Watch out", Span::new(155, 164))),
                            Attrs::empty(),
                            Span::new(155, 164),
                        ),
                    },
                    Attrs::empty(),
                    Span::new(150, 165),
                ),
                Block::new(
                    BlockKind::CodeBlock {
                        lang: Arc::from("rust,no_run"),
                        text: Arc::from("fn main() {}\n"),
                    },
                    Attrs::empty(),
                    Span::new(165, 190),
                ),
                Block::new(
                    BlockKind::List {
                        ordered: true,
                        start: 5,
                        items: Arc::from([Block::new(
                            BlockKind::ListItem(Block::new(
                                BlockKind::Paragraph(Inline::text("Item 5", Span::new(195, 201))),
                                Attrs::empty(),
                                Span::new(195, 201),
                            )),
                            Attrs::from_items(vec![struct_tuple.clone()]),
                            Span::new(192, 202),
                        )]),
                    },
                    Attrs::empty(),
                    Span::new(190, 205),
                ),
                Block::new(
                    BlockKind::Quote(Block::new(
                        BlockKind::Paragraph(Inline::text("Quoted", Span::new(207, 213))),
                        Attrs::empty(),
                        Span::new(207, 213),
                    )),
                    Attrs::empty(),
                    Span::new(205, 215),
                ),
                Block::new(BlockKind::Divider, Attrs::empty(), Span::new(215, 218)),
                Block::new(
                    BlockKind::Table {
                        headers: Arc::from([
                            Inline::text("A", Span::new(220, 221)),
                            Inline::text("B", Span::new(222, 223)),
                            Inline::text("C", Span::new(224, 225)),
                            Inline::text("D", Span::new(226, 227)),
                        ]),
                        alignments: Arc::from([
                            TableAlign::None,
                            TableAlign::Left,
                            TableAlign::Center,
                            TableAlign::Right,
                        ]),
                        rows: Arc::from([Arc::from([
                            Inline::text("1", Span::new(230, 231)),
                            Inline::text("2", Span::new(232, 233)),
                            Inline::text("3", Span::new(234, 235)),
                            Inline::text("4", Span::new(236, 237)),
                        ])]),
                    },
                    Attrs::empty(),
                    Span::new(218, 240),
                ),
                Block::new(
                    BlockKind::Math(Arc::from("\\sum_{i=1}^n i")),
                    Attrs::empty(),
                    Span::new(240, 260),
                ),
                Block::new(
                    BlockKind::Custom(custom_node),
                    Attrs::empty(),
                    Span::new(260, 280),
                ),
                Block::new(
                    BlockKind::Div(Block::new(
                        BlockKind::Divider,
                        Attrs::empty(),
                        Span::new(281, 284),
                    )),
                    Attrs::empty(),
                    Span::new(280, 285),
                ),
                Block::new(
                    BlockKind::SectionBox(Block::new(
                        BlockKind::Divider,
                        Attrs::empty(),
                        Span::new(286, 289),
                    )),
                    Attrs::empty(),
                    Span::new(285, 290),
                ),
                Block::new(
                    BlockKind::Section {
                        heading: Block::new(
                            BlockKind::Heading {
                                level: 3,
                                title: Inline::text("Sec", Span::new(291, 294)),
                            },
                            Attrs::empty(),
                            Span::new(290, 295),
                        ),
                        body: Block::new(
                            BlockKind::Paragraph(Inline::text("Body", Span::new(296, 300))),
                            Attrs::empty(),
                            Span::new(296, 300),
                        ),
                    },
                    Attrs::empty(),
                    Span::new(290, 305),
                ),
            ])),
            Attrs::empty(),
            Span::new(0, 310),
        ),
        rich_attrs,
        Span::new(0, 310),
    );

    let (doc_json, decoded_doc) = round_trip_block(&doc);
    assert_eq!(decoded_doc, doc);
    assert_eq!(decoded_doc.node().span, Span::new(0, 310));
    assert_eq!(doc_json["kind"], "document");
    let body_children = doc_json["body"]["children"].as_array().unwrap();
    assert_eq!(body_children[2]["kind"], "callout");
    assert_eq!(body_children[2]["calloutKind"], "warning");
    assert_eq!(body_children[11]["kind"], "sectionBox");
    assert_eq!(body_children[12]["kind"], "section");
}

#[test]
fn round_trips_non_finite_floats_and_safe_int_boundaries() {
    let attrs = Attrs::from_items(vec![Data::dict(vec![
        (Arc::from("nan"), Data::Float(f64::NAN)),
        (Arc::from("inf"), Data::Float(f64::INFINITY)),
        (Arc::from("ninf"), Data::Float(f64::NEG_INFINITY)),
        (Arc::from("safe_max"), Data::Int((1_i64 << 53) - 1)),
        (Arc::from("unsafe_pos"), Data::Int(1_i64 << 53)),
        (Arc::from("unsafe_neg"), Data::Int(-(1_i64 << 53))),
    ])]);
    let block = Block::new(BlockKind::Divider, attrs, Span::new(0, 3));
    let wire = block.to_wire();
    let json = serde_json::to_value(&wire).unwrap();
    let entries = json["attrs"][0]["entries"].as_array().unwrap();
    assert_eq!(entries[0][1]["value"], "NaN");
    assert_eq!(entries[1][1]["value"], "Infinity");
    assert_eq!(entries[2][1]["value"], "-Infinity");
    assert!(entries[3][1]["value"].is_i64());
    assert!(entries[4][1]["value"].is_string());
    assert!(entries[5][1]["value"].is_string());

    let decoded = Block::from_wire(serde_json::from_value(json).unwrap()).unwrap();
    let decoded_attrs = &decoded.node().attrs;
    assert!(matches!(decoded_attrs.get("nan"), Some(Data::Float(v)) if v.is_nan()));
    assert_eq!(decoded_attrs.get("inf"), Some(&Data::Float(f64::INFINITY)));
    assert_eq!(
        decoded_attrs.get("ninf"),
        Some(&Data::Float(f64::NEG_INFINITY))
    );
    assert_eq!(
        decoded_attrs.get("safe_max"),
        Some(&Data::Int((1_i64 << 53) - 1))
    );
    assert_eq!(decoded_attrs.get("unsafe_pos"), Some(&Data::Int(1_i64 << 53)));
    assert_eq!(
        decoded_attrs.get("unsafe_neg"),
        Some(&Data::Int(-(1_i64 << 53)))
    );
}

#[test]
fn rejects_invalid_paths_and_malformed_type_ids() {
    let escaping = ResourcePathWire::Workspace {
        rel: "../secret.txt".into(),
    };
    assert!(matches!(
        ResourcePath::try_from(escaping),
        Err(WireError::InvalidPath { .. })
    ));

    let slash_prefixed = ResourcePathWire::Workspace {
        rel: "/abs/path.png".into(),
    };
    assert!(matches!(
        ResourcePath::try_from(slash_prefixed),
        Err(WireError::InvalidPath { .. })
    ));

    let url_scheme = ResourcePathWire::Workspace {
        rel: "javascript:alert(1)".into(),
    };
    assert!(matches!(
        ResourcePath::try_from(url_scheme),
        Err(WireError::InvalidPath { .. })
    ));

    let backslash = ResourcePathWire::Workspace {
        rel: "a\\b.png".into(),
    };
    assert!(matches!(
        ResourcePath::try_from(backslash),
        Err(WireError::InvalidPath { .. })
    ));

    let empty_pkg = ResourcePathWire::Package {
        package: String::new(),
        rel: "icon.svg".into(),
    };
    assert_eq!(
        ResourcePath::try_from(empty_pkg),
        Err(WireError::EmptyPackageId)
    );

    let invalid_struct = DataWire::Struct(DataStructWire {
        module: String::new(),
        name: "Bad".into(),
        payload: DataStructPayloadWire::Unit,
    });
    assert!(matches!(
        Data::try_from(invalid_struct),
        Err(WireError::InvalidTypeId { .. })
    ));
}

#[test]
fn notist_view_evaluates_to_lossless_wire_struct_with_resource_path() {
    let doc = r#"
#import "notist/view": View
@!View { title: "Timeline", entry: p"./dist/timeline.js" }

# Events
"#;
    let project = notist_core::check_project(&[("notes/demo.md", doc)]).expect("checks");
    let block = project.eval_document("notes/demo.md").expect("evals");
    let (json, decoded) = round_trip_block(&block);
    assert_eq!(decoded, block);

    let view_wire = &json["attrs"][0];
    assert_eq!(view_wire["type"], "struct");
    assert_eq!(view_wire["module"], "notist/view/lib.not");
    assert_eq!(view_wire["name"], "View");
    assert_eq!(view_wire["structKind"], "named");

    let fields = view_wire["fields"].as_array().unwrap();
    assert_eq!(fields[0][0], "id");
    assert_eq!(fields[0][1], serde_json::json!({ "type": "string", "value": "" }));
    assert_eq!(fields[1][0], "title");
    assert_eq!(
        fields[1][1],
        serde_json::json!({ "type": "string", "value": "Timeline" })
    );
    assert_eq!(fields[2][0], "entry");
    assert_eq!(
        fields[2][1],
        serde_json::json!({
            "type": "path",
            "value": { "root": "workspace", "rel": "notes/dist/timeline.js" }
        })
    );
}
