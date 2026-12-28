//! Wave 1 end-to-end CLI & LSP audit regression tests:
//! `C1` (CLI), `R1`, `R3` (workspace `notist/` & nested path packages),
//! `R5` (all 4 replacement directions), `O2` (`html`), `O3`, `D5` (`--drafts`), `D9`.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};

fn write(root: &Path, rel: &str, body: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, body).unwrap();
}

fn notist_cmd(cwd: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_notist"))
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("notist binary runs")
}

// ---------------------------------------------------------------------------
// C1 (CLI): Generic `Data { x: x }` fails cleanly in `check` & `html` (zero panic)
// ---------------------------------------------------------------------------

#[test]
fn c1_cli_check_and_html_report_user_span_without_panicking() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "lib.not",
        "fn pack<T: Type>(x: T) -> Data { Data { x: x } }\nfn consume(d: Data) -> Inline { text(\"ok\") }\n",
    );
    write(
        root,
        "doc.md",
        "#import \"./lib.not\" as lib\n\n#lib.consume(lib.pack(text(\"test\")))\n",
    );

    let chk = notist_cmd(root, &["check", "doc.md"]);
    assert!(!chk.status.success(), "check must fail on non-POD Data");
    let chk_err = String::from_utf8_lossy(&chk.stderr);
    assert!(
        !chk_err.contains("panicked") && !chk_err.contains("notist:1:1"),
        "check must not panic or blame notist:1:1: {chk_err}"
    );

    let out = tempfile::tempdir().unwrap();
    let html_res = notist_cmd(
        root,
        &["html", "doc.md", "--out-dir", out.path().to_str().unwrap()],
    );
    assert!(!html_res.status.success(), "html must fail on non-POD Data");
    let html_err = String::from_utf8_lossy(&html_res.stderr);
    assert!(
        !html_err.contains("panicked") && !html_err.contains("notist:1:1"),
        "html must not panic or blame notist:1:1: {html_err}"
    );
}

// ---------------------------------------------------------------------------
// R1: Unique logical root across `check`, `html`, `build`, and standalone docs
// ---------------------------------------------------------------------------

#[test]
fn r1_package_logical_root_is_always_manifest_dir_regardless_of_site_content_dir() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "Notist.toml",
        "[package]\nname = \"r1-demo\"\n\n[site]\ncontent = \"docs\"\n",
    );
    write(root, "stamp.txt", "ROOT-STAMP");
    write(root, "docs/stamp.txt", "SUB-STAMP");
    write(root, "docs/index.md", "#text(read_text(p\"/stamp.txt\"))\n");

    // 1. `notist check`
    let chk = notist_cmd(root, &["check", "docs/index.md"]);
    assert!(
        chk.status.success(),
        "check failed: {}",
        String::from_utf8_lossy(&chk.stderr)
    );

    // 2. `notist html`
    let html_out = tempfile::tempdir().unwrap();
    let html_res = notist_cmd(
        root,
        &[
            "html",
            "docs/index.md",
            "--out-dir",
            html_out.path().to_str().unwrap(),
        ],
    );
    assert!(
        html_res.status.success(),
        "html failed: {}",
        String::from_utf8_lossy(&html_res.stderr)
    );
    let html_body = std::fs::read_to_string(html_out.path().join("index.html")).unwrap();
    assert!(
        html_body.contains("ROOT-STAMP") && !html_body.contains("SUB-STAMP"),
        "html must resolve p\"/stamp.txt\" from package root: {html_body}"
    );

    // 3. `notist build`
    let site_out = tempfile::tempdir().unwrap();
    let build_res = notist_cmd(
        root,
        &["ssg", "build", "--out-dir", site_out.path().to_str().unwrap()],
    );
    assert!(
        build_res.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&build_res.stderr)
    );
    let site_body = std::fs::read_to_string(site_out.path().join("index.html")).unwrap();
    assert!(
        site_body.contains("ROOT-STAMP") && !site_body.contains("SUB-STAMP"),
        "build must resolve p\"/stamp.txt\" from package root (not [site].content): {site_body}"
    );
}

