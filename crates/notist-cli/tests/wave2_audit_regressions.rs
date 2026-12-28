#![cfg(all(not(target_arch = "wasm32"), feature = "lsp"))]

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;
use tempfile::TempDir;

struct Lsp {
    child: Child,
    stdin: ChildStdin,
    messages: Receiver<Value>,
}

impl Lsp {
    fn new_with_env(cwd: &Path, envs: &[(&str, &Path)]) -> Self {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_notist"));
        cmd.arg("lsp")
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        for (k, v) in envs {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().expect("spawn notist lsp");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            while let Some(msg) = read_message(&mut reader) {
                if tx.send(msg).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            messages: rx,
        }
    }

    fn initialized_with_env(cwd: &Path, envs: &[(&str, &Path)]) -> Self {
        let mut server = Self::new_with_env(cwd, envs);
        let root_uri = url::Url::from_directory_path(cwd).unwrap().to_string();
        let init = server.request(
            1,
            "initialize",
            json!({"rootUri": root_uri, "capabilities": {}}),
        );
        assert_eq!(
            init["result"]["capabilities"]["experimental"]["notist"]["readPackageAsset"],
            json!(true)
        );
        assert_eq!(
            init["result"]["capabilities"]["experimental"]["notist"]["readVirtualDocument"],
            json!(true)
        );
        server.send(json!({"jsonrpc":"2.0","method":"initialized","params":{}}));
        server
    }

    fn initialized(cwd: &Path) -> Self {
        Self::initialized_with_env(cwd, &[])
    }

    fn send(&mut self, msg: Value) {
        let body = msg.to_string();
        write!(
            self.stdin,
            "Content-Length: {}\r\n\r\n{}",
            body.len(),
            body
        )
        .unwrap();
        self.stdin.flush().unwrap();
    }

    fn until(&mut self, mut pred: impl FnMut(&Value) -> bool) -> Value {
        loop {
            let msg = self
                .messages
                .recv_timeout(Duration::from_secs(15))
                .expect("LSP response timeout");
            if msg["method"] == "window/workDoneProgress/create" && !msg["id"].is_null() {
                self.send(json!({
                    "jsonrpc": "2.0",
                    "id": msg["id"],
                    "result": null
                }));
            }
            if pred(&msg) {
                return msg;
            }
        }
    }

    fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}));
        self.until(|msg| msg["id"] == id)
    }

    fn diagnostics(&mut self, uri: &str, version: i32) -> Value {
        self.until(|msg| {
            msg["method"] == "textDocument/publishDiagnostics"
                && msg["params"]["uri"] == uri
                && msg["params"]["version"] == version
        })
    }

    fn open(&mut self, uri: &str, version: i32, text: &str) -> Value {
        self.send(json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": uri,
                    "languageId": if uri.ends_with(".not") { "notc" } else { "notist" },
                    "version": version,
                    "text": text
                }
            }
        }));
        self.diagnostics(uri, version)
    }

    fn change(&mut self, uri: &str, version: i32, text: &str) -> Value {
        self.send(json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": { "uri": uri, "version": version },
                "contentChanges": [{ "text": text }]
            }
        }));
        self.diagnostics(uri, version)
    }

    fn close(&mut self, uri: &str) {
        self.send(json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didClose",
            "params": { "textDocument": { "uri": uri } }
        }));
    }

    fn shutdown(&mut self) {
        let _ = self.request(99999, "shutdown", json!(null));
        self.send(json!({"jsonrpc":"2.0","method":"exit","params":null}));
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Lsp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn render_eval_doc(resp: &Value, doc_path: &str, asset_base_url: Option<&str>) -> String {
    let ir_json = serde_json::to_string(&resp["result"]["ir"]).expect("serialize ir");
    let mut opts = json!({
        "preset": "preview",
        "docPath": doc_path,
        "manifest": resp["result"]["manifest"],
    });
    if let Some(base) = asset_base_url {
        opts["assetBaseUrl"] = json!(base);
    }
    let out = notist_html::wasm::render_document_core(&ir_json, &opts.to_string())
        .expect("render_document_core");
    let val: Value = serde_json::from_str(&out).expect("parse render output");
    val["html"].as_str().unwrap().to_string()
}

fn read_message(reader: &mut BufReader<std::process::ChildStdout>) -> Option<Value> {
    let mut content_length = None;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).ok()?;
        if n == 0 {
            return None;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some(rest) = trimmed.strip_prefix("Content-Length:") {
            content_length = rest.trim().parse::<usize>().ok();
        }
    }
    let len = content_length?;
    let mut buf = vec![0u8; len];
    std::io::Read::read_exact(reader, &mut buf).ok()?;
    serde_json::from_slice(&buf).ok()
}

fn file_uri(path: &Path) -> String {
    url::Url::from_file_path(path).unwrap().to_string()
}

fn write_file(path: &Path, content: impl AsRef<[u8]>) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
}

fn decode_base64(input: &str) -> Vec<u8> {
    fn val(b: u8) -> u8 {
        match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("invalid base64 byte {b}"),
        }
    }
    let bytes: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    assert_eq!(bytes.len() % 4, 0);
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks_exact(4) {
        let a = val(chunk[0]);
        let b = val(chunk[1]);
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2]);
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3]);
                out.push((c << 6) | d);
            }
        }
    }
    out
}

