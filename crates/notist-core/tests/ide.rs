use notist_core::ide::{CompletionKind, SymbolKind, WorkspaceAnalysis};

#[test]
fn ide_provides_cross_file_hover_goto_def_symbols_and_type_aware_completions() {
    let ui = r#"
fn badge<C: Type>[content: C] -> C
where C == Inline || C == Block
{
    match C {
        Inline => strong(content),
        Block  => callout("tip", content),
        _      => compile_error("unreachable"),
    }
}

fn Block.banner(self) -> Block {
    callout("banner", self)
}
"#;
    let doc = r#"
@!{ title: "Home" }
#import "./ui.not" as ui

@{ id: "welcome" }
# Welcome

See [details](./other.md#sec) and #ui.badge[Notist].

#ui.badge[
    Hello
]
"#;
    let other = r#"
@{ id: "sec" }
# Details

## Subtopic

Body text.
"#;

    let analysis = WorkspaceAnalysis::analyze(&[
        ("ui.not", ui),
        ("index.md", doc),
        ("other.md", other),
    ]);
    assert!(
        analysis.diagnostics().is_empty(),
        "unexpected diagnostics: {:?}",
        analysis.diagnostics()
    );

    // 1. Document symbols for `.not` and `.md`
    let ui_syms = analysis.document_symbols("ui.not");
    assert_eq!(ui_syms.len(), 2);
    assert_eq!(ui_syms[0].name, "badge");
    assert_eq!(ui_syms[0].kind, SymbolKind::Function);
    assert_eq!(ui_syms[1].name, "Block.banner");
    assert_eq!(ui_syms[1].kind, SymbolKind::Method);

    let other_syms = analysis.document_symbols("other.md");
    assert_eq!(other_syms.len(), 1);
    assert_eq!(other_syms[0].name, "Details");
    assert_eq!(other_syms[0].kind, SymbolKind::Heading);
    assert_eq!(other_syms[0].children.len(), 1);
    assert_eq!(other_syms[0].children[0].name, "Subtopic");

    // 2. Hover & Goto Definition from `.md` -> `.not`
    let badge_offset = doc.find("badge").expect("badge in doc") as u32;
    let hover = analysis.hover("index.md", badge_offset).expect("hover on badge");
    assert!(hover.contents.contains("fn badge<C: Type>[content: C] -> C"));
    assert!(hover.contents.contains("where C == Inline || C == Block"));

    let def = analysis
        .goto_definition("index.md", badge_offset)
        .expect("goto def on badge");
    assert_eq!(def.module, "ui.not");
    assert_eq!(
        &ui[def.span.start as usize..def.span.end as usize],
        "badge"
    );

    // 3. Cross-document link jump `./other.md#sec`
    let link_offset = doc.find("./other.md#sec").expect("link in doc") as u32;
    let link_def = analysis
        .goto_definition("index.md", link_offset)
        .expect("goto def on link");
    assert_eq!(link_def.module, "other.md");
    assert!(
        other[link_def.span.start as usize..link_def.span.end as usize]
            .trim()
            .starts_with("# Details")
    );

    // 4. Namespace dot completion inside `.md`: `#ui.`
    let typing_doc = "#import \"./ui.not\" as ui\n#ui.";
    let typing_analysis = WorkspaceAnalysis::analyze(&[("ui.not", ui), ("doc.md", typing_doc)]);
    let items = typing_analysis.completions("doc.md", typing_doc.len() as u32);
    assert!(items.iter().any(|c| c.label == "badge" && c.kind == CompletionKind::Function));
    assert!(!items.iter().any(|c| c.label == "strong"));

    // 5. Type-aware method completion on `Block` inside `.not`: `doc.`
    let code_typing = r#"
import "./ui.not";
fn test(doc: Block) -> Block {
    doc.
}
"#;
    let dot_pos = (code_typing.find("doc.").unwrap() + 4) as u32;
    let method_analysis = WorkspaceAnalysis::analyze(&[("ui.not", ui), ("main.not", code_typing)]);
    let methods = method_analysis.completions("main.not", dot_pos);
    assert!(
        methods
            .iter()
            .any(|c| c.label == "banner" && c.kind == CompletionKind::Method),
        "expected user method `banner`, got {methods:?}"
    );
    assert!(
        methods
            .iter()
            .any(|c| c.label == "sectionize" && c.kind == CompletionKind::Method),
        "expected built-in method `sectionize`, got {methods:?}"
    );
    assert!(!methods.iter().any(|c| c.label == "rewrite"));
}