#[test]
fn r1_standalone_logical_root_never_shifts_when_importing_parent_module() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "stamp.txt", "PARENT-WRONG");
    write(root, "helper.not", "fn tag() -> String { \"HELPER\" }\n");
    write(root, "sub/stamp.txt", "ENTRY-DIR-RIGHT");
    write(
        root,
        "sub/doc.md",
        "#import \"../helper.not\" as h\n\n#text(h.tag() + \":\" + read_text(p\"/stamp.txt\"))\n",
    );

    let html_out = tempfile::tempdir().unwrap();
    let res = notist_cmd(
        root,
        &[
            "html",
            "sub/doc.md",
            "--out-dir",
            html_out.path().to_str().unwrap(),
        ],
    );
    assert!(
        res.status.success(),
        "standalone html failed: {}",
        String::from_utf8_lossy(&res.stderr)
    );
    let body = std::fs::read_to_string(html_out.path().join("index.html")).unwrap();
    assert!(
        body.contains("HELPER:ENTRY-DIR-RIGHT"),
        "adding ../helper.not must not shift standalone logical root: {body}"
    );
}

// ---------------------------------------------------------------------------
// R3: Workspace `notist/helpers.not` & nested path packages never collide
// ---------------------------------------------------------------------------

#[test]
fn r3_workspace_notist_dir_and_nested_path_packages_work_without_collision() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "Notist.toml",
        r#"[package]
name = "r3-demo"

[site]
content = "content"

[dependencies]
foo = { path = "pkg" }
bar = { path = "pkg/nested" }
"#,
    );
    // Workspace directory literally named `notist/`!
    write(root, "notist/version.txt", "LOCAL-NOTIST-DIR");
    write(
        root,
        "notist/helpers.not",
        "fn stamp() -> String { read_text(p\"./version.txt\") }\n",
    );
    // Outer and nested path packages that previously collided on `path+pkg/nested/lib.not`!
    write(root, "pkg/Notist.toml", "[package]\nname = \"foo\"\n");
    write(root, "pkg/lib.not", "fn who() -> String { \"OUTER-FOO\" }\n");
    write(
        root,
        "pkg/nested/Notist.toml",
        "[package]\nname = \"bar\"\n",
    );
    write(
        root,
        "pkg/nested/lib.not",
        "fn who() -> String { \"INNER-BAR\" }\n",
    );
    write(
        root,
        "content/index.md",
        r#"#import "../notist/helpers.not" as nh
#import "foo" as foo
#import "bar" as bar

#text(nh.stamp() + "|" + foo.who() + "|" + bar.who())
"#,
    );

    let chk = notist_cmd(root, &["check", "content/index.md"]);
    assert!(
        chk.status.success(),
        "check failed: {}",
        String::from_utf8_lossy(&chk.stderr)
    );

    let html_out = tempfile::tempdir().unwrap();
    let html_res = notist_cmd(
        root,
        &[
            "html",
            "content/index.md",
            "--out-dir",
            html_out.path().to_str().unwrap(),
        ],
    );
    assert!(
        html_res.status.success(),
        "html failed: {}",
        String::from_utf8_lossy(&html_res.stderr)
    );
    let html_body = std::fs::read_to_string(html_out.path().join("index.html")).unwrap();
    assert!(
        html_body.contains("LOCAL-NOTIST-DIR|OUTER-FOO|INNER-BAR"),
        "html body: {html_body}"
    );

    let site_out = tempfile::tempdir().unwrap();
    let build_res = notist_cmd(
        root,
        &["ssg", "build", "--out-dir", site_out.path().to_str().unwrap()],
    );
    assert!(
        build_res.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&build_res.stderr)
    );
    let site_body = std::fs::read_to_string(site_out.path().join("index.html")).unwrap();
    assert!(
        site_body.contains("LOCAL-NOTIST-DIR|OUTER-FOO|INNER-BAR"),
        "site body: {site_body}"
    );
}