fn run_git(cwd: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Notist Test")
        .env("GIT_AUTHOR_EMAIL", "test@notist.invalid")
        .env("GIT_COMMITTER_NAME", "Notist Test")
        .env("GIT_COMMITTER_EMAIL", "test@notist.invalid")
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed:\nstdout: {}\nstderr: {}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn create_local_git_pkg(repo_dir: &Path, pkg_name: &str, files: &[(&str, &[u8])]) -> String {
    std::fs::create_dir_all(repo_dir).unwrap();
    run_git(repo_dir, &["init", "-b", "main"]);
    for (rel, bytes) in files {
        write_file(&repo_dir.join(rel), bytes);
    }
    run_git(repo_dir, &["add", "."]);
    run_git(repo_dir, &["commit", "-m", &format!("init {pkg_name}")]);
    let out = Command::new("git")
        .current_dir(repo_dir)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn fetch_workspace(ws_root: &Path, xdg_cache: &Path) {
    let out = Command::new(env!("CARGO_BIN_EXE_notist"))
        .arg("fetch")
        .current_dir(ws_root)
        .env("XDG_CACHE_HOME", xdg_cache)
        .output()
        .expect("run notist fetch");
    assert!(
        out.status.success(),
        "notist fetch failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

// ============================================================================
// L1: Multi-member workspace LSP isolation (A -> B -> A) + CLI `check <dir>`
// ============================================================================

#[test]
fn l1_multi_member_workspace_lsp_and_cli_check_isolation() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    write_file(
        &root.join("Notist.toml"),
        r#"[workspace]
members = ["a", "b", "liba", "libb"]
"#,
    );
    write_file(
        &root.join("liba/Notist.toml"),
        "[package]\nname = \"liba\"\n",
    );
    write_file(
        &root.join("liba/lib.not"),
        r#"fn label() -> Inline { text("I'm a") }"#,
    );
    write_file(
        &root.join("libb/Notist.toml"),
        "[package]\nname = \"libb\"\n",
    );
    write_file(
        &root.join("libb/lib.not"),
        r#"fn label() -> Inline { text("I'm b") }"#,
    );

    write_file(
        &root.join("a/Notist.toml"),
        "[package]\nname = \"member-a\"\n\n[dependencies]\nui = { path = \"../liba\" }\n",
    );
    let a_md = "#import \"ui\" as ui\n\n#ui.label()\n";
    let a_path = root.join("a/doc.md");
    write_file(&a_path, a_md);

    write_file(
        &root.join("b/Notist.toml"),
        "[package]\nname = \"member-b\"\n\n[dependencies]\nui = { path = \"../libb\" }\n",
    );
    let b_md = "#import \"ui\" as ui\n\n#ui.label()\n";
    let b_path = root.join("b/doc.md");
    write_file(&b_path, b_md);

    // 1. CLI `notist check .` on the virtual workspace root must group by owning manifest.
    let check_out = Command::new(env!("CARGO_BIN_EXE_notist"))
        .args(["check", "--offline", "."])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        check_out.status.success(),
        "CLI check on multi-member workspace failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&check_out.stdout),
        String::from_utf8_lossy(&check_out.stderr)
    );

    // 2. LSP interleaved A -> B -> A must render "I'm a" -> "I'm b" -> "I'm a".
    let mut lsp = Lsp::initialized(root);
    let a_uri = file_uri(&a_path);
    let b_uri = file_uri(&b_path);

    let diag_a = lsp.open(&a_uri, 1, a_md);
    assert_eq!(diag_a["params"]["diagnostics"], json!([]));

    let r1 = lsp.request(10, "notist/evaluateDocument", json!({ "uri": a_uri }));
    let h1 = render_eval_doc(&r1, "ws_a/a.md", None);
    assert!(
        h1.contains("I&#39;m a") || h1.contains("I'm a"),
        "expected A render to contain I'm a, got: {h1}"
    );

    let diag_b = lsp.open(&b_uri, 1, b_md);
    assert_eq!(diag_b["params"]["diagnostics"], json!([]));

    let r2 = lsp.request(11, "notist/evaluateDocument", json!({ "uri": b_uri }));
    let h2 = render_eval_doc(&r2, "ws_b/b.md", None);
    assert!(
        h2.contains("I&#39;m b") || h2.contains("I'm b"),
        "expected B render to contain I'm b, got: {h2}"
    );

    let r3 = lsp.request(12, "notist/evaluateDocument", json!({ "uri": a_uri }));
    let h3 = render_eval_doc(&r3, "ws_a/a.md", None);
    assert!(
        h3.contains("I&#39;m a") || h3.contains("I'm a"),
        "expected second A render to still contain I'm a, got: {h3}"
    );

    lsp.shutdown();
}

#[test]
fn l1_cli_check_embedded_path_package_no_false_root_warning() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    write_file(
        &root.join("Notist.toml"),
        "[package]\nname = \"app\"\n\n[dependencies]\npkg = { path = \"./pkg\" }\n",
    );
    write_file(
        &root.join("pkg/Notist.toml"),
        "[package]\nname = \"pkg\"\n",
    );
    write_file(&root.join("pkg/greet.txt"), "hello-embedded");
    write_file(
        &root.join("pkg/lib.not"),
        r#"fn greet() -> Inline { text(read_text(p"/greet.txt")) }"#,
    );
    write_file(
        &root.join("index.md"),
        "#import \"pkg\" as pkg\n\n#pkg.greet()\n",
    );

    let out = Command::new(env!("CARGO_BIN_EXE_notist"))
        .args(["check", "--offline", "."])
        .current_dir(root)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "check failed unexpectedly:\n{stderr}"
    );
    assert!(
        !stderr.contains("greet.txt"),
        "embedded path package should not produce false /greet.txt warning:\n{stderr}"
    );
}

// ============================================================================
// L2: 3-layer source precedence (overlay survives didOpen; didClose restores)
//     + read-only notist-git:// and notist-builtin:// virtual URIs
// ============================================================================

