#![cfg(not(target_arch = "wasm32"))]

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(feature = "lsp")]
mod lsp_harness {
    use serde_json::{Value, json};
    use std::io::{BufRead, BufReader, Write};
    use std::path::Path;
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Duration;

    pub struct Lsp {
        child: Child,
        stdin: ChildStdin,
        messages: Receiver<Value>,
    }

    impl Lsp {
        pub fn initialized(cwd: &Path) -> Self {
            let mut child = Command::new(env!("CARGO_BIN_EXE_notist"))
                .arg("lsp")
                .current_dir(cwd)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()
                .expect("spawn notist lsp");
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
            let mut server = Self {
                child,
                stdin,
                messages: rx,
            };
            let root_uri = url::Url::from_directory_path(cwd).unwrap().to_string();
            let _ = server.request(
                1,
                "initialize",
                json!({
                    "rootUri": root_uri,
                    "capabilities": { "window": { "workDoneProgress": true } }
                }),
            );
            server.send(json!({"jsonrpc":"2.0","method":"initialized","params":{}}));
            // Wait until initial workspace indexing completes so cross-doc WikiLinks are indexed.
            let _ = server.until(|msg| {
                msg["method"] == "$/progress" && msg["params"]["value"]["kind"] == "end"
            });
            server
        }

        pub fn send(&mut self, msg: Value) {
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

        pub fn until(&mut self, mut pred: impl FnMut(&Value) -> bool) -> Value {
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

        pub fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
            self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}));
            self.until(|msg| msg["id"] == id)
        }

        pub fn open(&mut self, uri: &str, version: i32, text: &str) -> Value {
            self.send(json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {
                    "textDocument": {
                        "uri": uri,
                        "languageId": "notist",
                        "version": version,
                        "text": text
                    }
                }
            }));
            self.until(|msg| {
                msg["method"] == "textDocument/publishDiagnostics"
                    && msg["params"]["uri"] == uri
                    && msg["params"]["version"] == version
            })
        }
    }

    impl Drop for Lsp {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn read_message(reader: &mut BufReader<impl std::io::Read>) -> Option<Value> {
        let mut content_length: Option<usize> = None;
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
                content_length = rest.trim().parse().ok();
            }
        }
        let len = content_length?;
        let mut buf = vec![0u8; len];
        std::io::Read::read_exact(reader, &mut buf).ok()?;
        serde_json::from_slice(&buf).ok()
    }
}

fn run_eval(cwd: &Path, args: &[&str]) -> (bool, Value, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_notist"))
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("run notist eval");
    let stdout = String::from_utf8(output.stdout).expect("eval stdout utf-8");
    let stderr = String::from_utf8(output.stderr).expect("eval stderr utf-8");
    let parsed: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| {
        panic!("expected valid JSON on stdout, got error {e}:\nstdout:\n{stdout}\nstderr:\n{stderr}")
    });
    (output.status.success(), parsed, stderr)
}