// ---------------------------------------------------------------------------
// R5: All 4 `[[extensions]]` replacement directions across check/html/build/lsp
// ---------------------------------------------------------------------------

fn lsp_send(stdin: &mut impl Write, value: &serde_json::Value) {
    let body = serde_json::to_string(value).unwrap();
    write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
    stdin.flush().unwrap();
}

fn lsp_recv(reader: &mut impl BufRead) -> serde_json::Value {
    let mut content_len = 0usize;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line == "\r\n" || line == "\n" {
            break;
        }
        if let Some(rest) = line.strip_prefix("Content-Length:") {
            content_len = rest.trim().parse().unwrap();
        }
    }
    let mut buf = vec![0u8; content_len];
    reader.read_exact(&mut buf).unwrap();
    serde_json::from_slice(&buf).unwrap()
}

#[test]
fn r5_all_four_extension_replacement_directions_work_across_check_html_build_and_lsp() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // Packages `pkg_a` and `pkg_b`
    write(root, "pkgs/a/Notist.toml", "[package]\nname = \"pkg_a\"\n");
    write(
        root,
        "pkgs/a/lib.not",
        r#"
fn from_pkg_to_local() -> Inline { text("ORIG_P2L") }
fn from_pkg_to_pkg() -> Inline { text("ORIG_P2P") }
fn target_l2p() -> Inline { text("REPLACED_L2P") }
"#,
    );
    write(root, "pkgs/b/Notist.toml", "[package]\nname = \"pkg_b\"\n");
    write(
        root,
        "pkgs/b/lib.not",
        "fn target_p2p() -> Inline { text(\"REPLACED_P2P\") }\n",
    );

    // Local modules `local_src.not` and `local_dst.not`
    write(
        root,
        "mods/local_src.not",
        r#"
fn from_local_to_local() -> Inline { text("ORIG_L2L") }
fn from_local_to_pkg() -> Inline { text("ORIG_L2P") }
"#,
    );
    write(
        root,
        "mods/local_dst.not",
        r#"
fn target_l2l() -> Inline { text("REPLACED_L2L") }
fn target_p2l() -> Inline { text("REPLACED_P2L") }
"#,
    );

    write(
        root,
        "Notist.toml",
        r#"[package]
name = "r5-demo"

[site]
content = "content"

[dependencies]
pkg_a = { path = "pkgs/a" }
pkg_b = { path = "pkgs/b" }

[[extensions]]
kind = "replace"
imports = { ls = "mods/local_src.not", ld = "mods/local_dst.not" }
from = "ls.from_local_to_local"
to = "ld.target_l2l"

[[extensions]]
kind = "replace"
imports = { ls = "mods/local_src.not", pa = "pkg_a" }
from = "ls.from_local_to_pkg"
to = "pa.target_l2p"

[[extensions]]
kind = "replace"
imports = { pa = "pkg_a", ld = "mods/local_dst.not" }
from = "pa.from_pkg_to_local"
to = "ld.target_p2l"

[[extensions]]
kind = "replace"
imports = { pa = "pkg_a", pb = "pkg_b" }
from = "pa.from_pkg_to_pkg"
to = "pb.target_p2p"
"#,
    );

    let doc_src = r#"#import "../mods/local_src.not" as ls
#import "pkg_a" as pa