#[test]
fn l2_path_dep_overlay_survives_unrelated_open_and_did_close_restores_disk() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    write_file(
        &root.join("Notist.toml"),
        "[package]\nname = \"app\"\n\n[dependencies]\npkg = { path = \"./pkg\" }\n",
    );
    write_file(&root.join("pkg/Notist.toml"), "[package]\nname = \"pkg\"\n");
    let pkg_lib_path = root.join("pkg/lib.not");
    let disk_lib = r#"fn banner() -> Inline { text("DISK_VALUE") }"#;
    write_file(&pkg_lib_path, disk_lib);

    let index_path = root.join("index.md");
    let index_md = "#import \"pkg\" as pkg\n\n#pkg.banner()\n";
    write_file(&index_path, index_md);

    let other_path = root.join("other.md");
    let other_md = "# Unrelated\n\nPlain text.\n";
    write_file(&other_path, other_md);

    let mut lsp = Lsp::initialized(root);
    let index_uri = file_uri(&index_path);
    let pkg_uri = file_uri(&pkg_lib_path);
    let other_uri = file_uri(&other_path);

    lsp.open(&index_uri, 1, index_md);
    let r_disk = lsp.request(10, "notist/evaluateDocument", json!({ "uri": index_uri }));
    assert!(render_eval_doc(&r_disk, "index.md", None).contains("DISK_VALUE"));

    // Open & edit `pkg/lib.not` in memory WITHOUT saving to disk.
    lsp.open(&pkg_uri, 1, disk_lib);
    lsp.change(
        &pkg_uri,
        2,
        r#"fn banner() -> Inline { text("OVERLAY_VALUE") }"#,
    );

    let r_overlay1 = lsp.request(11, "notist/evaluateDocument", json!({ "uri": index_uri }));
    let h_overlay1 = render_eval_doc(&r_overlay1, "index.md", None);
    assert!(
        h_overlay1.contains("OVERLAY_VALUE"),
        "overlay should take effect immediately: {h_overlay1}"
    );

    // Open an unrelated document; must NOT clobber the active overlay!
    lsp.open(&other_uri, 1, other_md);
    let r_overlay2 = lsp.request(12, "notist/evaluateDocument", json!({ "uri": index_uri }));
    let h_overlay2 = render_eval_doc(&r_overlay2, "index.md", None);
    assert!(
        h_overlay2.contains("OVERLAY_VALUE"),
        "overlay must survive unrelated didOpen: {h_overlay2}"
    );

    // Close `pkg/lib.not`; must restore Layer 1 disk snapshot!
    lsp.close(&pkg_uri);
    let r_restored = lsp.request(13, "notist/evaluateDocument", json!({ "uri": index_uri }));
    let h_restored = render_eval_doc(&r_restored, "index.md", None);
    assert!(
        h_restored.contains("DISK_VALUE"),
        "didClose must restore disk snapshot: {h_restored}"
    );

    lsp.shutdown();
}

