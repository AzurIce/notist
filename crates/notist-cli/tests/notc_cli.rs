use std::fs;
use std::path::Path;
use std::process::Command;

fn notist_bin() -> &'static str {
    env!("CARGO_BIN_EXE_notist")
}

fn write(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

#[test]
fn cli_check_cst_core_json_query_and_html_run_end_to_end_on_notc() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();

    write(root, "Notist.toml", "[package]\nname = \"cli-demo\"\n");

    write(
        root,
        "lib/ui.not",
        r#"
fn badge(label: String) -> Inline {
    strong(text(label))
}

fn item_title(source: Path) -> Block {
    let data = read_json(source);
    let name = data.get("name").as_string("unknown");
    heading(1, text(name))
}

fn main() -> Int {
    40 + 2
}
"#,
    );
    write(root, "data/item.json", r#"{"name": "Potion"}"#);
    write(root, "docs/pic.svg", "<svg/>");
    write(
        root,
        "docs/page.md",
        r#"@!{ title: "CLI Demo" }
#import "../lib/ui.not" as ui

#ui.item_title(p"../data/item.json")

@{ id: "intro", tags: "alpha, beta" }
Hello #ui.badge("Notist") ![logo](./pic.svg)

```rust,ignore
fn main() {}
```
"#,
    );
    write(
        root,
        "docs/readme.md",
        r#"#import "../lib/ui.not" as ui

# Markdown #ui.badge("OK")

```rust,no_run
let x = 1;
```
"#,
    );

    // 1. `notist check` on .not, .md, and .notc
    for rel in ["docs/page.md", "docs/readme.md", "lib/ui.not"] {
        let out = Command::new(notist_bin())
            .args(["check", root.join(rel).to_str().unwrap()])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "check {rel} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // 2. `notist cst` prints parsed notc Module AST
    let cst = Command::new(notist_bin())
        .args(["cst", root.join("docs/page.md").to_str().unwrap()])
        .output()
        .unwrap();
    assert!(cst.status.success());
    let cst_out = String::from_utf8(cst.stdout).unwrap();
    assert!(cst_out.contains("Module"), "cst: {cst_out}");

    // 3. `notist core --eval` evaluates document (with read_json) and .notc `main`
    let core_doc = Command::new(notist_bin())
        .args(["--eval", "core", root.join("docs/page.md").to_str().unwrap()])
        .output()
        .unwrap();
    assert!(core_doc.status.success());
    let core_doc_out = String::from_utf8(core_doc.stdout).unwrap();
    assert!(core_doc_out.contains("Potion"), "core doc: {core_doc_out}");

    let core_mod = Command::new(notist_bin())
        .args(["--eval", "core", root.join("lib/ui.not").to_str().unwrap()])
        .output()
        .unwrap();
    assert!(core_mod.status.success());
    let core_mod_out = String::from_utf8(core_mod.stdout).unwrap();
    assert!(core_mod_out.contains("Int(\n    42"), "core mod: {core_mod_out}");

    // 4. `notist json` outputs valid JSON with diagnostics, symbols, and evaluated core tree
    let json_cmd = Command::new(notist_bin())
        .args(["json", root.join("docs/page.md").to_str().unwrap()])
        .output()
        .unwrap();
    assert!(json_cmd.status.success());
    let json_val: serde_json::Value = serde_json::from_slice(&json_cmd.stdout).unwrap();
    assert_eq!(json_val["diagnostics"].as_array().unwrap().len(), 0);
    assert_eq!(json_val["core"]["ctor"], "document");

    // 5. `notist query` selects nodes by id, tag, and ctor
    let query_id = Command::new(notist_bin())
        .args(["query", root.join("docs/page.md").to_str().unwrap(), "id:intro"])
        .output()
        .unwrap();
    assert!(query_id.status.success());
    let matches: serde_json::Value = serde_json::from_slice(&query_id.stdout).unwrap();
    assert_eq!(matches.as_array().unwrap().len(), 1);
    assert_eq!(matches[0]["ctor"], "paragraph");

    let query_ctor = Command::new(notist_bin())
        .args(["query", root.join("docs/readme.md").to_str().unwrap(), "ctor:strong"])
        .output()
        .unwrap();
    assert!(query_ctor.status.success());
    let md_matches: serde_json::Value = serde_json::from_slice(&query_ctor.stdout).unwrap();
    assert_eq!(md_matches.as_array().unwrap().len(), 1);

    // 6. `notist html` evaluates read_json, highlights `rust,ignore`, and copies local images
    let html_out_dir = root.join("out-html");
    let html_cmd = Command::new(notist_bin())
        .args([
            "html",
            root.join("docs/page.md").to_str().unwrap(),
            "--out-dir",
            html_out_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        html_cmd.status.success(),
        "html failed: {}",
        String::from_utf8_lossy(&html_cmd.stderr)
    );
    let html_text = fs::read_to_string(html_out_dir.join("index.html")).unwrap();
    assert!(html_text.contains("<section id=\"potion\"><h1>Potion</h1>"), "html: {html_text}");
    assert!(html_text.contains("<strong>Notist</strong>"), "html: {html_text}");
    assert!(
        html_text.contains("<code class=\"language-rust\"><span class=\"z-source z-rust\">"),
        "html: {html_text}"
    );
    assert!(html_out_dir.join("pic.svg").is_file(), "local image should be published");
}

#[test]
#[cfg(unix)]
fn serve_rebuilds_live_on_external_notc_and_hidden_data_file_changes() {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    struct ChildGuard(std::process::Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn http_get(address: &str, path: &str) -> Option<String> {
        let mut stream = TcpStream::connect(address).ok()?;
        stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
        )
        .ok()?;
        let mut out = String::new();
        stream.read_to_string(&mut out).ok()?;
        Some(out)
    }

    fn wait_for_body(address: &str, path: &str, needle: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(6);
        let mut last = String::new();
        while Instant::now() < deadline {
            if let Some(resp) = http_get(address, path) {
                if resp.contains(needle) {
                    return resp;
                }
                last = resp;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("preview at {path} did not contain `{needle}` in time; last:\n{last}");
    }

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "Notist.toml", "[package]\nname = \"live-demo\"\n[site]\n");
    write(
        root,
        "modules/ui.not",
        r#"
fn banner(txt_path: Path, json_path: Path) -> Block {
    let raw = read_text(txt_path);
    let data = read_json(json_path);
    let tag = data.get("tag").as_string("none");
    para(text("V1:" + raw + ":" + tag))
}
"#,
    );
    write(root, "content/.data/value.txt", "alpha");
    write(root, "content/.data/value.json", r#"{"tag":"j1"}"#);
    write(
        root,
        "content/index.md",
        r#"# Live Demo

Intro text.

#import "../modules/ui.not" as ui

#ui.banner(p"./.data/value.txt", p"./.data/value.json")
"#,
    );

    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let address = format!("127.0.0.1:{port}");
    let child = Command::new(notist_bin())
        .current_dir(root)
        .args(["ssg", "serve", "--address", &address, "--no-clear-screen"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _guard = ChildGuard(child);

    // 1. Initial build serves content from external `.notc` + hidden `.data/*` files.
    wait_for_body(&address, "/", "V1:alpha:j1");

    // 2. Editing external `.notc` module triggers hot rebuild.
    write(
        root,
        "modules/ui.not",
        r#"
fn banner(txt_path: Path, json_path: Path) -> Block {
    let raw = read_text(txt_path);
    let data = read_json(json_path);
    let tag = data.get("tag").as_string("none");
    para(text("V2:" + raw + ":" + tag))
}
"#,
    );
    wait_for_body(&address, "/", "V2:alpha:j1");

    // 3. Editing hidden `.data/value.txt` (`read_text`) and `.data/value.json` (`read_json`) triggers hot rebuild.
    write(root, "content/.data/value.txt", "beta");
    write(root, "content/.data/value.json", r#"{"tag":"j2"}"#);
    wait_for_body(&address, "/", "V2:beta:j2");
}

#[test]
fn build_dry_run_validates_site_without_writing_output() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "Notist.toml",
        "[package]\nname = \"dryrun\"\n[site]\ncontent = \"content\"\noutput = \"public\"\n",
    );
    write(root, "content/index.md", "# Home\n\n[Missing](./nope.md)\n");

    let ok = Command::new(notist_bin())
        .current_dir(root)
        .args(["ssg", "build", "--dry-run"])
        .output()
        .unwrap();
    assert!(
        ok.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert!(String::from_utf8_lossy(&ok.stdout).contains("checked 1 pages (dryrun)"));
    assert!(String::from_utf8_lossy(&ok.stderr).contains("missing local reference"));
    assert!(
        !root.join("public").exists(),
        "dry-run build must not write site output"
    );

    // Missing embedded image is a site-level error caught by `notist ssg build --dry-run`.
    write(root, "content/index.md", "# Home\n\n![Missing](./gone.png)\n");
    let bad = Command::new(notist_bin())
        .current_dir(root)
        .args(["ssg", "build", "--dry-run"])
        .output()
        .unwrap();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("gone.png"));
    assert!(!root.join("public").exists());
}

#[test]
fn check_uses_lsp_pipeline_with_typst_severities_and_no_ssg_dependency() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // Works without any `Notist.toml`: broken links warn (exit 0), missing images error (exit 1).
    write(root, "target.md", "# Guide\n\n## Intro\n\nBody.\n");
    write(
        root,
        "index.md",
        "# Home\n\nSee [ok](./target.md#intro), [bad anchor](./target.md#nope), and [broken](./missing.md).\n",
    );

    let warn_only = Command::new(notist_bin())
        .current_dir(root)
        .args(["check"])
        .output()
        .unwrap();
    let warn_stderr = String::from_utf8_lossy(&warn_only.stderr);
    assert!(
        warn_only.status.success(),
        "warnings alone must exit 0, stderr: {warn_stderr}"
    );
    assert!(warn_stderr.contains("warning[link]"), "stderr: {warn_stderr}");
    assert!(warn_stderr.contains("missing anchor `nope`"), "stderr: {warn_stderr}");
    assert!(warn_stderr.contains("broken link `./missing.md`"), "stderr: {warn_stderr}");

    // Existing local image passes; missing local image fails with error[image].
    write(root, "assets/logo.png", "png");
    write(
        root,
        "index.md",
        "# Home\n\n![ok](./assets/logo.png)\n\n![gone](./assets/missing.png)\n",
    );
    let img_err = Command::new(notist_bin())
        .current_dir(root)
        .args(["check", "index.md"])
        .output()
        .unwrap();
    let img_stderr = String::from_utf8_lossy(&img_err.stderr);
    assert!(!img_err.status.success(), "missing image must fail check");
    assert!(img_stderr.contains("error[image]"), "stderr: {img_stderr}");
    assert!(img_stderr.contains("assets/missing.png"), "stderr: {img_stderr}");
    assert!(!img_stderr.contains("assets/logo.png"), "stderr: {img_stderr}");
    assert!(img_stderr.contains("check: 1 error"), "stderr: {img_stderr}");

    // Cross-module specialization `compile_error` is reported on the `.not` module and fails check.
    write(
        root,
        "lib.not",
        r#"fn only_inline<C: Type>() -> Inline {
    match C {
        Inline => text("ok"),
        _ => compile_error("only Inline supported"),
    }
}
"#,
    );
    write(
        root,
        "index.md",
        "#import \"./lib.not\" as lib\n\n#lib.only_inline<Int>()\n",
    );
    let spec_err = Command::new(notist_bin())
        .current_dir(root)
        .args(["check", "index.md"])
        .output()
        .unwrap();
    let spec_stderr = String::from_utf8_lossy(&spec_err.stderr);
    assert!(!spec_err.status.success());
    assert!(
        spec_stderr.contains("only Inline supported"),
        "stderr: {spec_stderr}"
    );
}

#[test]
fn query_json_serializes_path_values_as_normalized_strings() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    write(root, "Notist.toml", "[package]\nname = \"query-demo\"\n");

    write(
        root,
        "components/assembly.not",
        r#"
struct AssetMeta {
    source: Path,
}

fn view(source: Path, meta: AssetMeta) -> Block;
"#,
    );
    write(root, "docs/item-assembly.json.gz", "gz");
    write(
        root,
        "docs/render-inventory.md",
        r#"@!{ bundle: p"./item-assembly.json.gz" }
#import "../components/assembly.not" as assembly

@{ id: "viewer", src: p"./item-assembly.json.gz" }
#assembly.view(p"./item-assembly.json.gz", assembly.AssetMeta { source: p"/docs/item-assembly.json.gz" })
"#,
    );

    let out = Command::new(notist_bin())
        .current_dir(root)
        .args(["query", "docs/render-inventory.md", "ctor:view"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let parsed: serde_json::Value = serde_json::from_str(&stdout).expect("valid json");
    let arr = parsed.as_array().expect("array");
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["attrs"]["src"], "docs/item-assembly.json.gz");
    assert_eq!(arr[0]["props"]["source"], "docs/item-assembly.json.gz");
    assert_eq!(
        arr[0]["props"]["meta"]["fields"]["source"],
        "docs/item-assembly.json.gz"
    );
    assert!(!stdout.contains("$path"), "unexpected $path wrapper: {stdout}");
}