#ls.from_local_to_local()|#ls.from_local_to_pkg()|#pa.from_pkg_to_local()|#pa.from_pkg_to_pkg()
"#;
    write(root, "content/index.md", doc_src);

    let expected = "REPLACED_L2L|REPLACED_L2P|REPLACED_P2L|REPLACED_P2P";

    // 1. `notist check`
    let chk = notist_cmd(root, &["check", "content/index.md"]);
    assert!(
        chk.status.success(),
        "check failed: {}",
        String::from_utf8_lossy(&chk.stderr)
    );

    // 2. `notist html`
    let html_out = tempfile::tempdir().unwrap();
    let html_res = notist_cmd(
        root,
        &[
            "html",
            "content/index.md",
            "--out-dir",
            html_out.path().to_str().unwrap(),
        ],
    );
    assert!(
        html_res.status.success(),
        "html failed: {}",
        String::from_utf8_lossy(&html_res.stderr)
    );
    let html_body = std::fs::read_to_string(html_out.path().join("index.html")).unwrap();
    assert!(html_body.contains(expected), "html body: {html_body}");

    // 3. `notist build`
    let site_out = tempfile::tempdir().unwrap();
    let build_res = notist_cmd(
        root,
        &["ssg", "build", "--out-dir", site_out.path().to_str().unwrap()],
    );
    assert!(
        build_res.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&build_res.stderr)
    );
    let site_body = std::fs::read_to_string(site_out.path().join("index.html")).unwrap();
    assert!(site_body.contains(expected), "site body: {site_body}");

    // 4. `notist lsp` (`notist/evaluateDocument` + `notist-html` wasm)
    let mut child = Command::new(env!("CARGO_BIN_EXE_notist"))
        .current_dir(root)
        .args(["lsp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    let root_uri = format!("file://{}", root.display());
    let doc_uri = format!("file://{}/content/index.md", root.display());
    lsp_send(
        &mut stdin,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "rootUri": root_uri, "capabilities": {} }
        }),
    );
    loop {
        let msg = lsp_recv(&mut stdout);
        if msg.get("id") == Some(&serde_json::json!(1)) {
            break;
        }
    }
    lsp_send(
        &mut stdin,
        &serde_json::json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }),
    );
    lsp_send(
        &mut stdin,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": doc_uri,
                    "languageId": "markdown",
                    "version": 1,
                    "text": doc_src
                }
            }
        }),
    );
    lsp_send(
        &mut stdin,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "notist/evaluateDocument",
            "params": { "uri": doc_uri }
        }),
    );
    let eval_resp = loop {
        let msg = lsp_recv(&mut stdout);
        if msg.get("id") == Some(&serde_json::json!(2)) {
            break msg;
        }
    };
    let ir_json = serde_json::to_string(&eval_resp["result"]["ir"]).unwrap();
    let opts_json = serde_json::json!({
        "preset": "preview",
        "docPath": "content/index.md",
        "manifest": eval_resp["result"]["manifest"],
    })
    .to_string();
    let rendered: serde_json::Value =
        serde_json::from_str(&notist_html::wasm::render_document_core(&ir_json, &opts_json).unwrap())
            .unwrap();
    let lsp_html = rendered["html"].as_str().unwrap_or("");
    assert!(
        lsp_html.contains(expected),
        "LSP evaluateDocument + notist-html wasm must apply all 4 replacement directions, got: {eval_resp} -> {lsp_html}"
    );
    let _ = child.kill();
    let _ = child.wait();
}

// ---------------------------------------------------------------------------
// O2 (`html`) & O3: Tag collision, missing Path error, stale pruning, overlap
// ---------------------------------------------------------------------------

#[test]
fn o2_html_rejects_custom_element_tag_collision() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "ui/lib.not", "fn Chart() -> Block;\nfn chart() -> Block;\n");
    write(root, "ui/Chart.js", "export default class A extends HTMLElement {}");
    write(root, "ui/chart.js", "export default class B extends HTMLElement {}");
    write(
        root,
        "doc.md",
        "#import \"./ui/lib.not\" as ui\n\n#ui.Chart()\n\n#ui.chart()\n",
    );

    let out = tempfile::tempdir().unwrap();
    let res = notist_cmd(
        root,
        &["html", "doc.md", "--out-dir", out.path().to_str().unwrap()],
    );
    assert!(!res.status.success(), "html must reject Chart vs chart collision");
    let err = String::from_utf8_lossy(&res.stderr);
    assert!(err.contains("collision"), "stderr: {err}");
}