#[test]
fn l2_and_l5_git_and_builtin_readonly_virtual_uris_and_rename_guards() {
    let tmp = TempDir::new().unwrap();
    let repo_dir = tmp.path().join("git-widgets-repo");
    let xdg_cache = tmp.path().join("xdg-cache");
    let ws_root = tmp.path().join("workspace");

    let git_lib_src = "fn badge(label: String) -> Inline { strong[ #text(label) ] }\n";
    let rev = create_local_git_pkg(
        &repo_dir,
        "widgets",
        &[
            ("Notist.toml", b"[package]\nname = \"widgets\"\n"),
            ("lib.not", git_lib_src.as_bytes()),
        ],
    );
    let git_url = url::Url::from_directory_path(&repo_dir).unwrap().to_string();

    write_file(
        &ws_root.join("Notist.toml"),
        format!(
            "[package]\nname = \"app\"\n\n[dependencies]\nwidgets = {{ git = \"{git_url}\", rev = \"{rev}\" }}\nlocal_pkg = {{ path = \"./local_pkg\" }}\n"
        ),
    );
    write_file(
        &ws_root.join("local_pkg/Notist.toml"),
        "[package]\nname = \"local_pkg\"\n",
    );
    let local_pkg_lib = ws_root.join("local_pkg/lib.not");
    write_file(
        &local_pkg_lib,
        "fn helper() -> Inline { text(\"local\") }\n",
    );

    let doc_path = ws_root.join("doc.md");
    let doc_text = concat!(
        "#import \"notist/ssg\": Page\n",
        "#import \"widgets\" as old_w\n",
        "#import \"local_pkg\" as lp\n",
        "@!Page { title: \"Guard Test\" }\n\n",
        "#old_w.badge(\"ok\") and #lp.helper()\n",
    );
    write_file(&doc_path, doc_text);

    // Pre-fetch git dep into isolated XDG cache.
    fetch_workspace(&ws_root, &xdg_cache);

    let mut lsp = Lsp::initialized_with_env(&ws_root, &[("XDG_CACHE_HOME", &xdg_cache)]);
    let doc_uri = file_uri(&doc_path);
    let diag = lsp.open(&doc_uri, 1, doc_text);
    assert_eq!(diag["params"]["diagnostics"], json!([]));

    // 1. Goto-definition on `badge` (line 5, col 7) must return `notist-git:///` URI.
    let def_git = lsp.request(
        20,
        "textDocument/definition",
        json!({
            "textDocument": { "uri": doc_uri },
            "position": { "line": 5, "character": 8 }
        }),
    );
    let git_target_uri = def_git["result"]["uri"]
        .as_str()
        .expect("expected scalar Location for git symbol");
    assert!(
        git_target_uri.starts_with("notist-git:///"),
        "expected read-only notist-git:/// URI, got: {git_target_uri}"
    );
    assert!(
        !git_target_uri.contains("xdg-cache"),
        "must never expose raw cache path URI: {git_target_uri}"
    );

    // Read virtual document for git URI -> returns exact source text + readOnly: true.
    let vdoc_git = lsp.request(
        21,
        "notist/readVirtualDocument",
        json!({ "uri": git_target_uri }),
    );
    assert_eq!(vdoc_git["result"]["text"], json!(git_lib_src));
    assert_eq!(vdoc_git["result"]["readOnly"], json!(true));

    // 2. Goto-definition on `Page` (line 3, col 3) must return `notist-builtin:///` URI.
    let def_builtin = lsp.request(
        22,
        "textDocument/definition",
        json!({
            "textDocument": { "uri": doc_uri },
            "position": { "line": 3, "character": 3 }
        }),
    );
    let builtin_uri = def_builtin["result"]["uri"]
        .as_str()
        .expect("expected scalar Location for builtin Page");
    assert!(
        builtin_uri.starts_with("notist-builtin:///"),
        "expected read-only notist-builtin:/// URI, got: {builtin_uri}"
    );
    let vdoc_builtin = lsp.request(
        23,
        "notist/readVirtualDocument",
        json!({ "uri": builtin_uri }),
    );
    assert!(
        vdoc_builtin["result"]["text"]
            .as_str()
            .unwrap()
            .contains("struct Page"),
        "expected builtin source with struct Page: {}",
        vdoc_builtin["result"]
    );
    assert_eq!(vdoc_builtin["result"]["readOnly"], json!(true));

    // 3. L5: `prepareRename` & `rename` on Git package symbol `badge` MUST be rejected.
    let prep_git = lsp.request(
        24,
        "textDocument/prepareRename",
        json!({
            "textDocument": { "uri": doc_uri },
            "position": { "line": 5, "character": 8 }
        }),
    );
    assert!(
        prep_git["result"].is_null(),
        "prepareRename on Git symbol must return null, got: {prep_git}"
    );

    let ren_git = lsp.request(
        25,
        "textDocument/rename",
        json!({
            "textDocument": { "uri": doc_uri },
            "position": { "line": 5, "character": 8 },
            "newName": "renamed_badge"
        }),
    );
    assert!(
        !ren_git["error"].is_null(),
        "rename on Git symbol must return error (no edits), got: {ren_git}"
    );

    // 4. L5: `prepareRename` & `rename` on builtin `Page` MUST be rejected.
    let prep_builtin = lsp.request(
        26,
        "textDocument/prepareRename",
        json!({
            "textDocument": { "uri": doc_uri },
            "position": { "line": 3, "character": 3 }
        }),
    );
    assert!(
        prep_builtin["result"].is_null(),
        "prepareRename on builtin symbol must return null, got: {prep_builtin}"
    );

    // 5. L5: Local import alias rename (`old_w` -> `new_w`) MUST succeed strictly in doc.md!
    let prep_alias = lsp.request(
        27,
        "textDocument/prepareRename",
        json!({
            "textDocument": { "uri": doc_uri },
            "position": { "line": 1, "character": 22 }
        }),
    );
    assert!(
        !prep_alias["result"].is_null(),
        "prepareRename on local import alias should succeed: {prep_alias}"
    );

    let ren_alias = lsp.request(
        28,
        "textDocument/rename",
        json!({
            "textDocument": { "uri": doc_uri },
            "position": { "line": 1, "character": 22 },
            "newName": "new_w"
        }),
    );
    let alias_changes = ren_alias["result"]["changes"]
        .as_object()
        .expect("expected changes map for local alias rename");
    assert_eq!(alias_changes.len(), 1);
    assert!(alias_changes.contains_key(&doc_uri));
    assert_eq!(
        alias_changes[&doc_uri].as_array().unwrap().len(),
        2,
        "expected edits for both import alias def and usage: {alias_changes:?}"
    );

    // 6. L5: Local `path` dependency symbol rename (`helper` -> `helper2`) MUST succeed across both files!
    let ren_local = lsp.request(
        29,
        "textDocument/rename",
        json!({
            "textDocument": { "uri": doc_uri },
            "position": { "line": 5, "character": 29 },
            "newName": "helper2"
        }),
    );
    let local_changes = ren_local["result"]["changes"]
        .as_object()
        .expect("expected changes map for path dep rename");
    assert!(local_changes.contains_key(&doc_uri));
    assert!(
        local_changes
            .keys()
            .any(|u| u.ends_with("/local_pkg/lib.not")),
        "expected edit in writable local path dep: {local_changes:?}"
    );

    lsp.shutdown();
}

// ============================================================================
// L3: Isolated transient `renderDocument` + D5 preview title (`@!Page.title`)
// ============================================================================

