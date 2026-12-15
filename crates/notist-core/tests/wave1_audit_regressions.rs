//! Wave 1 audit regression tests for `notist-core`:
//! `C1`, `C2`, `C3`, `R2`, `R3` (core), `D1`, `D2`, `D3`.

use std::sync::Arc;

use notist_core::{
    Attrs, Block, BlockKind, CheckedProgram, Data, DataHost, Diagnostic, FromValue, MemoryFileTree,
    PackageImportContext, ResourcePath, Span, StructFields, StructValue, TypeError, TypeId, Value,
    check, check_project, check_project_with_context, parse,
};

fn check_src(src: &str) -> Result<CheckedProgram, Vec<Diagnostic>> {
    let res = parse(src);
    assert!(
        res.diagnostics.is_empty(),
        "parse errors: {:?}",
        res.diagnostics
    );
    check(&res.program)
}

// ---------------------------------------------------------------------------
// C1: Generic `Data { x: x }` static POD checking + accurate user span
// ---------------------------------------------------------------------------

#[test]
fn c1_generic_data_literal_with_non_pod_reports_static_error_at_user_span() {
    let mod_src = r#"
fn pack<T: Type>(x: T) -> Data {
    Data { x: x }
}
fn consume(d: Data) -> Inline {
    text("ok")
}
"#;
    let doc_src = r#"#import "./lib.not" as lib

#lib.consume(lib.pack(text("test")))
"#;
    let err = check_project(&[("lib.not", mod_src), ("doc.md", doc_src)])
        .expect_err("generic Data { x: x } instantiated with Inline must fail statically");
    let has_non_pod = err.iter().any(|d| {
        let msg = d.message();
        d.module != "notist"
            && d.span() != Span::DUMMY
            && (msg.contains("POD") || msg.contains("Data"))
    });
    assert!(
        has_non_pod,
        "expected static non-POD error at user span (not notist:1:1), got: {err:?}"
    );
}

#[test]
fn c1_builtin_data_call_with_non_pod_reports_at_user_call_site() {
    let mod_src = "fn consume(d: Data) -> Inline { text(\"ok\") }\n";
    let doc_src = "#import \"./lib.not\" as lib\n\n#lib.consume(data(text(\"hello\")))\n";
    let err = check_project(&[("lib.not", mod_src), ("doc.md", doc_src)])
        .expect_err("data(Inline) must fail statically");
    assert!(
        err.iter().all(|d| d.module != "notist"),
        "diagnostic must point to user file, not builtin notist: {err:?}"
    );
    assert!(
        err.iter().any(|d| d.module == "doc.md" && d.span() != Span::DUMMY),
        "expected non-dummy span in doc.md, got: {err:?}"
    );
}

// ---------------------------------------------------------------------------
// C2: Struct default expression cycle detection (no stack overflow)
// ---------------------------------------------------------------------------

#[test]
fn c2_direct_and_mutual_struct_default_cycles_emit_clean_diagnostics() {
    let direct = "struct A { x: Int = A {}.x }\n";
    let err = check_src(direct).expect_err("direct default cycle must fail");
    assert!(
        err.iter()
            .any(|d| matches!(d.error, TypeError::CyclicStructDefault { .. })),
        "expected CyclicStructDefault diagnostic, got: {err:?}"
    );

    let mutual = r#"
struct A { x: Int = B {}.y }
struct B { y: Int = A {}.x }
"#;
    let err = check_src(mutual).expect_err("mutual default cycle must fail");
    assert!(
        err.iter()
            .any(|d| matches!(d.error, TypeError::CyclicStructDefault { .. })),
        "expected mutual CyclicStructDefault diagnostic, got: {err:?}"
    );

    // Non-cyclic self-construction providing the field explicitly remains valid!
    let finite = r#"
struct A { x: Int = 1 }
fn ok() -> Int { A { x: 42 }.x }
"#;
    let prog = check_src(finite).expect("finite struct default must succeed");
    assert_eq!(i64::from_value(prog.call("ok", &[]).unwrap()).unwrap(), 42);
}

// ---------------------------------------------------------------------------
// C3: Cross-boundary `StructValue` validation and Named field reordering
// ---------------------------------------------------------------------------

