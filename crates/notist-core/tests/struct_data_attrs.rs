use notist_core::ide::{CompletionKind, SemanticTokenKind, SymbolKind, WorkspaceAnalysis};
use notist_core::{
    BlockKind, Data, DataHost, EditorDecorKind, InlineKind, ProjectDiagnosticKind, StructFields,
    TypeError, TypeId, Value, check, check_project, parse, parse_markdown_editor_decor,
};

fn eval_entry(source: &str, entry: &str) -> Value {
    let parsed = parse(source);
    assert!(
        parsed.diagnostics.is_empty(),
        "unexpected parse diagnostics: {:?}",
        parsed.diagnostics
    );
    let checked = check(&parsed.program).expect("source should type-check");
    checked.run(entry).expect("entry should evaluate")
}

// ============================================================================
// 1. POD `struct` types: unit, tuple, named, defaults, indexing, equality,
//    methods, imports, NO_STRUCT_LITERAL, POD restrictions
// ============================================================================

#[test]
fn pod_structs_all_three_forms_defaults_access_equality_and_methods() {
    let source = r#"
struct Wide;
struct Tag(String);
struct Measure(String = "wide");
struct Pair(Int, Tag);
struct Nested(Pair, Measure = Measure("narrow"));

struct Agent {
    human: Bool = false,
    prompt: String = "",
    tags: List<String> = (),
    extra: Data = Data {},
}

fn Agent.is_locked(self) -> Bool {
    self.human
}

fn Agent.describe(self) -> String {
    if self.is_locked() {
        "locked:" + self.prompt
    } else {
        "open:" + self.prompt
    }
}

fn main() -> Bool {
    // Unit struct
    let w1 = Wide;
    let w2 = Wide;
    let unit_ok = w1 == w2 && !(w1 != w2);

    // Tuple structs with required args, defaults, and chained `.0.1` indexing
    let t1 = Tag("rust");
    let t2 = Tag("rust");
    let t3 = Tag("notist");
    let m_default = Measure();
    let m_custom = Measure("full");
    let n = Nested(Pair(42, Tag("inner")));
    let tuple_ok = t1 == t2
        && t1 != t3
        && t1.0 == "rust"
        && m_default.0 == "wide"
        && m_custom.0 == "full"
        && n.0.0 == 42
        && n.0.1.0 == "inner"
        && n.1.0 == "narrow";

    // Named structs with defaults, partial overrides, empty `{}`, Data field roundtrip, methods
    let a0 = Agent {};
    let a1 = Agent { human: true };
    let a2 = Agent {
        human: true,
        prompt: "keep",
        tags: ("v1", "v2"),
        extra: Data { owner: "alice", score: 10 },
    };
    let a2_copy = Agent {
        prompt: "keep",
        human: true,
        extra: Data { owner: "alice", score: 10 },
        tags: ("v1", "v2"),
    };
    let named_ok = !a0.human
        && a0.prompt == ""
        && a0.tags.len() == 0
        && a1.is_locked()
        && a1.prompt == ""
        && a2 == a2_copy
        && a2 != a1
        && a2.describe() == "locked:keep"
        && a0.describe() == "open:"
        && a2.tags.len() == 2
        && a2.extra.get("owner").as_string("") == "alice"
        && a2.extra.get("score").as_int(0) == 10;

    unit_ok && tuple_ok && named_ok
}
"#;

    assert!(matches!(eval_entry(source, "main"), Value::Bool(true)));
}

