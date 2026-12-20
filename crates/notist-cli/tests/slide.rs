use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_notist"))
        .current_dir(root)
        .env_remove("NOTIST_IMPORT_MAP")
        .args(args)
        .output()
        .unwrap()
}
fn success(result: Output) {
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn paging_transitions_empty_and_invalid_input() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let entry = root.join("talk.md");
    let build = || run(root, &["slide", "build", "talk.md", "deck.html"]);
    fs::write(
        &entry,
        "# Intro\n\n---\n\n## A\n\n### Detail\n\n> ## Quoted\n\n## B\n\n> ---\n\nSetext\n---\n\n```\n---\n```\n\n---\n\nNo heading",
    )
    .unwrap();
    success(build());
    let html = fs::read_to_string(root.join("deck.html")).unwrap();
    assert_eq!(html.matches("<article data-effect").count(), 3);
    fs::write(&entry, "").unwrap();
    assert!(!build().status.success());
    assert_eq!(fs::read_to_string(root.join("deck.html")).unwrap(), html);
    fs::write(
        root.join("scene.not"),
        "struct Scene { transition: String }",
    )
    .unwrap();
    fs::write(
        &entry,
        "#import \"./scene.not\": Scene\n\n@Scene { transition: \"oops\" }\n## Hello",
    )
    .unwrap();
    success(build()); // An unrelated Scene is transparent.
    for arg in ["-1", "65536", "1.5", "invalid"] {
        assert!(
            !run(root, &["slide", "dev", "talk.md", arg])
                .status
                .success()
        );
    }
    assert!(
        !run(root, &["slide", "build", "talk.md", "talk.md"])
            .status
            .success()
    );
}

#[test]
fn same_offline_module_in_both_outputs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("talk.md"),
        "#import \"./scene.not\": chart\n\n#chart()",
    )
    .unwrap();
    fs::write(root.join("scene.not"), "fn chart() -> Block;").unwrap();
    fs::write(
        root.join("chart.js"),
        r#"import {label} from "./helper.js";
 export default class extends HTMLElement { async connectedCallback(){
 this.textContent = label + (await import("./lazy.js")).default;
 this.worker = new Worker(new URL("./worker.js", import.meta.url),{type:"module"});
 }}"#,
    )
    .unwrap();
    fs::write(root.join("helper.js"), "export const label='StaticLabel';").unwrap();
    fs::write(root.join("lazy.js"), "export default 'DynamicLabel';").unwrap();
    fs::write(
        root.join("worker.js"),
        "fetch(new URL('./module.wasm',import.meta.url))",
    )
    .unwrap();
    fs::write(root.join("module.wasm"), b"\0asm\x01\0\0\0").unwrap();
    let html = ["html", "talk.md", "--out-dir", "out"];
    let deck = ["slide", "build", "talk.md", "deck.html"];
    success(run(root, &html));
    success(run(root, &deck));
    let bundle = fs::read_to_string(root.join("out/_notist/components/chart.js")).unwrap();
    assert!(bundle.contains("StaticLabel") && bundle.contains("DynamicLabel"));
    let decoded = percent_encoding::percent_decode_str(&bundle).decode_utf8_lossy();
    assert!(decoded.contains("data:application/wasm;base64,AGFzbQEAAAA="));
    assert!(
        fs::read_to_string(root.join("deck.html"))
            .unwrap()
            .contains(&STANDARD.encode(bundle))
    );
    assert!(!root.join("out/_notist/components/helper.js").exists());
    fs::write(
        root.join("worker.js"),
        "postMessage(new URL('./worker.js',import.meta.url))",
    )
    .unwrap();
    assert!(String::from_utf8_lossy(&run(root, &html).stderr).contains("circular Worker"));
    fs::write(
        root.join("chart.js"),
        "export default import('https://example.invalid/chart.js')",
    )
    .unwrap();
    for args in [html, deck] {
        let result = run(root, &args);
        assert!(!result.status.success());
        let err = String::from_utf8_lossy(&result.stderr);
        assert!(err.contains("NOTIST_IMPORT_MAP"), "{err}");
        fs::write(
            root.join("map.json"),
            r#"{"https://example.invalid/chart.js":"./lazy.js"}"#,
        )
        .unwrap();
        success(
            Command::new(env!("CARGO_BIN_EXE_notist"))
                .current_dir(root)
                .env("NOTIST_IMPORT_MAP", "map.json")
                .args(args)
                .output()
                .unwrap(),
        );
    }
    fs::write(root.join("talk.md"), "# Plain").unwrap();
    success(run(root, &html));
    assert!(!root.join("out/_notist/page.js").exists());
    assert!(!root.join("out/_notist/components/chart.js").exists());
}