#[test]
fn o3_html_fails_on_missing_path_asset_prunes_stale_owned_files_and_rejects_overlap() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "img_a.png", "PNG_A");
    write(root, "img_b.png", "PNG_B");

    // 1. Missing `Path` image fails with source-located error (never silently emits `<p></p>`)
    write(root, "missing.md", "#image(p\"./does-not-exist.png\", \"alt\")\n");
    let out_missing = tempfile::tempdir().unwrap();
    let res_missing = notist_cmd(
        root,
        &[
            "html",
            "missing.md",
            "--out-dir",
            out_missing.path().to_str().unwrap(),
        ],
    );
    assert!(
        !res_missing.status.success(),
        "notist html must fail on missing Path image"
    );
    let stderr = String::from_utf8_lossy(&res_missing.stderr);
    assert!(
        stderr.contains("does-not-exist.png") && stderr.contains("missing.md"),
        "expected source-located diagnostic, got: {stderr}"
    );
    assert!(!out_missing.path().join("index.html").exists());

    // 2. Stale tool-owned asset pruning while preserving unrelated user files!
    let out = tempfile::tempdir().unwrap();
    write(out.path(), "user-notes.txt", "KEEP-ME");
    write(root, "doc.md", "#image(p\"./img_a.png\", \"A\")\n");
    let run1 = notist_cmd(
        root,
        &["html", "doc.md", "--out-dir", out.path().to_str().unwrap()],
    );
    assert!(run1.status.success(), "{}", String::from_utf8_lossy(&run1.stderr));
    assert!(out.path().join("img_a.png").is_file());
    assert!(out.path().join("user-notes.txt").is_file());

    // Switch doc to reference `img_b.png` instead of `img_a.png`:
    write(root, "doc.md", "#image(p\"./img_b.png\", \"B\")\n");
    let run2 = notist_cmd(
        root,
        &["html", "doc.md", "--out-dir", out.path().to_str().unwrap()],
    );
    assert!(run2.status.success(), "{}", String::from_utf8_lossy(&run2.stderr));
    assert!(out.path().join("img_b.png").is_file());
    assert!(
        !out.path().join("img_a.png").exists(),
        "stale tool-owned img_a.png must be pruned"
    );
    assert_eq!(
        std::fs::read_to_string(out.path().join("user-notes.txt")).unwrap(),
        "KEEP-ME",
        "unrelated user file must be preserved"
    );

    // 3. Input/output overlap detection (`out-dir` == source dir containing `img_b.png`!)
    let overlap = notist_cmd(root, &["html", "doc.md", "--out-dir", "."]);
    assert!(
        !overlap.status.success(),
        "notist html must reject output overlapping input files"
    );
    let overlap_err = String::from_utf8_lossy(&overlap.stderr);
    assert!(
        overlap_err.contains("overlap"),
        "expected overlap error, got: {overlap_err}"
    );
}

// ---------------------------------------------------------------------------
// D5 (CLI): `notist build` skips `Page.draft = true` by default & includes with `--drafts`
// ---------------------------------------------------------------------------