#[test]
fn structs_support_named_and_namespace_imports_and_cross_module_methods() {
    let meta = r#"
struct Wide;
struct Tag(String);
struct Agent {
    human: Bool = false,
    prompt: String = "",
}

fn Agent.summary(self) -> String {
    if self.human { "human:" + self.prompt } else { "ai:" + self.prompt }
}
"#;
    let main_mod = r#"
import "./meta.not": Agent, Wide;
import "./meta.not" as meta;

fn main() -> Bool {
    let w1 = Wide;
    let w2 = meta.Wide;
    let t = meta.Tag("ok");
    let a1 = Agent { human: true, prompt: "hi" };
    let a2 = meta.Agent { human: true, prompt: "hi" };
    w1 == w2 && t.0 == "ok" && a1 == a2 && a2.summary() == "human:hi"
}
"#;

    let project = check_project(&[("meta.not", meta), ("main.not", main_mod)])
        .expect("cross-module struct project should check");
    assert!(matches!(
        project.run("main.not", "main").expect("runs"),
        Value::Bool(true)
    ));
}

#[test]
fn no_struct_literal_in_if_and_for_conditions_avoids_block_ambiguity() {
    let source = r#"
struct Flag {
    on: Bool = true,
}

fn main() -> Int {
    let flag = true;
    let items = (1, 2, 3);
    let base = if flag {
        let f = Flag {};
        if f.on { 10 } else { 0 }
    } else {
        0
    };
    let doubled = for x in items { x * 2 };
    base + doubled.len()
}
"#;

    assert!(matches!(eval_entry(source, "main"), Value::Int(13)));
}

#[test]
fn statically_rejects_non_pod_struct_fields_cycles_mismatched_forms_and_cross_type_eq() {
    // 1. Non-POD fields: fn, Inline, Block, List<Block>
    for bad_field in [
        "struct BadFn { cb: fn(Int) -> Int }",
        "struct BadInline { x: Inline }",
        "struct BadBlock { x: Block }",
        "struct BadListBlock { xs: List<Block> }",
        "struct BadTupleInline(Inline);",
    ] {
        let parsed = parse(bad_field);
        assert!(parsed.diagnostics.is_empty(), "{bad_field}: {:?}", parsed.diagnostics);
        let errs = check(&parsed.program).unwrap_err();
        assert!(
            errs.iter().any(|d| matches!(d.error, TypeError::NonPodStructField { .. })),
            "expected NonPodStructField for `{bad_field}`, got {errs:?}"
        );
    }

    // 2. Direct recursive struct cycle
    let cycle = r#"
struct A { b: B }
struct B { a: A }
"#;
    let parsed = parse(cycle);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let errs = check(&parsed.program).unwrap_err();
    assert!(
        errs.iter().any(|d| matches!(d.error, TypeError::RecursiveStruct(_))),
        "expected RecursiveStruct, got {errs:?}"
    );

    // 3. Strict form alignment: NO omitting `{}` / `()` or mixing forms
    for bad_ctor in [
        "struct Wide;\nfn f() -> Wide { Wide() }",
        "struct Wide;\nfn f() -> Wide { Wide {} }",
        "struct Tag(String = \"a\");\nfn f() -> Tag { Tag }",
        "struct Tag(String = \"a\");\nfn f() -> Tag { Tag {} }",
        "struct Agent { h: Bool = false }\nfn f() -> Agent { Agent }",
        "struct Agent { h: Bool = false }\nfn f() -> Agent { Agent() }",
    ] {
        let parsed = parse(bad_ctor);
        assert!(parsed.diagnostics.is_empty(), "{bad_ctor}: {:?}", parsed.diagnostics);
        let errs = check(&parsed.program).unwrap_err();
        assert!(
            errs.iter()
                .any(|d| matches!(d.error, TypeError::InvalidStructConstruction { .. })),
            "expected InvalidStructConstruction for `{bad_ctor}`, got {errs:?}"
        );
    }

    // 4. Missing required field, unknown field, duplicate field
    let missing = "struct Req { a: Int, b: String }\nfn f() -> Req { Req { a: 1 } }";
    let errs = check(&parse(missing).program).unwrap_err();
    assert!(errs
        .iter()
        .any(|d| matches!(d.error, TypeError::MissingStructField { .. })));

    let unknown = "struct Opt { a: Int = 1 }\nfn f() -> Opt { Opt { nope: 2 } }";
    let errs = check(&parse(unknown).program).unwrap_err();
    assert!(errs
        .iter()
        .any(|d| matches!(d.error, TypeError::UnknownStructField { .. })));

    let dup = "struct Opt { a: Int = 1 }\nfn f() -> Opt { Opt { a: 1, a: 2 } }";
    let errs = check(&parse(dup).program).unwrap_err();
    assert!(errs
        .iter()
        .any(|d| matches!(d.error, TypeError::DuplicateStructField(_))));

    // 5. Structural `==` across two different nominal struct types with identical fields
    let diff_types = r#"
struct A { x: Int }
struct B { x: Int }
fn f() -> Bool { A { x: 1 } == B { x: 1 } }
"#;
    let errs = check(&parse(diff_types).program).unwrap_err();
    assert!(
        errs.iter().any(|d| matches!(d.error, TypeError::Mismatch { .. })),
        "expected Mismatch for A == B, got {errs:?}"
    );
}

