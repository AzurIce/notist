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
    assert_eq!(html.matches("<article data-transition").count(), 3);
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
    assert!(!run(root, &["slide", "build", "talk.md", "bad.html"]).status.success());
    fs::write(
        root.join("bad_tx.js"),
        "export default function() {}",
    )
    .unwrap();
    fs::write(
        root.join("talk.md"),
        "#import \"slides\": Scene, Transition\n\n@Scene { transition: Transition { module: p\"./bad_tx.js\", duration: -5 } }\n## Hello",
    )
    .unwrap();
    assert!(
        String::from_utf8_lossy(&run(root, &["slide", "build", "talk.md", "bad.html"]).stderr)
            .contains("Scene.transition.duration")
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
    let (js_status, js_body) = http_get(addr, &format!("/_notist/module/{next_mod_hash}.js"));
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

fn extract_main_html(doc_html: &str) -> &str {
    let start = doc_html.find("<main>").expect("missing <main>");
    let end = doc_html[start..]
        .find("</main>")
        .expect("missing </main>");
    &doc_html[start..start + end + "</main>".len()]
}

fn extract_bootstrap_json(doc_html: &str) -> serde_json::Value {
    let marker = "const bootstrap = ";
    let start = doc_html.find(marker).expect("missing bootstrap") + marker.len();
    let rest = &doc_html[start..];
    let end = rest.find(";\n").expect("missing bootstrap terminator");
    serde_json::from_str(&rest[..end]).expect("valid bootstrap json")
}

#[test]
fn typed_notes_extract_rich_text_variants_and_isolate_from_canvas() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let slides = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/slides")
        .canonicalize()
        .unwrap();

    fs::write(
        root.join("Notist.toml"),
        format!(
            "[package]\nname = \"notes-demo\"\n[dependencies]\ndeck = {{ path = {:?} }}\n",
            slides
        ),
    )
    .unwrap();
    fs::write(root.join("local.not"), "struct Note;\n").unwrap();
    fs::write(
        root.join("talk.md"),
        r#"#import "deck": Presentation, Scene, Note
#import "deck" as ns
#import "./local.not" as local

@!Presentation {}

@Scene { name: "开场" }
# 封面标题

可见正文 %% 行内源码注释 %% 继续

%%
多行块级源码注释
不应进入备注
%%

@Note
开场 **重点**，参考 `slide.rs` 与 [文档](https://example.com/docs)。

---

## 第二页

@Note
#[
  - 列表要点一
  - 列表要点二
]

@Note
> 口头引用提示

@Note
#[
  多块第一段

  - 嵌套清单项

  多块末段
]

---

@ns.Note
命名空间别名备注。

@ns.Scene { name: "别名页" }
## 别名正文

---

## 无备注页

@local.Note
本地同名注解保留在画布中。
"#,
    )
    .unwrap();

    success(run(root, &["slide", "build", "talk.md", "deck.html"]));
    let html = fs::read_to_string(root.join("deck.html")).unwrap();
    let main_html = extract_main_html(&html);
    let bootstrap = extract_bootstrap_json(&html);

    assert_eq!(main_html.matches("<article data-transition").count(), 4);

    // Canvas must contain visible content and unrelated local.Note, never slides::Note or %% comments.
    assert!(main_html.contains("封面标题"));
    assert!(main_html.contains("可见正文"));
    assert!(main_html.contains("别名正文"));
    assert!(main_html.contains(r#"data-name="别名页""#));
    assert!(main_html.contains("本地同名注解保留在画布中。"));

    for forbidden in [
        "开场",
        "slide.rs",
        "列表要点一",
        "口头引用提示",
        "多块第一段",
        "嵌套清单项",
        "命名空间别名备注",
        "行内源码注释",
        "多行块级源码注释",
        "不应进入备注",
    ] {
        if forbidden == "开场" {
            // `data-name="开场"` is on the article attribute, while the note text must not appear in `.content`.
            assert!(!main_html.contains("开场 <strong>重点</strong>"));
            continue;
        }
        assert!(
            !main_html.contains(forbidden),
            "note or comment leaked into slide canvas: {forbidden}"
        );
    }
    assert!(!html.contains("行内源码注释"));
    assert!(!html.contains("多行块级源码注释"));
    assert!(!html.contains("不应进入备注"));

    // Bootstrap notes payload has one rich-text HTML entry per slide in order.
    let notes = bootstrap["notes"].as_array().expect("bootstrap.notes array");
    assert_eq!(notes.len(), 4);

    let note0 = notes[0].as_str().unwrap();
    assert!(note0.contains("<strong>重点</strong>"), "{note0}");
    assert!(note0.contains("<code>slide.rs</code>"), "{note0}");
    assert!(
        note0.contains(r#"<a href="https://example.com/docs">文档</a>"#),
        "{note0}"
    );
    assert!(!note0.contains("源码注释"));

    let note1 = notes[1].as_str().unwrap();
    let pos_list = note1.find("<li>列表要点一</li>").expect("list in note1");
    let pos_quote = note1.find("<blockquote>").expect("quote in note1");
    let pos_multi1 = note1.find("<p>多块第一段</p>").expect("multi1 in note1");
    let pos_multi_item = note1.find("<li>嵌套清单项</li>").expect("nested list in note1");
    let pos_multi2 = note1.find("<p>多块末段</p>").expect("multi2 in note1");
    assert!(pos_list < pos_quote && pos_quote < pos_multi1 && pos_multi1 < pos_multi_item && pos_multi_item < pos_multi2);

    let note2 = notes[2].as_str().unwrap();
    assert!(note2.contains("<p>命名空间别名备注。</p>"), "{note2}");

    assert_eq!(notes[3].as_str().unwrap(), "");

    // Build output includes closed-by-default toggle/panel and playing/print hiding rules.
    assert!(html.contains(r#"id="toggle-notes""#));
    assert!(html.contains(r#"aria-pressed="false""#));
    assert!(html.contains(r#"id="notes-panel""#));
    assert!(html.contains("body.playing :is(header, nav, aside, #empty-state, #notes-panel)"));
    let print_section = html
        .split("@media print")
        .nth(1)
        .expect("missing @media print");
    assert!(print_section.contains("#notes-panel"));
    assert!(print_section.contains("header"));
}

#[test]
fn dev_server_hot_updates_notes_and_keeps_source_sync_clean() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let slides = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/slides")
        .canonicalize()
        .unwrap();

    fs::write(
        root.join("Notist.toml"),
        format!(
            "[package]\nname = \"dev-notes\"\n[dependencies]\nslides = {{ path = {:?} }}\n",
            slides
        ),
    )
    .unwrap();
    fs::write(
        root.join("talk.md"),
        r#"#import "slides": Presentation, Scene, Note

@!Presentation {}

# 第一页

正文段落

%% 隐藏注释 %%

@Note
初始备注 **V1**

---

## 第二页

第二页正文
"#,
    )
    .unwrap();

    let session = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let mut child = Command::new(env!("CARGO_BIN_EXE_notist"))
        .current_dir(root)
        .env("NOTIST_SLIDE_SESSION", session)
        .env_remove("NOTIST_IMPORT_MAP")
        .args(["slide", "dev", "talk.md", "0"])
        .stdin(Stdio::piped())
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
    let addr = url
        .strip_prefix("http://")
        .unwrap()
        .trim_end_matches('/');

    let (status, deck_json) = http_get(addr, "/_notist/deck.json");
    assert_eq!(status, 200);
    let deck1: serde_json::Value = serde_json::from_str(&deck_json).unwrap();
    let rev1 = deck1["revision"].as_str().unwrap().to_owned();
    let slide0_hash1 = deck1["slides"][0]["hash"].as_str().unwrap().to_owned();
    let content0 = deck1["slides"][0]["contentHtml"].as_str().unwrap();
    let notes0 = deck1["slides"][0]["notesHtml"].as_str().unwrap();

    assert!(content0.contains("正文段落"));
    assert!(content0.contains("data-notist-line="));
    assert!(!content0.contains("初始备注"));
    assert!(!content0.contains("隐藏注释"));
    assert!(notes0.contains("初始备注 <strong>V1</strong>"));
    assert!(!notes0.contains("data-notist-line="));
    assert!(!notes0.contains("隐藏注释"));
    assert_eq!(deck1["slides"][1]["notesHtml"].as_str().unwrap(), "");

    // Edit only the @Note content on slide 1 and add a @Note on slide 2.
    fs::write(
        root.join("talk.md"),
        r#"#import "slides": Presentation, Scene, Note

@!Presentation {}

# 第一页

正文段落

%% 隐藏注释 %%

@Note
更新后备注 **V2**

---

## 第二页

第二页正文

@Note
#[
  第二页新备注

  - 补充条
]
"#,
    )
    .unwrap();

    let deadline = Instant::now() + Duration::from_secs(4);
    let deck2 = loop {
        let (st, body) = http_get(addr, "/_notist/deck.json");
        assert_eq!(st, 200);
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        if parsed["revision"].as_str() != Some(rev1.as_str()) {
            break parsed;
        }
        assert!(Instant::now() < deadline, "notes edit did not update revision");
        std::thread::sleep(Duration::from_millis(30));
    };

    assert_eq!(
        deck2["slides"][0]["hash"].as_str().unwrap(),
        slide0_hash1,
        "editing only notes must keep visual slide content hash stable"
    );
    assert!(
        deck2["slides"][0]["notesHtml"]
            .as_str()
            .unwrap()
            .contains("更新后备注 <strong>V2</strong>")
    );
    let notes1 = deck2["slides"][1]["notesHtml"].as_str().unwrap();
    assert!(notes1.contains("<p>第二页新备注</p>"), "{notes1}");
    assert!(notes1.contains("<li>补充条</li>"), "{notes1}");
    assert!(!notes1.contains("data-notist-line="));
}

#[test]
fn morph_uses_package_identity_and_allows_repeated_visible_keys() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let slides = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/slides")
        .canonicalize()
        .unwrap();
    fs::write(
        root.join("Notist.toml"),
        format!("[package]\nname = \"demo\"\n[dependencies]\ndeck = {{ path = {slides:?} }}\n"),
    )
    .unwrap();
    fs::write(root.join("local.not"), "struct Match(String);").unwrap();
    let build = |extra: &str| {
        fs::write(
            root.join("talk.md"),
            format!(
                r#"#import "deck": Scene, Morph, Match, Note
#import "./local.not" as local

@Match("a&b")
# First

@local.Match("ignored")
Text

@Note
@Match("a&b")
Notes

---

@Scene {{ transition: Morph }}
@Match("a&b")
## Next

{extra}"#
            ),
        )
        .unwrap();
        run(root, &["slide", "build", "talk.md", "deck.html"])
    };
    success(build(""));
    let html = fs::read_to_string(root.join("deck.html")).unwrap();
    let main = html
        .split_once("<main>")
        .unwrap()
        .1
        .split_once("</main>")
        .unwrap()
        .0;
    assert_eq!(main.matches(r#"data-match="a&amp;b""#).count(), 2);
    assert!(!main.contains("ignored"));
    assert!(!html.contains(r#"data-match=\"a&amp;b"#));
    assert!(main.contains(r#"data-duration="500""#));
    assert!(html.contains(".morph-layer .morph-box"));
    success(build(
        r#"@Match("a&b")
```md
Right
```

---

@Scene { transition: Morph }
@Match("a&b")
```md
Merged
```"#,
    ));
    let html = fs::read_to_string(root.join("deck.html")).unwrap();
    let main = html
        .split_once("<main>")
        .unwrap()
        .1
        .split_once("</main>")
        .unwrap()
        .0;
    assert_eq!(main.matches(r#"data-match="a&amp;b""#).count(), 4);
    assert_eq!(main.matches(r#"<pre data-match="a&amp;b""#).count(), 2);
    let bad = build("@Match(\"  \")\nInvalid");
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("slide 2: empty @Match"));
    assert!(!build("@Match(42)\nInvalid").status.success());
}

fn extract_transitions_json(doc_html: &str) -> serde_json::Value {
    let marker = "const transitions = ";
    let start = doc_html.find(marker).expect("missing transitions") + marker.len();
    let rest = &doc_html[start..];
    let end = rest.find(";\n").expect("missing transitions terminator");
    serde_json::from_str(&rest[..end]).expect("valid transitions json")
}

#[test]
fn generic_bundler_handles_builtin_custom_transitions_and_components_together() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let slides = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/slides")
        .canonicalize()
        .unwrap();

    fs::write(
        root.join("Notist.toml"),
        format!(
            "[package]\nname = \"tx-demo\"\n[dependencies]\nslides = {{ path = {slides:?} }}\n"
        ),
    )
    .unwrap();
    // Shared JS helper imported by BOTH a Web Component and a custom Transition!
    fs::write(
        root.join("shared.js"),
        "export const SHARED_TOKEN = 'SHARED_HELPER_TOKEN';\n",
    )
    .unwrap();
    fs::write(
        root.join("widgets.not"),
        "fn card() -> Block;\n",
    )
    .unwrap();
    fs::write(
        root.join("card.js"),
        "import { SHARED_TOKEN } from './shared.js';\nexport default class extends HTMLElement { connectedCallback() { this.textContent = SHARED_TOKEN; } }\n",
    )
    .unwrap();
    fs::write(
        root.join("custom_tx.js"),
        "import { SHARED_TOKEN } from './shared.js';\nexport default function customWipe({ nextPage, direction, play }) {\n  const x = direction >= 0 ? '40px' : '-40px';\n  nextPage.dataset.customToken = SHARED_TOKEN;\n  play(nextPage, [{ opacity: 0, transform: `translateX(${x})` }, { opacity: 1, transform: 'none' }]);\n}\n",
    )
    .unwrap();
    fs::write(root.join("mask.svg"), "<svg xmlns='http://www.w3.org/2000/svg'/>").unwrap();
    fs::write(
        root.join("custom.not"),
        r#"import "slides": Transition;
let Wipe: Transition = Transition {
    module: p"./custom_tx.js",
    duration: 360,
    css: ".custom-wipe-marker { background-image: var(--transition-0); }",
    assets: (p"./mask.svg",),
};
"#,
    )
    .unwrap();
    fs::write(
        root.join("talk.md"),
        r#"#import "slides": Presentation, Scene, Cut, Fade, Morph, Match
#import "./custom.not": Wipe
#import "./widgets.not": card

@!Presentation { transition: Fade }

@Scene { name: "One" }
#card()

---

@Scene { name: "Two" }
Inherits Presentation Fade

---

@Scene { name: "Three", transition: Cut }
Explicit Cut

---

@Scene { name: "Four", transition: Morph }
@Match("box")
Morph page

---

@Scene { name: "Five", transition: Wipe }
Custom transition page

---

@Scene { name: "Six", transition: Wipe }
Second custom transition page (deduplicated)
"#,
    )
    .unwrap();

    success(run(root, &["slide", "build", "talk.md", "deck.html"]));
    let html = fs::read_to_string(root.join("deck.html")).unwrap();
    let transitions = extract_transitions_json(&html);
    let list = transitions.as_array().expect("transitions array");
    // 4 distinct transition modules: Fade (slides 1,2), Cut (slide 3), Morph (slide 4), Wipe (slides 5,6)
    assert_eq!(list.len(), 4, "transitions should be deduplicated across slides: {list:?}");

    let decoded_bundles: Vec<String> = list
        .iter()
        .map(|item| {
            let url = item["module"].as_str().unwrap();
            let b64 = url
                .strip_prefix("data:text/javascript;base64,")
                .expect("data url");
            String::from_utf8(STANDARD.decode(b64).unwrap()).unwrap()
        })
        .collect();
    assert!(
        decoded_bundles
            .iter()
            .any(|code| code.contains("SHARED_HELPER_TOKEN") && code.contains("customToken")),
        "custom transition should bundle shared JS imports"
    );
    assert!(
        decoded_bundles
            .iter()
            .any(|code| code.contains("boxMorph") && code.contains("textMorph")),
        "built-in Morph transition should bundle from packages/slides/transitions/morph.js"
    );
    // Custom transition CSS + embedded asset should be scoped and deduplicated.
    assert_eq!(html.matches(".custom-wipe-marker").count(), 1);
    assert!(html.contains("--transition-0: url('data:image/svg+xml;base64,"));
    // Slide durations: Fade=300, Cut=0, Morph=500, Wipe=360.
    let main_html = extract_main_html(&html);
    assert_eq!(main_html.matches(r#"data-duration="300""#).count(), 2);
    assert_eq!(main_html.matches(r#"data-duration="0""#).count(), 1);
    assert_eq!(main_html.matches(r#"data-duration="500""#).count(), 1);
    assert_eq!(main_html.matches(r#"data-duration="360""#).count(), 2);
}

#[test]
fn dev_server_hot_reloads_custom_transition_module_edits() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let slides = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/slides")
        .canonicalize()
        .unwrap();

    fs::write(
        root.join("Notist.toml"),
        format!(
            "[package]\nname = \"dev-tx\"\n[dependencies]\nslides = {{ path = {slides:?} }}\n"
        ),
    )
    .unwrap();
    fs::write(root.join("helper.js"), "export const VER = 'TX_V1';\n").unwrap();
    fs::write(
        root.join("my_tx.js"),
        "import { VER } from './helper.js';\nexport default function tx({ nextPage, play }) { nextPage.dataset.ver = VER; play(nextPage, { opacity: [0, 1] }); }\n",
    )
    .unwrap();
    fs::write(
        root.join("talk.md"),
        r#"#import "slides": Scene, Transition

# Slide 1

---

@Scene { transition: Transition { module: p"./my_tx.js", duration: 250 } }
## Slide 2
"#,
    )
    .unwrap();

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
    let addr = first_line
        .trim()
        .strip_prefix("http://")
        .unwrap()
        .trim_end_matches('/');

    let (st, body) = http_get(addr, "/_notist/deck.json");
    assert_eq!(st, 200);
    let deck1: serde_json::Value = serde_json::from_str(&body).unwrap();
    let hash1 = deck1["transitions"][0]["hash"].as_str().unwrap().to_owned();
    let (js_st, js1) = http_get(addr, &format!("/_notist/module/{hash1}.js"));
    assert_eq!(js_st, 200);
    assert!(js1.contains("TX_V1"));

    // Edit transitive dependency of the custom transition and verify live invalidation.
    fs::write(root.join("helper.js"), "export const VER = 'TX_V2';\n").unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    let hash2 = loop {
        let (_, body) = http_get(addr, "/_notist/deck.json");
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        let next_hash = parsed["transitions"][0]["hash"].as_str().unwrap().to_owned();
        if next_hash != hash1 {
            break next_hash;
        }
        assert!(Instant::now() < deadline, "transition JS edit did not invalidate hash");
        std::thread::sleep(Duration::from_millis(30));
    };
    let (js_st2, js2) = http_get(addr, &format!("/_notist/module/{hash2}.js"));
    assert_eq!(js_st2, 200);
    assert!(js2.contains("TX_V2"));
}

#[test]
fn slide_source_view_maps_real_dividers_preamble_notes_and_escapes_html() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let slides = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/slides")
        .canonicalize()
        .unwrap();

    fs::write(
        root.join("Notist.toml"),
        format!(
            "[package]\nname = \"src-demo\"\n[dependencies]\nslides = {{ path = {:?} }}\n",
            slides
        ),
    )
    .unwrap();
    fs::write(root.join("helper.not"), "fn badge(s: String) -> Block { para(text(s)) }\n").unwrap();
    let entry = root.join("deck.md");
    fs::write(
        &entry,
        concat!(
            "#import \"slides\": Presentation, Scene, Note, Default\r\n",
            "#import \"./helper.not\": badge\r\n",
            "\r\n",
            "@!Presentation {\r\n",
            "  layout: Default,\r\n",
            "}\r\n",
            "\r\n",
            "---\r\n",
            "\r\n",
            "%% empty segment between dividers %%\r\n",
            "\r\n",
            "---\r\n",
            "\r\n",
            "@Scene { name: \"第一页\" }\r\n",
            "# 标题一\r\n",
            "\r\n",
            "  缩进保留\r\n",
            "\r\n",
            "%% 私密草稿注释 SECRET_COMMENT_TOKEN %%\r\n",
            "\r\n",
            "@Note\r\n",
            "演讲备注内容\r\n",
            "\r\n",
            "---\r\n",
            "***\r\n",
            "\r\n",
            "## 第二页：假分隔线与转义\r\n",
            "\r\n",
            "```md\r\n",
            "---\r\n",
            "</script><img src=x onerror=alert(1)>\r\n",
            "```\r\n",
            "\r\n",
            "> ---\r\n",
            "> 引用中的分隔线\r\n",
            "\r\n",
            "Setext 标题\r\n",
            "---\r\n",
            "\r\n",
            "#badge(\"<script>alert(1)</script>\")\r\n",
            "\r\n",
            "---\r\n",
        ),
    )
    .unwrap();

    // 1. Default offline build MUST NOT embed raw source, comments, or filesystem paths.
    success(run(root, &["slide", "build", "deck.md", "default.html"]));
    let default_html = fs::read_to_string(root.join("default.html")).unwrap();
    let default_bootstrap = extract_bootstrap_json(&default_html);
    assert_eq!(default_bootstrap["sourceAvailable"], false);
    assert!(default_bootstrap.get("sources").is_none());
    assert!(default_bootstrap.get("sourceHeader").is_none());
    assert!(!default_html.contains("SECRET_COMMENT_TOKEN"));
    assert!(!default_html.contains("@!Presentation"));
    assert!(!default_html.contains("data-notist-line="));
    assert!(!default_html.contains(&root.display().to_string()));

    // 2. Explicit --embed-source build embeds real source deterministically without paths.
    success(run(
        root,
        &["slide", "build", "deck.md", "with-source-1.html", "--embed-source"],
    ));
    success(run(
        root,
        &[
            "slide",
            "build",
            entry.to_str().unwrap(),
            "with-source-2.html",
            "--embed-source",
        ],
    ));
    let html1 = fs::read_to_string(root.join("with-source-1.html")).unwrap();
    let html2 = fs::read_to_string(root.join("with-source-2.html")).unwrap();
    assert_eq!(html1, html2, "--embed-source build must be deterministic");
    assert!(!html1.contains(&root.display().to_string()));
    assert!(!html1.contains("data-notist-line="));
    // Must never allow raw `</script>` inside bootstrap JSON or highlighted HTML.
    assert_eq!(html1.matches("</script>").count(), 2, "only head theme script and main module script may close");

    let boot = extract_bootstrap_json(&html1);
    assert_eq!(boot["sourceAvailable"], true);

    let header = &boot["sourceHeader"];
    assert_eq!(header["startLine"], 1);
    assert_eq!(header["endLine"], 6);
    assert_eq!(
        header["raw"].as_str().unwrap(),
        "#import \"slides\": Presentation, Scene, Note, Default\n#import \"./helper.not\": badge\n\n@!Presentation {\n  layout: Default,\n}"
    );
    assert_eq!(header["linesHtml"].as_array().unwrap().len(), 6);
    assert!(header["linesHtml"][0].as_str().unwrap().contains("z-keyword"));

    let sources = boot["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 2, "leading, empty, consecutive, and trailing dividers must be skipped");

    assert_eq!(sources[0]["startLine"], 14);
    assert_eq!(sources[0]["endLine"], 22);
    let raw0 = sources[0]["raw"].as_str().unwrap();
    assert!(raw0.starts_with("@Scene { name: \"第一页\" }\n# 标题一\n\n  缩进保留"));
    assert!(raw0.contains("SECRET_COMMENT_TOKEN"));
    assert!(raw0.contains("@Note\n演讲备注内容"));
    assert_eq!(sources[0]["linesHtml"].as_array().unwrap().len(), 9);

    assert_eq!(sources[1]["startLine"], 27);
    assert_eq!(sources[1]["endLine"], 40);
    let raw1 = sources[1]["raw"].as_str().unwrap();
    assert!(raw1.contains("```md\n---\n</script><img src=x onerror=alert(1)>\n```"));
    assert!(raw1.contains("> ---\n> 引用中的分隔线"));
    assert!(raw1.contains("Setext 标题\n---"));
    assert!(raw1.contains("#badge(\"<script>alert(1)</script>\")"));
    let lines1: String = sources[1]["linesHtml"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(lines1.contains("&lt;/script&gt;&lt;img"));
    assert!(!lines1.contains("<script"));
    assert!(!lines1.contains("<img"));
}

#[test]
fn dev_server_exposes_and_hot_updates_slide_source() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let slides = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/slides")
        .canonicalize()
        .unwrap();

    fs::write(
        root.join("Notist.toml"),
        format!(
            "[package]\nname = \"dev-src\"\n[dependencies]\nslides = {{ path = {:?} }}\n",
            slides
        ),
    )
    .unwrap();
    fs::write(
        root.join("talk.md"),
        "#import \"slides\": Presentation, Scene\n\n@!Presentation {}\n\n@Scene { name: \"S1\" }\n# Slide One\n\n%% comment v1 %%\n\n---\n\n## Slide Two\n",
    )
    .unwrap();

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
    let addr = first_line
        .trim()
        .strip_prefix("http://")
        .unwrap()
        .trim_end_matches('/');

    let (st, body) = http_get(addr, "/_notist/deck.json");
    assert_eq!(st, 200);
    let deck1: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(deck1["sourceAvailable"], true);
    assert_eq!(deck1["sourceHeader"]["startLine"], 1);
    assert_eq!(deck1["slides"][0]["source"]["startLine"], 5);
    assert!(deck1["slides"][0]["source"]["raw"].as_str().unwrap().contains("comment v1"));
    let rev1 = deck1["revision"].as_str().unwrap().to_owned();
    let hash0 = deck1["slides"][0]["hash"].as_str().unwrap().to_owned();

    // Edit only comment in slide 1 + append slide 3: slide 1 canvas hash stays stable, revision & source update.
    fs::write(
        root.join("talk.md"),
        "#import \"slides\": Presentation, Scene\n\n@!Presentation {}\n\n@Scene { name: \"S1\" }\n# Slide One\n\n%% comment v2 %%\n\n---\n\n## Slide Two\n\n---\n\n## Slide Three\n",
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    let deck2 = loop {
        let (_, b) = http_get(addr, "/_notist/deck.json");
        let parsed: serde_json::Value = serde_json::from_str(&b).unwrap();
        if parsed["revision"].as_str() != Some(rev1.as_str()) {
            break parsed;
        }
        assert!(Instant::now() < deadline, "source edit did not trigger rebuild");
        std::thread::sleep(Duration::from_millis(30));
    };
    assert_eq!(deck2["slides"][0]["hash"].as_str().unwrap(), hash0);
    assert!(deck2["slides"][0]["source"]["raw"].as_str().unwrap().contains("comment v2"));
    assert_eq!(deck2["slides"].as_array().unwrap().len(), 3);
    assert!(deck2["slides"][2]["source"]["raw"].as_str().unwrap().contains("## Slide Three"));

    assert!(deck2.get("trees").is_none());
    assert_eq!(http_get(addr, "/_notist/debug/talk.md").0, 404);
    // Compare the view with the complete, independently lowered document.
    let src = "# Start\n\n---\n\n---\n\n> ---\n\n#[\n  ## A\n\n  ---\n\n  ## B\n]\n";
    fs::write(root.join("talk.md"), src).unwrap();
    let compiled = notist::Engine::new().compile_sources(&[("talk.md", src)]).unwrap();
    let program = compiled.project().lower_entry("talk.md", notist_core::DOC_ENTRY).unwrap();
    let (_, all) = program.document_parts(0..5).unwrap();
    let expected = serde_json::to_value(all).unwrap();
    let (status, body) = http_get(addr, "/_notist/debug/3");
    assert_eq!(status, 200);
    let page: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(page["count"], 3);
    assert_eq!(page["source"]["startLine"], 7);
    assert_eq!(page["trees"]["shared"], serde_json::json!([2, 3]));
    assert_eq!(page["trees"]["lowered"]["blocks"].as_array().unwrap(), &expected.as_array().unwrap()[3..]);
    assert_eq!(page["trees"]["evaluated"]["blocks"].as_array().unwrap().len(), 1);
    assert!(page["trees"]["ast"]["blocks"][0]["Quote"]["body"][0]["Divider"].is_object());
    assert!(page["lineByteRanges"].as_array().unwrap().len() >= 10);
    assert!(page["symbols"].is_object());

    // Unified /debug route serves the main player shell with initialView="debug" (not legacy debug.html).
    let (debug_status, debug_html) = http_get(addr, "/debug");
    assert_eq!(debug_status, 200);
    assert!(debug_html.contains(r#""initialView":"debug""#));
    assert!(debug_html.contains("Notist"));
    assert!(debug_html.contains("debug-panel"));
    assert!(!debug_html.contains("#2e58b4"));
}

#[test]
fn slide_build_embeds_local_videos_as_video_data_urls_and_keeps_images() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("demo.mp4"), b"mp4-bytes").unwrap();
    fs::write(root.join("clip.webm"), b"webm-bytes").unwrap();
    fs::write(root.join("pic.png"), b"png-bytes").unwrap();
    fs::write(
        root.join("talk.md"),
        "# Media Slide\n\n![Demo](demo.mp4)\n\n![](clip.webm?v=1#t=2)\n\n![Pic](pic.png)\n",
    )
    .unwrap();

    success(run(root, &["slide", "build", "talk.md", "deck.html"]));
    let html = fs::read_to_string(root.join("deck.html")).unwrap();
    let expected_mp4 = format!("data:video/mp4;base64,{}", STANDARD.encode(b"mp4-bytes"));
    let expected_webm = format!("data:video/webm;base64,{}", STANDARD.encode(b"webm-bytes"));
    let expected_png = format!("data:image/png;base64,{}", STANDARD.encode(b"png-bytes"));

    assert!(
        html.contains(&format!(
            r#"<video controls preload="metadata" playsinline src="{expected_mp4}" aria-label="Demo"></video>"#
        )),
        "expected mp4 video element in slide deck"
    );
    assert!(
        html.contains(&format!(
            r#"<video controls preload="metadata" playsinline src="{expected_webm}"></video>"#
        )),
        "expected webm video element in slide deck"
    );
    assert!(
        html.contains(&format!(r#"<img src="{expected_png}" alt="Pic">"#)),
        "expected png image element in slide deck"
    );
}

#[test]
fn slide_build_embeds_local_audio_as_audio_data_urls_and_keeps_videos_and_images() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("voice.wav"), b"wav-bytes").unwrap();
    fs::write(root.join("TRACK.MP3"), b"mp3-bytes").unwrap();
    fs::write(root.join("talk.opus"), b"opus-bytes").unwrap();
    fs::write(root.join("clip.m4a"), b"m4a-bytes").unwrap();
    fs::write(root.join("demo.mp4"), b"mp4-bytes").unwrap();
    fs::write(root.join("pic.png"), b"png-bytes").unwrap();
    fs::write(
        root.join("talk.md"),
        "# Audio Slide\n\n![Voice](voice.wav)\n\n![](TRACK.MP3?v=1#t=2)\n\n![Talk](talk.opus#t=1)\n\n![](clip.m4a)\n\n![Demo](demo.mp4)\n\n![Pic](pic.png)\n",
    )
    .unwrap();

    success(run(root, &["slide", "build", "talk.md", "deck.html"]));
    let html = fs::read_to_string(root.join("deck.html")).unwrap();
    let expected_wav = format!("data:audio/wav;base64,{}", STANDARD.encode(b"wav-bytes"));
    let expected_mp3 = format!("data:audio/mpeg;base64,{}", STANDARD.encode(b"mp3-bytes"));
    let expected_opus = format!("data:audio/opus;base64,{}", STANDARD.encode(b"opus-bytes"));
    let expected_m4a = format!("data:audio/mp4;base64,{}", STANDARD.encode(b"m4a-bytes"));
    let expected_mp4 = format!("data:video/mp4;base64,{}", STANDARD.encode(b"mp4-bytes"));
    let expected_png = format!("data:image/png;base64,{}", STANDARD.encode(b"png-bytes"));

    assert!(
        html.contains(&format!(
            r#"<audio controls preload="metadata" src="{expected_wav}" aria-label="Voice"></audio>"#
        )),
        "expected wav audio element in slide deck"
    );
    assert!(
        html.contains(&format!(
            r#"<audio controls preload="metadata" src="{expected_mp3}"></audio>"#
        )),
        "expected mp3 audio element in slide deck"
    );
    assert!(
        html.contains(&format!(
            r#"<audio controls preload="metadata" src="{expected_opus}" aria-label="Talk"></audio>"#
        )),
        "expected opus audio element in slide deck"
    );
    assert!(
        html.contains(&format!(
            r#"<audio controls preload="metadata" src="{expected_m4a}"></audio>"#
        )),
        "expected m4a audio element in slide deck"
    );
    assert!(
        html.contains(&format!(
            r#"<video controls preload="metadata" playsinline src="{expected_mp4}" aria-label="Demo"></video>"#
        )),
        "expected mp4 video element in slide deck"
    );
    assert!(
        html.contains(&format!(r#"<img src="{expected_png}" alt="Pic">"#)),
        "expected png image element in slide deck"
    );
}