#[test]
fn d5_cli_build_skips_drafts_by_default_and_includes_with_drafts_flag() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "Notist.toml",
        "[package]\nname = \"draft-demo\"\n\n[site]\ncontent = \"content\"\n",
    );
    write(
        root,
        "content/index.md",
        "#import \"notist/ssg\": Page\n@!Page { title: \"Home\" }\n# Home\n",
    );
    write(
        root,
        "content/wip.md",
        "#import \"notist/ssg\": Page\n@!Page { title: \"WIP\", draft: true }\n# Secret WIP\n",
    );

    let out_default = tempfile::tempdir().unwrap();
    let res1 = notist_cmd(
        root,
        &["ssg", "build", "--out-dir", out_default.path().to_str().unwrap()],
    );
    assert!(res1.status.success(), "{}", String::from_utf8_lossy(&res1.stderr));
    assert!(out_default.path().join("index.html").is_file());
    assert!(
        !out_default.path().join("wip.html").exists(),
        "draft page must be excluded from default `notist build`"
    );

    let out_drafts = tempfile::tempdir().unwrap();
    let res2 = notist_cmd(
        root,
        &[
            "ssg",
            "build",
            "--drafts",
            "--out-dir",
            out_drafts.path().to_str().unwrap(),
        ],
    );
    assert!(res2.status.success(), "{}", String::from_utf8_lossy(&res2.stderr));
    assert!(
        out_drafts.path().join("wip.html").is_file(),
        "draft page must be included when `--drafts` is passed"
    );
}

// ---------------------------------------------------------------------------
// D9: Explicit `[[component]] path = ".dist/chart.js"` emitted & verified
// ---------------------------------------------------------------------------

#[test]
fn d9_explicit_dot_directory_component_entry_is_emitted_in_build_and_html() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "Notist.toml",
        r#"[package]
name = "d9-app"

[site]
content = "content"

[dependencies]
charts = { path = "pkg/charts" }
"#,
    );
    write(
        root,
        "pkg/charts/Notist.toml",
        r#"[package]
name = "charts"

[[component]]
name = "chart"
path = ".dist/chart.js"
"#,
    );
    write(root, "pkg/charts/lib.not", "fn chart(title: String) -> Block;\n");
    write(
        root,
        "pkg/charts/.dist/chart.js",
        "import './helper.js'; export default class ChartEl extends HTMLElement {}\n",
    );
    write(root, "pkg/charts/.dist/helper.js", "export const ok = true;\n");
    write(
        root,
        "content/index.md",
        "#import \"charts\" as c\n\n#c.chart(\"Revenue\")\n",
    );

    // 1. `notist build`
    let site_out = tempfile::tempdir().unwrap();
    let b = notist_cmd(
        root,
        &["ssg", "build", "--out-dir", site_out.path().to_str().unwrap()],
    );
    assert!(b.status.success(), "build failed: {}", String::from_utf8_lossy(&b.stderr));
    let comp_js = std::fs::read_to_string(site_out.path().join("_notist/components.js")).unwrap();
    assert!(
        comp_js.contains(".dist/chart.js"),
        "expected .dist/chart.js import in components.js: {comp_js}"
    );
    // Extract the relative import specifier and assert the file actually exists on disk!
    let import_spec = comp_js
        .split("from \"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    let emitted = site_out
        .path()
        .join("_notist")
        .join(import_spec.trim_start_matches("./"));
    assert!(
        emitted.is_file(),
        "generated JS import target `{}` must exist on disk",
        emitted.display()
    );
    assert!(emitted.parent().unwrap().join("helper.js").is_file());

    // 2. `notist html`
    let html_out = tempfile::tempdir().unwrap();
    let h = notist_cmd(
        root,
        &[
            "html",
            "content/index.md",
            "--out-dir",
            html_out.path().to_str().unwrap(),
        ],
    );
    assert!(h.status.success(), "html failed: {}", String::from_utf8_lossy(&h.stderr));
    let page_js = std::fs::read_to_string(html_out.path().join("_notist/page.js")).unwrap();
    assert!(
        page_js.contains(".dist/chart.js"),
        "expected .dist/chart.js import in page.js: {page_js}"
    );
    let html_spec = page_js
        .split("from \"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    let html_emitted = html_out
        .path()
        .join("_notist")
        .join(html_spec.trim_start_matches("./"));
    assert!(
        html_emitted.is_file(),
        "html JS import target `{}` must exist on disk",
        html_emitted.display()
    );
}