#[test]
fn l3_transient_render_does_not_pollute_session_and_d5_typed_page_title() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    let doc_path = root.join("article.md");
    let open_text = concat!(
        "#import \"notist/ssg\": Page\n",
        "@!Page { title: \"Typed Meta Title\" }\n",
        "@!{ title: \"Legacy Ignored Title\" }\n\n",
        "# Heading Title\n\n",
        "Real open buffer body.\n",
    );
    write_file(&doc_path, open_text);

    let mut lsp = Lsp::initialized(root);
    let doc_uri = file_uri(&doc_path);
    let diag = lsp.open(&doc_uri, 7, open_text);
    assert_eq!(diag["params"]["diagnostics"], json!([]));

    // Normal evaluate returns open version (7) and SSG-aligned typed `@!Page.title`.
    let r_open = lsp.request(30, "notist/evaluateDocument", json!({ "uri": doc_uri }));
    assert_eq!(r_open["result"]["version"], json!(7));
    assert_eq!(r_open["result"]["title"], json!("Typed Meta Title"));
    assert!(render_eval_doc(&r_open, "article.md", None).contains("Real open buffer body."));

    // Transient evaluate with custom `text`: MUST return version: null and NOT mutate session.
    let r_transient = lsp.request(
        31,
        "notist/evaluateDocument",
        json!({ "uri": doc_uri, "text": "# Temporary Heading\n\nTransient body.\n" }),
    );
    assert!(
        r_transient["result"]["version"].is_null(),
        "transient evaluate with differing text must not claim open version: {}",
        r_transient["result"]
    );
    assert_eq!(r_transient["result"]["title"], json!("Temporary Heading"));
    assert!(render_eval_doc(&r_transient, "article.md", None).contains("Transient body."));

    // Transient evaluate with a compile error must also leave session clean.
    let r_err = lsp.request(
        32,
        "notist/evaluateDocument",
        json!({ "uri": doc_uri, "text": "#unknown_fn_xyz()\n" }),
    );
    assert!(r_err["result"]["error"].is_string());
    assert!(r_err["result"]["version"].is_null());

    // Subsequent evaluate without `text` must still evaluate the real open buffer with version 7.
    let r_after = lsp.request(33, "notist/evaluateDocument", json!({ "uri": doc_uri }));
    assert_eq!(r_after["result"]["version"], json!(7));
    assert_eq!(r_after["result"]["title"], json!("Typed Meta Title"));
    assert!(render_eval_doc(&r_after, "article.md", None).contains("Real open buffer body."));

    // Legacy anonymous `@!{ title }` alone falls back to first heading (matching SSG `extract_page_metadata`).
    let legacy_path = root.join("legacy.md");
    let legacy_text = "@!{ title: \"Legacy Only\" }\n\n# Real Heading\n";
    write_file(&legacy_path, legacy_text);
    let legacy_uri = file_uri(&legacy_path);
    lsp.open(&legacy_uri, 1, legacy_text);
    let r_legacy = lsp.request(34, "notist/evaluateDocument", json!({ "uri": legacy_uri }));
    assert_eq!(r_legacy["result"]["title"], json!("Real Heading"));

    lsp.shutdown();
}

// ============================================================================
// L4 & D4.5: Preview package asset closed loop (`notist/readPackageAsset`),
//            missing-asset diagnostics, missing-JS fallback, & `assetBaseUrl`
// ============================================================================