// ============================================================================
// 2. Unified `Data` type, `data(x)`, no implicit upcast, JSON serialization,
//    and `Json` alias compatibility
// ============================================================================

#[test]
fn unified_data_dict_explicit_conversion_json_alias_and_serialization() {
    struct MockHost;
    impl DataHost for MockHost {
        fn read_json(&self, _path: &notist_core::ResourcePath) -> Result<Data, String> {
            Data::parse(r#"{"k": "from_json", "nums": [10, 20]}"#)
        }
    }

    let source = r#"
struct Wide;
struct Tag(String);
struct Agent {
    human: Bool = false,
    prompt: String = "",
}

fn empty_block() -> Unit {}

fn make_dict() -> Data {
    Data {
        title: "hello",
        count: 3,
        nested: Data { ok: true },
        empty_d: Data {},
        unit_v: (),
    }
}

fn make_struct_data() -> List<Data> {
    (
        data(Wide),
        data(Tag("rust")),
        data(Agent { human: true, prompt: "keep" }),
    )
}

fn accept_data(d: Data) -> String {
    d.get("k").as_string("") + ":" + d.get("nums").at(1).as_int(0).to_string()
}

fn json_alias_roundtrip(j: Json) -> String {
    accept_data(j)
}

fn run_alias() -> String {
    let raw = read_json(p"./data.json");
    json_alias_roundtrip(raw)
}

fn check_data_methods() -> Bool {
    let d = make_dict();
    let u = empty_block();
    let d_unit = data(u);
    d.get("title").as_string("") == "hello"
        && d.get("count").as_int(0) == 3
        && d.get("nested").get("ok").as_bool(false)
        && d.get("empty_d").len() == 0
        && d.get("unit_v").is_null()
        && d_unit.is_null()
}
"#;

    let project = check_project(&[("mod.not", source)]).expect("checks");
    assert!(matches!(
        project.run("mod.not", "check_data_methods").unwrap(),
        Value::Bool(true)
    ));
    let Value::String(alias_out) = project
        .run_with_host("mod.not", "run_alias", &MockHost)
        .unwrap()
    else {
        panic!("expected String");
    };
    assert_eq!(alias_out.as_ref(), "from_json:20");

    // Check Data::Dict JSON serialization (plain JSON object)
    let Value::Data(dict_val) = project.run("mod.not", "make_dict").unwrap() else {
        panic!("expected Value::Data");
    };
    let dict_json = dict_val.to_json_string();
    assert!(dict_json.contains(r#""title":"hello""#), "dict json: {dict_json}");
    assert!(dict_json.contains(r#""empty_d":{}"#), "dict json: {dict_json}");
    assert!(dict_json.contains(r#""unit_v":null"#), "dict json: {dict_json}");

    // Check Data::Struct TypeId preservation and cross-process JSON format
    let Value::List(struct_items) = project.run("mod.not", "make_struct_data").unwrap() else {
        panic!("expected List<Data>");
    };
    assert_eq!(struct_items.len(), 3);
    let Value::Data(ref d_wide) = struct_items[0] else {
        panic!("expected Data");
    };
    let Value::Data(ref d_tag) = struct_items[1] else {
        panic!("expected Data");
    };
    let Value::Data(ref d_agent) = struct_items[2] else {
        panic!("expected Data");
    };

    assert_eq!(
        d_wide,
        &Data::Struct(TypeId::new("mod.not", "Wide"), StructFields::Unit)
    );
    assert_eq!(
        d_wide.to_json_string(),
        r#"{"$type":"mod.not::Wide","kind":"unit","fields":null}"#
    );
    assert_eq!(
        d_tag.to_json_string(),
        r#"{"$type":"mod.not::Tag","kind":"tuple","fields":["rust"]}"#
    );
    assert_eq!(
        d_agent.to_json_string(),
        r#"{"$type":"mod.not::Agent","kind":"named","fields":{"human":true,"prompt":"keep"}}"#
    );
}

#[test]
fn data_enforces_no_implicit_upcast_and_rejects_non_pod_in_data_fn() {
    // 1. No implicit upcast from Int / String / Struct to Data
    for bad in [
        "fn take(d: Data) -> Bool { d.is_null() }\nfn main() -> Bool { take(42) }",
        "fn take(d: Data) -> Bool { d.is_null() }\nfn main() -> Bool { take(\"hi\") }",
        "struct Wide;\nfn take(d: Data) -> Bool { d.is_null() }\nfn main() -> Bool { take(Wide) }",
    ] {
        let errs = check(&parse(bad).program).unwrap_err();
        assert!(
            errs.iter().any(|d| matches!(d.error, TypeError::Mismatch { .. })),
            "expected Mismatch (no implicit upcast) for `{bad}`, got {errs:?}"
        );
    }

    // 2. `data(x)` statically rejects Inline, Block, fn
    for bad in [
        "fn main() -> Data { data([hi]) }",
        "fn main() -> Data { data([\n  para\n]) }",
        "fn id(x: Int) -> Int { x }\nfn main() -> Data { data(id) }",
    ] {
        let errs = check(&parse(bad).program).unwrap_err();
        assert!(
            errs.iter().any(|d| matches!(d.error, TypeError::NonPodType(_))),
            "expected NonPodType in data(...) for `{bad}`, got {errs:?}"
        );
    }
}

// ============================================================================
// 3. Next-Gen `@` / `@!` Annotations, Typed Queries, Duplicates,
//    Declarative `.md` Constraint, and Inline Prose Safety
// ============================================================================

#[test]
fn typed_and_dict_annotations_in_md_and_not_with_duplicates_and_typed_queries() {
    let meta = r#"
struct Wide;
struct Tag(String);
struct Measure(String = "wide");
struct Agent {
    human: Bool = false,
    prompt: String = "",
}

fn inspect_block(b: Block) -> Bool {
    let tags = b.attrs<Tag>();
    let tag_names = for t in tags { t.0 };
    let last_tag = b.attr_or<Tag>(Tag("none"));
    let agent = b.attr_or<Agent>(Agent {});
    let m = b.attr_or<Measure>(Measure("fallback"));
    b.has_attr<Wide>()
        && b.has_attr<Agent>()
        && tags.len() == 2
        && tag_names == ("rust", "core")
        && last_tag == Tag("core")
        && agent.human
        && agent.prompt == "keep"
        && m.0 == "wide"
        && b.has_attr("id")
        && b.attr_or("id", "") == "sec-1"
        // Anonymous dict lookup must NOT match typed struct field names!
        && !b.has_attr("human")
}

fn inspect_inline(i: Inline) -> Bool {
    let tags = i.attrs<Tag>();
    let tag_names = for t in tags { t.0 };
    i.has_attr<Wide>()
        && tags.len() == 2
        && tag_names == ("a", "b")
        && i.attr_or<Tag>(Tag("x")) == Tag("b")
        && i.attr_or("class", "") == "hi"
}

fn build_in_not() -> Bool {
    let b = [
        @Wide
        @Tag("rust")
        @Tag("core")
        @Measure()
        @Agent { human: true, prompt: "keep" }
        @{ id: "sec-1" }
        Paragraph body.
    ];
    let i = [@Wide@Tag("a")@Tag("b")@{ class: "hi" }**bold**];
    inspect_block(b) && inspect_inline(i)
}
"#;

    let doc = r#"
@!{ title: "Spec" }
@!meta.Wide
@!meta.Agent {
    human: true,
    prompt: "owner",
}
#import "./meta.not" as meta
#import "./meta.not": Tag, Wide

@Wide
@Tag("rust")
@meta.Tag("core")
@meta.Measure()
@meta.Agent {
    human: true,
    prompt: "keep",
}
@Data { id: "sec-1" }
Hello @Wide@Tag("a")@meta.Tag("b")@{ class: "hi" }**bold** world.
"#;

    let project = check_project(&[("meta.not", meta), ("doc.md", doc)])
        .expect("typed annotation project checks cleanly");

    // Verify `.not` content literal annotations & typed query methods
    assert!(matches!(
        project.run("meta.not", "build_in_not").expect("runs"),
        Value::Bool(true)
    ));

    // Verify `.md` document annotations & body annotations
    let evaluated = project.eval_document("doc.md").expect("evaluates");
    let doc_attrs = evaluated.doc_attrs().expect("document root");
    assert_eq!(doc_attrs.get("title"), Some(&Data::String("Spec".into())));
    assert!(doc_attrs.has_typed(&TypeId::new("meta.not", "Wide")));
    assert_eq!(
        doc_attrs.typed(&TypeId::new("meta.not", "Agent")).len(),
        1
    );

    let para = evaluated.doc_body();
    assert!(matches!(para.node().kind, BlockKind::Paragraph(_)));
    // Run `meta.inspect_block` directly on the evaluated paragraph!
    assert!(matches!(
        project
            .call("meta.not", "inspect_block", &[Value::Block(para.clone())])
            .expect("inspect_block runs"),
        Value::Bool(true)
    ));

    // Find the bold inline inside the paragraph and verify `inspect_inline`
    let BlockKind::Paragraph(ref p_inl) = para.node().kind else {
        panic!("expected paragraph");
    };
    let InlineKind::Fragment(ref parts) = p_inl.node().kind else {
        panic!("expected inline fragment");
    };
    let bold = parts
        .iter()
        .find(|n| matches!(n.node().kind, InlineKind::Strong(_)))
        .expect("bold inline present");
    assert!(matches!(
        project
            .call("meta.not", "inspect_inline", &[Value::Inline(bold.clone())])
            .expect("inspect_inline runs"),
        Value::Bool(true)
    ));
}

#[test]
fn markdown_annotations_enforce_declarative_constraint_and_keep_prose_mentions_safe() {
    let helpers = r#"
struct Tag(String);
fn compute() -> String { "dynamic" }
fn make_tag() -> Tag { Tag("dyn") }
"#;

    let presets = r#"
struct Presets { title: String = "Default" }
struct Tag(String);
fn computed() -> Presets { Presets {} }
"#;
    let projection = r#"
#import "./helpers.not": Tag, Presets, computed

@Tag(Presets {}.title)
Paragraph.
"#;
    check_project(&[("helpers.not", presets), ("ok.md", projection)]).unwrap();
    let call = projection.replace("Presets {}", "computed()");
    check_project(&[("helpers.not", presets), ("bad.md", &call)]).unwrap_err();

    // 1. Non-declarative function call inside `.md` annotation must fail
    let bad_call = r#"
#import "./helpers.not": Tag, compute

@Tag(compute())
Paragraph.
"#;
    let errs = check_project(&[("helpers.not", helpers), ("bad1.md", bad_call)]).unwrap_err();
    assert!(
        !errs.is_empty(),
        "expected declarative annotation error for function call inside @Tag(...)"
    );

    // 2. Non-declarative top-level function call as annotation must fail
    let bad_fn_attr = r#"
#import "./helpers.not": make_tag

@make_tag()
Paragraph.
"#;
    let errs = check_project(&[("helpers.not", helpers), ("bad2.md", bad_fn_attr)]).unwrap_err();
    assert!(
        errs.iter().any(|d| matches!(
            d.kind,
            ProjectDiagnosticKind::Type {
                error: TypeError::NonDeclarativeAnnotation,
                ..
            }
        )),
        "expected NonDeclarativeAnnotation, got {errs:?}"
    );

    // 3. Control flow (`if`) inside `.md` annotation must fail at parse time
    let bad_if = "@{ ok: if true { 1 } else { 2 } }\nParagraph.\n";
    let errs = check_project(&[("bad3.md", bad_if)]).unwrap_err();
    assert!(
        errs.iter()
            .any(|d| matches!(d.kind, ProjectDiagnosticKind::Parse(_))),
        "expected parse error for `if` inside .md annotation, got {errs:?}"
    );

    // 4. Inline prose safety: emails and `@mentions` remain plain text without errors
    let prose = r#"
Reach out to foo@bar.com or contact @Alice and @Bob (lead), or see [cc @Charlie](./a.md).
"#;
    let project = check_project(&[("prose.md", prose)]).expect("prose mentions check cleanly");
    let doc = project.eval_document("prose.md").expect("evaluates");
    let plain = doc.plain_text();
    assert!(plain.contains("foo@bar.com"), "plain: {plain}");
    assert!(plain.contains("contact @Alice and @Bob (lead)"), "plain: {plain}");
    assert!(plain.contains("cc @Charlie"), "plain: {plain}");
}

// ============================================================================
// 4. Document vs single-block isolation & `sectionize()` attribute transfer
// ============================================================================

#[test]
fn single_block_document_isolates_doc_attrs_from_block_attrs_and_survives_sectionize() {
    // Case A: single-block doc with BOTH `@!{ title: "doc" }` and `@{ title: "fig" }`
    let doc_both = r#"
@!{ title: "doc" }

@{ title: "fig" }
Single paragraph.
"#;
    let proj = check_project(&[("a.md", doc_both)]).expect("checks");
    let root = proj.eval_document("a.md").expect("evals");
    assert!(matches!(root.node().kind, BlockKind::Document(_)));
    assert_eq!(
        root.doc_attrs().unwrap().get("title"),
        Some(&Data::String("doc".into()))
    );
    assert_eq!(
        root.doc_body().node().attrs.get("title"),
        Some(&Data::String("fig".into()))
    );

    // Survives `sectionize()`
    let sectioned = root.sectionize();
    assert!(matches!(sectioned.node().kind, BlockKind::Document(_)));
    assert_eq!(
        sectioned.doc_attrs().unwrap().get("title"),
        Some(&Data::String("doc".into()))
    );
    assert_eq!(
        sectioned.doc_body().node().attrs.get("title"),
        Some(&Data::String("fig".into()))
    );

    // Case B: single-block doc with EMPTY doc attrs and `@{ title: "fig" }` on sole block
    let doc_only_block = "@{ title: \"fig\" }\nSingle paragraph.\n";
    let proj_b = check_project(&[("b.md", doc_only_block)]).expect("checks");
    let root_b = proj_b.eval_document("b.md").expect("evals");
    assert!(matches!(root_b.node().kind, BlockKind::Document(_)));
    assert!(root_b.doc_attrs().unwrap().is_empty());
    assert_eq!(
        root_b.doc_body().node().attrs.get("title"),
        Some(&Data::String("fig".into()))
    );

    // Empty doc attrs still preserve `BlockKind::Document` boundary across `sectionize()`
    let sectioned_b = root_b.sectionize();
    assert!(matches!(sectioned_b.node().kind, BlockKind::Document(_)));
    assert!(sectioned_b.doc_attrs().unwrap().is_empty());
    assert_eq!(
        sectioned_b.doc_body().node().attrs.get("title"),
        Some(&Data::String("fig".into()))
    );
}

#[test]
fn sectionize_lifts_only_anonymous_id_and_preserves_other_heading_annotations() {
    let meta = r#"
struct Wide;
struct Agent { human: Bool = false }
"#;
    let doc = r#"
#import "./meta.not": Wide, Agent

@Wide
@Agent { human: true }
@{ id: "intro", class: "hero-h", data-level: "1" }
# Welcome

Body paragraph.
"#;
    let proj = check_project(&[("meta.not", meta), ("doc.md", doc)]).expect("checks");
    let root = proj.eval_document("doc.md").expect("evals");
    let sectioned = root.sectionize();

    let BlockKind::Section { heading, .. } = &sectioned.doc_body().node().kind else {
        panic!("expected Section, got {sectioned}");
    };
    let section_attrs = &sectioned.doc_body().node().attrs;
    let heading_attrs = &heading.node().attrs;

    // `id` lifted to Section ONLY
    assert_eq!(section_attrs.get("id"), Some(&Data::String("intro".into())));
    assert_eq!(section_attrs.get("class"), None);
    assert_eq!(section_attrs.get("data-level"), None);
    assert!(!section_attrs.has_typed(&TypeId::new("meta.not", "Wide")));
    assert!(!section_attrs.has_typed(&TypeId::new("meta.not", "Agent")));

    // Non-id dict attrs AND typed struct annotations stayed on Heading!
    assert_eq!(heading_attrs.get("id"), None);
    assert_eq!(
        heading_attrs.get("class"),
        Some(&Data::String("hero-h".into()))
    );
    assert_eq!(
        heading_attrs.get("data-level"),
        Some(&Data::String("1".into()))
    );
    assert!(heading_attrs.has_typed(&TypeId::new("meta.not", "Wide")));
    assert!(heading_attrs.has_typed(&TypeId::new("meta.not", "Agent")));
}

// ============================================================================
// 5. IDE / Editor Decorations for `struct`, `Data`, and Next-Gen `@` Syntax
// ============================================================================

#[test]
fn ide_supports_struct_symbols_hover_goto_def_completions_and_editor_decorations() {
    let meta = r#"struct Wide;
struct Tag(String);
struct Agent {
    human: Bool = false,
    prompt: String = "",
}

fn Agent.is_locked(self) -> Bool {
    self.human
}

fn test_dot(a: Agent) -> Bool {
    a.is_locked()
}
"#;
    let doc = r#"@!{ title: "Doc" }
#import "./meta.not" as meta
#import "./meta.not": Agent, Wide

@Wide
@meta.Tag("rust")
@Agent { human: true }
# Heading

Email foo@bar.com and contact @Alice here.
"#;

    let analysis = WorkspaceAnalysis::analyze(&[("meta.not", meta), ("doc.md", doc)]);
    assert!(
        analysis.diagnostics().is_empty(),
        "unexpected IDE diagnostics: {:?}",
        analysis.diagnostics()
    );

    // 1. Struct symbols in `.not`
    let syms = analysis.document_symbols("meta.not");
    assert!(
        syms.iter()
            .any(|s| s.name == "Agent" && s.kind == SymbolKind::Struct),
        "expected Agent struct symbol, got {syms:?}"
    );
    assert!(
        syms.iter()
            .any(|s| s.name == "Wide" && s.kind == SymbolKind::Struct),
        "expected Wide struct symbol, got {syms:?}"
    );

    // 2. Semantic tokens classify `struct` as Keyword and `Agent` as Type
    let tokens = analysis.semantic_tokens("meta.not");
    let struct_kw_off = meta.find("struct Wide").unwrap() as u32;
    assert!(
        tokens
            .iter()
            .any(|t| t.span.start == struct_kw_off && t.kind == SemanticTokenKind::Keyword),
        "expected `struct` keyword semantic token"
    );
    let agent_decl_off = meta.find("Agent {").unwrap() as u32;
    assert!(
        tokens
            .iter()
            .any(|t| t.span.start == agent_decl_off && t.kind == SemanticTokenKind::Type),
        "expected `Agent` type semantic token"
    );

    // 3. Hover & goto-definition from `.md` annotations `@Wide`, `@meta.Tag`, `@Agent`
    for (needle, expected_struct) in [
        ("@Wide", "struct Wide;"),
        ("Tag(\"rust\")", "struct Tag(String);"),
        ("@Agent {", "struct Agent {"),
    ] {
        let base = doc.find(needle).unwrap();
        let ident_off = if needle.starts_with('@') { base + 1 } else { base } as u32;
        let hover = analysis
            .hover("doc.md", ident_off)
            .unwrap_or_else(|| panic!("expected hover at `{needle}`"));
        assert!(
            hover.contents.contains(expected_struct),
            "hover for `{needle}` was: {}",
            hover.contents
        );
        let def = analysis
            .goto_definition("doc.md", ident_off)
            .unwrap_or_else(|| panic!("expected goto-definition at `{needle}`"));
        assert_eq!(def.module, "meta.not");
    }

    // 4. Dot-completions on struct value `a.` in `meta.not` offer named fields + methods
    let dot_off = (meta.find("a.is_locked").unwrap() + 2) as u32;
    let dot_items = analysis.completions("meta.not", dot_off);
    assert!(
        dot_items.iter().any(|c| c.label == "human"),
        "expected struct field `human` in completions: {dot_items:?}"
    );
    assert!(
        dot_items.iter().any(|c| c.label == "prompt"),
        "expected struct field `prompt` in completions: {dot_items:?}"
    );
    assert!(
        dot_items
            .iter()
            .any(|c| c.label == "is_locked" && c.kind == CompletionKind::Method),
        "expected struct method `is_locked` in completions: {dot_items:?}"
    );

    // 5. `@` and `@meta.` completions in `.md`
    let at_off = (doc.find("@Wide").unwrap() + 1) as u32;
    let at_items = analysis.completions("doc.md", at_off);
    assert!(
        at_items
            .iter()
            .any(|c| c.label == "Agent" && c.kind == CompletionKind::Type),
        "expected Agent after `@`: {at_items:?}"
    );
    assert!(
        at_items
            .iter()
            .any(|c| c.label == "Data" && c.kind == CompletionKind::Type),
        "expected Data after `@`: {at_items:?}"
    );
    let at_meta_off = (doc.find("@meta.Tag").unwrap() + 6) as u32;
    let at_meta_items = analysis.completions("doc.md", at_meta_off);
    assert!(
        at_meta_items
            .iter()
            .any(|c| c.label == "Tag" && c.kind == CompletionKind::Type),
        "expected Tag after `@meta.`: {at_meta_items:?}"
    );

    // 6. Editor decorations recognize new annotation syntax and do NOT flag emails/@mentions
    let editor = parse_markdown_editor_decor(doc);
    let attr_texts: Vec<(&str, bool)> = editor
        .decors
        .iter()
        .filter_map(|d| match d.kind {
            EditorDecorKind::NotistAttr { is_doc } => {
                Some((&doc[d.span.start as usize..d.span.end as usize], is_doc))
            }
            _ => None,
        })
        .collect();
    assert!(
        attr_texts.contains(&("@!{ title: \"Doc\" }", true)),
        "{attr_texts:?}"
    );
    assert!(attr_texts.contains(&("@Wide", false)), "{attr_texts:?}");
    assert!(
        attr_texts.contains(&("@meta.Tag(\"rust\")", false)),
        "{attr_texts:?}"
    );
    assert!(
        attr_texts.contains(&("@Agent { human: true }", false)),
        "{attr_texts:?}"
    );
    assert!(
        !attr_texts
            .iter()
            .any(|(t, _)| t.contains("bar.com") || t.contains("Alice")),
        "emails / @mentions must not be decorated as NotistAttr: {attr_texts:?}"
    );
}