fn assert_disk_mappings_readable(eval_json: &Value) {
    let manifest = &eval_json["manifest"];
    let files = &eval_json["files"];
    let pkg_mounts = files["packageMounts"]
        .as_object()
        .expect("files.packageMounts object");
    let comp_entries = files["componentEntries"]
        .as_object()
        .expect("files.componentEntries object");

    // Every verifiedPackageMounts[].mountRel must map to an existing readable disk file.
    for mount in manifest["verifiedPackageMounts"]
        .as_array()
        .expect("verifiedPackageMounts array")
    {
        let mount_rel = mount["mountRel"].as_str().expect("mountRel string");
        let disk_path = pkg_mounts
            .get(mount_rel)
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("missing files.packageMounts[{mount_rel}]"));
        let p = PathBuf::from(disk_path);
        assert!(p.is_absolute(), "packageMount must be absolute: {disk_path}");
        assert!(p.is_file(), "packageMount must exist on disk: {disk_path}");
        std::fs::read(&p).unwrap_or_else(|e| panic!("cannot read {disk_path}: {e}"));
    }

    // Every entry in files.packageMounts must exist and be readable on disk.
    for (mount_rel, disk_val) in pkg_mounts {
        let disk_path = disk_val.as_str().expect("disk path string");
        let p = PathBuf::from(disk_path);
        assert!(p.is_absolute(), "packageMount must be absolute: {disk_path}");
        assert!(
            p.is_file(),
            "packageMount `{mount_rel}` must exist on disk: {disk_path}"
        );
        std::fs::read(&p).unwrap_or_else(|e| panic!("cannot read {disk_path}: {e}"));
    }

    // Every manifest.components[] with non-null entryPath must map to an existing readable disk file.
    for comp in manifest["components"]
        .as_array()
        .expect("components array")
    {
        if let Some(entry_path) = comp["entryPath"].as_str() {
            let disk_path = comp_entries
                .get(entry_path)
                .and_then(Value::as_str)
                .unwrap_or_else(|| panic!("missing files.componentEntries[{entry_path}]"));
            let p = PathBuf::from(disk_path);
            assert!(
                p.is_absolute(),
                "componentEntry must be absolute: {disk_path}"
            );
            assert!(
                p.is_file(),
                "componentEntry must exist on disk: {disk_path}"
            );
            std::fs::read(&p).unwrap_or_else(|e| panic!("cannot read {disk_path}: {e}"));
        }
    }

    // Every entry in files.componentEntries must correspond to a real readable file.
    for (entry_key, disk_val) in comp_entries {
        let disk_path = disk_val.as_str().expect("disk path string");
        let p = PathBuf::from(disk_path);
        assert!(
            p.is_file(),
            "componentEntry `{entry_key}` must exist on disk: {disk_path}"
        );
        std::fs::read(&p).unwrap_or_else(|e| panic!("cannot read {disk_path}: {e}"));
    }
}

#[cfg(feature = "lsp")]
fn assert_eval_matches_lsp(cli_json: &Value, lsp_result: &Value) {
    assert_eq!(cli_json["irVersion"], lsp_result["irVersion"], "irVersion mismatch");
    assert_eq!(cli_json["ir"], lsp_result["ir"], "ir mismatch");
    assert_eq!(cli_json["title"], lsp_result["title"], "title mismatch");
    assert_eq!(
        cli_json["manifest"]["components"], lsp_result["manifest"]["components"],
        "manifest.components mismatch"
    );
    assert_eq!(
        cli_json["manifest"]["componentTags"], lsp_result["manifest"]["componentTags"],
        "manifest.componentTags mismatch"
    );
    assert_eq!(
        cli_json["manifest"]["packageAssets"], lsp_result["manifest"]["packageAssets"],
        "manifest.packageAssets mismatch"
    );
    assert_eq!(
        cli_json["manifest"]["verifiedPackageMounts"],
        lsp_result["manifest"]["verifiedPackageMounts"],
        "manifest.verifiedPackageMounts mismatch"
    );
    assert_eq!(
        cli_json["manifest"]["wikilinkHrefs"], lsp_result["manifest"]["wikilinkHrefs"],
        "manifest.wikilinkHrefs mismatch"
    );
    assert_eq!(
        cli_json["manifest"]["vrootPrefix"], lsp_result["manifest"]["vrootPrefix"],
        "manifest.vrootPrefix mismatch"
    );
    assert_eq!(
        cli_json["manifest"]["dependencies"], lsp_result["manifest"]["dependencies"],
        "manifest.dependencies mismatch"
    );
    assert_eq!(
        cli_json["manifest"]["layoutModuleKey"], lsp_result["manifest"]["layoutModuleKey"],
        "manifest.layoutModuleKey mismatch"
    );
    assert_eq!(
        cli_json["manifest"]["missingAssets"], lsp_result["manifest"]["missingAssets"],
        "manifest.missingAssets mismatch"
    );
    assert_eq!(cli_json["manifest"], lsp_result["manifest"], "full manifest mismatch");
    assert_eq!(cli_json["error"], lsp_result["error"], "error mismatch");
    assert_eq!(
        cli_json["missingImports"], lsp_result["missingImports"],
        "missingImports mismatch"
    );
    assert_eq!(
        cli_json["missingData"], lsp_result["missingData"],
        "missingData mismatch"
    );
}