#[test]
fn l4_preview_package_assets_allowlist_fallback_and_asset_base_url_safety() {
    let tmp = TempDir::new().unwrap();
    let repo_dir = tmp.path().join("git-media-repo");
    let xdg_cache = tmp.path().join("xdg-cache");
    let ws_root = tmp.path().join("workspace");

    let wasm_bytes: &[u8] = &[0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
    let png_bytes: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let utf8_png_bytes: &[u8] = &[0x89, b'P', b'N', b'G', 0x42, 0x42];

    let rev = create_local_git_pkg(
        &repo_dir,
        "media",
        &[
            ("Notist.toml", b"[package]\nname = \"media\"\n"),
            (
                "lib.not",
                "fn widget(label: String) -> Block;\nfn no_js_widget(label: String) -> Block;\nfn pic() -> Inline { image(p\"/assets/pic.png\", \"pic\") }\nfn utf8_pic() -> Inline { image(p\"/assets/my 图.png\", \"utf8\") }\nfn missing_pic() -> Inline { image(p\"/assets/does_not_exist.png\", \"missing\") }\n".as_bytes(),
            ),
            (
                "components/widget/index.js",
                b"import { helper } from './helper.js';\nexport default class W extends HTMLElement { connectedCallback() { helper(); } }\n",
            ),
            (
                "components/widget/helper.js",
                b"export function helper() { return fetch(new URL('./core.wasm', import.meta.url)); }\n",
            ),
            ("components/widget/core.wasm", wasm_bytes),
            ("assets/pic.png", png_bytes),
            ("assets/my 图.png", utf8_png_bytes),
            ("secret.txt", b"TOP_SECRET_UNREFERENCED"),
            ("tests/private.js", b"console.log('private');"),
        ],
    );
    let git_url = url::Url::from_directory_path(&repo_dir).unwrap().to_string();

    // Sibling package not used by this document.
    write_file(
        &ws_root.join("sibling/Notist.toml"),
        "[package]\nname = \"sibling\"\n",
    );
    write_file(&ws_root.join("sibling/lib.not"), "fn unused() -> Block;\n");
    write_file(&ws_root.join("sibling/assets/s.txt"), "SIBLING_SECRET");

    write_file(
        &ws_root.join("Notist.toml"),
        format!(
            "[package]\nname = \"site\"\n\n[dependencies]\nmedia = {{ git = \"{git_url}\", rev = \"{rev}\" }}\nsibling = {{ path = \"./sibling\" }}\n"
        ),
    );
    let doc_path = ws_root.join("page.md");
    let doc_text = concat!(
        "#import \"media\" as media\n\n",
        "#media.widget(\"hi\")\n\n",
        "#media.no_js_widget(\"fallback\")\n\n",
        "#media.pic()\n\n",
        "#media.utf8_pic()\n\n",
        "#media.missing_pic()\n",
    );
    write_file(&doc_path, doc_text);

    fetch_workspace(&ws_root, &xdg_cache);

    let mut lsp = Lsp::initialized_with_env(&ws_root, &[("XDG_CACHE_HOME", &xdg_cache)]);
    let doc_uri = file_uri(&doc_path);
    lsp.open(&doc_uri, 1, doc_text);

    // 1. Evaluate document (authorizes L4 package assets & returns lossless IR + manifest).
    let evaluated = lsp.request(41, "notist/evaluateDocument", json!({ "uri": doc_uri }));
    assert!(evaluated["error"].is_null(), "evaluate failed: {evaluated}");
    let res = &evaluated["result"];
    let manifest = &res["manifest"];
    let ir_json = serde_json::to_string(&res["ir"]).unwrap();

    // 2. D4.5: Reject unsafe `assetBaseUrl` schemes in `notist_html::wasm`.
    for bad_base in [
        "javascript:alert(1)",
        "data:text/html,evil",
        "vbscript:msgbox(1)",
        "file:///etc/passwd",
        "evil-scheme://host/",
    ] {
        let opts = json!({
            "preset": "preview",
            "docPath": "page.md",
            "assetBaseUrl": bad_base,
            "manifest": manifest,
        })
        .to_string();
        let err = notist_html::wasm::render_document_core(&ir_json, &opts);
        assert!(
            err.is_err(),
            "expected unsafe assetBaseUrl `{bad_base}` to be rejected, got: {err:?}"
        );
    }

    // Render with valid `assetBaseUrl`.
    let html = render_eval_doc(&evaluated, "page.md", Some("celestite-file://workspace/"));

    // Missing JS component MUST emit unified semantic fallback (not a custom element tag).
    assert!(
        html.contains("class=\"notist-component notist-no_js_widget\""),
        "expected unified missing-JS fallback in HTML: {html}"
    );
    assert!(
        html.contains("data-component=\""),
        "expected data-component on fallback: {html}"
    );
    assert!(
        !html.contains("does_not_exist.png"),
        "missing package asset must NOT fabricate broken URL in HTML: {html}"
    );
    let missing_assets = manifest["missingAssets"].as_array().unwrap();
    assert!(
        missing_assets
            .iter()
            .any(|m| m.as_str().unwrap().contains("does_not_exist.png")),
        "expected missingAssets to report does_not_exist.png, got: {missing_assets:?}"
    );

    // Extract package slug from authorized `packageAssets`.
    let pkg_assets: Vec<String> = manifest["packageAssets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let entry_asset = pkg_assets
        .iter()
        .find(|p| p.ends_with("/components/widget/index.js"))
        .expect("entry JS must be in packageAssets")
        .clone();
    let helper_asset = pkg_assets
        .iter()
        .find(|p| p.ends_with("/components/widget/helper.js"))
        .expect("relative JS import must be in packageAssets")
        .clone();
    let wasm_asset = pkg_assets
        .iter()
        .find(|p| p.ends_with("/components/widget/core.wasm"))
        .expect("WASM binary must be in packageAssets")
        .clone();
    let pic_asset = pkg_assets
        .iter()
        .find(|p| p.ends_with("/assets/pic.png"))
        .expect("package image must be in packageAssets")
        .clone();
    let utf8_asset = pkg_assets
        .iter()
        .find(|p| p.ends_with("/assets/my 图.png"))
        .expect("UTF-8 space filename must be in packageAssets")
        .clone();

    let pkg_prefix = entry_asset
        .strip_suffix("/components/widget/index.js")
        .unwrap()
        .to_string();

    // 3. Read all 5 authorized assets via `notist/readPackageAsset`.
    let r_js = lsp.request(
        42,
        "notist/readPackageAsset",
        json!({ "uri": doc_uri, "assetPath": format!("/{entry_asset}") }),
    );
    assert_eq!(r_js["result"]["encoding"], json!("base64"));
    assert_eq!(
        r_js["result"]["mimeType"],
        json!("text/javascript; charset=utf-8")
    );
    assert!(
        String::from_utf8(decode_base64(r_js["result"]["content"].as_str().unwrap()))
            .unwrap()
            .contains("./helper.js")
    );

    let r_helper = lsp.request(
        43,
        "notist/readPackageAsset",
        json!({ "uri": doc_uri, "assetPath": helper_asset }),
    );
    assert!(
        String::from_utf8(decode_base64(r_helper["result"]["content"].as_str().unwrap()))
            .unwrap()
            .contains("./core.wasm")
    );

    let r_wasm = lsp.request(
        44,
        "notist/readPackageAsset",
        json!({ "uri": doc_uri, "assetPath": wasm_asset }),
    );
    assert_eq!(r_wasm["result"]["mimeType"], json!("application/wasm"));
    assert_eq!(
        decode_base64(r_wasm["result"]["content"].as_str().unwrap()),
        wasm_bytes
    );

    let r_pic = lsp.request(
        45,
        "notist/readPackageAsset",
        json!({ "uri": doc_uri, "assetPath": pic_asset }),
    );
    assert_eq!(r_pic["result"]["mimeType"], json!("image/png"));
    assert_eq!(
        decode_base64(r_pic["result"]["content"].as_str().unwrap()),
        png_bytes
    );

    // Percent-encoded space + UTF-8 path MUST also succeed cleanly!
    let encoded_utf8 = utf8_asset.replace(' ', "%20").replace('图', "%E5%9B%BE");
    let r_utf8 = lsp.request(
        46,
        "notist/readPackageAsset",
        json!({ "uri": doc_uri, "assetPath": format!("/{encoded_utf8}") }),
    );
    assert_eq!(
        decode_base64(r_utf8["result"]["content"].as_str().unwrap()),
        utf8_png_bytes
    );

    // 4. Reject unreferenced files, sibling package files, and path traversal!
    for forbidden in [
        format!("/{pkg_prefix}/secret.txt"),
        format!("/{pkg_prefix}/tests/private.js"),
        format!("/{pkg_prefix}/../sibling/assets/s.txt"),
        "/_notist/pkgs/../../Notist.toml".to_string(),
        "/Notist.toml".to_string(),
    ] {
        let rej = lsp.request(
            47,
            "notist/readPackageAsset",
            json!({ "uri": doc_uri, "assetPath": forbidden }),
        );
        assert!(
            !rej["error"].is_null(),
            "forbidden asset `{forbidden}` MUST be rejected, got: {rej}"
        );
    }

    lsp.shutdown();
}

// ============================================================================
// D6: Tracked `path` package data revalidation on next `renderDocument`
//     + no spurious `package_context_revision` bump on unrelated `didOpen`
// ============================================================================

#[test]
fn d6_path_package_data_file_edit_immediately_reflected_in_lsp() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    write_file(
        &root.join("Notist.toml"),
        "[package]\nname = \"app\"\n\n[dependencies]\npkg = { path = \"./pkg\" }\n",
    );
    write_file(&root.join("pkg/Notist.toml"), "[package]\nname = \"pkg\"\n");
    let greet_path = root.join("pkg/greet.txt");
    write_file(&greet_path, "wonderful");
    write_file(
        &root.join("pkg/lib.not"),
        r#"fn greet() -> Inline { text(read_text(p"/greet.txt")) }"#,
    );
    let doc_path = root.join("doc.md");
    let doc_text = "#import \"pkg\" as pkg\n\n#pkg.greet()\n";
    write_file(&doc_path, doc_text);

    let mut lsp = Lsp::initialized(root);
    let doc_uri = file_uri(&doc_path);
    lsp.open(&doc_uri, 1, doc_text);

    let r1 = lsp.request(50, "notist/evaluateDocument", json!({ "uri": doc_uri }));
    assert!(render_eval_doc(&r1, "doc.md", None).contains("wonderful"));

    // Modify `pkg/greet.txt` on disk while session stays open (NO watcher event, NO reload).
    write_file(&greet_path, "newvalue");

    let r2 = lsp.request(51, "notist/evaluateDocument", json!({ "uri": doc_uri }));
    let h2 = render_eval_doc(&r2, "doc.md", None);
    assert!(
        h2.contains("newvalue"),
        "expected updated path package data file to reflect immediately: {h2}"
    );

    lsp.shutdown();
}

#[test]
fn d6_struct_default_package_read_tracked_and_no_spurious_revision_bump() {
    use notist::packages::DiskFileTree;
    use notist::{PackageId, PackageImportContext, WorkspaceSession};
    use std::sync::Arc;

    let tmp = TempDir::new().unwrap();
    let pkg_dir = tmp.path().join("pkg");
    write_file(&pkg_dir.join("title.txt"), "from_default");
    write_file(
        &pkg_dir.join("lib.not"),
        r#"struct Tag { title: String = read_text(p"/title.txt") }"#,
    );

    let root_id = PackageId::new("path+.");
    let pkg_id = PackageId::new("path+pkg");
    let make_ctx = || {
        let mut ctx = PackageImportContext::default();
        ctx.default_package = Some(root_id.clone());
        ctx.strict_packages = true;
        ctx.package_prefixes.insert(root_id.clone(), None);
        ctx.package_prefixes
            .insert(pkg_id.clone(), Some(pkg_id.as_str().to_owned()));
        let tree = Arc::new(DiskFileTree::new(pkg_dir.clone()));
        ctx.package_trees.insert(pkg_id.clone(), tree);
        ctx.package_files
            .entry(pkg_id.clone())
            .or_default()
            .insert("lib.not".to_owned());
        ctx.package_deps
            .entry(root_id.clone())
            .or_default()
            .insert("pkg".to_owned(), (pkg_id.clone(), "lib.not".to_owned()));
        let _ = ctx.register_package_module(&pkg_id, "lib.not");
        ctx
    };

    let mut session = WorkspaceSession::new();
    session.set_package_context(make_ctx());
    let rev0 = session.package_context_revision();

    // Setting a freshly-constructed structurally identical `PackageImportContext`
    // with a fresh `DiskFileTree` MUST NOT bump `package_context_revision`!
    session.set_package_context(make_ctx());
    assert_eq!(
        session.package_context_revision(),
        rev0,
        "structurally identical DiskFileTree/PackageImportContext must not bump revision"
    );

    // Struct field default `read_text(p"/title.txt")` MUST be recorded in `observed_package_reads`!
    let mod_key = make_ctx().module_key(&pkg_id, "lib.not");
    session.set_file(
        &mod_key,
        r#"struct Tag { title: String = read_text(p"/title.txt") }"#,
    );
    session.set_file(
        "doc.md",
        "#import \"pkg\": Tag\n@!Tag {}\n\nHello\n",
    );
    let eval = session.eval_document("doc.md").expect("eval doc");
    assert!(eval.value.is_ok(), "expected eval success: {:?}", eval.value);
    assert!(
        eval.observed_package_reads
            .contains(&(pkg_id.clone(), "title.txt".to_string())),
        "expected struct default package read to be tracked, got: {:?}",
        eval.observed_package_reads
    );
}

// ============================================================================
// D7: 10 sequential reads on first render, package-internal `p"..."` completion,
//     per-edge `CacheOnly` isolation, replacement error surfacing, closure isolation
// ============================================================================

#[test]
fn d7_ten_sequential_file_reads_succeed_on_first_render_document() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    for i in 0..10 {
        write_file(&root.join(format!("f{i}.txt")), format!("v{i}"));
    }
    let expr = (0..10)
        .map(|i| format!(r#"read_text(p"/f{i}.txt")"#))
        .collect::<Vec<_>>()
        .join(" + \"-\" + ");
    let doc_path = root.join("ten.md");
    let doc_text = format!("# Ten\n\n#text({expr})\n");
    write_file(&doc_path, &doc_text);

    let mut lsp = Lsp::initialized(root);
    let doc_uri = file_uri(&doc_path);
    lsp.open(&doc_uri, 1, &doc_text);

    // Must succeed on the VERY FIRST `evaluateDocument` call (no 8-round retry truncation)!
    let r1 = lsp.request(60, "notist/evaluateDocument", json!({ "uri": doc_uri }));
    assert!(
        r1["result"]["error"].is_null(),
        "10 sequential reads failed on first evaluate: {}",
        r1["result"]
    );
    let html = render_eval_doc(&r1, "ten.md", None);
    assert!(
        html.contains("v0-v1-v2-v3-v4-v5-v6-v7-v8-v9"),
        "expected all 10 file values in HTML: {html}"
    );

    lsp.shutdown();
}

#[test]
fn d7_package_internal_path_completion_does_not_leak_workspace_files() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    write_file(
        &root.join("Notist.toml"),
        "[package]\nname = \"consumer\"\n\n[dependencies]\npkg = { path = \"./pkg\" }\n",
    );
    write_file(&root.join("workspace_secret.txt"), "consumer-only");
    write_file(&root.join("pkg/Notist.toml"), "[package]\nname = \"pkg\"\n");
    write_file(&root.join("pkg/pkg_data.txt"), "pkg-only");
    let pkg_lib = root.join("pkg/lib.not");
    let pkg_src = "fn load() -> String { read_text(p\"/\") }\n";
    write_file(&pkg_lib, pkg_src);
    write_file(&root.join("index.md"), "#import \"pkg\" as pkg\n");

    let mut lsp = Lsp::initialized(root);
    let index_uri = file_uri(&root.join("index.md"));
    let pkg_uri = file_uri(&pkg_lib);
    lsp.open(&index_uri, 1, "#import \"pkg\" as pkg\n");
    lsp.open(&pkg_uri, 1, pkg_src);

    // Cursor right after `p"/` (character 35).
    let comp = lsp.request(
        61,
        "textDocument/completion",
        json!({
            "textDocument": { "uri": pkg_uri },
            "position": { "line": 0, "character": 35 }
        }),
    );
    let labels: Vec<&str> = comp["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["label"].as_str())
        .collect();
    assert!(
        labels.iter().any(|l| l.contains("pkg_data.txt")),
        "expected package FileTree candidate pkg_data.txt, got: {labels:?}"
    );
    assert!(
        !labels.iter().any(|l| l.contains("workspace_secret.txt")),
        "consumer workspace files must NOT leak into package path completions: {labels:?}"
    );

    lsp.shutdown();
}

#[test]
fn d7_cache_only_broken_edge_preserves_healthy_sibling_dep_in_lsp() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    write_file(
        &root.join("Notist.toml"),
        r#"[package]
name = "app"

[dependencies]
good = { path = "./good" }
broken = { path = "./missing_dir_does_not_exist" }
"#,
    );
    write_file(&root.join("good/Notist.toml"), "[package]\nname = \"good\"\n");
    write_file(
        &root.join("good/lib.not"),
        r#"fn ok() -> Inline { text("GOOD_DEP_ALIVE") }"#,
    );
    let doc_path = root.join("doc.md");
    let doc_text = "#import \"good\" as good\n\n#good.ok()\n";
    write_file(&doc_path, doc_text);

    let mut lsp = Lsp::initialized(root);
    let doc_uri = file_uri(&doc_path);
    lsp.open(&doc_uri, 1, doc_text);

    // Healthy sibling dependency `good` MUST still work despite `broken` edge!
    let r = lsp.request(62, "notist/evaluateDocument", json!({ "uri": doc_uri }));
    assert!(
        r["result"]["error"].is_null(),
        "healthy sibling dep should still evaluate cleanly: {}",
        r["result"]
    );
    assert!(render_eval_doc(&r, "doc.md", None).contains("GOOD_DEP_ALIVE"));

    lsp.shutdown();
}

#[test]
fn d7_session_replacement_error_surfacing_and_topology_closure_isolation() {
    use notist::{ReplacementSpec, WorkspaceSession};

    // 1. Replacement error surfacing: invalid replacement MUST surface diagnostic, not silently drop.
    let mut sess = WorkspaceSession::new();
    sess.set_file("doc.md", "# Hello\n");
    sess.set_replacements(vec![ReplacementSpec {
        from_module: "notist".into(),
        from_name: "nonexistent_fn".into(),
        to_module: "missing.not".into(),
        to_name: "target".into(),
    }]);
    let rep_diags = sess.replacement_diagnostics();
    assert!(
        !rep_diags.is_empty(),
        "expected explicit diagnostic when replacement fails"
    );

    // 2. Topology-aware closure isolation:
    // `a.not` (healthy) <- `b.not` (healthy, imports `a.not`), while `c.not` (unrelated) has a type error.
    // `doc.md` imports `b.not`. `b.not` MUST remain healthy when `c.not` is broken!
    let mut iso = WorkspaceSession::new();
    iso.set_file("a.not", r#"fn base() -> Inline { text("TOPOLOGY_OK") }"#);
    iso.set_file(
        "b.not",
        r#"import "./a.not" as a;
fn wrap() -> Inline { a.base() }
"#,
    );
    iso.set_file("c.not", "fn broken() -> Int { \"not an int\" }\n");
    iso.set_file("doc.md", "#import \"./b.not\" as b\n\n#b.wrap()\n");

    let doc_diags = iso.file_diagnostics("doc.md");
    assert!(
        doc_diags.is_empty(),
        "healthy dependent chain doc.md -> b.not -> a.not must stay clean when c.not is broken: {doc_diags:?}"
    );
    let eval = iso.eval_document("doc.md").unwrap();
    let block = eval.value.expect("doc.md should evaluate cleanly");
    assert!(block.plain_text().contains("TOPOLOGY_OK"));
}