#[test]
fn c3_reordered_and_invalid_external_struct_values_are_validated_and_reordered() {
    let src = r#"
struct Pair { a: Int, b: String }
fn read_a(p: Pair) -> Int { p.a }
fn read_b(p: Pair) -> String { p.b }
fn read_attr_b(blk: Block) -> String {
    let p = blk.attr_or<Pair>(Pair { a: 0, b: "none" });
    p.b
}
"#;
    let prog = check_src(src).expect("program checks");
    let pair_tid = TypeId::new("<root>", "Pair");

    // 1. Named fields supplied in REVERSED order (`b` before `a`) from Rust API:
    let reversed = Value::Struct(Arc::new(StructValue {
        type_id: pair_tid.clone(),
        fields: StructFields::Named(Arc::from([
            (Arc::from("b"), Data::String(Arc::from("second"))),
            (Arc::from("a"), Data::Int(77)),
        ])),
    }));
    assert_eq!(
        i64::from_value(prog.call("read_a", &[reversed.clone()]).unwrap()).unwrap(),
        77
    );
    assert_eq!(
        String::from_value(prog.call("read_b", &[reversed]).unwrap()).unwrap(),
        "second"
    );

    // 2. Reordered Named fields inside `Attrs`:
    let attrs = Attrs::from_items(vec![Data::Struct(
        pair_tid.clone(),
        StructFields::Named(Arc::from([
            (Arc::from("b"), Data::String(Arc::from("from-attr"))),
            (Arc::from("a"), Data::Int(9)),
        ])),
    )]);
    let blk = Block::new(BlockKind::Divider, attrs, Span::DUMMY);
    assert_eq!(
        String::from_value(prog.call("read_attr_b", &[Value::Block(blk)]).unwrap()).unwrap(),
        "from-attr"
    );

    // 3. Invalid external StructValue (wrong field type / missing field / wrong kind):
    let wrong_type = Value::Struct(Arc::new(StructValue {
        type_id: pair_tid.clone(),
        fields: StructFields::Named(Arc::from([
            (Arc::from("a"), Data::String(Arc::from("not-an-int"))),
            (Arc::from("b"), Data::String(Arc::from("ok"))),
        ])),
    }));
    assert!(
        prog.call("read_a", &[wrong_type]).is_err(),
        "wrong field type in external StructValue must fail cleanly"
    );

    let missing_field = Value::Struct(Arc::new(StructValue {
        type_id: pair_tid.clone(),
        fields: StructFields::Named(Arc::from([(Arc::from("a"), Data::Int(1))])),
    }));
    assert!(
        prog.call("read_a", &[missing_field]).is_err(),
        "missing field in external StructValue must fail cleanly"
    );

    let wrong_kind = Value::Struct(Arc::new(StructValue {
        type_id: pair_tid,
        fields: StructFields::Unit,
    }));
    assert!(
        prog.call("read_a", &[wrong_kind]).is_err(),
        "wrong struct kind in external StructValue must fail cleanly"
    );
}

// ---------------------------------------------------------------------------
// R2: Canonical relative-path validation re-validates final first segment
// ---------------------------------------------------------------------------

#[test]
fn r2_normalized_colon_first_segment_is_rejected_everywhere() {
    let err = check_project(&[(
        "doc.md",
        "#text(read_text(p\"./folder/../file:abc\"))\n",
    )])
    .expect_err("p\"./folder/../file:abc\" must be rejected");
    assert!(
        err.iter().any(|d| {
            let msg = d.message();
            msg.contains("scheme") || msg.contains(':') || msg.contains("invalid path")
        }),
        "unexpected error: {err:?}"
    );

    // Runtime `Path.join` must reject the same normalization trick.
    let base = ResourcePath::from_canonical("").unwrap();
    assert!(
        base.join("folder/../c:foo").is_err(),
        "Path.join must reject normalized first segment containing `:`"
    );
    assert!(
        ResourcePath::from_canonical("folder/../file:abc").is_err(),
        "from_canonical must reject normalized first segment containing `:`"
    );

    // Valid normalized path round-trips cleanly.
    let ok = base.join("folder/../sub/file.txt").unwrap();
    assert_eq!(ok.rel(), "sub/file.txt");
    assert_eq!(ResourcePath::from_canonical(ok.rel()).unwrap(), ok);
}

// ---------------------------------------------------------------------------
// R3 (core): `mount_notist_tree` merges cleanly & path+ nested keys do not collide
// ---------------------------------------------------------------------------

#[test]
fn r3_mount_notist_tree_merges_multiple_providers_and_preserves_prior_trees() {
    let mut ctx = PackageImportContext::default();
    let mut tree_a = MemoryFileTree::new();
    tree_a.insert("alpha/lib.not", "fn a() -> String { \"A\" }\n");
    let mut tree_b = MemoryFileTree::new();
    tree_b.insert("beta/lib.not", "fn b() -> String { \"B\" }\n");

    ctx.mount_notist_tree(&tree_a);
    ctx.mount_notist_tree(&tree_b);

    assert!(
        ctx.notist_modules.contains_key("alpha/lib.not"),
        "first mounted tree must survive"
    );
    assert!(
        ctx.notist_modules.contains_key("beta/lib.not"),
        "second mounted tree must be merged"
    );

    let doc = "#import \"notist/alpha\" as a\n#import \"notist/beta\" as b\n\n#text(a.a() + b.b())\n";
    let proj = check_project_with_context(&[("doc.md", doc)], Arc::new(ctx)).unwrap();
    let blk = proj.eval_document("doc.md").unwrap();
    assert_eq!(blk.plain_text().trim(), "AB");
}

// ---------------------------------------------------------------------------
// D1: Unicode `@` boundary, indirect container recursion, read_text/read_json
//     in struct defaults, and unclosed `@!{` diagnostics
// ---------------------------------------------------------------------------

