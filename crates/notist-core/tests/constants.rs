use notist_core::ide::{CompletionKind, SymbolKind, WorkspaceAnalysis};
use notist_core::{Data, DataHost, ExecutionError, ResourcePath, Value, check_project};
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn module_scope_and_imports() {
    let values = r#"
        let Increment = inc;
        let Answer = Increment(Base);
        let Base: Int = 40;
        let Empty: List<String> = ();
        fn inc(Base: Int) -> Int { Base + 1 }
    "#;
    let project = check_project(&[
        ("values.not", values),
        ("bridge.not", r#"import "./values.not": *;"#),
        (
            "main.not",
            r#"import "./values.not": Answer as A; import "./bridge.not" as b;
            fn main() -> Int { let Answer = 1; A + b.Answer + b.Increment(Answer) }"#,
        ),
    ])
    .unwrap();
    assert!(matches!(
        project.run("main.not", "main"),
        Ok(Value::Int(84))
    ));
}

#[test]
fn unused_initializers_are_checked_and_cycles_are_diagnosed() {
    for (src, error) in [
        ("let A: Int = false;", "Mismatch"),
        ("let A: Missing = 1;", "UnknownType"),
        ("let A = 1; let A = 2;", "DuplicateBinding"),
        ("fn A() -> Int { 1 } let A = 2;", "DuplicateBinding"),
        ("let A = A;", "ConstantCycle"),
        ("let A: Int = B; let B = A;", "ConstantCycle"),
        ("let A = x; fn f(x: Int) -> Int { x }", "UnknownName"),
    ] {
        let errors = check_project(&[("bad.not", src)]).unwrap_err();
        assert!(format!("{errors:?}").contains(error), "{src}: {errors:?}");
    }
    let p = check_project(&[("main.not", "let A = f(); fn f() -> Int { A }")]).unwrap();
    assert!(matches!(
        p.run("main.not", "f"),
        Err(ExecutionError::ConstantCycle(_))
    ));
}

struct Host(AtomicUsize);
impl DataHost for Host {
    fn read_text(&self, path: &ResourcePath) -> Result<String, String> {
        assert_eq!(path.as_str(), "lib/style.css");
        Ok(self.0.fetch_add(1, Ordering::SeqCst).to_string())
    }
    fn read_json(&self, _: &ResourcePath) -> Result<Data, String> {
        unreachable!()
    }
}

#[test]
fn lazy_once_per_binding_per_evaluation() {
    let project = check_project(&[
        (
            "lib/style.not",
            r#"let css = read_text(p"./style.css"); let unused = read_text(p"./missing.css");"#,
        ),
        (
            "bridge.not",
            r#"import "./lib/style.not": css as value; fn get() -> String { value }"#,
        ),
        (
            "main.not",
            r#"import "./lib/style.not" as style; import "./bridge.not": get, value;
            fn main() -> String { style.css + get() + value }"#,
        ),
    ])
    .unwrap();
    let host = Host(AtomicUsize::new(0));
    for expected in ["000", "111"] {
        let Value::String(value) = project.run_with_host("main.not", "main", &host).unwrap() else {
            panic!()
        };
        assert_eq!(&*value, expected);
    }
    assert_eq!(host.0.load(Ordering::SeqCst), 2);
}

#[test]
fn markdown_presets_and_editor() {
    let lib = r#"struct Tag(String); let Cover = "ok"; fn compute() -> String { "bad" }
        fn read_text() -> String { "shadow" } let shadow = read_text(); let unsafeValue = compute(); let indirect = unsafeValue;"#;
    let doc = r#"#import "./lib.not" as theme
#import "./lib.not": Tag, Cover as title

@!Tag(title)
@Tag(theme.Cover)
Text
"#;
    let analysis = WorkspaceAnalysis::analyze(&[("lib.not", lib), ("doc.md", doc)]);
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
    assert_eq!(
        analysis.document_symbols("lib.not")[1].kind,
        SymbolKind::Constant
    );
    let offset = doc.rfind("Cover").unwrap() as u32;
    assert!(
        analysis
            .hover("doc.md", offset)
            .unwrap()
            .contents
            .contains("let Cover: String")
    );
    assert_eq!(
        analysis
            .goto_definition("doc.md", offset)
            .unwrap()
            .span
            .start,
        lib.find("Cover").unwrap() as u32
    );
    assert!(
        analysis
            .completions("doc.md", offset)
            .iter()
            .any(|c| c.label == "Cover" && c.kind == CompletionKind::Variable)
    );
    for invalid in [
        "theme.shadow",
        "theme.indirect",
        "theme.compute()",
        r#"read_text(p"./file")"#,
        "theme.Cover()",
    ] {
        let bad = doc.replace("theme.Cover", invalid);
        check_project(&[("lib.not", lib), ("doc.md", &bad)]).unwrap_err();
    }
}