#[test]
fn eval_single_project_matches_lsp_and_maps_disk_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // 1. layout package
    let layout_pkg = root.join("packages/layout");
    std::fs::create_dir_all(&layout_pkg).unwrap();
    std::fs::write(layout_pkg.join("Notist.toml"), "[package]\nname = \"layout\"\n").unwrap();
    std::fs::write(
        layout_pkg.join("lib.not"),
        "struct Center;\nstruct Columns { gap: String = \"1em\" }\n",
    )
    .unwrap();

    // 2. media package with [[component]] + asset + unauthorized secret
    let media_pkg = root.join("packages/media");
    std::fs::create_dir_all(media_pkg.join("assets")).unwrap();
    std::fs::write(
        media_pkg.join("Notist.toml"),
        "[package]\nname = \"media\"\n\n[[component]]\nname = \"badge\"\npath = \"badge.js\"\n",
    )
    .unwrap();
    std::fs::write(
        media_pkg.join("lib.not"),
        "fn badge(label: String, icon: Path) -> Block;\nfn icon() -> Inline { image(p\"./assets/icon.svg\", \"Icon\") }\n",
    )
    .unwrap();
    std::fs::write(
        media_pkg.join("badge.js"),
        "export default class Badge extends HTMLElement {}\n",
    )
    .unwrap();
    std::fs::write(media_pkg.join("assets/icon.svg"), "<svg/>").unwrap();
    std::fs::write(media_pkg.join("assets/secret.txt"), "TOP SECRET").unwrap();

    // 3. Root Notist.toml
    std::fs::write(
        root.join("Notist.toml"),
        "[package]\nname = \"demo\"\n\n[dependencies]\nlayout = { path = \"packages/layout\" }\nmedia = { path = \"packages/media\" }\n",
    )
    .unwrap();

    // 4. Local components (one with JS, one missing JS)
    std::fs::create_dir_all(root.join("components")).unwrap();
    std::fs::write(
        root.join("components/card.not"),
        "fn card(title: String, cover: Path)[body: Inline] -> Block;\n",
    )
    .unwrap();
    std::fs::write(
        root.join("components/card.js"),
        "export default class Card extends HTMLElement {}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("components/ghost.not"),
        "fn ghost(note: String) -> Block;\n",
    )
    .unwrap();

    // 5. Cross-document WikiLink target + runtime data file
    std::fs::create_dir_all(root.join("notes")).unwrap();
    std::fs::write(
        root.join("notes/target.md"),
        "# Target\n\n@{ id: \"deep-anchor\" }\n## Deep\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join("docs")).unwrap();
    std::fs::write(root.join("docs/meta.json"), r#"{"author":"Notist"}"#).unwrap();
    std::fs::write(root.join("docs/cover.png"), b"png").unwrap();

    let doc_path = root.join("docs/full.md");
    let doc_src = r#"#import "notist/ssg": Page
#import "layout": Center
#import "media" as media
#import "../components/card.not": card
#import "../components/ghost.not": ghost
@!Page { title: "CLI Eval Single Project" }

# Heading One

See [[target#deep-anchor|Target]] and [[#Heading One]] and #media.icon().

Author: #text(read_json(p"./meta.json").get("author").as_string(""))

@Center
Centered paragraph.

#card("Local", p"./cover.png")[Slot **bold**]

#ghost("missing")

#media.badge("Pkg", p"./cover.png")
"#;
    std::fs::write(&doc_path, doc_src).unwrap();

    let (ok, cli_json, stderr) = run_eval(root, &["eval", "--offline", "docs/full.md"]);
    assert!(ok, "expected exit 0, stderr: {stderr}, json: {cli_json}");
    assert_eq!(cli_json["irVersion"], json!(1));
    assert_eq!(cli_json["error"], Value::Null);
    assert_eq!(cli_json["title"], json!("CLI Eval Single Project"));
    assert_eq!(cli_json["manifest"]["vrootPrefix"], Value::Null);
    assert!(cli_json["manifest"]["layoutModuleKey"].is_string());
    assert_eq!(
        cli_json["manifest"]["wikilinkHrefs"]["target#deep-anchor"],
        json!("../notes/target.md#deep-anchor")
    );
    assert_eq!(
        cli_json["manifest"]["wikilinkHrefs"]["#Heading One"],
        json!("#heading-one")
    );

    // Ensure zero host absolute paths leak into `manifest`.
    let canon_root = std::fs::canonicalize(root).unwrap();
    let manifest_str = cli_json["manifest"].to_string();
    assert!(
        !manifest_str.contains(&canon_root.display().to_string()),
        "host path leaked into manifest: {manifest_str}"
    );
    assert!(
        !manifest_str.contains("secret.txt"),
        "unauthorized package file leaked into manifest: {manifest_str}"
    );

    // Check `files` disk paths.
    assert_eq!(
        cli_json["files"]["workspaceRoot"],
        json!(canon_root.display().to_string())
    );
    assert_eq!(
        cli_json["files"]["projectRoot"],
        json!(canon_root.display().to_string())
    );
    assert_eq!(
        cli_json["files"]["docPath"],
        json!(std::fs::canonicalize(&doc_path).unwrap().display().to_string())
    );
    assert_eq!(cli_json["files"]["docRelPath"], json!("docs/full.md"));
    assert_eq!(
        cli_json["files"]["componentEntries"]["components/card.js"],
        json!(
            std::fs::canonicalize(root.join("components/card.js"))
                .unwrap()
                .display()
                .to_string()
        )
    );
    assert_eq!(
        cli_json["files"]["componentEntries"].as_object().unwrap().len(),
        2,
        "expected card + badge entries (not ghost): {:?}",
        cli_json["files"]["componentEntries"]
    );
    assert!(
        !cli_json["files"]["packageMounts"]
            .to_string()
            .contains("secret.txt")
    );
    assert_disk_mappings_readable(&cli_json);

    // Exact field-by-field parity with `notist lsp` `notist/evaluateDocument`.
    #[cfg(feature = "lsp")]
    {
        let doc_uri = url::Url::from_file_path(&doc_path).unwrap().to_string();
        let mut lsp = lsp_harness::Lsp::initialized(root);
        let diags = lsp.open(&doc_uri, 1, doc_src);
        assert_eq!(diags["params"]["diagnostics"], json!([]));
        let lsp_resp = lsp.request(10, "notist/evaluateDocument", json!({ "uri": doc_uri }));
        assert_eval_matches_lsp(&cli_json, &lsp_resp["result"]);
    }
}

#[test]
fn eval_multi_member_workspace_matches_lsp_and_maps_disk_files() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path();

    std::fs::write(
        ws.join("Notist.toml"),
        "[workspace]\nmembers = [\"book\", \"website\", \"book/_components/item_tree\", \"packages/layout\"]\n",
    )
    .unwrap();

    // Shared layout package
    let layout = ws.join("packages/layout");
    std::fs::create_dir_all(&layout).unwrap();
    std::fs::write(layout.join("Notist.toml"), "[package]\nname = \"layout\"\n").unwrap();
    std::fs::write(layout.join("lib.not"), "struct Center;\n").unwrap();

    // Member 1: `book`
    let book = ws.join("book");
    std::fs::create_dir_all(book.join("understand/assets")).unwrap();
    std::fs::create_dir_all(book.join("shared")).unwrap();
    std::fs::create_dir_all(book.join("notes")).unwrap();
    std::fs::create_dir_all(book.join("_components/ranim/example")).unwrap();
    std::fs::create_dir_all(book.join("_components/item_tree/components/item_tree")).unwrap();
    std::fs::create_dir_all(book.join("_components/item_tree/assets")).unwrap();

    std::fs::write(
        book.join("Notist.toml"),
        "[package]\nname = \"book\"\n\n[dependencies]\nitem_tree = { path = \"_components/item_tree\" }\nlayout = { path = \"../packages/layout\" }\n",
    )
    .unwrap();

    // Local component inside `book` (`_components/ranim/example/index.js` + helper)
    std::fs::write(
        book.join("_components/ranim/lib.not"),
        "fn example(name: String, data: Path) -> Block;\nfn missing(name: String) -> Block;\n",
    )
    .unwrap();
    std::fs::write(
        book.join("_components/ranim/example/index.js"),
        "import { label } from './helper.js';\nexport default class extends HTMLElement { connectedCallback() { this.textContent = label(); } }\n",
    )
    .unwrap();
    std::fs::write(
        book.join("_components/ranim/example/helper.js"),
        "export const label = () => 'v1';\n",
    )
    .unwrap();

    // Path dependency package component + package asset
    std::fs::write(
        book.join("_components/item_tree/Notist.toml"),
        "[package]\nname = \"item_tree\"\n",
    )
    .unwrap();
    std::fs::write(
        book.join("_components/item_tree/lib.not"),
        "fn item_tree(title: String) -> Block;\nfn logo() -> Inline { image(p\"./assets/tree.svg\", \"Tree\") }\n",
    )
    .unwrap();
    std::fs::write(
        book.join("_components/item_tree/components/item_tree/index.js"),
        "export default class extends HTMLElement {}\n",
    )
    .unwrap();
    std::fs::write(
        book.join("_components/item_tree/assets/tree.svg"),
        "<svg>tree</svg>",
    )
    .unwrap();

    std::fs::write(book.join("understand/assets/diagram.png"), b"png").unwrap();
    std::fs::write(book.join("shared/data.json"), br#"{"ok":true}"#).unwrap();
    std::fs::write(book.join("notes/glossary.md"), "# Glossary\n\n## Term\n").unwrap();

    // Member 2: `website` (must stay isolated from `book`)
    let website = ws.join("website");
    std::fs::create_dir_all(&website).unwrap();
    std::fs::write(website.join("Notist.toml"), "[package]\nname = \"website\"\n").unwrap();
    std::fs::write(website.join("index.md"), "# Website\n").unwrap();

    let doc_path = book.join("understand/demo.md");
    let doc_src = r#"#import "../_components/ranim/lib.not" as ranim
#import "item_tree" as tree
#import "layout": Center

# Workspace Member Demo

See [[glossary#Term]] and #tree.logo().

@Center
#ranim.example("scene-a", p"../shared/data.json")

#ranim.missing("scene-b")

#tree.item_tree("root")

![Diagram](assets/diagram.png)
"#;
    std::fs::write(&doc_path, doc_src).unwrap();

    let (ok, cli_json, stderr) = run_eval(ws, &["eval", "--offline", "book/understand/demo.md"]);
    assert!(ok, "expected exit 0, stderr: {stderr}, json: {cli_json}");
    assert_eq!(cli_json["error"], Value::Null);
    assert_eq!(cli_json["title"], json!("Workspace Member Demo"));
    assert_eq!(cli_json["manifest"]["vrootPrefix"], json!("book"));
    assert_eq!(
        cli_json["manifest"]["wikilinkHrefs"]["glossary#Term"],
        json!("../notes/glossary.md#term")
    );
    assert!(cli_json["manifest"]["layoutModuleKey"].is_string());

    let canon_ws = std::fs::canonicalize(ws).unwrap();
    let canon_book = std::fs::canonicalize(&book).unwrap();
    assert_eq!(
        cli_json["files"]["workspaceRoot"],
        json!(canon_ws.display().to_string())
    );
    assert_eq!(
        cli_json["files"]["projectRoot"],
        json!(canon_book.display().to_string())
    );
    assert_eq!(
        cli_json["files"]["docPath"],
        json!(std::fs::canonicalize(&doc_path).unwrap().display().to_string())
    );
    assert_eq!(cli_json["files"]["docRelPath"], json!("understand/demo.md"));

    // Local component entry key carries `book/` prefix, while disk path resolves to real file.
    assert_eq!(
        cli_json["files"]["componentEntries"]["book/_components/ranim/example/index.js"],
        json!(
            std::fs::canonicalize(book.join("_components/ranim/example/index.js"))
                .unwrap()
                .display()
                .to_string()
        )
    );
    assert_disk_mappings_readable(&cli_json);

    // Exact field-by-field parity with `notist lsp` initialized at workspace root `ws`.
    #[cfg(feature = "lsp")]
    {
        let doc_uri = url::Url::from_file_path(&doc_path).unwrap().to_string();
        let mut lsp = lsp_harness::Lsp::initialized(ws);
        let diags = lsp.open(&doc_uri, 1, doc_src);
        assert_eq!(diags["params"]["diagnostics"], json!([]));
        let lsp_resp = lsp.request(11, "notist/evaluateDocument", json!({ "uri": doc_uri }));
        assert_eval_matches_lsp(&cli_json, &lsp_resp["result"]);
    }
}

#[test]
fn eval_error_documents_emit_valid_json_and_nonzero_exit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("Notist.toml"), "[package]\nname = \"err-demo\"\n").unwrap();

    // 1. Type / eval error
    std::fs::write(root.join("broken.md"), "# Broken\n\n#unknown_symbol()\n").unwrap();
    let (ok, json_out, _) = run_eval(root, &["eval", "--offline", "broken.md"]);
    assert!(!ok, "broken doc must exit non-zero");
    assert_eq!(json_out["irVersion"], json!(1));
    assert_eq!(json_out["ir"], Value::Null);
    assert!(json_out["error"].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(json_out["files"]["docRelPath"], json!("broken.md"));

    // 2. Missing import
    std::fs::write(
        root.join("missing_import.md"),
        "#import \"./nope.not\" as nope\n\n# Missing\n",
    )
    .unwrap();
    let (ok, json_out, _) = run_eval(root, &["eval", "--offline", "missing_import.md"]);
    assert!(!ok, "missing import doc must exit non-zero");
    assert!(json_out["error"].is_string());
    assert!(
        !json_out["missingImports"].as_array().unwrap().is_empty(),
        "expected missingImports: {json_out}"
    );

    // 3. Missing runtime data file
    std::fs::write(
        root.join("missing_data.md"),
        "# Missing Data\n\n#para(text(read_text(p\"./does-not-exist.txt\")))\n",
    )
    .unwrap();
    let (ok, json_out, _) = run_eval(root, &["eval", "--offline", "missing_data.md"]);
    assert!(!ok, "missing data doc must exit non-zero");
    assert!(json_out["error"].is_string());
    assert!(
        !json_out["missingData"].as_array().unwrap().is_empty(),
        "expected missingData: {json_out}"
    );

    // 4. Non-existent target file
    let (ok, json_out, _) = run_eval(root, &["eval", "--offline", "nonexistent.md"]);
    assert!(!ok, "nonexistent doc must exit non-zero");
    assert_eq!(json_out["ir"], Value::Null);
    assert!(json_out["error"].as_str().is_some_and(|s| !s.is_empty()));
}

#[test]
fn eval_supports_explicit_config_flag() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let pkg = root.join("custom_pkg");
    std::fs::create_dir_all(pkg.join("notes")).unwrap();
    std::fs::write(pkg.join("Notist.toml"), "[package]\nname = \"custom\"\n").unwrap();
    std::fs::write(pkg.join("notes/ref.md"), "# Ref\n").unwrap();
    std::fs::write(pkg.join("doc.md"), "# Configured\n\nLink [[ref]].\n").unwrap();

    let (ok, json_out, stderr) = run_eval(
        root,
        &[
            "eval",
            "--offline",
            "--config",
            "custom_pkg/Notist.toml",
            "custom_pkg/doc.md",
        ],
    );
    assert!(ok, "stderr: {stderr}, json: {json_out}");
    assert_eq!(json_out["error"], Value::Null);
    assert_eq!(json_out["title"], json!("Configured"));
    assert_eq!(
        json_out["manifest"]["wikilinkHrefs"]["ref"],
        json!("./notes/ref.md")
    );
    assert_eq!(json_out["files"]["docRelPath"], json!("doc.md"));
}