struct StaticDataHost;

impl DataHost for StaticDataHost {
    fn read_text(&self, path: &ResourcePath) -> Result<String, String> {
        if path.rel() == "ver.txt" {
            Ok("v1.2.3".into())
        } else {
            Err(format!("missing {}", path.rel()))
        }
    }

    fn read_json(&self, path: &ResourcePath) -> Result<Data, String> {
        if path.rel() == "cfg.json" {
            Data::parse(r#"{"port": 8080}"#)
        } else {
            Err(format!("missing {}", path.rel()))
        }
    }
}

#[test]
fn d1_cjk_prefix_does_not_trigger_annotation() {
    let proj = check_project(&[("doc.md", "联系中文@Bob(lead)确认进度。\n")]).unwrap();
    let blk = proj.eval_document("doc.md").unwrap();
    assert_eq!(blk.plain_text().trim(), "联系中文@Bob(lead)确认进度。");
}

#[test]
fn d1_indirect_recursive_struct_and_read_text_json_defaults_are_allowed() {
    let src = r#"
struct Tree {
    label: String,
    children: List<Tree> = (),
}

struct Config {
    version: String = read_text(p"/ver.txt"),
    meta: Data = read_json(p"/cfg.json"),
}

fn leaf_count() -> Int {
    let t = Tree {
        label: "root",
        children: (Tree { label: "a" }, Tree { label: "b" }),
    };
    t.children.len()
}

fn config_version() -> String {
    Config {}.version
}

fn config_port() -> Data {
    Config {}.meta.get("port")
}
"#;
    let prog = check_src(src).expect("indirect recursion and read_text/read_json defaults must check");
    assert_eq!(i64::from_value(prog.call("leaf_count", &[]).unwrap()).unwrap(), 2);
    assert_eq!(
        String::from_value(
            prog.call_with_host("config_version", &[], "<input>", &StaticDataHost)
                .unwrap()
        )
        .unwrap(),
        "v1.2.3"
    );
    assert_eq!(
        Data::from_value(
            prog.call_with_host("config_port", &[], "<input>", &StaticDataHost)
                .unwrap()
        )
        .unwrap(),
        Data::Int(8080)
    );
}

#[test]
fn d1_unclosed_doc_attr_header_emits_clean_parse_diagnostic() {
    let err = check_project(&[("doc.md", "@!{ title: \"oops\"\n\n# Heading\n")])
        .expect_err("unclosed `@!{` header must emit a parse diagnostic instead of degrading into prose");
    assert!(
        err.iter().any(|d| d.is_parse()),
        "expected parse diagnostic for unclosed `@!{{`, got: {err:?}"
    );
}

// ---------------------------------------------------------------------------
// D2: `Data::Dict` Map semantics & safe `Data::at`
// ---------------------------------------------------------------------------

#[test]
fn d2_data_dict_equality_is_key_order_independent_and_deduplicates_keys() {
    let src = r#"
fn eq_reordered() -> Bool {
    Data { a: 1, b: 2 } == Data { b: 2, a: 1 }
}
fn ne_reordered() -> Bool {
    Data { a: 1, b: 2 } != Data { b: 2, a: 1 }
}
"#;
    let prog = check_src(src).unwrap();
    assert!(bool::from_value(prog.call("eq_reordered", &[]).unwrap()).unwrap());
    assert!(!bool::from_value(prog.call("ne_reordered", &[]).unwrap()).unwrap());
    assert_eq!(
        Data::dict(vec![
            (Arc::from("a"), Data::Int(1)),
            (Arc::from("a"), Data::Int(2)),
        ]),
        Data::dict(vec![(Arc::from("a"), Data::Int(2))])
    );

    // JSON parse deduplicates duplicate keys (last write wins) and equals reordered dict.
    let parsed_a = Data::parse(r#"{"k": 1, "m": 2, "k": 9}"#).unwrap();
    let parsed_b = Data::parse(r#"{"m": 2, "k": 9}"#).unwrap();
    assert_eq!(parsed_a, parsed_b);

    // Safe `Data::at` with negative & large out-of-range indices (no truncation).
    let list = Data::List(Arc::from([Data::Int(10), Data::Int(20)]));
    assert_eq!(list.at(-1), Data::Unit);
    assert_eq!(list.at(i64::MAX), Data::Unit);
    assert_eq!(list.at(1 << 32), Data::Unit);
    assert_eq!(list.at(1), Data::Int(20));
}

// ---------------------------------------------------------------------------
// D3: Plain JSON cannot impersonate nominal `Data::Struct`
// ---------------------------------------------------------------------------

#[test]
fn d3_plain_json_never_impersonates_nominal_struct_value() {
    let spoof = r#"{"$type": "notist/ssg::Page", "kind": "unit", "fields": null}"#;
    let via_parse = Data::parse(spoof).unwrap();
    assert!(
        matches!(via_parse, Data::Dict(_)),
        "Data::parse must produce Data::Dict, got {via_parse:?}"
    );
}
