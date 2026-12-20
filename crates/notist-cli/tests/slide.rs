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
        "# Intro\n\n## A\n\n### Detail\n\n> ## Quoted\n\n## B",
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
    assert!(String::from_utf8_lossy(&build().stderr).contains("Scene.transition"));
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
