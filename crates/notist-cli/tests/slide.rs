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
    assert!(html.contains(notist_html::highlight::CSS));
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

fn http_get(addr: &str, path: &str) -> (u16, String) {
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    write!(
        stream,
        // Avoid chunk framing splitting UTF-8 characters in this raw text reader.
        "GET {path} HTTP/1.0\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap();
    let status = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse::<u16>()
        .unwrap();
    (status, body.to_owned())
}

#[test]
fn dev_server_idle_cached_and_hot_updates_css_component_resource_and_errors() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let slides = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/slides")
        .canonicalize()
        .unwrap();

    fs::create_dir_all(root.join("brand")).unwrap();
    fs::create_dir_all(root.join("vendor/dist")).unwrap();
    fs::write(
        root.join("Notist.toml"),
        format!(
            "[package]\nname=\"devtest\"\n[dependencies]\nslides={{path={slides:?}}}\nbrand={{path=\"brand\"}}\nwidgets={{path=\"vendor\"}}\n"
        ),
    )
    .unwrap();
    fs::write(
        root.join("brand/Notist.toml"),
        format!("[package]\nname=\"brand\"\n[dependencies]\nslides={{path={slides:?}}}\n"),
    )
    .unwrap();
    fs::write(
        root.join("brand/lib.not"),
        "import \"slides\": Theme;\nlet theme = Theme { css: read_text(p\"./brand.css\") };\n",
    )
    .unwrap();
    fs::write(
        root.join("brand/brand.css"),
        ":scope { --paper: #ffffff; --accent: #096c67; }\n",
    )
    .unwrap();
    fs::write(
        root.join("vendor/Notist.toml"),
        "[package]\nname=\"widgets\"\n[[component]]\nname=\"chip\"\npath=\"dist/chip.js\"\n",
    )
    .unwrap();
    fs::write(root.join("vendor/lib.not"), "fn chip() -> Block;\n").unwrap();
    fs::write(
        root.join("vendor/dist/chip.js"),
        "import label from './label.js'; export default class extends HTMLElement { connectedCallback(){ this.textContent = label; } }\n",
    )
    .unwrap();
    fs::write(root.join("vendor/dist/label.js"), "export default 'V1';\n").unwrap();
    fs::write(root.join("note.txt"), "NoteV1").unwrap();
    fs::write(root.join("talk.md"), "").unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_notist"))
        .current_dir(root)
        .env_remove("NOTIST_IMPORT_MAP")
        .args(["slide", "dev", "talk.md", "0"])
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();

    struct KillGuard(std::process::Child);
    impl Drop for KillGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let _guard = KillGuard(child);
    let mut first_line = String::new();
    reader.read_line(&mut first_line).unwrap();
    let url = first_line.trim();
    assert!(url.starts_with("http://127.0.0.1:") && url.ends_with('/'), "{url}");
    let addr = url
        .strip_prefix("http://")
        .unwrap()
        .trim_end_matches('/');

    // Empty state + canonical empty revision across whitespace/comments.
    let (status, html) = http_get(addr, "/");
    assert_eq!(status, 200);
    assert!(html.contains("开始写作"));
    assert!(html.contains(notist_html::highlight::CSS));
    let (rev_status, empty_rev) = http_get(addr, "/revision");
    assert_eq!(rev_status, 200);
    fs::write(root.join("talk.md"), "<!-- comment only -->\n").unwrap();
    let (rev_status2, empty_rev2) = http_get(addr, "/revision");
    assert_eq!(rev_status2, 200);
    assert_eq!(empty_rev, empty_rev2);

    // Write full deck with theme CSS, component, and read_text resource.
    let deck_src = r#"#import "slides": Presentation, Scene
#import "brand" as brand
#import "widgets" as w

@!Presentation { theme: brand.theme }

# Slide One

#w.chip()

#para(text(read_text(p"./note.txt")))
"#;
    fs::write(root.join("talk.md"), deck_src).unwrap();
    let (status, deck_json) = http_get(addr, "/_notist/deck.json");
    assert_eq!(status, 200);
    let deck: serde_json::Value = serde_json::from_str(&deck_json).unwrap();
    assert_eq!(deck["empty"], false);
    assert!(deck["slides"][0]["contentHtml"].as_str().unwrap().contains("NoteV1"));
    let initial_styles_hash = deck["stylesHash"].as_str().unwrap().to_owned();
    let initial_mod_hash = deck["modules"][0]["hash"].as_str().unwrap().to_owned();

    // Idle check: sleeping + repeated /revision calls MUST NOT trigger extra rebuilds.
    let status_before: serde_json::Value =
        serde_json::from_str(&http_get(addr, "/_notist/status.json").1).unwrap();
    let builds_before = status_before["buildCount"].as_u64().unwrap();
    std::thread::sleep(Duration::from_millis(600));
    for _ in 0..3 {
        assert_eq!(http_get(addr, "/revision").0, 200);
    }
    let status_after: serde_json::Value =
        serde_json::from_str(&http_get(addr, "/_notist/status.json").1).unwrap();
    assert_eq!(
        status_after["buildCount"].as_u64().unwrap(),
        builds_before,
        "idle server and cached /revision calls must not rebuild"
    );

    // Theme CSS update tracked via ObservedFileTree.
    fs::write(
        root.join("brand/brand.css"),
        ":scope { --paper: #fff9ed; --accent: #9b432b; }\n",
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    let updated_deck = loop {
        let (_, body) = http_get(addr, "/_notist/deck.json");
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        if parsed["stylesHash"].as_str() != Some(initial_styles_hash.as_str()) {
            break parsed;
        }
        assert!(Instant::now() < deadline, "CSS update did not propagate");
        std::thread::sleep(Duration::from_millis(30));
    };
    assert!(updated_deck["styles"].as_str().unwrap().contains("#fff9ed"));

    // Component JS edit invalidates component bundle hash.
    fs::write(root.join("vendor/dist/label.js"), "export default 'V2';\n").unwrap();
    let (_, body) = http_get(addr, "/_notist/deck.json");
    let after_comp: serde_json::Value = serde_json::from_str(&body).unwrap();
    let next_mod_hash = after_comp["modules"][0]["hash"].as_str().unwrap().to_owned();
    assert_ne!(next_mod_hash, initial_mod_hash);
    let (js_status, js_body) = http_get(addr, &format!("/_notist/component/{next_mod_hash}.js"));
    assert_eq!(js_status, 200);
    assert!(js_body.contains("V2"));

    // Resource file edit updates slide HTML.
    fs::write(root.join("note.txt"), "NoteV2").unwrap();
    let (_, body) = http_get(addr, "/_notist/deck.json");
    let after_note: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(after_note["slides"][0]["contentHtml"].as_str().unwrap().contains("NoteV2"));

    // Compile error returns 422 on / and /revision, and recovers cleanly when fixed.
    fs::write(root.join("talk.md"), "#missing_symbol()\n").unwrap();
    let (err_root_status, err_root_body) = http_get(addr, "/");
    let (err_rev_status, err_rev_body) = http_get(addr, "/revision");
    assert_eq!(err_root_status, 422);
    assert_eq!(err_rev_status, 422);
    assert!(err_root_body.contains("unknown name"));
    assert!(err_rev_body.contains("unknown name"));

    fs::write(root.join("talk.md"), deck_src).unwrap();
    assert_eq!(http_get(addr, "/").0, 200);
    assert_eq!(http_get(addr, "/revision").0, 200);
}