#[test]
fn independent_theme_constants_are_lazy_and_track_css() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let slides = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/slides")
        .canonicalize()
        .unwrap();
    let pkg = root.join("ink");
    fs::create_dir(&pkg).unwrap();
    fs::write(root.join("Notist.toml"),format!("[package]\nname=\"deck\"\n[dependencies]\nslides={{path={slides:?}}}\nink={{path=\"ink\"}}")).unwrap();
    fs::write(
        pkg.join("Notist.toml"),
        format!("[package]\nname=\"ink\"\n[dependencies]\nslides={{path={slides:?}}}"),
    )
    .unwrap();
    fs::write(
        pkg.join("lib.not"),
        r#"import "slides": Theme;
let theme = Theme { css: read_text(p"./ink.css") };
let unused = Theme { css: read_text(p"./missing.css") };
"#,
    )
    .unwrap();
    fs::write(
        root.join("talk.md"),
        r#"#import "ink" as ink
#import "slides" as layouts
#import "slides": Presentation, Scene

@!Presentation { theme: ink.theme }
@Scene { layout: layouts.Cover }
# Hello
"#,
    )
    .unwrap();
    for color in ["gold", "blue"] {
        let css = format!(":scope {{ --revision: {color}; }}");
        fs::write(pkg.join("ink.css"), &css).unwrap();
        success(run(root, &["slide", "build", "talk.md", "deck.html"]));
        assert!(
            fs::read_to_string(root.join("deck.html"))
                .unwrap()
                .contains(&css)
        );
    }
}

#[test]
fn package_styles_and_nested_columns_use_real_content() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let packages = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages")
        .canonicalize()
        .unwrap();
    fs::write(
        root.join("Notist.toml"),
        format!(
            r#"
[package]
name = "example"
[dependencies]
grid = {{ path = {:?} }}
slides = {{ path = {:?} }}
"#,
            packages.join("layout"),
            packages.join("slides")
        ),
    )
    .unwrap();
    fs::write(
        root.join("talk.md"),
        r#"#import "slides": Presentation, Scene, Cover, Default, Theme
#import "grid" as layout

@!Presentation { theme: Theme { css: ":scope { --accent: gold; }" }, layout: Cover }

@Scene { name: "A & B" }
A paragraph

---

@Scene { layout: Default }
@layout.Columns { widths: "2fr 1fr" }
#[
    @layout.Column { width: "99fr" }
    **Strong**

    @layout.Columns {}
    #[
        First

        Second
    ]
]
"#,
    )
    .unwrap();
    success(run(root, &["slide", "build", "talk.md", "deck.html"]));
    success(run(
        root,
        &["--offline", "html", "talk.md", "--out-dir", "page"],
    ));
    let deck = fs::read_to_string(root.join("deck.html")).unwrap();
    let page = fs::read_to_string(root.join("page/index.html")).unwrap();
    assert!(deck.contains("--accent: gold"));
    assert!(deck.contains("--layout-0: url('data:image/svg+xml;base64,"));
    assert!(deck.contains("data-name=\"A &amp; B\""));
    assert!(deck.contains("data-layout=\"1\""));
    assert!(page.contains("<hr"));
    for output in [deck, page] {
        assert_eq!(output.matches("notist-columns").count(), 2);
        assert!(output.contains("<strong>Strong</strong>"));
        assert!(output.contains("minmax(0,2fr) minmax(0,1fr)"));
        assert!(!output.contains("99fr"));
    }
    fs::write(
        root.join("talk.md"),
        "#import \"slides\" as s\n\n@s.Scene { transition: \"oops\" }\n## Hello",
    )
    .unwrap();
    assert!(
        String::from_utf8_lossy(&run(root, &["slide", "build", "talk.md", "bad.html"]).stderr)
            .contains("Scene.transition")
    );
}