#[test]
fn utf8_multibyte_nested_block_literal_and_blockquote_do_not_panic() {
    let ui = r#"
fn outer[body: Block] -> Block { body }
fn inner[body: Block] -> Block { body }
fn label() -> Inline { text("ok") }
fn box_args(a: String, b: String, c: String, d: Inline) -> Block {
    [ #d ]
}
"#;
    // 1. Nested `[ ... ]` block literal where outer dedent previously shifted inner line
    //    offsets so `ui.span.end` landed inside `'（'` (triggering panic at check.rs:6960).
    let nested_doc = concat!(
        "#import \"./ui.not\" as ui\n\n",
        "#ui.outer[\n",
        "    #ui.inner[\n",
        "        （#ui.label()\n",
        "        汉字🦀#ui.label()\n",
        "    ]\n",
        "]\n",
    );
    let analysis = WorkspaceAnalysis::analyze(&[("ui.not", ui), ("doc.md", nested_doc)]);
    assert!(
        analysis.diagnostics().is_empty(),
        "unexpected diagnostics for nested_doc: {:?}",
        analysis.diagnostics()
    );
    // Spans inside nested `[ ... ]` must map back to exact source offsets.
    let first_label = nested_doc.find("label").unwrap() as u32;
    let second_label = nested_doc.rfind("label").unwrap() as u32;
    for offset in [first_label, second_label] {
        let def = analysis
            .goto_definition("doc.md", offset)
            .expect("goto def on nested inner label");
        assert_eq!(def.module, "ui.not");
        assert_eq!(&ui[def.span.start as usize..def.span.end as usize], "label");
    }

    // 2. Multiline block call inside a blockquote and list item where container prefixes are stripped.
    let quote_doc = concat!(
        "#import \"./ui.not\" as ui\n\n",
        "> #ui.box_args(\n",
        ">   \"a\",\n",
        ">   \"b\",\n",
        ">   \"（中文🦀）\", ui.label()\n",
        "> )\n\n",
        "- #ui.box_args(\n",
        "    \"a\",\n",
        "    \"b\",\n",
        "    \"（列表）\", ui.label()\n",
        "  )\n",
    );
    let quote_analysis = WorkspaceAnalysis::analyze(&[("ui.not", ui), ("quote.md", quote_doc)]);
    assert!(
        quote_analysis.diagnostics().is_empty(),
        "unexpected diagnostics for quote_doc: {:?}",
        quote_analysis.diagnostics()
    );
    let quote_label = quote_doc.find("label").unwrap() as u32;
    let list_label = quote_doc.rfind("label").unwrap() as u32;
    for offset in [quote_label, list_label] {
        let def = quote_analysis
            .goto_definition("quote.md", offset)
            .expect("goto def on container-nested label");
        assert_eq!(def.module, "ui.not");
        assert_eq!(&ui[def.span.start as usize..def.span.end as usize], "label");
    }

    // 3. `dedent_block_literal` with Unicode whitespace-only lines (`　` U+3000, NBSP) and tabs.
    let unicode_ws_doc = "#import \"./ui.not\" as ui\n\n#ui.outer[\n    \u{3000}\u{3000}\n    \u{00A0}\n    （中文）#ui.label()\n]\n";
    let ws_analysis = WorkspaceAnalysis::analyze(&[("ui.not", ui), ("ws.md", unicode_ws_doc)]);
    assert!(
        ws_analysis.diagnostics().is_empty(),
        "unexpected diagnostics for unicode_ws_doc: {:?}",
        ws_analysis.diagnostics()
    );

    // 4. IDE queries (`hover`, `goto_definition`, `completions`, `signature_help`) must never
    //    panic when called at any byte offset, including interior bytes of `（`, CJK, and emoji.
    let code_doc = "import \"./ui.not\" as ui;\nfn demo() -> Block {\n    // （注释🦀）\n    let x = ui.label();\n    ui.box_args(\"（\", \"汉\", \"🦀\", x)\n}\n";
    let full = WorkspaceAnalysis::analyze(&[
        ("ui.not", ui),
        ("doc.md", nested_doc),
        ("main.not", code_doc),
    ]);
    for (file, src) in [("doc.md", nested_doc), ("main.not", code_doc)] {
        for byte_offset in 0..=(src.len() + 2) {
            let off = byte_offset as u32;
            let _ = full.hover(file, off);
            let _ = full.goto_definition(file, off);
            let _ = full.completions(file, off);
            let _ = full.signature_help(file, off);
        }
    }
}
