#![cfg(all(not(target_arch = "wasm32"), feature = "lsp"))]
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

struct Lsp {
    child: Child,
    stdin: ChildStdin,
    messages: Receiver<Value>,
}

impl Lsp {
    fn new(cwd: &Path) -> Self {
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
        Self {
            child,
            stdin,
            messages: rx,
        }
    }

    fn initialized(cwd: &Path) -> Self {
        Self::initialized_with_capabilities(cwd, json!({}))
    }

    fn initialized_with_capabilities(cwd: &Path, capabilities: Value) -> Self {
        let mut server = Self::new(cwd);
        let root_uri = url::Url::from_directory_path(cwd).unwrap().to_string();
        let init = server.request(
            1,
            "initialize",
            json!({"rootUri": root_uri, "capabilities": capabilities}),
        );
        assert_eq!(
            init["result"]["capabilities"]["completionProvider"]["triggerCharacters"],
            json!(["#", "@", ".", "/", "\"", "(", "["])
        );
        assert_eq!(init["result"]["capabilities"]["textDocumentSync"], json!(2));
        assert_eq!(init["result"]["capabilities"]["referencesProvider"], json!(true));
        assert_eq!(init["result"]["capabilities"]["workspaceSymbolProvider"], json!(true));
        assert_eq!(
            init["result"]["capabilities"]["renameProvider"]["prepareProvider"],
            json!(true)
        );
        assert_eq!(
            init["result"]["capabilities"]["codeActionProvider"]["codeActionKinds"],
            json!(["quickfix"])
        );
        assert_eq!(
            init["result"]["capabilities"]["signatureHelpProvider"]["triggerCharacters"],
            json!(["(", ","])
        );
        assert_eq!(
            init["result"]["capabilities"]["semanticTokensProvider"]["full"],
            json!(true)
        );
        assert_eq!(
            init["result"]["capabilities"]["experimental"]["notist"],
            json!({
                "protocolVersion": 1,
                "editorDecor": true,
                "evalWidgets": true,
                "evalWidgetsIr": true,
                "evaluateDocument": true,
                "inspectDocument": true,
                "readPackageAsset": true,
                "readVirtualDocument": true
            })
        );
        server.send(json!({"jsonrpc":"2.0","method":"initialized","params":{}}));
        server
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
                .recv_timeout(Duration::from_secs(10))
                .expect("LSP response timeout");
            // Automatically acknowledge server->client `window/workDoneProgress/create` requests.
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

    fn change_incremental(&mut self, uri: &str, version: i32, changes: Value) -> Value {
        self.send(json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": { "uri": uri, "version": version },
                "contentChanges": changes
            }
        }));
        self.diagnostics(uri, version)
    }

    fn close(&mut self, uri: &str) {
        self.send(json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didClose",
            "params": {
                "textDocument": { "uri": uri }
            }
        }));
    }

    fn watched_files_changed(&mut self) {
        self.watched_files_changed_events(json!([]));
    }

    fn watched_files_changed_events(&mut self, changes: Value) {
        self.send(json!({
            "jsonrpc": "2.0",
            "method": "workspace/didChangeWatchedFiles",
            "params": { "changes": changes }
        }));
    }

    fn diagnostics_any_version(&mut self, uri: &str) -> Value {
        self.until(|msg| {
            msg["method"] == "textDocument/publishDiagnostics" && msg["params"]["uri"] == uri
        })
    }
}

impl Drop for Lsp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn render_eval_doc_full(
    resp: &Value,
    doc_path: &str,
    asset_base_url: Option<&str>,
    source: Option<&str>,
    source_map: bool,
    math_mode: Option<&str>,
) -> Value {
    let ir_json = serde_json::to_string(&resp["result"]["ir"]).expect("serialize ir");
    let mut opts = json!({
        "preset": "preview",
        "docPath": doc_path,
        "manifest": resp["result"]["manifest"],
        "sourceMap": source_map,
    });
    if let Some(base) = asset_base_url {
        opts["assetBaseUrl"] = json!(base);
    }
    if let Some(src) = source {
        opts["source"] = json!(src);
    }
    if let Some(mode) = math_mode {
        opts["mathMode"] = json!(mode);
    }
    let out = notist_html_wasm::render_document_core(&ir_json, &opts.to_string())
        .expect("render_document_core");
    serde_json::from_str(&out).expect("parse render_document_core output")
}

fn render_eval_doc_html(resp: &Value, doc_path: &str, asset_base_url: Option<&str>) -> String {
    render_eval_doc_full(resp, doc_path, asset_base_url, None, false, None)["html"]
        .as_str()
        .unwrap()
        .to_string()
}

fn render_eval_widgets(
    resp: &Value,
    doc_path: &str,
    asset_base_url: Option<&str>,
    math_mode: Option<&str>,
) -> Vec<Option<String>> {
    let mut opts = json!({
        "preset": "preview",
        "docPath": doc_path,
        "manifest": resp["result"]["manifest"],
    });
    if let Some(base) = asset_base_url {
        opts["assetBaseUrl"] = json!(base);
    }
    if let Some(mode) = math_mode {
        opts["mathMode"] = json!(mode);
    }
    let opts_json = opts.to_string();
    resp["result"]["widgets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| {
            let ir = w.get("ir").filter(|v| !v.is_null())?;
            let level = ir["level"].as_str()?;
            let val_json = serde_json::to_string(&ir["value"]).expect("serialize widget ir");
            let html = match level {
                "block" => notist_html_wasm::render_block_core(&val_json, &opts_json)
                    .expect("render_block_core"),
                "inline" => notist_html_wasm::render_inline_core(&val_json, &opts_json)
                    .expect("render_inline_core"),
                other => panic!("unexpected widget ir level: {other}"),
            };
            Some(html)
        })
        .collect()
}

fn read_message(reader: &mut impl BufRead) -> Option<Value> {
    let mut len = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some(rest) = trimmed.strip_prefix("Content-Length:") {
            len = rest.trim().parse::<usize>().ok();
        }
    }
    let len = len?;
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).ok()?;
    serde_json::from_slice(&buf).ok()
}

#[test]
fn constants_in_markdown_annotations() {
    let temp = tempfile::tempdir().unwrap();
    let module = temp.path().join("lib.not");
    std::fs::write(
        &module,
        "struct Scene { name: String }\nlet Cover = \"intro\";",
    )
    .unwrap();
    let uri = url::Url::from_file_path(temp.path().join("doc.md"))
        .unwrap()
        .to_string();
    let mut server = Lsp::initialized(temp.path());
    server.open(
        &uri,
        1,
        r#"#import "./lib.not" as slides
@slides.Scene { name: slides.Cover }
# Heading"#,
    );
    let pos = json!({"textDocument":{"uri":uri},"position":{"line":1,"character":31}});
    let items = server.request(2, "textDocument/completion", pos.clone());
    assert!(
        items["result"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "Cover" && item["detail"] == "let Cover: String")
    );
    let hover = server.request(3, "textDocument/hover", pos.clone());
    assert!(hover["result"].to_string().contains("let Cover: String"));
    let def = server.request(4, "textDocument/definition", pos);
    assert_eq!(
        def["result"]["uri"],
        url::Url::from_file_path(module).unwrap().as_str()
    );
    assert_eq!(def["result"]["range"]["start"]["line"], 1);
}

#[test]
fn completions_follow_imports_unsaved_overlays_and_utf16_edits() {
    let temp = tempfile::tempdir().unwrap();
    let module = temp.path().join("lib.not");
    std::fs::write(&module, "fn panel(title: Inline) -> Inline { strong(title) }").unwrap();
    let module_uri = url::Url::from_file_path(&module).unwrap().to_string();
    let doc_uri = url::Url::from_file_path(temp.path().join("doc.md"))
        .unwrap()
        .to_string();

    let mut server = Lsp::initialized(temp.path());
    server.open(
        &doc_uri,
        1,
        "#import \"./lib.not\" as widgets\n😀 #widgets.panel[Title]",
    );

    // Emoji 😀 is 2 UTF-16 code units; `😀 #widgets.pa` -> character 14 is inside `panel`
    let items = server.request(
        2,
        "textDocument/completion",
        json!({"textDocument":{"uri":doc_uri},"position":{"line":1,"character":14}}),
    );
    let panel = items["result"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["label"] == "panel")
        .expect("expected `panel` completion");
    assert_eq!(panel["kind"], 3); // FUNCTION
    assert!(panel["detail"].as_str().unwrap().contains("title: Inline"));
    assert_eq!(
        panel["textEdit"],
        json!({
            "range": {"start":{"line":1,"character":12},"end":{"line":1,"character":17}},
            "newText": "panel"
        })
    );

    // Dot completion after `#widgets.`
    server.change(&doc_uri, 2, "#import \"./lib.not\" as widgets\n#widgets.");
    let members = server.request(
        3,
        "textDocument/completion",
        json!({"textDocument":{"uri":doc_uri},"position":{"line":1,"character":9}}),
    );
    let arr = members["result"].as_array().unwrap();
    assert!(arr.iter().any(|item| item["label"] == "panel"));
    assert!(!arr.iter().any(|item| item["label"] == "strong"));

    // Unsaved overlay in `lib.notc` immediately replaces `panel` with `card`
    server.open(&module_uri, 1, "fn card(body: Block) -> Block { callout(\"tip\", body) }");
    let updated = server.request(
        4,
        "textDocument/completion",
        json!({"textDocument":{"uri":doc_uri},"position":{"line":1,"character":9}}),
    );
    let arr = updated["result"].as_array().unwrap();
    assert!(arr.iter().any(|item| item["label"] == "card"));
    assert!(!arr.iter().any(|item| item["label"] == "panel"));
}

#[test]
fn type_aware_method_completions_hover_and_goto_def_in_notc() {
    let temp = tempfile::tempdir().unwrap();
    let ui_path = temp.path().join("ui.not");
    std::fs::write(
        &ui_path,
        r#"fn decorate<C: Type>(content: C) -> C
where C == Inline || C == Block
{
    match C {
        Inline => strong(content),
        Block  => callout("note", content),
        _      => compile_error("unreachable"),
    }
}

fn Block.banner(self) -> Block {
    callout("banner", self)
}
"#,
    )
    .unwrap();
    let ui_uri = url::Url::from_file_path(&ui_path).unwrap().to_string();
    let main_uri = url::Url::from_file_path(temp.path().join("main.not"))
        .unwrap()
        .to_string();

    let mut server = Lsp::initialized(temp.path());
    let main_src = "import \"./ui.not\";\nfn run(doc: Block) -> Block {\n    let d = ui.decorate(doc);\n    d.\n}\n";
    server.open(&main_uri, 1, main_src);

    // 1. Hover on `ui.decorate` shows generic signature + where guard
    let hover = server.request(
        2,
        "textDocument/hover",
        json!({"textDocument":{"uri":main_uri},"position":{"line":2,"character":17}}),
    );
    let hover_val = hover["result"]["contents"]["value"].as_str().unwrap();
    assert!(hover_val.contains("fn decorate<C: Type>(content: C) -> C"));
    assert!(hover_val.contains("where C == Inline || C == Block"));

    // 2. Goto definition on `ui.decorate` jumps into `ui.notc` line 0
    let def = server.request(
        3,
        "textDocument/definition",
        json!({"textDocument":{"uri":main_uri},"position":{"line":2,"character":17}}),
    );
    assert_eq!(def["result"]["uri"], ui_uri);
    assert_eq!(def["result"]["range"]["start"]["line"], 0);

    // 3. Dot-completion on `d.` (inferred type `Block`) offers BOTH user method `banner` and built-in `sectionize`
    let methods = server.request(
        4,
        "textDocument/completion",
        json!({"textDocument":{"uri":main_uri},"position":{"line":3,"character":6}}),
    );
    let arr = methods["result"].as_array().unwrap();
    assert!(arr.iter().any(|item| item["label"] == "banner" && item["kind"] == 2));
    assert!(arr.iter().any(|item| item["label"] == "sectionize" && item["kind"] == 2));
    assert!(!arr.iter().any(|item| item["label"] == "rewrite"));
}

#[test]
fn diagnostics_publish_clear_and_symbols_survive_broken_imports() {
    let temp = tempfile::tempdir().unwrap();
    let uri = url::Url::from_file_path(temp.path().join("lib.not"))
        .unwrap()
        .to_string();
    let mut server = Lsp::initialized(temp.path());

    // Broken import still publishes diagnostics AND preserves document symbols + hover!
    let diags = server.open(
        &uri,
        1,
        "import \"./missing.not\";\nfn kept(x: Inline) -> Inline { strong(x) }\n",
    );
    let list = diags["params"]["diagnostics"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert!(list[0]["message"].as_str().unwrap().contains("missing.not"));

    let symbols = server.request(
        2,
        "textDocument/documentSymbol",
        json!({"textDocument":{"uri":uri}}),
    );
    assert_eq!(symbols["result"][0]["name"], "kept");

    let hover = server.request(
        3,
        "textDocument/hover",
        json!({"textDocument":{"uri":uri},"position":{"line":1,"character":4}}),
    );
    assert!(
        hover["result"]["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("fn kept(x: Inline) -> Inline")
    );

    // Fixing the file clears diagnostics
    let cleared = server.change(&uri, 2, "fn kept(x: Inline) -> Inline { strong(x) }\n");
    assert!(cleared["params"]["diagnostics"].as_array().unwrap().is_empty());
}

#[test]
fn document_outline_and_cross_document_anchor_definition() {
    let temp = tempfile::tempdir().unwrap();
    let target_path = temp.path().join("target.md");
    std::fs::write(
        &target_path,
        "# Guide\n\n@{ id: \"sec\" }\n## Target Section\n\nDetails.\n",
    )
    .unwrap();
    let target_uri = url::Url::from_file_path(&target_path).unwrap().to_string();
    let doc_uri = url::Url::from_file_path(temp.path().join("index.md"))
        .unwrap()
        .to_string();

    let mut server = Lsp::initialized(temp.path());
    server.open(&doc_uri, 1, "# Home\n\nRead [the section](./target.md#sec).\n");

    // Jump from link in `index.not` directly to `== Target Section` (line 3) in `target.not`
    let def = server.request(
        2,
        "textDocument/definition",
        json!({"textDocument":{"uri":doc_uri},"position":{"line":2,"character":8}}),
    );
    assert_eq!(def["result"]["uri"], target_uri);
    assert_eq!(def["result"]["range"]["start"]["line"], 3);

    // Nested heading outline for `target.not`
    server.open(
        &target_uri,
        1,
        "# Guide\n\n@{ id: \"sec\" }\n## Target Section\n\nDetails.\n",
    );
    let outline = server.request(
        3,
        "textDocument/documentSymbol",
        json!({"textDocument":{"uri":target_uri}}),
    );
    assert_eq!(outline["result"][0]["name"], "Guide");
    assert_eq!(outline["result"][0]["children"][0]["name"], "Target Section");
}

#[test]
fn incremental_sync_and_editor_decor_custom_request() {
    let temp = tempfile::tempdir().unwrap();
    let doc_uri = url::Url::from_file_path(temp.path().join("note.md"))
        .unwrap()
        .to_string();
    let mod_uri = url::Url::from_file_path(temp.path().join("lib.not"))
        .unwrap()
        .to_string();

    let mut server = Lsp::initialized(temp.path());
    server.open(&doc_uri, 1, "# 标题\n\n😀 **bold** text\n");

    let decor1 = server.request(2, "notist/editorDecor", json!({ "uri": doc_uri }));
    assert_eq!(decor1["result"]["version"], 1);
    let decors1 = decor1["result"]["decors"].as_array().unwrap();
    assert!(decors1.iter().any(|d| d["kind"]["type"] == "heading"));
    let strong1 = decors1
        .iter()
        .find(|d| d["kind"]["type"] == "strong")
        .expect("strong decor");
    // `# 标题\n\n` = 6 UTF-16 units; `😀 ` = 3 UTF-16 units -> `**bold**` starts at 9
    assert_eq!(strong1["span"], json!({ "from": 9, "to": 17 }));

    // Incremental UTF-16 edit: replace `bold` (line 2, chars 5..9) with `粗体`
    let diags = server.change_incremental(
        &doc_uri,
        2,
        json!([{
            "range": {
                "start": { "line": 2, "character": 5 },
                "end": { "line": 2, "character": 9 }
            },
            "text": "粗体"
        }]),
    );
    assert!(diags["params"]["diagnostics"].as_array().unwrap().is_empty());

    let decor2 = server.request(3, "notist/editorDecor", json!({ "uri": doc_uri }));
    assert_eq!(decor2["result"]["version"], 2);
    let strong2 = decor2["result"]["decors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["kind"]["type"] == "strong")
        .expect("updated strong decor");
    // `**粗体**` is 6 UTF-16 units -> [9, 15)
    assert_eq!(strong2["span"], json!({ "from": 9, "to": 15 }));

    // Inline text override works without touching open document state
    let inline_decor = server.request(
        4,
        "notist/editorDecor",
        json!({ "uri": doc_uri, "text": "*emph* $x^2$" }),
    );
    assert!(inline_decor["result"]["version"].is_null());
    assert!(
        inline_decor["result"]["decors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["kind"]["type"] == "emph")
    );
    assert_eq!(
        inline_decor["result"]["widget_slots"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // `.not` module files return empty decors
    server.open(&mod_uri, 1, "fn foo() -> Inline { text(\"ok\") }\n");
    let mod_decor = server.request(5, "notist/editorDecor", json!({ "uri": mod_uri }));
    assert_eq!(mod_decor["result"]["version"], 1);
    assert!(mod_decor["result"]["decors"].as_array().unwrap().is_empty());

    // Obsidian `%% ... %%` (inline + multiline block) & HTML `<!-- ... -->` comment decors
    let comment_md = "😀 %% hi %%\n\n%%\nblock\n%%\n\n`%%` <!-- html -->\n";
    let comment_decor = server.request(
        6,
        "notist/editorDecor",
        json!({ "uri": doc_uri, "text": comment_md }),
    );
    let comment_decors: Vec<_> = comment_decor["result"]["decors"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["kind"]["type"] == "comment")
        .collect();
    assert_eq!(comment_decors.len(), 3, "comment_decors: {comment_decors:?}");

    // 0: `%% hi %%` after `😀 ` (3 UTF-16 units) -> [3, 11)
    assert_eq!(comment_decors[0]["kind"], json!({ "type": "comment", "is_block": false }));
    assert_eq!(comment_decors[0]["span"], json!({ "from": 3, "to": 11 }));
    assert_eq!(
        comment_decors[0]["markers"],
        json!([{ "from": 3, "to": 5 }, { "from": 9, "to": 11 }])
    );
    assert_eq!(comment_decors[0]["content"], json!({ "from": 5, "to": 9 }));

    // 1: `%%\nblock\n%%` starts at UTF-16 offset 13 -> [13, 24)
    assert_eq!(comment_decors[1]["kind"], json!({ "type": "comment", "is_block": true }));
    assert_eq!(comment_decors[1]["span"], json!({ "from": 13, "to": 24 }));
    assert_eq!(
        comment_decors[1]["markers"],
        json!([{ "from": 13, "to": 15 }, { "from": 22, "to": 24 }])
    );
    assert_eq!(comment_decors[1]["content"], json!({ "from": 15, "to": 22 }));

    // 2: `<!-- html -->` (`%%` inside backticks must NOT produce a comment decor)
    assert_eq!(comment_decors[2]["kind"], json!({ "type": "comment", "is_block": false }));
    assert_eq!(comment_decors[2]["span"], json!({ "from": 31, "to": 44 }));
}

#[test]
fn eval_widgets_handles_disk_data_components_assets_and_isolation() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    std::fs::create_dir_all(root.join("modules/pele")).unwrap();
    std::fs::create_dir_all(root.join("data")).unwrap();
    std::fs::create_dir_all(root.join("notes")).unwrap();

    std::fs::write(
        root.join("modules/pele/lib.not"),
        r#"fn diagram(src: String) -> Block;
fn missing_js(src: String) -> Block;

fn show_ver() -> Inline {
    let v = read_text(p"../../data/version.txt");
    strong(text(v))
}
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("modules/pele/diagram.js"),
        "export default class PeleDiagram extends HTMLElement {}\n",
    )
    .unwrap();
    std::fs::write(root.join("data/version.txt"), "v1.0").unwrap();

    let doc_path = root.join("notes/arch.md");
    let doc_uri = url::Url::from_file_path(&doc_path).unwrap().to_string();

    let mut server = Lsp::initialized(root);
    server.open(
        &doc_uri,
        1,
        r#"#import "../modules/pele/lib.not" as pele

# Architecture

![Diagram](<../assets/arch 图.png>)

Status: #pele.show_ver()

$$E = mc^2$$

#pele.diagram("A -> B")

#pele.missing_js("X")

#pele.unknown_fn()
"#,
    );

    let res = server.request(
        2,
        "notist/evalWidgets",
        json!({
            "uri": doc_uri
        }),
    );
    let body = &res["result"];
    assert_eq!(body["version"], 1);
    assert_eq!(body["irVersion"], 1);

    let widgets = body["widgets"].as_array().unwrap();
    assert_eq!(widgets.len(), 6);
    let rendered_widgets = render_eval_widgets(
        &res,
        "notes/arch.md",
        Some("celestite-file://workspace/"),
        Some("raw"),
    );

    // 1. Local image rewritten with assetBaseUrl + data-notist-asset
    let img_html = rendered_widgets[0].as_deref().unwrap();
    assert!(
        img_html.contains("src=\"celestite-file://workspace/assets/arch%20%E5%9B%BE.png\""),
        "img html: {img_html}"
    );
    assert!(img_html.contains("data-notist-asset=\"assets/arch 图.png\""));
    assert!(img_html.contains("data-notist-src=\"../assets/arch 图.png\""));

    // 2. Inline function reading disk data file transparently
    let ver_html = rendered_widgets[1].as_deref().unwrap();
    assert!(ver_html.contains("<strong>v1.0</strong>"), "ver html: {ver_html}");

    // 3. Block math in raw mode
    let math_html = rendered_widgets[2].as_deref().unwrap();
    assert!(math_html.contains("class=\"notist-math\""));
    assert!(math_html.contains("data-math-block=\"true\""));
    assert!(math_html.contains("E = mc^2"));

    // 4. Web Component with existing JS entry on disk
    let diag_html = rendered_widgets[3].as_deref().unwrap();
    assert!(
        diag_html.contains("<notist-modules-pele-diagram"),
        "diag html: {diag_html}"
    );

    // 5. Web Component without JS entry on disk emits unified semantic fallback (aligned with HTML/SSG)
    let missing_js_html = rendered_widgets[4].as_deref().unwrap();
    assert!(
        missing_js_html.contains("class=\"notist-component notist-missing_js\"")
            && missing_js_html.contains("data-component=\"modules/pele/lib.not::missing_js\"")
            && !missing_js_html.contains("<notist-modules-pele-missing-js"),
        "missing_js html: {missing_js_html}"
    );

    // 6. Broken sibling call reports isolated error without breaking widgets 1..5
    assert!(widgets[5]["ir"].is_null());
    assert!(rendered_widgets[5].is_none());
    assert!(widgets[5]["error"].as_str().unwrap().contains("unknown_fn"));

    // Components metadata reports canonical tags & disk entryPath discovery
    let components = body["components"].as_array().unwrap();
    assert_eq!(components.len(), 2);
    let diagram_comp = components
        .iter()
        .find(|c| c["name"] == "diagram")
        .expect("diagram component");
    assert_eq!(diagram_comp["tag"], "notist-modules-pele-diagram");
    assert_eq!(diagram_comp["entryPath"], "modules/pele/diagram.js");
    assert_eq!(
        diagram_comp["scriptCandidates"],
        json!(["modules/pele/diagram.js", "modules/pele/diagram/index.js"])
    );

    let missing_comp = components
        .iter()
        .find(|c| c["name"] == "missing_js")
        .expect("missing_js component");
    assert_eq!(missing_comp["tag"], "notist-modules-pele-missing-js");
    assert!(missing_comp["entryPath"].is_null());

    // Mutating the on-disk data file is reflected on the next `notist/evalWidgets`
    // call (even without editing the document).
    std::fs::write(root.join("data/version.txt"), "v2.5-updated").unwrap();
    let res2 = server.request(3, "notist/evalWidgets", json!({ "uri": doc_uri }));
    let rendered_widgets2 = render_eval_widgets(&res2, "notes/arch.md", None, None);
    // Without `assetBaseUrl`, relative image keeps original target in `src`
    let img2 = rendered_widgets2[0].as_deref().unwrap();
    assert!(img2.contains("src=\"../assets/arch 图.png\""), "img2: {img2}");
    assert!(img2.contains("data-notist-asset=\"assets/arch 图.png\""));
    // Updated data file is reflected
    let ver2 = rendered_widgets2[1].as_deref().unwrap();
    assert!(
        ver2.contains("<strong>v2.5-updated</strong>"),
        "ver2: {ver2}"
    );
}

#[test]
fn full_vault_diagnostics_did_close_disk_fallback_and_progress() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::create_dir_all(root.join("target")).unwrap();

    let broken_path = root.join("broken.md");
    std::fs::write(
        &broken_path,
        "# Broken\n\n#unknown_call()\n\nSee [missing](./does_not_exist.md).\n",
    )
    .unwrap();
    let good_path = root.join("good.md");
    std::fs::write(&good_path, "# Good\n\nAll fine.\n").unwrap();
    // Ignored directory must never produce diagnostics
    std::fs::write(root.join("target/ignored.md"), "#unknown_in_target()\n").unwrap();

    let broken_uri = url::Url::from_file_path(&broken_path).unwrap().to_string();
    let ignored_uri = url::Url::from_file_path(root.join("target/ignored.md"))
        .unwrap()
        .to_string();

    let mut server = Lsp::initialized_with_capabilities(
        root,
        json!({ "window": { "workDoneProgress": true } }),
    );

    // Wait for background full-vault indexing to publish `broken.md` diagnostics
    // and emit `$/progress` end WITHOUT opening any file!
    let mut saw_broken = None;
    let mut saw_progress_end = false;
    while saw_broken.is_none() || !saw_progress_end {
        let msg = server.until(|m| {
            m["method"] == "textDocument/publishDiagnostics" || m["method"] == "$/progress"
        });
        if msg["method"] == "textDocument/publishDiagnostics" {
            let uri = msg["params"]["uri"].as_str().unwrap();
            assert_ne!(uri, ignored_uri, "ignored target/ file must not be indexed");
            if uri == broken_uri {
                saw_broken = Some(msg);
            }
        } else if msg["method"] == "$/progress"
            && msg["params"]["value"]["kind"] == "end"
        {
            saw_progress_end = true;
        }
    }

    let initial_diags = saw_broken.unwrap()["params"]["diagnostics"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(initial_diags.len(), 2, "diags: {initial_diags:?}");
    assert!(
        initial_diags
            .iter()
            .any(|d| d["severity"] == 1 && d["message"].as_str().unwrap().contains("unknown_call"))
    );
    assert!(
        initial_diags
            .iter()
            .any(|d| d["severity"] == 2 && d["source"] == "notist:link")
    );

    // Opening `broken.md` with fixed unsaved content clears its diagnostics
    let fixed = server.open(&broken_uri, 1, "# Fixed\n\nClean.\n");
    assert!(fixed["params"]["diagnostics"].as_array().unwrap().is_empty());

    // Closing `broken.md` WITHOUT saving reverts to disk and restores its real diagnostics!
    server.close(&broken_uri);
    let restored = server.diagnostics_any_version(&broken_uri);
    assert_eq!(restored["params"]["diagnostics"].as_array().unwrap().len(), 2);

    // Deleting `broken.md` from disk + watched-files notification clears diagnostics
    std::fs::remove_file(&broken_path).unwrap();
    server.watched_files_changed();
    let cleared = server.diagnostics_any_version(&broken_uri);
    assert!(cleared["params"]["diagnostics"].as_array().unwrap().is_empty());
}

#[test]
fn editing_not_module_updates_unopened_vault_dependents_and_slug_goto_definition() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    let lib_path = root.join("lib.not");
    std::fs::write(&lib_path, "fn greet(name: String) -> Inline { text(name) }\n").unwrap();
    let guide_path = root.join("guide.md");
    std::fs::write(
        &guide_path,
        "# Intro\n\n## 系统架构\n\nDetails.\n",
    )
    .unwrap();
    let consumer_path = root.join("consumer.md");
    std::fs::write(
        &consumer_path,
        "#import \"./lib.not\" as lib\n\nHello #lib.greet(\"world\") and [架构](./guide.md#系统架构).\n",
    )
    .unwrap();

    let lib_uri = url::Url::from_file_path(&lib_path).unwrap().to_string();
    let guide_uri = url::Url::from_file_path(&guide_path).unwrap().to_string();
    let consumer_uri = url::Url::from_file_path(&consumer_path).unwrap().to_string();

    let mut server = Lsp::initialized_with_capabilities(
        root,
        json!({ "window": { "workDoneProgress": true } }),
    );
    // Wait until initial background vault scan finishes so `consumer.md` is indexed
    server.until(|m| m["method"] == "$/progress" && m["params"]["value"]["kind"] == "end");

    // Break `lib.not`'s parameter type via unsaved overlay -> unopened `consumer.md`
    // immediately receives a type error diagnostic!
    server.open(&lib_uri, 1, "fn greet(n: Int) -> Inline { text(\"x\") }\n");
    let consumer_err = server.diagnostics_any_version(&consumer_uri);
    let errs = consumer_err["params"]["diagnostics"].as_array().unwrap();
    assert_eq!(errs.len(), 1, "expected 1 type error in unopened consumer.md: {errs:?}");
    assert_eq!(errs[0]["severity"], 1);

    // Fix `lib.not` back -> unopened `consumer.md` clears its diagnostic!
    server.change(&lib_uri, 2, "fn greet(name: String) -> Inline { text(name) }\n");
    let consumer_ok = server.diagnostics_any_version(&consumer_uri);
    assert!(consumer_ok["params"]["diagnostics"].as_array().unwrap().is_empty());

    // Open `consumer.md` and test goto-definition on auto-generated heading slug `#系统架构`
    server.open(
        &consumer_uri,
        1,
        "#import \"./lib.not\" as lib\n\nHello #lib.greet(\"world\") and [架构](./guide.md#系统架构).\n",
    );
    let def = server.request(
        2,
        "textDocument/definition",
        json!({"textDocument":{"uri":consumer_uri},"position":{"line":2,"character":31}}),
    );
    assert_eq!(def["result"]["uri"], guide_uri);
    assert_eq!(def["result"]["range"]["start"]["line"], 2);
}

#[test]
fn notist_toml_replacements_apply_in_lsp_eval_widgets() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    std::fs::create_dir_all(root.join("lib")).unwrap();
    std::fs::write(
        root.join("Notist.toml"),
        r#"[package]
name = "demo"

[[extensions]]
kind = "replace"
imports = { custom = "lib/custom_math.not" }
from = "notist.math"
to = "custom.math"
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("lib/custom_math.not"),
        r#"fn math<C: Type = Inline>(source: String) -> C
where C == Inline || C == Block
{
    match C {
        Inline => strong(text(source)),
        Block => para(strong(text(source))),
        _ => compile_error("unreachable"),
    }
}
"#,
    )
    .unwrap();

    let doc_uri = url::Url::from_file_path(root.join("doc.md"))
        .unwrap()
        .to_string();

    let mut server = Lsp::initialized(root);
    server.open(&doc_uri, 1, "# Math\n\nInline $a + b$.\n");

    let res = server.request(2, "notist/evalWidgets", json!({ "uri": doc_uri }));
    let rendered = render_eval_widgets(&res, "doc.md", None, None);
    assert_eq!(rendered.len(), 1);
    let html = rendered[0].as_deref().unwrap();
    assert!(
        html.contains("<strong>a + b</strong>"),
        "expected replaced math output, got: {html}"
    );
}

#[test]
fn references_backlinks_and_workspace_symbols() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    let lib_path = root.join("lib.not");
    std::fs::write(
        &lib_path,
        "fn badge(kind: String, label: Inline) -> Inline {\n    let tag = kind;\n    strong(text(tag))\n}\n",
    )
    .unwrap();
    let guide_path = root.join("guide.md");
    std::fs::write(
        &guide_path,
        "# Guide\n\n## Architecture\n\nDetails here.\n",
    )
    .unwrap();
    let a_path = root.join("a.md");
    std::fs::write(
        &a_path,
        "#import \"./lib.not\" as lib\n\nSee [Guide](./guide.md) and [Arch](./guide.md#architecture).\n\n#lib.badge(\"info\", [A])\n",
    )
    .unwrap();
    let b_path = root.join("b.md");
    std::fs::write(
        &b_path,
        "#import \"./lib.not\" as lib\n\nAlso [Arch](./guide.md#architecture) and #lib.badge(\"ok\", [B]).\n",
    )
    .unwrap();

    let lib_uri = url::Url::from_file_path(&lib_path).unwrap().to_string();
    let guide_uri = url::Url::from_file_path(&guide_path).unwrap().to_string();
    let a_uri = url::Url::from_file_path(&a_path).unwrap().to_string();
    let b_uri = url::Url::from_file_path(&b_path).unwrap().to_string();

    let mut server = Lsp::initialized_with_capabilities(
        root,
        json!({ "window": { "workDoneProgress": true } }),
    );
    server.until(|m| m["method"] == "$/progress" && m["params"]["value"]["kind"] == "end");

    // 1. Find references on `fn badge` declaration in `lib.not` (with & without declaration)
    let refs_with_decl = server.request(
        2,
        "textDocument/references",
        json!({
            "textDocument": { "uri": lib_uri },
            "position": { "line": 0, "character": 4 },
            "context": { "includeDeclaration": true }
        }),
    );
    let locs = refs_with_decl["result"].as_array().unwrap();
    assert_eq!(locs.len(), 3, "expected decl + 2 calls: {locs:?}");
    assert!(locs.iter().any(|l| l["uri"] == lib_uri));
    assert!(locs.iter().any(|l| l["uri"] == a_uri));
    assert!(locs.iter().any(|l| l["uri"] == b_uri));

    let refs_no_decl = server.request(
        3,
        "textDocument/references",
        json!({
            "textDocument": { "uri": lib_uri },
            "position": { "line": 0, "character": 4 },
            "context": { "includeDeclaration": false }
        }),
    );
    let locs_no_decl = refs_no_decl["result"].as_array().unwrap();
    assert_eq!(locs_no_decl.len(), 2, "expected only 2 calls: {locs_no_decl:?}");
    assert!(!locs_no_decl.iter().any(|l| l["uri"] == lib_uri));

    // 2. Find references on local variable `tag` inside `lib.not`
    let local_refs = server.request(
        4,
        "textDocument/references",
        json!({
            "textDocument": { "uri": lib_uri },
            "position": { "line": 1, "character": 9 },
            "context": { "includeDeclaration": true }
        }),
    );
    let local_locs = local_refs["result"].as_array().unwrap();
    assert_eq!(local_locs.len(), 2, "expected let def + use: {local_locs:?}");
    assert!(local_locs.iter().all(|l| l["uri"] == lib_uri));

    // 3. Backlinks on `## Architecture` in `guide.md` -> finds links in both `a.md` and `b.md`
    let arch_backlinks = server.request(
        5,
        "textDocument/references",
        json!({
            "textDocument": { "uri": guide_uri },
            "position": { "line": 2, "character": 4 },
            "context": { "includeDeclaration": false }
        }),
    );
    let arch_locs = arch_backlinks["result"].as_array().unwrap();
    assert_eq!(arch_locs.len(), 2, "expected 2 backlinks to #architecture: {arch_locs:?}");
    assert!(arch_locs.iter().any(|l| l["uri"] == a_uri));
    assert!(arch_locs.iter().any(|l| l["uri"] == b_uri));

    // 4. Backlinks on H1 `# Guide` -> includes whole-doc link `[Guide](./guide.md)` from `a.md`
    let doc_backlinks = server.request(
        6,
        "textDocument/references",
        json!({
            "textDocument": { "uri": guide_uri },
            "position": { "line": 0, "character": 3 },
            "context": { "includeDeclaration": false }
        }),
    );
    let doc_locs = doc_backlinks["result"].as_array().unwrap();
    assert_eq!(doc_locs.len(), 1, "expected 1 doc backlink: {doc_locs:?}");
    assert_eq!(doc_locs[0]["uri"], a_uri);

    // 5. `workspace/symbol` searches both Markdown headings and `.not` functions
    let sym_arch = server.request(7, "workspace/symbol", json!({ "query": "arch" }));
    let arch_items = sym_arch["result"].as_array().unwrap();
    assert!(
        arch_items
            .iter()
            .any(|s| s["name"] == "Architecture" && s["location"]["uri"] == guide_uri),
        "arch workspace symbols: {arch_items:?}"
    );

    let sym_badge = server.request(8, "workspace/symbol", json!({ "query": "badge" }));
    let badge_items = sym_badge["result"].as_array().unwrap();
    assert!(
        badge_items
            .iter()
            .any(|s| s["name"] == "badge" && s["location"]["uri"] == lib_uri),
        "badge workspace symbols: {badge_items:?}"
    );
}

#[test]
fn signature_help_and_semantic_tokens_for_not_and_markdown() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    let ui_path = root.join("ui.not");
    let ui_src = "// UI helpers\nfn card(kind: String, title: String)[body: Block] -> Block {\n    let k = kind;\n    callout(k, body)\n}\n";
    std::fs::write(&ui_path, ui_src).unwrap();
    let ui_uri = url::Url::from_file_path(&ui_path).unwrap().to_string();
    let doc_uri = url::Url::from_file_path(root.join("doc.md"))
        .unwrap()
        .to_string();

    let mut server = Lsp::initialized(root);
    let doc_src = "#import \"./ui.not\" as ui\n\nPlain prose (hello, world).\n\n#ui.card(\"tip\", \n";
    server.open(&doc_uri, 1, doc_src);
    server.open(&ui_uri, 1, ui_src);

    // 1. Signature help inside `#ui.card("tip", ` -> activeParameter == 1 (`title: String`)
    let sig = server.request(
        2,
        "textDocument/signatureHelp",
        json!({"textDocument":{"uri":doc_uri},"position":{"line":4,"character":16}}),
    );
    let sig_info = &sig["result"]["signatures"][0];
    assert!(
        sig_info["label"]
            .as_str()
            .unwrap()
            .contains("fn card(kind: String, title: String)"),
        "label: {:?}",
        sig_info["label"]
    );
    assert_eq!(sig["result"]["activeParameter"], 1);
    assert_eq!(sig_info["parameters"].as_array().unwrap().len(), 3);
    assert_eq!(sig_info["parameters"][1]["label"], "title: String");
    assert_eq!(sig_info["parameters"][2]["label"], "body: Block");

    // 2. Plain Markdown parenthetical prose must NOT trigger signature help
    let prose_sig = server.request(
        3,
        "textDocument/signatureHelp",
        json!({"textDocument":{"uri":doc_uri},"position":{"line":2,"character":20}}),
    );
    assert!(prose_sig["result"].is_null());

    // 3. Signature help inside `.not` for built-in `callout(k, body)` at 2nd arg
    let not_sig = server.request(
        4,
        "textDocument/signatureHelp",
        json!({"textDocument":{"uri":ui_uri},"position":{"line":3,"character":16}}),
    );
    assert!(
        not_sig["result"]["signatures"][0]["label"]
            .as_str()
            .unwrap()
            .contains("callout")
    );
    assert_eq!(not_sig["result"]["activeParameter"], 1);

    // 4. Semantic tokens for `.not` include comment (9), keyword (0), function (2),
    //    type (1), parameter (5), variable (6)
    let ui_tokens = server.request(
        5,
        "textDocument/semanticTokens/full",
        json!({"textDocument":{"uri":ui_uri}}),
    );
    let ui_data = ui_tokens["result"]["data"].as_array().unwrap();
    assert!(!ui_data.is_empty() && ui_data.len() % 5 == 0);
    let token_types: Vec<u64> = ui_data
        .chunks_exact(5)
        .map(|c| c[3].as_u64().unwrap())
        .collect();
    assert!(token_types.contains(&9), "expected COMMENT token: {token_types:?}");
    assert!(token_types.contains(&0), "expected KEYWORD token: {token_types:?}");
    assert!(token_types.contains(&2), "expected FUNCTION token: {token_types:?}");
    assert!(token_types.contains(&1), "expected TYPE token: {token_types:?}");
    assert!(token_types.contains(&5), "expected PARAMETER token: {token_types:?}");
    assert!(token_types.contains(&6), "expected VARIABLE token: {token_types:?}");

    // 5. Semantic tokens for `.md` highlight `#import` alias & `#ui.card` call
    server.change(
        &doc_uri,
        2,
        "#import \"./ui.not\" as ui\n\n#ui.card(\"tip\", \"Title\")[\nHello\n]\n",
    );
    let md_tokens = server.request(
        6,
        "textDocument/semanticTokens/full",
        json!({"textDocument":{"uri":doc_uri}}),
    );
    let md_data = md_tokens["result"]["data"].as_array().unwrap();
    let md_types: Vec<u64> = md_data
        .chunks_exact(5)
        .map(|c| c[3].as_u64().unwrap())
        .collect();
    assert!(md_types.contains(&4), "expected NAMESPACE token in .md: {md_types:?}");
    assert!(md_types.contains(&2), "expected FUNCTION token in .md: {md_types:?}");
}

#[test]
fn path_import_and_anchor_completions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    std::fs::create_dir_all(root.join("modules/pele")).unwrap();
    std::fs::create_dir_all(root.join("notes")).unwrap();
    std::fs::write(
        root.join("modules/pele/lib.not"),
        "fn diagram(src: String) -> Block;\n",
    )
    .unwrap();
    std::fs::write(
        root.join("notes/guide.md"),
        "# Guide\n\n@{ id: \"custom-sec\" }\n## Custom\n\n## System Architecture\n",
    )
    .unwrap();
    let doc_path = root.join("notes/doc.md");
    let doc_uri = url::Url::from_file_path(&doc_path).unwrap().to_string();

    let mut server = Lsp::initialized_with_capabilities(
        root,
        json!({ "window": { "workDoneProgress": true } }),
    );
    server.until(|m| m["method"] == "$/progress" && m["params"]["value"]["kind"] == "end");

    // 1. `#import "../` suggests `../modules/pele/lib.not` (kind FILE == 17)
    server.open(&doc_uri, 1, "#import \"../\"\n\nSee [Guide](./) and [Arch](./guide.md#)\n");
    let import_items = server.request(
        2,
        "textDocument/completion",
        json!({"textDocument":{"uri":doc_uri},"position":{"line":0,"character":12}}),
    );
    let import_arr = import_items["result"].as_array().unwrap();
    let pele_item = import_arr
        .iter()
        .find(|i| i["label"] == "../modules/pele/lib.not")
        .expect("expected relative .not path completion");
    assert_eq!(pele_item["kind"], 17); // FILE

    // 2. `[Guide](./` suggests `./guide.md` (kind FILE == 17)
    let link_items = server.request(
        3,
        "textDocument/completion",
        json!({"textDocument":{"uri":doc_uri},"position":{"line":2,"character":14}}),
    );
    let link_arr = link_items["result"].as_array().unwrap();
    assert!(
        link_arr
            .iter()
            .any(|i| i["label"] == "./guide.md" && i["kind"] == 17),
        "link path items: {link_arr:?}"
    );

    // 3. `[Arch](./guide.md#` suggests both `@(id: "custom-sec")` and auto `system-architecture`
    let anchor_items = server.request(
        4,
        "textDocument/completion",
        json!({"textDocument":{"uri":doc_uri},"position":{"line":2,"character":38}}),
    );
    let anchor_arr = anchor_items["result"].as_array().unwrap();
    assert!(
        anchor_arr
            .iter()
            .any(|i| i["label"] == "custom-sec" && i["kind"] == 18),
        "expected custom-sec anchor: {anchor_arr:?}"
    );
    assert!(
        anchor_arr
            .iter()
            .any(|i| i["label"] == "system-architecture" && i["kind"] == 18),
        "expected system-architecture anchor: {anchor_arr:?}"
    );
    // Must not mix in `#` code builtins like `strong`
    assert!(!anchor_arr.iter().any(|i| i["label"] == "strong"));
}

#[test]
fn rename_and_auto_import_code_actions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    std::fs::create_dir_all(root.join("modules/pele")).unwrap();
    std::fs::create_dir_all(root.join("notes")).unwrap();

    let pele_path = root.join("modules/pele/lib.not");
    std::fs::write(
        &pele_path,
        "fn diagram(src: String) -> Block;\n",
    )
    .unwrap();
    let guide_path = root.join("notes/guide.md");
    std::fs::write(
        &guide_path,
        "# Guide\n\n@{ id: \"old-sec\" }\n## Section\n",
    )
    .unwrap();
    let a_path = root.join("notes/a.md");
    std::fs::write(
        &a_path,
        "#import \"../modules/pele/lib.not\" as pele\n\nSee [sec](./guide.md#old-sec).\n\n#pele.diagram(\"A\")\n",
    )
    .unwrap();
    let b_path = root.join("notes/b.md");
    std::fs::write(&b_path, "# Draft\n\n#pele.diagram(\"B\")\n").unwrap();
    let c_path = root.join("notes/c.md");
    std::fs::write(&c_path, "# Draft C\n\n#diagram(\"C\")\n").unwrap();

    let pele_uri = url::Url::from_file_path(&pele_path).unwrap().to_string();
    let guide_uri = url::Url::from_file_path(&guide_path).unwrap().to_string();
    let a_uri = url::Url::from_file_path(&a_path).unwrap().to_string();
    let b_uri = url::Url::from_file_path(&b_path).unwrap().to_string();
    let c_uri = url::Url::from_file_path(&c_path).unwrap().to_string();

    let mut server = Lsp::initialized_with_capabilities(
        root,
        json!({ "window": { "workDoneProgress": true } }),
    );
    server.until(|m| m["method"] == "$/progress" && m["params"]["value"]["kind"] == "end");

    // 1. `prepareRename` + `rename` on `fn diagram` in `modules/pele/lib.not`
    let prep = server.request(
        2,
        "textDocument/prepareRename",
        json!({"textDocument":{"uri":pele_uri},"position":{"line":0,"character":5}}),
    );
    assert_eq!(prep["result"]["placeholder"], "diagram");

    let renamed = server.request(
        3,
        "textDocument/rename",
        json!({
            "textDocument": { "uri": pele_uri },
            "position": { "line": 0, "character": 5 },
            "newName": "chart"
        }),
    );
    let changes = renamed["result"]["changes"].as_object().unwrap();
    assert_eq!(changes[&pele_uri][0]["newText"], "chart");
    assert_eq!(changes[&a_uri][0]["newText"], "chart");

    // Invalid identifier is rejected cleanly with JSON-RPC error
    let bad_rename = server.request(
        4,
        "textDocument/rename",
        json!({
            "textDocument": { "uri": pele_uri },
            "position": { "line": 0, "character": 5 },
            "newName": "fn"
        }),
    );
    assert!(bad_rename["error"].is_object());

    // 2. `prepareRename` + `rename` on explicit `@(id: "old-sec")` updates both `guide.md` and `a.md`
    let prep_anchor = server.request(
        5,
        "textDocument/prepareRename",
        json!({"textDocument":{"uri":guide_uri},"position":{"line":2,"character":9}}),
    );
    assert_eq!(prep_anchor["result"]["placeholder"], "old-sec");

    let renamed_anchor = server.request(
        6,
        "textDocument/rename",
        json!({
            "textDocument": { "uri": guide_uri },
            "position": { "line": 2, "character": 9 },
            "newName": "new-sec"
        }),
    );
    let anchor_changes = renamed_anchor["result"]["changes"].as_object().unwrap();
    assert_eq!(anchor_changes[&guide_uri][0]["newText"], "new-sec");
    assert_eq!(anchor_changes[&a_uri][0]["newText"], "new-sec");

    // 3. Auto-import `codeAction` for unknown module `#pele.diagram("B")` in `notes/b.md`
    let actions_mod = server.request(
        7,
        "textDocument/codeAction",
        json!({
            "textDocument": { "uri": b_uri },
            "range": {
                "start": { "line": 2, "character": 1 },
                "end": { "line": 2, "character": 5 }
            },
            "context": { "diagnostics": [] }
        }),
    );
    let mod_acts = actions_mod["result"].as_array().unwrap();
    let import_pele = mod_acts
        .iter()
        .find(|a| a["title"].as_str().unwrap().contains("Import module `pele`"))
        .expect("expected auto-import module quickfix");
    assert_eq!(import_pele["kind"], "quickfix");
    assert_eq!(import_pele["isPreferred"], true);
    let edit_text = import_pele["edit"]["changes"][&b_uri][0]["newText"]
        .as_str()
        .unwrap();
    assert!(
        edit_text.contains("#import \"../modules/pele/lib.not\" as pele"),
        "edit_text: {edit_text:?}"
    );

    // 4. Auto-import `codeAction` for unknown function `#diagram("C")` in `notes/c.md`
    let actions_fn = server.request(
        8,
        "textDocument/codeAction",
        json!({
            "textDocument": { "uri": c_uri },
            "range": {
                "start": { "line": 2, "character": 1 },
                "end": { "line": 2, "character": 8 }
            },
            "context": { "diagnostics": [] }
        }),
    );
    let fn_acts = actions_fn["result"].as_array().unwrap();
    let import_fn = fn_acts
        .iter()
        .find(|a| a["title"].as_str().unwrap().contains("Import `diagram`"))
        .expect("expected auto-import function quickfix");
    let fn_edit_text = import_fn["edit"]["changes"][&c_uri][0]["newText"]
        .as_str()
        .unwrap();
    assert!(
        fn_edit_text.contains("#import \"../modules/pele/lib.not\": diagram"),
        "fn_edit_text: {fn_edit_text:?}"
    );
}

#[test]
fn lsp_diagnostics_align_with_check_for_images_compile_error_and_replacements() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    std::fs::write(root.join("ok.png"), "png").unwrap();
    std::fs::write(
        root.join("lib.not"),
        r#"fn only_inline<C: Type>() -> Inline {
    match C {
        Inline => text("ok"),
        _ => compile_error("only Inline supported"),
    }
}
"#,
    )
    .unwrap();
    let manifest_path = root.join("Notist.toml");
    std::fs::write(
        &manifest_path,
        r#"[package]
name = "diag-demo"

[[extensions]]
kind = "replace"
imports = { bad = "./missing_rep.not" }
from = "notist.math"
to = "bad.math"
"#,
    )
    .unwrap();

    let doc_path = root.join("doc.md");
    let doc_src = r#"#import "./lib.not" as lib

# Demo

![ok](./ok.png)
![missing](./gone.png)
[broken](./nope.md)

#lib.only_inline<Int>()
"#;
    std::fs::write(&doc_path, doc_src).unwrap();

    let doc_uri = url::Url::from_file_path(&doc_path).unwrap().to_string();
    let lib_uri = url::Url::from_file_path(root.join("lib.not"))
        .unwrap()
        .to_string();
    let manifest_uri = url::Url::from_file_path(&manifest_path)
        .unwrap()
        .to_string();

    let mut server = Lsp::initialized(root);
    let doc_notif = server.open(&doc_uri, 1, doc_src);
    let diags = doc_notif["params"]["diagnostics"].as_array().unwrap();

    // 1. Missing image -> Error (severity 1, source "notist:image"), existing ok.png is clean
    assert!(
        diags.iter().any(|d| d["severity"] == 1
            && d["source"] == "notist:image"
            && d["message"].as_str().unwrap().contains("gone.png")),
        "expected missing image error in {diags:?}"
    );
    assert!(
        !diags
            .iter()
            .any(|d| d["message"].as_str().unwrap().contains("ok.png")),
        "existing image must not produce diagnostic: {diags:?}"
    );

    // 2. Broken local link -> Warning (severity 2, source "notist:link")
    assert!(
        diags.iter().any(|d| d["severity"] == 2
            && d["source"] == "notist:link"
            && d["message"].as_str().unwrap().contains("nope.md")),
        "expected broken link warning in {diags:?}"
    );

    // 3. Cross-module specialization `compile_error` -> Error with relatedInformation to `lib.not`
    let spec_diag = diags
        .iter()
        .find(|d| {
            d["severity"] == 1
                && d["source"] == "notc:type"
                && d["message"]
                    .as_str()
                    .unwrap()
                    .contains("only Inline supported")
        })
        .unwrap_or_else(|| panic!("expected cross-module compile_error in {diags:?}"));
    let related = spec_diag["relatedInformation"].as_array().unwrap();
    assert_eq!(related[0]["location"]["uri"], lib_uri);

    // 4. Invalid `Notist.toml` replacement -> Error published on `Notist.toml`
    let manifest_notif = server.diagnostics_any_version(&manifest_uri);
    let manifest_diags = manifest_notif["params"]["diagnostics"].as_array().unwrap();
    assert!(
        manifest_diags.iter().any(|d| d["severity"] == 1
            && d["source"] == "notist:replacement"
            && d["message"].as_str().unwrap().contains("missing_rep.not")),
        "expected replacement error on Notist.toml, got: {manifest_diags:?}"
    );
}

#[test]
fn lsp_render_document_supports_live_edits_source_map_assets_components_and_inline_text() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("notes")).unwrap();
    std::fs::create_dir_all(root.join("lib")).unwrap();
    std::fs::create_dir_all(root.join("data")).unwrap();

    std::fs::write(root.join("data/version.txt"), "v1.0").unwrap();
    std::fs::write(root.join("lib/card.js"), "export default class Card extends HTMLElement {}").unwrap();
    std::fs::write(
        root.join("lib/ui.not"),
        r#"
fn card(title: String) -> Block;

fn banner() -> Block {
    let v = read_text(p"../data/version.txt");
    callout("tip", para(text("Version " + v)))
}
"#,
    )
    .unwrap();

    let doc_path = root.join("notes/doc.md");
    let doc_src = r#"#import "../lib/ui.not" as ui

# 中文标题

第一段文本。

#ui.banner()

#ui.card("Hello")

![图](../assets/demo.png)
"#;
    std::fs::write(&doc_path, doc_src).unwrap();

    let doc_uri = url::Url::from_file_path(&doc_path).unwrap().to_string();
    let ui_uri = url::Url::from_file_path(root.join("lib/ui.not"))
        .unwrap()
        .to_string();

    let mut server = Lsp::initialized(root);
    server.open(&doc_uri, 1, doc_src);

    let res = server.request(
        10,
        "notist/evaluateDocument",
        json!({ "uri": doc_uri }),
    );
    let result = &res["result"];
    assert_eq!(result["version"], 1);
    assert_eq!(result["title"], "中文标题");
    assert!(result["error"].is_null());
    let rendered = render_eval_doc_full(
        &res,
        "notes/doc.md",
        Some("https://webview.local/root"),
        Some(doc_src),
        true,
        Some("raw"),
    );
    let html = rendered["html"].as_str().expect("rendered html");
    assert!(html.contains("<h1"), "expected heading in {html}");
    assert!(html.contains("Version v1.0"), "expected data-driven banner in {html}");
    assert!(html.contains("data-notist-line=\"2\""), "expected 0-based heading line in {html}");
    assert!(html.contains("data-notist-start="), "expected UTF-16 start offset in {html}");
    assert!(
        html.contains("src=\"https://webview.local/root/assets/demo.png\""),
        "expected rewritten asset URL in {html}"
    );
    assert!(
        html.contains("notist-lib-card"),
        "expected custom web component tag in {html}"
    );

    let headings = rendered["headings"].as_array().unwrap();
    assert_eq!(headings.len(), 1);
    assert_eq!(headings[0]["level"], 1);
    assert_eq!(headings[0]["text"], "中文标题");
    assert_eq!(headings[0]["line"], 2);

    let components = result["manifest"]["components"].as_array().unwrap();
    assert_eq!(components.len(), 1);
    assert_eq!(components[0]["tag"], "notist-lib-card");
    assert_eq!(components[0]["entryPath"], "lib/card.js");

    // Live-editing the imported `.not` module updates `doc.md` preview immediately without saving!
    let ui_updated = r#"
fn card(title: String) -> Block;

fn banner() -> Block {
    callout("note", para(text("Live updated banner!")))
}
"#;
    server.open(&ui_uri, 1, ui_updated);
    let res2 = server.request(
        11,
        "notist/evaluateDocument",
        json!({ "uri": doc_uri }),
    );
    let html2 = render_eval_doc_html(&res2, "notes/doc.md", None);
    assert!(html2.contains("Live updated banner!"), "expected live .not edit in {html2}");

    // Inline `text` payload works even for an unopened `.nmd` document.
    let nmd_uri = url::Url::from_file_path(root.join("notes/scratch.nmd"))
        .unwrap()
        .to_string();
    let nmd_text = "# Scratch\n\nInline *preview*.";
    let res3 = server.request(
        12,
        "notist/evaluateDocument",
        json!({
            "uri": nmd_uri,
            "text": nmd_text
        }),
    );
    let html3 = render_eval_doc_full(&res3, "notes/scratch.nmd", None, Some(nmd_text), true, None)
        ["html"]
        .as_str()
        .expect("nmd html")
        .to_string();
    assert!(html3.contains("<em>preview</em>"), "expected markdown html in {html3}");
    assert_eq!(res3["result"]["title"], "Scratch");
}

#[test]
fn struct_data_and_nextgen_attrs_work_end_to_end_in_lsp() {
    let dir = tempfile::tempdir().unwrap();
    let meta_src = "\
struct Wide;
struct Tag(String);
struct Agent {
    human: Bool = false,
    prompt: String = \"\",
}

fn Agent.is_locked(self) -> Bool {
    self.human
}

fn check_agent(a: Agent) -> Bool {
    a.is_locked()
}
";
    let doc_src = "\
@!{ title: \"Spec\" }
#import \"./meta.not\" as meta
#import \"./meta.not\": Agent, Wide

@Wide
@meta.Tag(\"rust\")
@Agent { human: true }
# Heading

Email foo@bar.com and contact @Alice.
";
    let meta_path = dir.path().join("meta.not");
    let doc_path = dir.path().join("doc.md");
    std::fs::write(&meta_path, meta_src).unwrap();
    std::fs::write(&doc_path, doc_src).unwrap();
    let meta_uri = url::Url::from_file_path(&meta_path).unwrap().to_string();
    let doc_uri = url::Url::from_file_path(&doc_path).unwrap().to_string();

    let mut server = Lsp::initialized(dir.path());
    server.send(json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": {
            "textDocument": { "uri": meta_uri, "languageId": "not", "version": 1, "text": meta_src }
        }
    }));
    let meta_diags = server.diagnostics(&meta_uri, 1);
    assert!(
        meta_diags["params"]["diagnostics"].as_array().unwrap().is_empty(),
        "unexpected meta.not diagnostics: {meta_diags:?}"
    );

    server.send(json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": {
            "textDocument": { "uri": doc_uri, "languageId": "markdown", "version": 1, "text": doc_src }
        }
    }));
    let doc_diags = server.diagnostics(&doc_uri, 1);
    assert!(
        doc_diags["params"]["diagnostics"].as_array().unwrap().is_empty(),
        "unexpected doc.md diagnostics: {doc_diags:?}"
    );

    // 1. `documentSymbol` reports `SymbolKind::STRUCT` (23) for struct decls
    let syms = server.request(
        10,
        "textDocument/documentSymbol",
        json!({"textDocument": {"uri": meta_uri}}),
    );
    let sym_arr = syms["result"].as_array().unwrap();
    assert!(
        sym_arr.iter().any(|s| s["name"] == "Agent" && s["kind"] == 23),
        "expected Agent with SymbolKind::STRUCT (23): {sym_arr:?}"
    );

    // 2. Hover & Goto-definition on `@Agent { human: true }` (line 6, char 2) in `doc.md`
    let hover = server.request(
        11,
        "textDocument/hover",
        json!({"textDocument": {"uri": doc_uri}, "position": {"line": 6, "character": 2}}),
    );
    let hover_val = hover["result"]["contents"]["value"].as_str().unwrap();
    assert!(hover_val.contains("struct Agent {"), "hover: {hover_val}");

    let def = server.request(
        12,
        "textDocument/definition",
        json!({"textDocument": {"uri": doc_uri}, "position": {"line": 6, "character": 2}}),
    );
    assert_eq!(def["result"]["uri"], meta_uri);
    assert_eq!(def["result"]["range"]["start"]["line"], 2);

    // 3. `@` completion in `doc.md` (line 4, char 1 right after `@`)
    let at_comp = server.request(
        13,
        "textDocument/completion",
        json!({"textDocument": {"uri": doc_uri}, "position": {"line": 4, "character": 1}}),
    );
    let at_labels: Vec<&str> = at_comp["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["label"].as_str())
        .collect();
    assert!(at_labels.contains(&"Agent"), "at_labels: {at_labels:?}");
    assert!(at_labels.contains(&"Data"), "at_labels: {at_labels:?}");

    // 4. Dot-completion on `a.` in `meta.not` (line 12, char 6) offers struct fields + methods
    let dot_comp = server.request(
        14,
        "textDocument/completion",
        json!({"textDocument": {"uri": meta_uri}, "position": {"line": 12, "character": 6}}),
    );
    let dot_labels: Vec<&str> = dot_comp["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["label"].as_str())
        .collect();
    assert!(dot_labels.contains(&"human"), "dot_labels: {dot_labels:?}");
    assert!(dot_labels.contains(&"prompt"), "dot_labels: {dot_labels:?}");
    assert!(dot_labels.contains(&"is_locked"), "dot_labels: {dot_labels:?}");

    // 5. `notist/editorDecor` reports `notist_attr` for new syntax without flagging email/@Alice
    let decor = server.request(
        15,
        "notist/editorDecor",
        json!({ "uri": doc_uri }),
    );
    let decors = decor["result"]["decors"].as_array().unwrap();
    let attr_count = decors
        .iter()
        .filter(|d| d["kind"]["type"] == "notist-attr")
        .count();
    assert_eq!(attr_count, 4, "expected 4 NotistAttr decors (@!{{}}, @Wide, @meta.Tag, @Agent), got {decors:?}");
}

#[test]
fn lsp_builtin_packages_hover_definition_completion_and_cache_only_git() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repos_dir = root.join("repos");
    let work = repos_dir.join("cards-work");
    let bare = repos_dir.join("cards.git");
    let cache_dir = root.join("xdg-cache");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&cache_dir).unwrap();

    std::fs::write(work.join("Notist.toml"), "[package]\nname = \"cards\"\n").unwrap();
    std::fs::write(
        work.join("lib.not"),
        "/// Render a card component.\nfn card(title: String) -> Block;\n",
    )
    .unwrap();
    std::fs::write(
        work.join("theme.not"),
        "fn accent() -> String { \"blue\" }\n",
    )
    .unwrap();
    std::fs::create_dir_all(work.join("layout/grid")).unwrap();
    std::fs::write(
        work.join("layout/grid/lib.not"),
        "fn cols() -> Int { 12 }\n",
    )
    .unwrap();
    std::fs::create_dir_all(work.join("components")).unwrap();
    std::fs::write(
        work.join("components/card.js"),
        "export default class Card extends HTMLElement {}\n",
    )
    .unwrap();

    for args in [
        &["init", "-b", "main"][..],
        &["add", "."],
        &["commit", "-m", "init"],
    ] {
        let out = Command::new("git")
            .current_dir(&work)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@notist.example")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@notist.example")
            .output()
            .unwrap();
        assert!(out.status.success());
    }
    let clone_out = Command::new("git")
        .current_dir(&repos_dir)
        .args(["clone", "--bare", work.to_str().unwrap(), bare.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(clone_out.status.success());
    let repo_url = url::Url::from_directory_path(&bare).unwrap().to_string();

    let proj = root.join("site");
    std::fs::create_dir_all(proj.join("content/sub")).unwrap();
    std::fs::write(proj.join("content/sub/README.md"), "# Sub\n").unwrap();
    std::fs::write(
        proj.join("Notist.toml"),
        format!(
            "[package]\nname = \"site\"\n\n[dependencies]\ncards = {{ git = \"{repo_url}\", branch = \"main\" }}\n"
        ),
    )
    .unwrap();
    let doc_path = proj.join("content/index.md");
    let doc_text = "\
@!ssg.Page { title: \"LSP Builtins\", draft: true }
#import \"notist/ssg\" as ssg
#import \"notist/ssg/book\": Collapsed
#import \"cards\" as cards

- @Collapsed[Part](sub/)

#cards.card(\"Hello\")
";
    std::fs::write(&doc_path, doc_text).unwrap();

    // Helper to spawn LSP with isolated XDG_CACHE_HOME
    let spawn_lsp_with_cache = |cwd: &Path, cache: &Path| -> Lsp {
        let mut child = Command::new(env!("CARGO_BIN_EXE_notist"))
            .arg("lsp")
            .current_dir(cwd)
            .env("XDG_CACHE_HOME", cache)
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
        let mut server = Lsp {
            child,
            stdin,
            messages: rx,
        };
        let root_uri = url::Url::from_directory_path(cwd).unwrap().to_string();
        let init = server.request(
            1,
            "initialize",
            json!({ "rootUri": root_uri, "capabilities": {} }),
        );
        assert!(init["result"].is_object(), "init failed: {init}");
        server.send(json!({"jsonrpc":"2.0","method":"initialized","params":{}}));
        server
    };

    // 1. Before `notist fetch`, LSP MUST stay strictly offline (`CacheOnly`), report missing cache without fetching,
    //    AND still provide hover/definition/completion for `notist/ssg` and `notist/ssg/book`!
    let mut lsp_uncached = spawn_lsp_with_cache(&proj, &cache_dir);
    let doc_uri = url::Url::from_file_path(&doc_path).unwrap().to_string();
    let diags_uncached = lsp_uncached.open(&doc_uri, 1, doc_text);
    let diag_msgs: Vec<String> = diags_uncached["params"]["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|d| d["message"].as_str().map(str::to_owned))
        .collect();
    assert!(
        diag_msgs.iter().any(|m| m.contains("notist fetch")),
        "expected uncached git dep hint mentioning `notist fetch`, got: {diag_msgs:?}"
    );
    // Confirm cache dir was NOT populated by LSP!
    assert!(
        !cache_dir.join("notist/git").exists(),
        "LSP must never invoke git fetch during editing"
    );

    // Builtin hover on `Page` in `@!ssg.Page` (line 0, char 6)
    let hover = lsp_uncached.request(
        2,
        "textDocument/hover",
        json!({"textDocument": {"uri": doc_uri}, "position": {"line": 0, "character": 6}}),
    );
    let hover_val = hover["result"]["contents"]["value"].as_str().unwrap_or("");
    assert!(hover_val.contains("struct Page"), "builtin hover: {hover_val}");

    // Builtin goto-definition on `Page` -> `notist-builtin:///notist/ssg/lib.not`
    let def = lsp_uncached.request(
        3,
        "textDocument/definition",
        json!({"textDocument": {"uri": doc_uri}, "position": {"line": 0, "character": 6}}),
    );
    assert_eq!(
        def["result"]["uri"],
        json!("notist-builtin:///notist/ssg/lib.not"),
        "builtin goto_definition: {def}"
    );

    // Builtin hover & goto-definition on `Collapsed` -> `notist-builtin:///notist/ssg/book.not`
    // Line 5: `- @Collapsed[Part](sub/)` -> `Collapsed` starts at char 3
    let book_hover = lsp_uncached.request(
        31,
        "textDocument/hover",
        json!({"textDocument": {"uri": doc_uri}, "position": {"line": 5, "character": 4}}),
    );
    let book_hover_val = book_hover["result"]["contents"]["value"].as_str().unwrap_or("");
    assert!(
        book_hover_val.contains("struct Collapsed"),
        "builtin book hover: {book_hover_val}"
    );
    let book_def = lsp_uncached.request(
        32,
        "textDocument/definition",
        json!({"textDocument": {"uri": doc_uri}, "position": {"line": 5, "character": 4}}),
    );
    assert_eq!(
        book_def["result"]["uri"],
        json!("notist-builtin:///notist/ssg/book.not"),
        "builtin book goto_definition: {book_def}"
    );

    // `#import ""` completion offers mounted `notist` submodules (`notist/ssg`, `notist/ssg/book`)
    let imp_doc_path = proj.join("content/comp.md");
    let imp_doc_uri = url::Url::from_file_path(&imp_doc_path).unwrap().to_string();
    let _ = lsp_uncached.open(&imp_doc_uri, 1, "#import \"\"\n");
    let comp = lsp_uncached.request(
        4,
        "textDocument/completion",
        json!({"textDocument": {"uri": imp_doc_uri}, "position": {"line": 0, "character": 9}}),
    );
    let labels: Vec<&str> = comp["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["label"].as_str())
        .collect();
    assert!(labels.contains(&"notist/ssg"), "labels: {labels:?}");
    assert!(labels.contains(&"notist/ssg/book"), "labels: {labels:?}");
    assert!(!labels.contains(&"notist/book"), "labels: {labels:?}");
    drop(lsp_uncached);

    // 2. Run `notist fetch`, then re-open LSP: cached git dependency resolves with zero errors
    //    and `renderDocument` reports `/_notist/pkgs/<slug>/components/card.js` + deterministic tag!
    let fetch_out = Command::new(env!("CARGO_BIN_EXE_notist"))
        .current_dir(&proj)
        .arg("fetch")
        .env("XDG_CACHE_HOME", &cache_dir)
        .output()
        .unwrap();
    assert!(
        fetch_out.status.success(),
        "{}",
        String::from_utf8_lossy(&fetch_out.stderr)
    );

    let mut lsp_cached = spawn_lsp_with_cache(&proj, &cache_dir);
    let diags_cached = lsp_cached.open(&doc_uri, 1, doc_text);
    assert_eq!(
        diags_cached["params"]["diagnostics"],
        json!([]),
        "expected clean diagnostics after fetch: {diags_cached}"
    );

    let norm_repo = notist::normalize_git_url(&repo_url);
    let cards_id = notist::PackageId::git(&norm_repo, "cards");
    let cards_slug = notist::package_slug(&cards_id, "cards");
    let expected_tag = format!("notist-{cards_slug}-card");
    let expected_entry = format!("_notist/pkgs/{cards_slug}/components/card.js");

    let evaluated = lsp_cached.request(
        5,
        "notist/evaluateDocument",
        json!({ "uri": doc_uri }),
    );
    let comps = evaluated["result"]["manifest"]["components"].as_array().unwrap();
    assert_eq!(comps.len(), 1, "components: {comps:?}");
    assert_eq!(comps[0]["tag"], json!(expected_tag));
    assert_eq!(comps[0]["entryPath"], json!(expected_entry));
    assert!(
        render_eval_doc_html(&evaluated, "index.md", None).contains(&format!("<{expected_tag} "))
    );

    // `#import ""` completion after `notist fetch` includes cached dependency alias `cards`!
    let _ = lsp_cached.open(&imp_doc_uri, 1, "#import \"\"\n");
    let comp_cached = lsp_cached.request(
        6,
        "textDocument/completion",
        json!({"textDocument": {"uri": imp_doc_uri}, "position": {"line": 0, "character": 9}}),
    );
    let cached_labels: Vec<&str> = comp_cached["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["label"].as_str())
        .collect();
    assert!(cached_labels.contains(&"cards"), "labels: {cached_labels:?}");
    assert!(cached_labels.contains(&"cards/theme"), "labels: {cached_labels:?}");
    assert!(cached_labels.contains(&"cards/layout/grid"), "labels: {cached_labels:?}");
    assert!(cached_labels.contains(&"notist/ssg"), "labels: {cached_labels:?}");
    assert!(cached_labels.contains(&"notist/ssg/book"), "labels: {cached_labels:?}");
}

#[test]
fn path_literals_work_end_to_end_in_lsp_render_eval_tokens_completion_hover_def_and_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    std::fs::create_dir_all(root.join("components")).unwrap();
    std::fs::create_dir_all(root.join("docs")).unwrap();
    std::fs::create_dir_all(root.join("assets")).unwrap();

    std::fs::write(
        root.join("components/assembly.not"),
        r#"fn view(source: Path, extra: Path = p"../assets/default.json") -> Block;

fn helper() -> Path {
    p"../assets/default.json"
}
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("components/view.js"),
        "export default class AssemblyView extends HTMLElement {}\n",
    )
    .unwrap();
    std::fs::write(root.join("docs/item-assembly.json.gz"), "gz").unwrap();
    std::fs::write(root.join("docs/数据 #1?v=2 100%.json"), "{}").unwrap();
    std::fs::write(root.join("assets/default.json"), "{}").unwrap();

    let doc_path = root.join("docs/render-inventory.md");
    let doc_src = r#"#import "../components/assembly.not" as assembly

# Inventory

#assembly.view(p"./item-assembly.json.gz")

#assembly.view(p"./数据 #1?v=2 100%.json")
"#;
    std::fs::write(&doc_path, doc_src).unwrap();

    let doc_uri = url::Url::from_file_path(&doc_path).unwrap().to_string();
    let mod_uri = url::Url::from_file_path(root.join("components/assembly.not"))
        .unwrap()
        .to_string();
    let asset_uri = url::Url::from_file_path(root.join("docs/item-assembly.json.gz"))
        .unwrap()
        .to_string();

    let mut server = Lsp::initialized(root);
    let initial_diags = server.open(&doc_uri, 1, doc_src);
    assert_eq!(
        initial_diags["params"]["diagnostics"],
        json!([]),
        "valid path literals should have zero diagnostics: {initial_diags}"
    );

    // 1. `notist/evalWidgets` + WASM rewrites Path props with `assetBaseUrl` (celestite-file://workspace/)
    let eval_res = server.request(
        10,
        "notist/evalWidgets",
        json!({ "uri": doc_uri }),
    );
    let widgets = render_eval_widgets(
        &eval_res,
        "docs/render-inventory.md",
        Some("celestite-file://workspace/"),
        None,
    );
    assert_eq!(widgets.len(), 2, "widgets: {widgets:?}");
    let w0_html = widgets[0].as_deref().unwrap();
    assert!(
        w0_html.contains(r#"notist-source="celestite-file://workspace/docs/item-assembly.json.gz""#),
        "w0_html: {w0_html}"
    );
    assert!(
        w0_html.contains(r#"notist-extra="celestite-file://workspace/assets/default.json""#),
        "w0_html: {w0_html}"
    );
    let w1_html = widgets[1].as_deref().unwrap();
    assert!(
        w1_html.contains(r#"notist-source="celestite-file://workspace/docs/%E6%95%B0%E6%8D%AE%20%231%3Fv%3D2%20100%25.json""#),
        "w1_html: {w1_html}"
    );

    // 2. `notist/evaluateDocument` + WASM with `assetBaseUrl` rewrites Path props; without it omits them.
    let eval_doc = server.request(
        11,
        "notist/evaluateDocument",
        json!({ "uri": doc_uri }),
    );
    let rendered_html = render_eval_doc_html(
        &eval_doc,
        "docs/render-inventory.md",
        Some("celestite-file://workspace/"),
    );
    assert!(
        rendered_html.contains(r#"notist-source="celestite-file://workspace/docs/item-assembly.json.gz""#),
        "rendered_html: {rendered_html}"
    );

    let no_base_html = render_eval_doc_html(&eval_doc, "docs/render-inventory.md", None);
    assert!(!no_base_html.contains("notist-source="), "no_base_html: {no_base_html}");
    assert!(!no_base_html.contains("item-assembly.json.gz"), "no_base_html: {no_base_html}");

    // 3. Semantic tokens emit distinct `"path"` token type (index 11) in both `.md` and `.not`.
    let doc_tokens = server.request(
        13,
        "textDocument/semanticTokens/full",
        json!({ "textDocument": { "uri": doc_uri } }),
    );
    let doc_data: Vec<u64> = doc_tokens["result"]["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_u64().unwrap())
        .collect();
    assert!(
        doc_data.chunks_exact(5).any(|tok| tok[3] == 11),
        "expected path semantic token (type 11) in doc: {doc_data:?}"
    );

    let mod_tokens = server.request(
        14,
        "textDocument/semanticTokens/full",
        json!({ "textDocument": { "uri": mod_uri } }),
    );
    let mod_data: Vec<u64> = mod_tokens["result"]["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_u64().unwrap())
        .collect();
    assert!(
        mod_data.chunks_exact(5).any(|tok| tok[3] == 11),
        "expected path semantic token (type 11) in .not module: {mod_data:?}"
    );

    // 4. Hover on `p"./item-assembly.json.gz"` (line 4, col 20) shows workspace path + exists.
    let hover = server.request(
        15,
        "textDocument/hover",
        json!({
            "textDocument": { "uri": doc_uri },
            "position": { "line": 4, "character": 20 }
        }),
    );
    let hover_val = hover["result"]["contents"]["value"].as_str().unwrap();
    assert!(hover_val.contains("docs/item-assembly.json.gz"), "hover: {hover_val}");
    assert!(hover_val.contains("exists"), "hover: {hover_val}");

    // 5. Go to definition on `p"./item-assembly.json.gz"` jumps to the asset file URI.
    let def = server.request(
        16,
        "textDocument/definition",
        json!({
            "textDocument": { "uri": doc_uri },
            "position": { "line": 4, "character": 20 }
        }),
    );
    assert_eq!(def["result"]["uri"], asset_uri, "def: {def}");

    // 6. Completion inside `p"./"` (relative) and `p"/"` (root-relative).
    let comp_src = "#import \"../components/assembly.not\" as assembly\n#assembly.view(p\"./\")\n#assembly.view(p\"/\")\n";
    let _ = server.change(&doc_uri, 2, comp_src);

    let rel_comp = server.request(
        17,
        "textDocument/completion",
        json!({
            "textDocument": { "uri": doc_uri },
            "position": { "line": 1, "character": 19 }
        }),
    );
    let rel_labels: Vec<&str> = rel_comp["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["label"].as_str())
        .collect();
    assert!(
        rel_labels.contains(&"./item-assembly.json.gz"),
        "rel_labels: {rel_labels:?}"
    );
    assert!(
        rel_labels.contains(&"../assets/default.json"),
        "rel_labels: {rel_labels:?}"
    );

    let root_comp = server.request(
        18,
        "textDocument/completion",
        json!({
            "textDocument": { "uri": doc_uri },
            "position": { "line": 2, "character": 18 }
        }),
    );
    let root_labels: Vec<&str> = root_comp["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["label"].as_str())
        .collect();
    assert!(
        root_labels.contains(&"/docs/item-assembly.json.gz"),
        "root_labels: {root_labels:?}"
    );
    assert!(
        root_labels.contains(&"/assets/"),
        "root_labels: {root_labels:?}"
    );

    // 7. Diagnostics: missing path -> warning (`notist:path`), escape root -> error (`notc:type`),
    //    invalid URL scheme -> error (`notc:parse`), while `p"."` directory has no false warning.
    let diag_src = concat!(
        "#import \"../components/assembly.not\" as assembly\n",
        "#assembly.view(p\"./missing.json\")\n",
        "#assembly.view(p\"../../escape.json\")\n",
        "#assembly.view(p\"https://example.com/a.json\")\n",
        "#assembly.view(p\".\".join(\"item-assembly.json.gz\"))\n",
    );
    let diags_msg = server.change(&doc_uri, 3, diag_src);
    let diags = diags_msg["params"]["diagnostics"].as_array().unwrap();
    assert!(
        diags.iter().any(|d| d["source"] == "notist:path"
            && d["severity"] == 2
            && d["range"]["start"]["line"] == 1
            && d["message"].as_str().unwrap_or("").contains("docs/missing.json")),
        "expected missing path warning on line 1, got {diags:?}"
    );
    assert!(
        diags.iter().any(|d| d["source"] == "notc:type"
            && d["severity"] == 1
            && d["range"]["start"]["line"] == 2
            && d["message"].as_str().unwrap_or("").contains("escapes")),
        "expected root escape error on line 2, got {diags:?}"
    );
    assert!(
        diags.iter().any(|d| d["source"] == "notc:parse"
            && d["severity"] == 1
            && d["range"]["start"]["line"] == 3
            && d["message"].as_str().unwrap_or("").contains("URL scheme")),
        "expected parse error on line 3, got {diags:?}"
    );
    assert!(
        !diags.iter().any(|d| d["range"]["start"]["line"] == 4),
        "p\".\" directory must not emit false missing diagnostic: {diags:?}"
    );
}

#[test]
fn lsp_validates_package_paths_and_resolves_package_preview_urls_in_render_document() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    std::fs::create_dir_all(root.join("vendor/foo/components")).unwrap();
    std::fs::create_dir_all(root.join("vendor/foo/assets")).unwrap();
    std::fs::create_dir_all(root.join("docs")).unwrap();

    std::fs::write(
        root.join("Notist.toml"),
        "[package]\nname = \"app\"\n\n[dependencies]\nfoo = { path = \"vendor/foo\" }\n",
    )
    .unwrap();
    std::fs::write(root.join("vendor/foo/Notist.toml"), "[package]\nname = \"foo\"\n").unwrap();
    let foo_lib_src = r#"fn widget(asset: Path) -> Block;

fn render_card() -> Block {
    let title = read_json(p"./data.json").get("title").as_string("");
    let note = read_text(p"./text.txt");
    blocks((
        para(inlines((
            text(title + "|" + note + " "),
            image(p"./logo.png", "logo"),
            text(" "),
            link(p"/assets/doc.pdf")[Manual],
        ))),
        widget(p"./asset.bin"),
    ))
}
"#;
    let foo_lib_path = root.join("vendor/foo/lib.not");
    std::fs::write(&foo_lib_path, foo_lib_src).unwrap();
    std::fs::write(
        root.join("vendor/foo/components/widget.js"),
        "export default class FooWidget extends HTMLElement {}\n",
    )
    .unwrap();
    std::fs::write(root.join("vendor/foo/data.json"), r#"{"title": "LSP Foo"}"#).unwrap();
    std::fs::write(root.join("vendor/foo/text.txt"), "InMemory").unwrap();
    std::fs::write(root.join("vendor/foo/logo.png"), "png").unwrap();
    std::fs::write(root.join("vendor/foo/assets/doc.pdf"), "pdf").unwrap();
    std::fs::write(root.join("vendor/foo/asset.bin"), "bin").unwrap();

    let doc_path = root.join("docs/page.md");
    let doc_src = "#import \"foo\" as foo\n\n# Demo\n\n#foo.render_card()\n";
    std::fs::write(&doc_path, doc_src).unwrap();

    let doc_uri = url::Url::from_file_path(&doc_path).unwrap().to_string();
    let foo_lib_uri = url::Url::from_file_path(&foo_lib_path).unwrap().to_string();

    let mut server = Lsp::initialized(root);

    // 1. Opening package module `vendor/foo/lib.not` with valid package paths has ZERO diagnostics.
    let lib_diags = server.open(&foo_lib_uri, 1, foo_lib_src);
    assert_eq!(
        lib_diags["params"]["diagnostics"],
        json!([]),
        "valid package paths must have zero diagnostics: {lib_diags}"
    );

    // 2. Adding a missing package path `p"./missing.png"` inside `vendor/foo/lib.not` produces a broken-path diagnostic!
    let broken_lib = format!("{foo_lib_src}\nfn broken() -> Inline {{ image(p\"./missing.png\", \"x\") }}\n");
    let broken_diags = server.change(&foo_lib_uri, 2, &broken_lib);
    let broken_arr = broken_diags["params"]["diagnostics"].as_array().unwrap();
    assert!(
        broken_arr.iter().any(|d| d["source"] == "notist:path"
            && d["message"].as_str().unwrap_or("").contains("missing.png")),
        "expected broken-path diagnostic for missing package file, got {broken_arr:?}"
    );
    // Restore clean `vendor/foo/lib.not`.
    let restored = server.change(&foo_lib_uri, 3, foo_lib_src);
    assert_eq!(restored["params"]["diagnostics"], json!([]));

    // 3. Consumer document `docs/page.md`: `notist/renderDocument` resolves `ResourcePath::Package`
    //    to `<assetBaseUrl>/_notist/pkgs/<slug>/<rel>` cleanly!
    let doc_diags = server.open(&doc_uri, 1, doc_src);
    assert_eq!(doc_diags["params"]["diagnostics"], json!([]));

    let foo_id = notist::PackageId::path("vendor/foo");
    let slug = notist::package_slug(&foo_id, "foo");

    let evaluated = server.request(
        30,
        "notist/evaluateDocument",
        json!({ "uri": doc_uri }),
    );
    let html = render_eval_doc_html(&evaluated, "docs/page.md", Some("celestite-file://workspace/"));
    assert!(html.contains("LSP Foo|InMemory"), "html: {html}");
    assert!(
        html.contains(&format!(
            r#"<img src="celestite-file://workspace/_notist/pkgs/{slug}/logo.png" alt="logo""#
        )),
        "html: {html}"
    );
    assert!(
        html.contains(&format!(
            r#"href="celestite-file://workspace/_notist/pkgs/{slug}/assets/doc.pdf""#
        )),
        "html: {html}"
    );
    assert!(
        html.contains(&format!(
            r#"notist-asset="celestite-file://workspace/_notist/pkgs/{slug}/asset.bin""#
        )),
        "html: {html}"
    );

    // Without `assetBaseUrl`, raw package paths are never leaked into HTML.
    let no_base_html = render_eval_doc_html(&evaluated, "docs/page.md", None);
    assert!(!no_base_html.contains("logo.png"), "no_base_html: {no_base_html}");
    assert!(!no_base_html.contains("asset.bin"), "no_base_html: {no_base_html}");
    assert!(!no_base_html.contains("doc.pdf"), "no_base_html: {no_base_html}");
}

#[test]
fn cli_check_and_lsp_builtin_notist_exp_agents_definition_read_and_rename_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("docs")).unwrap();

    let doc_path = root.join("docs/guide.md");
    let doc_src = "\
#import \"notist/ssg\": Page
#import \"notist/exp/agents\": Human, Readonly, Note
@!Page { title: \"Agents Guide\", description: \"Editorial ownership markers\" }
@!Human
@!Note(\"Human-authored spec\")

@Readonly
# Stable Contract

@Note(\"Preserve exact wording\")
Contract body.
";
    std::fs::write(&doc_path, doc_src).unwrap();

    // 1. `notist check` succeeds cleanly on a standalone document using both `notist/ssg`
    //    (`Page.description`) and `notist/exp/agents` (`Human`, `Readonly`, `Note`).
    let check_out = Command::new(env!("CARGO_BIN_EXE_notist"))
        .args(["check", "--offline", doc_path.to_str().unwrap()])
        .current_dir(root)
        .output()
        .expect("run notist check");
    assert!(
        check_out.status.success(),
        "notist check failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&check_out.stdout),
        String::from_utf8_lossy(&check_out.stderr)
    );

    // 2. LSP: zero diagnostics, goto-definition -> `notist-builtin:///notist/exp/agents.not`,
    //    `notist/readVirtualDocument` serves exact read-only source, and `prepareRename`/`rename`
    //    refuse renaming `Human`, `Readonly`, and `Note`.
    let mut server = Lsp::initialized(root);
    let doc_uri = url::Url::from_file_path(&doc_path).unwrap().to_string();
    let open_diags = server.open(&doc_uri, 1, doc_src);
    assert_eq!(
        open_diags["params"]["diagnostics"],
        json!([]),
        "expected zero diagnostics for notist/exp/agents + Page.description: {open_diags}"
    );

    // Goto-definition on `Human` (line 3: `@!Human`, char 3), `Note` (line 4: `@!Note(...)`, char 3),
    // and `Readonly` (line 6: `@Readonly`, char 2).
    for (req_id, line, ch, expected_def_line, sym_name) in [
        (10, 3u32, 3u32, 0u32, "Human"),
        (11, 6u32, 2u32, 1u32, "Readonly"),
        (12, 4u32, 3u32, 2u32, "Note"),
    ] {
        let def = server.request(
            req_id,
            "textDocument/definition",
            json!({
                "textDocument": { "uri": doc_uri },
                "position": { "line": line, "character": ch }
            }),
        );
        assert_eq!(
            def["result"]["uri"],
            json!("notist-builtin:///notist/exp/agents.not"),
            "goto-def for {sym_name} must jump to builtin agents virtual URI: {def}"
        );
        assert_eq!(
            def["result"]["range"]["start"]["line"],
            json!(expected_def_line),
            "goto-def line mismatch for {sym_name}: {def}"
        );

        // `prepareRename` must return null for builtin symbols.
        let prep = server.request(
            req_id + 10,
            "textDocument/prepareRename",
            json!({
                "textDocument": { "uri": doc_uri },
                "position": { "line": line, "character": ch }
            }),
        );
        assert!(
            prep["result"].is_null(),
            "prepareRename must refuse builtin {sym_name}: {prep}"
        );

        // `rename` must return an RPC error mentioning read-only module.
        let ren = server.request(
            req_id + 20,
            "textDocument/rename",
            json!({
                "textDocument": { "uri": doc_uri },
                "position": { "line": line, "character": ch },
                "newName": "RenamedSym"
            }),
        );
        let err_msg = ren["error"]["message"].as_str().unwrap_or("");
        assert!(
            err_msg.contains("read-only"),
            "rename must refuse builtin {sym_name} with read-only error, got: {ren}"
        );
    }

    // `notist/readVirtualDocument` returns the exact embedded source as read-only.
    let vdoc = server.request(
        40,
        "notist/readVirtualDocument",
        json!({ "uri": "notist-builtin:///notist/exp/agents.not" }),
    );
    assert_eq!(vdoc["result"]["readOnly"], json!(true));
    assert_eq!(
        vdoc["result"]["text"],
        json!("struct Human;\nstruct Readonly;\nstruct Note(String);\n")
    );
}

#[test]
fn startup_work_done_progress_reports_multi_project_indexing_and_empty_workspace() {
    // 1. Multi-project workspace with `window.workDoneProgress: true`.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    let site_a = root.join("site-a");
    let site_b = root.join("site-b");
    std::fs::create_dir_all(&site_a).unwrap();
    std::fs::create_dir_all(&site_b).unwrap();

    std::fs::write(site_a.join("Notist.toml"), "[package]\nname = \"site-a\"\n").unwrap();
    std::fs::write(
        site_a.join("lib.not"),
        "fn badge(text: Inline) -> Inline { strong(text) }\n",
    )
    .unwrap();
    std::fs::write(
        site_a.join("index.md"),
        "#import \"./lib.not\": badge\n# Site A\n\n#badge[Ready]\n",
    )
    .unwrap();

    std::fs::write(site_b.join("Notist.toml"), "[package]\nname = \"site-b\"\n").unwrap();
    std::fs::write(site_b.join("guide.md"), "# Site B\n\nAll good.\n").unwrap();

    let mut server = Lsp::initialized_with_capabilities(
        root,
        json!({ "window": { "workDoneProgress": true } }),
    );

    let mut create_token = None;
    let mut progress_values = Vec::new();
    loop {
        let msg = server.until(|m| {
            m["method"] == "window/workDoneProgress/create" || m["method"] == "$/progress"
        });
        if msg["method"] == "window/workDoneProgress/create" {
            assert!(
                progress_values.is_empty(),
                "window/workDoneProgress/create must arrive before $/progress notifications"
            );
            create_token = Some(msg["params"]["token"].clone());
        } else if msg["method"] == "$/progress" {
            if let Some(tok) = &create_token {
                assert_eq!(&msg["params"]["token"], tok);
            }
            let val = msg["params"]["value"].clone();
            let is_end = val["kind"] == "end";
            progress_values.push(val);
            if is_end {
                break;
            }
        }
    }

    assert_eq!(
        create_token,
        Some(json!("notist/vault-index")),
        "expected WorkDoneProgressCreate with vault-index token"
    );
    assert!(
        progress_values.len() >= 6,
        "expected Begin, discovery report, per-project reports, publish report, and End; got: {progress_values:#?}"
    );

    // Begin
    let begin = &progress_values[0];
    assert_eq!(begin["kind"], json!("begin"));
    assert_eq!(begin["title"], json!("Indexing Notist workspace"));
    assert_eq!(begin["message"], json!("Discovering files…"));
    assert_eq!(begin["percentage"], json!(0));

    // End
    let end = progress_values.last().unwrap();
    assert_eq!(end["kind"], json!("end"));
    assert_eq!(end["message"], json!("Indexed 3 files"));

    // Progressive Reports with non-decreasing percentages
    let reports = &progress_values[1..progress_values.len() - 1];
    assert!(
        !reports.is_empty(),
        "expected intermediate Report notifications"
    );
    let mut prev_pct = begin["percentage"].as_u64().unwrap();
    let mut seen_pcts = vec![prev_pct];
    let mut messages = Vec::new();
    for report in reports {
        assert_eq!(report["kind"], json!("report"), "unexpected event: {report}");
        let pct = report["percentage"]
            .as_u64()
            .expect("report must carry percentage");
        assert!(pct <= 100, "percentage out of bounds: {pct}");
        assert!(
            pct >= prev_pct,
            "progress percentages must be non-decreasing: prev={prev_pct}, cur={pct}, all={progress_values:#?}"
        );
        if pct > prev_pct {
            seen_pcts.push(pct);
        }
        prev_pct = pct;
        messages.push(report["message"].as_str().unwrap_or("").to_owned());
    }

    assert!(
        seen_pcts.len() >= 4,
        "expected progressive increasing percentages, got {seen_pcts:?} in {progress_values:#?}"
    );
    assert_eq!(reports[0]["percentage"], json!(10));
    assert_eq!(
        reports[0]["message"],
        json!("Discovered 3 files; resolving projects…")
    );
    assert!(
        messages.iter().any(|m| m.contains("Analyzing site-a (1/2)…")),
        "expected site-a project report in {messages:?}"
    );
    assert!(
        messages.iter().any(|m| m.contains("Analyzing site-b (2/2)…")),
        "expected site-b project report in {messages:?}"
    );
    assert_eq!(reports.last().unwrap()["percentage"], json!(95));
    assert_eq!(
        reports.last().unwrap()["message"],
        json!("Publishing diagnostics…")
    );

    // 2. Empty workspace (0 files) finishes cleanly with Begin -> End.
    let empty_dir = tempfile::tempdir().unwrap();
    let mut empty_server = Lsp::initialized_with_capabilities(
        empty_dir.path(),
        json!({ "window": { "workDoneProgress": true } }),
    );
    let mut saw_empty_create = false;
    let mut empty_progress = Vec::new();
    loop {
        let msg = empty_server.until(|m| {
            m["method"] == "window/workDoneProgress/create" || m["method"] == "$/progress"
        });
        if msg["method"] == "window/workDoneProgress/create" {
            saw_empty_create = true;
        } else {
            let val = msg["params"]["value"].clone();
            let is_end = val["kind"] == "end";
            empty_progress.push(val);
            if is_end {
                break;
            }
        }
    }
    assert!(saw_empty_create, "expected WorkDoneProgressCreate on empty workspace");
    assert_eq!(empty_progress.first().unwrap()["kind"], json!("begin"));
    assert_eq!(empty_progress.last().unwrap()["kind"], json!("end"));
    assert_eq!(
        empty_progress.last().unwrap()["message"],
        json!("Indexed 0 files")
    );
}

#[test]
fn notist_markdown_extensions_support_hover_and_indexed_wikilinks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(
        root.join("lib.not"),
        "fn badge() -> Inline { [Badge] }\nstruct Wide;",
    )
    .unwrap();
    let uri = |name: &str| {
        url::Url::from_file_path(root.join(name))
            .unwrap()
            .to_string()
    };
    let notes = [("first.nmd", "second.notmd"), ("second.notmd", "first.nmd")];
    let source = |target: &str| {
        let (stem, _) = target.rsplit_once('.').unwrap();
        format!(
            "#import \"./lib.not\": badge, Wide;\n\n#badge()\n\n@Wide\n## Intro\n\n[[{stem}#intro]]\n"
        )
    };
    for (name, target) in notes {
        std::fs::write(root.join(name), source(target)).unwrap();
    }
    let mut server =
        Lsp::initialized_with_capabilities(root, json!({ "window": { "workDoneProgress": true } }));
    server.until(|m| m["method"] == "$/progress" && m["params"]["value"]["kind"] == "end");
    for (i, (name, target)) in notes.into_iter().enumerate() {
        let id = 10 + 3 * i as u64;
        let diagnostics = server.open(&uri(name), 1, &source(target));
        assert_eq!(diagnostics["params"]["diagnostics"], json!([]), "{name}");
        let at = |line, character| {
            json!({
                "textDocument": { "uri": uri(name) },
                "position": { "line": line, "character": character }
            })
        };
        let hover = server.request(id, "textDocument/hover", at(2, 3));
        assert!(
            hover["result"]["contents"]["value"]
                .as_str()
                .is_some_and(|s| s.contains("badge")),
            "{name}: {hover}"
        );
        let attribute = server.request(id + 1, "textDocument/definition", at(4, 2));
        assert_eq!(attribute["result"]["uri"], uri("lib.not"), "{attribute}");
        assert_eq!(attribute["result"]["range"]["start"]["line"], 1);
        let link = server.request(id + 2, "textDocument/definition", at(7, 3));
        assert_eq!(link["result"]["uri"], uri(target), "{link}");
        assert_eq!(link["result"]["range"]["start"]["line"], 5);
    }
}

#[test]
fn wikilink_resolution_disambiguation_quickfixes_preview_and_completions_in_lsp() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    let draft_rel = "scopes/学校/研究生毕设/history/2026-06 开题/Rua/毕设Draft.md";
    let draft_path = root.join(draft_rel);
    std::fs::create_dir_all(draft_path.parent().unwrap()).unwrap();
    let draft_src = "# 毕设开题\n\n## 三个关键问题\n\n正文内容。\n\n## System Overview\n";
    std::fs::write(&draft_path, draft_src).unwrap();

    std::fs::create_dir_all(root.join("a")).unwrap();
    std::fs::create_dir_all(root.join("b")).unwrap();
    std::fs::create_dir_all(root.join("assets")).unwrap();
    std::fs::create_dir_all(root.join("notes")).unwrap();
    std::fs::write(root.join("a/README.md"), "# Folder A\n").unwrap();
    std::fs::write(root.join("b/README.md"), "# Folder B\n").unwrap();
    std::fs::write(root.join("assets/arch.png"), b"\x89PNG").unwrap();

    let index_path = root.join("notes/index.md");
    let index_src = concat!(
        "# 笔记索引\n\n",
        "参考 [[毕设Draft#三个关键问题]] 和 [[Rua/毕设Draft|开题]] 与 [[a/README]]。\n",
        "冲突 [[README]]。\n",
        "资产 [[arch.png]] 与错误 [[arch]]。\n",
    );
    std::fs::write(&index_path, index_src).unwrap();

    let index_uri = url::Url::from_file_path(&index_path).unwrap().to_string();
    let draft_uri = url::Url::from_file_path(&draft_path).unwrap().to_string();

    let mut server = Lsp::initialized_with_capabilities(
        root,
        json!({ "window": { "workDoneProgress": true } }),
    );
    // Wait for initial vault indexing to complete so all vault docs are loaded.
    loop {
        let msg = server.until(|m| m["method"] == "$/progress");
        if msg["params"]["value"]["kind"] == "end" {
            break;
        }
    }

    let diags_msg = server.open(&index_uri, 1, index_src);
    let diags = diags_msg["params"]["diagnostics"].as_array().unwrap();
    // Expect ONLY 2 warnings: ambiguous `[[README]]` and broken `[[arch]]`!
    // `[[毕设Draft#三个关键问题]]`, `[[Rua/毕设Draft|开题]]`, `[[a/README]]`, and `[[arch.png]]`
    // must produce ZERO warnings!
    let messages: Vec<&str> = diags
        .iter()
        .filter_map(|d| d["message"].as_str())
        .collect();
    assert_eq!(
        messages.len(),
        2,
        "expected exactly 2 warnings (ambiguous README + broken arch), got: {messages:?}"
    );
    assert!(
        messages.iter().any(|m| m.contains("ambiguous wikilink `README`")),
        "expected ambiguity warning: {messages:?}"
    );
    assert!(
        messages.iter().any(|m| m.contains("broken wikilink `arch`")),
        "expected broken wikilink warning for extensionless non-doc asset: {messages:?}"
    );

    // 1. Goto-definition on `[[毕设Draft#三个关键问题]]` (line 2, char 6) -> exact heading line 2 of `毕设Draft.md`
    let def = server.request(
        10,
        "textDocument/definition",
        json!({
            "textDocument": { "uri": index_uri },
            "position": { "line": 2, "character": 6 }
        }),
    );
    assert_eq!(def["result"]["uri"], draft_uri, "def: {def:?}");
    assert_eq!(def["result"]["range"]["start"]["line"], 2, "def: {def:?}");

    // 2. References (backlinks) on `## 三个关键问题` (line 2, char 4) in `毕设Draft.md`
    let _ = server.open(&draft_uri, 1, draft_src);
    let refs = server.request(
        11,
        "textDocument/references",
        json!({
            "textDocument": { "uri": draft_uri },
            "position": { "line": 2, "character": 4 },
            "context": { "includeDeclaration": false }
        }),
    );
    let ref_arr = refs["result"].as_array().unwrap();
    assert_eq!(ref_arr.len(), 1, "expected 1 backlink, got: {ref_arr:?}");
    assert_eq!(ref_arr[0]["uri"], index_uri);
    assert_eq!(ref_arr[0]["range"]["start"]["line"], 2);

    // 3. Code Actions (Quick Fixes) on ambiguous `[[README]]` (line 3, char 5..9)
    let actions = server.request(
        12,
        "textDocument/codeAction",
        json!({
            "textDocument": { "uri": index_uri },
            "range": {
                "start": { "line": 3, "character": 5 },
                "end": { "line": 3, "character": 9 }
            },
            "context": { "diagnostics": [] }
        }),
    );
    let action_arr = actions["result"].as_array().unwrap();
    let new_texts: Vec<&str> = action_arr
        .iter()
        .filter_map(|a| a["edit"]["changes"][&index_uri][0]["newText"].as_str())
        .collect();
    assert!(
        new_texts.contains(&"a/README") && new_texts.contains(&"b/README"),
        "expected a/README & b/README quick fixes, got: {action_arr:?}"
    );

    // 4. `notist/evaluateDocument` + WASM resolves WikiLink href instead of leaving raw `href="毕设Draft#..."`
    let evaluated = server.request(
        13,
        "notist/evaluateDocument",
        json!({ "uri": index_uri }),
    );
    let html = render_eval_doc_html(&evaluated, "notes/index.md", None);
    assert!(
        html.contains("../scopes/学校/研究生毕设/history/2026-06 开题/Rua/毕设Draft.md#三个关键问题"),
        "expected resolved relative href for wikilink in preview HTML: {html}"
    );
    assert!(
        !html.contains("href=\"毕设Draft"),
        "raw unresolved wikilink target must not appear in href: {html}"
    );

    // 5. LSP completions: `[[`, `[[毕设`, `[[毕设Draft#`, `](`, and negative prose guards (`[`, `(`)
    let comp_src = concat!(
        "Empty [[]]\n",
        "Prefix [[毕设]]\n",
        "Anchor [[毕设Draft#]]\n",
        "MdLink ![图]()\n",
        "MdAnchor [a](../a/README.md#)\n",
        "Prose [link text\n",
        "Paren (note\n",
        "Call foo(\n",
    );
    server.send(json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didChange",
        "params": {
            "textDocument": { "uri": index_uri, "version": 2 },
            "contentChanges": [{ "text": comp_src }]
        }
    }));
    let _ = server.diagnostics(&index_uri, 2);

    // 5a. Empty `[[` (line 0, char 8 -> between `[[` and `]]`)
    let c0 = server.request(
        20,
        "textDocument/completion",
        json!({
            "textDocument": { "uri": index_uri },
            "position": { "line": 0, "character": 8 }
        }),
    );
    let c0_items = c0["result"].as_array().unwrap();
    let c0_labels: Vec<&str> = c0_items
        .iter()
        .filter_map(|i| i["label"].as_str())
        .collect();
    assert!(c0_labels.contains(&"毕设Draft"), "c0_labels: {c0_labels:?}");
    assert!(c0_labels.contains(&"a/README"), "c0_labels: {c0_labels:?}");
    assert!(c0_labels.contains(&"b/README"), "c0_labels: {c0_labels:?}");
    assert!(c0_labels.contains(&"arch.png"), "c0_labels: {c0_labels:?}");
    // Confirm edit range does not eat `]]` (end character stays 8)
    let draft_item = c0_items.iter().find(|i| i["label"] == "毕设Draft").unwrap();
    assert_eq!(draft_item["textEdit"]["range"]["start"]["character"], 8);
    assert_eq!(draft_item["textEdit"]["range"]["end"]["character"], 8);

    // 5b. Chinese prefix `[[毕设` (line 1, char 11 -> before `]]`)
    let c1 = server.request(
        21,
        "textDocument/completion",
        json!({
            "textDocument": { "uri": index_uri },
            "position": { "line": 1, "character": 11 }
        }),
    );
    let c1_labels: Vec<&str> = c1["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["label"].as_str())
        .collect();
    assert_eq!(c1_labels, vec!["毕设Draft"]);

    // 5c. WikiLink `#` anchor `[[毕设Draft#` (line 2, char 17 -> before `]]`)
    let c2 = server.request(
        22,
        "textDocument/completion",
        json!({
            "textDocument": { "uri": index_uri },
            "position": { "line": 2, "character": 17 }
        }),
    );
    let c2_labels: Vec<&str> = c2["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["label"].as_str())
        .collect();
    assert!(c2_labels.contains(&"三个关键问题"), "c2_labels: {c2_labels:?}");
    assert!(c2_labels.contains(&"system-overview"), "c2_labels: {c2_labels:?}");

    // 5d. Markdown `![图](` (line 3, char 12 -> before `)`) includes workspace assets & docs
    let c3 = server.request(
        23,
        "textDocument/completion",
        json!({
            "textDocument": { "uri": index_uri },
            "position": { "line": 3, "character": 12 }
        }),
    );
    let c3_labels: Vec<&str> = c3["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["label"].as_str())
        .collect();
    assert!(c3_labels.contains(&"../assets/arch.png"), "c3_labels: {c3_labels:?}");
    assert!(c3_labels.contains(&"../a/README.md"), "c3_labels: {c3_labels:?}");

    // 5e. Markdown `#` anchor `[a](../a/README.md#` (line 4, char 28 -> before `)`)
    let c4 = server.request(
        24,
        "textDocument/completion",
        json!({
            "textDocument": { "uri": index_uri },
            "position": { "line": 4, "character": 28 }
        }),
    );
    let c4_labels: Vec<&str> = c4["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["label"].as_str())
        .collect();
    assert!(c4_labels.contains(&"folder-a"), "c4_labels: {c4_labels:?}");

    // 5f. Strict context guard: plain `[` and plain `(` in Markdown prose return EMPTY completions!
    for (req_id, line, ch, desc) in [
        (25, 5, 7, "plain `[`"),
        (26, 5, 16, "plain `[link text`"),
        (27, 6, 7, "prose `(`"),
        (28, 7, 9, "plain `foo(`"),
    ] {
        let resp = server.request(
            req_id,
            "textDocument/completion",
            json!({
                "textDocument": { "uri": index_uri },
                "position": { "line": line, "character": ch }
            }),
        );
        let arr = resp["result"].as_array().unwrap();
        assert!(
            arr.is_empty(),
            "expected empty completions for {desc} at ({line},{ch}), got: {arr:?}"
        );
    }

    // 6. CLI `notist check` on a workspace project resolves nested WikiLinks cleanly
    //    (both single-file `notist check notes/clean_wiki.md` with Notist.toml and directory `notist check .`).
    let clean_doc = root.join("notes/clean_wiki.md");
    std::fs::write(&clean_doc, "# Clean\n\nSee [[毕设Draft#三个关键问题]].\n").unwrap();
    std::fs::write(root.join("Notist.toml"), "[package]\nname = \"vault\"\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_notist"))
        .arg("check")
        .arg(&clean_doc)
        .current_dir(root)
        .output()
        .expect("run notist check");
    assert!(
        out.status.success(),
        "notist check failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).trim().is_empty(),
        "expected zero warnings from notist check on valid wikilink, got: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn component_asset_hash_tracks_entry_and_sibling_assets_with_isolation() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    let comp_pkg = root.join("__Notist/components");
    let pele_pkg = root.join("__Notist/pele");
    std::fs::create_dir_all(comp_pkg.join("components/alpha")).unwrap();
    std::fs::create_dir_all(comp_pkg.join("components/beta")).unwrap();
    std::fs::create_dir_all(pele_pkg.join("components/diagram")).unwrap();
    std::fs::create_dir_all(root.join("notes")).unwrap();

    std::fs::write(
        root.join("Notist.toml"),
        r#"[package]
name = "vault"

[dependencies]
components = { path = "./__Notist/components" }
pele = { path = "./__Notist/pele" }
"#,
    )
    .unwrap();

    std::fs::write(
        comp_pkg.join("Notist.toml"),
        "[package]\nname = \"components\"\nentry = \"lib.not\"\n",
    )
    .unwrap();
    std::fs::write(
        comp_pkg.join("lib.not"),
        "fn alpha() -> Block;\nfn beta() -> Block;\nfn ghost() -> Block;\n",
    )
    .unwrap();
    let alpha_entry = comp_pkg.join("components/alpha/index.js");
    let alpha_helper = comp_pkg.join("components/alpha/helper.js");
    let alpha_css = comp_pkg.join("components/alpha/style.css");
    std::fs::write(
        &alpha_entry,
        "import { label } from './helper.js';\nexport default class Alpha extends HTMLElement { connectedCallback() { this.textContent = label; } }\n",
    )
    .unwrap();
    std::fs::write(&alpha_helper, "export const label = 'alpha-v1';\n").unwrap();
    std::fs::write(
        comp_pkg.join("components/beta/index.js"),
        "export default class Beta extends HTMLElement {}\n",
    )
    .unwrap();

    std::fs::write(
        pele_pkg.join("Notist.toml"),
        "[package]\nname = \"pele\"\nentry = \"lib.not\"\n",
    )
    .unwrap();
    std::fs::write(pele_pkg.join("lib.not"), "fn diagram() -> Block;\n").unwrap();
    std::fs::write(
        pele_pkg.join("components/diagram/index.js"),
        "export default class Diagram extends HTMLElement {}\n",
    )
    .unwrap();

    let doc_path = root.join("notes/doc.md");
    let doc_src = concat!(
        "#import \"components\": alpha, beta, ghost\n",
        "#import \"pele\": diagram\n\n",
        "#alpha()\n\n",
        "#beta()\n\n",
        "#diagram()\n\n",
        "#ghost()\n",
    );
    std::fs::write(&doc_path, doc_src).unwrap();
    let doc_uri = url::Url::from_file_path(&doc_path).unwrap().to_string();

    let mut server = Lsp::initialized(root);
    let open_diags = server.open(&doc_uri, 1, doc_src);
    assert_eq!(open_diags["params"]["diagnostics"], json!([]));

    let fetch_hashes = |server: &mut Lsp, base_id: u64| -> (Value, Value) {
        let eval = server.request(base_id, "notist/evalWidgets", json!({ "uri": doc_uri }));
        let doc = server.request(
            base_id + 1,
            "notist/evaluateDocument",
            json!({ "uri": doc_uri }),
        );
        (
            eval["result"]["components"].clone(),
            doc["result"]["manifest"]["components"].clone(),
        )
    };
    let hash_of = |comps: &Value, name: &str| -> Option<String> {
        comps
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == name)
            .unwrap()
            .get("assetHash")
            .and_then(|v| v.as_str())
            .map(str::to_owned)
    };

    // 1. Initial `evalWidgets` and `renderDocument` return identical 16-char hex hashes,
    //    and omit `assetHash` for components without a JS entry.
    let (eval0, render0) = fetch_hashes(&mut server, 10);
    let alpha0 = hash_of(&eval0, "alpha").expect("alpha assetHash");
    let beta0 = hash_of(&eval0, "beta").expect("beta assetHash");
    let diagram0 = hash_of(&eval0, "diagram").expect("diagram assetHash");
    assert_eq!(alpha0.len(), 16);
    assert!(alpha0.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(Some(alpha0.clone()), hash_of(&render0, "alpha"));
    assert_eq!(Some(beta0.clone()), hash_of(&render0, "beta"));
    assert_eq!(Some(diagram0.clone()), hash_of(&render0, "diagram"));
    assert!(hash_of(&eval0, "ghost").is_none());
    assert!(hash_of(&render0, "ghost").is_none());

    // 2. Editing `alpha/index.js` changes ONLY `alpha`'s `assetHash`;
    //    same-package `beta` and cross-package `diagram` stay identical.
    std::fs::write(
        &alpha_entry,
        "import { label } from './helper.js';\nexport default class Alpha extends HTMLElement { connectedCallback() { this.textContent = label + '!'; } }\n",
    )
    .unwrap();
    let (eval1, render1) = fetch_hashes(&mut server, 20);
    let alpha1 = hash_of(&eval1, "alpha").expect("alpha assetHash after entry edit");
    assert_ne!(alpha1, alpha0);
    assert_eq!(Some(alpha1.clone()), hash_of(&render1, "alpha"));
    assert_eq!(hash_of(&eval1, "beta"), Some(beta0.clone()));
    assert_eq!(hash_of(&render1, "beta"), Some(beta0.clone()));
    assert_eq!(hash_of(&eval1, "diagram"), Some(diagram0.clone()));
    assert_eq!(hash_of(&render1, "diagram"), Some(diagram0.clone()));

    // 3. Editing sibling `alpha/helper.js` changes ONLY `alpha`'s `assetHash`.
    std::fs::write(&alpha_helper, "export const label = 'alpha-v2';\n").unwrap();
    let (eval2, render2) = fetch_hashes(&mut server, 30);
    let alpha2 = hash_of(&eval2, "alpha").expect("alpha assetHash after helper edit");
    assert_ne!(alpha2, alpha1);
    assert_eq!(Some(alpha2.clone()), hash_of(&render2, "alpha"));
    assert_eq!(hash_of(&eval2, "beta"), Some(beta0.clone()));
    assert_eq!(hash_of(&eval2, "diagram"), Some(diagram0.clone()));

    // 4. Adding a new sibling asset (`alpha/style.css`) changes ONLY `alpha`'s `assetHash`,
    //    and removing it restores the previous hash deterministically.
    std::fs::write(&alpha_css, ":host { display: block; }\n").unwrap();
    let (eval3, render3) = fetch_hashes(&mut server, 40);
    let alpha3 = hash_of(&eval3, "alpha").expect("alpha assetHash after adding css");
    assert_ne!(alpha3, alpha2);
    assert_eq!(Some(alpha3.clone()), hash_of(&render3, "alpha"));
    assert_eq!(hash_of(&eval3, "beta"), Some(beta0.clone()));
    assert_eq!(hash_of(&eval3, "diagram"), Some(diagram0.clone()));

    std::fs::remove_file(&alpha_css).unwrap();
    let (eval4, render4) = fetch_hashes(&mut server, 50);
    assert_eq!(hash_of(&eval4, "alpha"), Some(alpha2.clone()));
    assert_eq!(hash_of(&render4, "alpha"), Some(alpha2));
    assert_eq!(hash_of(&eval4, "beta"), Some(beta0));
    assert_eq!(hash_of(&eval4, "diagram"), Some(diagram0));
}

#[test]
fn did_change_watched_files_sync_barrier_eliminates_stale_eval_and_render_race() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    let pkg_dir = root.join("pkg");
    std::fs::create_dir_all(pkg_dir.join("components")).unwrap();
    std::fs::create_dir_all(root.join("notes")).unwrap();

    std::fs::write(
        root.join("Notist.toml"),
        "[package]\nname = \"vault\"\n\n[dependencies]\npkg = { path = \"./pkg\" }\n",
    )
    .unwrap();
    std::fs::write(
        pkg_dir.join("Notist.toml"),
        "[package]\nname = \"pkg\"\nentry = \"lib.not\"\n",
    )
    .unwrap();
    let pkg_lib_path = pkg_dir.join("lib.not");
    std::fs::write(
        &pkg_lib_path,
        "fn badge() -> Inline { strong(text(\"pkg-init\")) }\nfn fresh() -> Block;\n",
    )
    .unwrap();

    let local_lib_path = root.join("local.not");
    std::fs::write(
        &local_lib_path,
        "fn tag_line() -> Inline { text(\"local-init\") }\n",
    )
    .unwrap();

    // Populate many vault files so a full vault scan takes non-trivial time,
    // exercising the synchronization barrier under real `spawn_blocking` latency.
    for i in 0..80 {
        std::fs::write(
            root.join(format!("notes/filler_{i:03}.md")),
            format!("# Filler {i}\n\nParagraph content for note {i}.\n"),
        )
        .unwrap();
    }

    let doc_path = root.join("notes/main.md");
    let doc_src = concat!(
        "#import \"pkg\": badge, fresh\n",
        "#import \"../local.not\": tag_line\n\n",
        "Pkg: #badge()\n\n",
        "Local: #tag_line()\n\n",
        "#fresh()\n",
    );
    std::fs::write(&doc_path, doc_src).unwrap();

    let doc_uri = url::Url::from_file_path(&doc_path).unwrap().to_string();
    let pkg_lib_uri = url::Url::from_file_path(&pkg_lib_path).unwrap().to_string();
    let local_lib_uri = url::Url::from_file_path(&local_lib_path).unwrap().to_string();

    let mut server = Lsp::initialized_with_capabilities(
        root,
        json!({ "window": { "workDoneProgress": true } }),
    );
    server.until(|m| m["method"] == "$/progress" && m["params"]["value"]["kind"] == "end");
    let open_diags = server.open(&doc_uri, 1, doc_src);
    assert_eq!(open_diags["params"]["diagnostics"], json!([]));

    // 1. Targeted `didChangeWatchedFiles` on `pkg/lib.not` and `local.not` followed
    //    immediately (0ms) by `evalWidgets` and `renderDocument` must consistently see
    //    the latest content.
    let mut next_id = 100u64;
    for i in 1..=8 {
        let pkg_marker = format!("pkg-rev-{i}");
        let local_marker = format!("local-rev-{i}");
        std::fs::write(
            &pkg_lib_path,
            format!("fn badge() -> Inline {{ strong(text(\"{pkg_marker}\")) }}\nfn fresh() -> Block;\n"),
        )
        .unwrap();
        std::fs::write(
            &local_lib_path,
            format!("fn tag_line() -> Inline {{ text(\"{local_marker}\") }}\n"),
        )
        .unwrap();
        server.watched_files_changed_events(json!([
            { "uri": pkg_lib_uri, "type": 2 },
            { "uri": local_lib_uri, "type": 2 }
        ]));
        let eval = server.request(next_id, "notist/evalWidgets", json!({ "uri": doc_uri }));
        let doc = server.request(next_id + 1, "notist/evaluateDocument", json!({ "uri": doc_uri }));
        next_id += 2;

        let eval_htmls = render_eval_widgets(&eval, "notes/main.md", None, None);
        let eval_pkg_html = eval_htmls[0].as_deref().unwrap();
        let eval_local_html = eval_htmls[1].as_deref().unwrap();
        let render_html = render_eval_doc_html(&doc, "notes/main.md", None);
        assert!(
            eval_pkg_html.contains(&pkg_marker),
            "iteration {i}: evalWidgets read stale pkg/lib.not: {eval_pkg_html}"
        );
        assert!(
            eval_local_html.contains(&local_marker),
            "iteration {i}: evalWidgets read stale local.not: {eval_local_html}"
        );
        assert!(
            render_html.contains(&pkg_marker) && render_html.contains(&local_marker),
            "iteration {i}: evaluateDocument read stale module: {render_html}"
        );
    }

    // 2. Broad `didChangeWatchedFiles` (`changes: []`, triggering full `sync_vault_from_disk`)
    //    followed immediately (0ms) by `evalWidgets` and `evaluateDocument` must still wait
    //    for disk sync completion rather than returning stale snapshots.
    for i in 1..=5 {
        let local_marker = format!("local-full-{i}");
        let pkg_marker = format!("pkg-full-{i}");
        std::fs::write(
            &local_lib_path,
            format!("fn tag_line() -> Inline {{ text(\"{local_marker}\") }}\n"),
        )
        .unwrap();
        std::fs::write(
            &pkg_lib_path,
            format!("fn badge() -> Inline {{ strong(text(\"{pkg_marker}\")) }}\nfn fresh() -> Block;\n"),
        )
        .unwrap();
        server.watched_files_changed();
        let eval = server.request(next_id, "notist/evalWidgets", json!({ "uri": doc_uri }));
        let doc = server.request(next_id + 1, "notist/evaluateDocument", json!({ "uri": doc_uri }));
        next_id += 2;

        let eval_htmls = render_eval_widgets(&eval, "notes/main.md", None, None);
        let badge_html = eval_htmls[0].as_deref().unwrap();
        let local_html = eval_htmls[1].as_deref().unwrap();
        let render_html = render_eval_doc_html(&doc, "notes/main.md", None);
        assert!(
            badge_html.contains(&pkg_marker),
            "full sync iter {i}: evalWidgets stale pkg/lib.not: {badge_html}"
        );
        assert!(
            local_html.contains(&local_marker),
            "full sync iter {i}: evalWidgets stale local.not: {local_html}"
        );
        assert!(
            render_html.contains(&pkg_marker) && render_html.contains(&local_marker),
            "full sync iter {i}: evaluateDocument stale output: {render_html}"
        );
    }

    // 3. Creating and then deleting a new component entry `pkg/components/fresh/index.js`
    //    with targeted `didChangeWatchedFiles` immediately updates `package_components`,
    //    custom element tag rendering, and `assetHash` without race.
    let fresh_dir = pkg_dir.join("components/fresh");
    let fresh_entry = fresh_dir.join("index.js");
    std::fs::create_dir_all(&fresh_dir).unwrap();
    std::fs::write(
        &fresh_entry,
        "export default class Fresh extends HTMLElement {}\n",
    )
    .unwrap();
    let fresh_uri = url::Url::from_file_path(&fresh_entry).unwrap().to_string();

    server.watched_files_changed_events(json!([
        { "uri": fresh_uri, "type": 1 }
    ]));
    let eval_created = server.request(next_id, "notist/evalWidgets", json!({ "uri": doc_uri }));
    let doc_created = server.request(next_id + 1, "notist/evaluateDocument", json!({ "uri": doc_uri }));
    next_id += 2;

    let fresh_comp = eval_created["result"]["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "fresh")
        .expect("fresh component");
    assert!(
        fresh_comp["entryPath"]
            .as_str()
            .is_some_and(|p| p.ends_with("/components/fresh/index.js")),
        "expected discovered fresh component entryPath: {fresh_comp}"
    );
    assert!(
        fresh_comp["assetHash"].as_str().is_some_and(|h| h.len() == 16),
        "expected fresh assetHash: {fresh_comp}"
    );
    let fresh_tag = fresh_comp["tag"].as_str().unwrap();
    let eval_created_htmls = render_eval_widgets(&eval_created, "notes/main.md", None, None);
    assert!(
        eval_created_htmls[2]
            .as_deref()
            .unwrap()
            .contains(&format!("<{fresh_tag}")),
        "expected custom element tag after creation: {eval_created_htmls:?}"
    );
    let doc_created_html = render_eval_doc_html(&doc_created, "notes/main.md", None);
    assert!(
        doc_created_html.contains(&format!("<{fresh_tag}")),
        "expected custom element tag in evaluateDocument after creation: {doc_created_html}"
    );

    // Deleting the component entry immediately falls back to semantic component HTML and omits `assetHash`.
    std::fs::remove_file(&fresh_entry).unwrap();
    server.watched_files_changed_events(json!([
        { "uri": fresh_uri, "type": 3 }
    ]));
    let eval_deleted = server.request(next_id, "notist/evalWidgets", json!({ "uri": doc_uri }));
    let fresh_after_del = eval_deleted["result"]["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "fresh")
        .expect("fresh component after delete");
    assert!(
        fresh_after_del["entryPath"].is_null(),
        "expected null entryPath after delete: {fresh_after_del}"
    );
    assert!(
        fresh_after_del.get("assetHash").is_none(),
        "expected no assetHash after delete: {fresh_after_del}"
    );
}

#[test]
fn annotations_reach_widget_and_document_previews() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let layout = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/layout")
        .canonicalize()
        .unwrap();
    std::fs::write(
        root.join("Notist.toml"),
        format!("[package]\nname='demo'\n[dependencies]\ngrid={{path={layout:?}}}"),
    )
    .unwrap();
    let uri = url::Url::from_file_path(root.join("preview.md"))
        .unwrap()
        .to_string();
    let mut server = Lsp::initialized(root);
    server.open(
        &uri,
        1,
        "#import \"grid\" as g\n\n@g.Center\n@g.Columns {}\n#[\n    A\n\n    B\n]\n",
    );
    let w_resp = server.request(2, "notist/evalWidgets", json!({"uri": uri}));
    let w_html = render_eval_widgets(&w_resp, "preview.md", None, None)
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        w_html.contains("notist-center notist-columns")
            && w_html.contains("minmax(0,1fr) minmax(0,1fr)"),
        "notist/evalWidgets: {w_html}"
    );
    let d_resp = server.request(3, "notist/evaluateDocument", json!({"uri": uri}));
    let d_html = render_eval_doc_html(&d_resp, "preview.md", None);
    assert!(
        d_html.contains("notist-center notist-columns")
            && d_html.contains("minmax(0,1fr) minmax(0,1fr)"),
        "notist/evaluateDocument: {d_html}"
    );
}

#[test]
fn inspect_document_layer2_overlay_and_layer3_transient_isolation() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::write(
        root.join("ui.not"),
        "fn badge(label: String) -> Inline;\nfn wrap(label: String) -> Inline { badge(label) }\n",
    )
    .unwrap();
    let doc_path = root.join("note.md");
    std::fs::write(&doc_path, "# Disk Title\n\nDisk body.\n").unwrap();
    let uri = url::Url::from_file_path(&doc_path).unwrap().to_string();

    let mut server = Lsp::initialized(root);

    // Layer 1 (disk snapshot before didOpen): default `stages` returns `evaluated` only.
    let disk_resp = server.request(2, "notist/inspectDocument", json!({ "uri": uri }));
    let disk = &disk_resp["result"];
    assert!(disk["version"].is_null(), "disk inspect version: {disk}");
    assert!(
        disk["projectRoot"].as_str().is_some_and(|p| !p.is_empty()),
        "expected non-empty projectRoot: {disk}"
    );
    assert!(disk["stages"].get("ast").is_none());
    assert!(disk["stages"].get("lowered").is_none());
    assert!(disk["stages"]["evaluated"]["blocks"].is_array());
    assert!(disk["stages"]["evaluated"].to_string().contains("Disk Title"));
    assert_eq!(disk["diagnostics"], json!([]));
    assert_eq!(disk["truncated"], json!(false));

    // Layer 2: open and edit in memory without saving to disk.
    server.open(&uri, 1, "# Open V1\n");
    server.change(
        &uri,
        2,
        "#import \"./ui.not\" as ui\n\n# Unsaved Overlay\n\nHello #ui.wrap(\"live\")!\n",
    );

    let overlay_resp = server.request(
        3,
        "notist/inspectDocument",
        json!({
            "uri": uri,
            "stages": ["ast", "lowered", "evaluated"]
        }),
    );
    let overlay = &overlay_resp["result"];
    assert_eq!(overlay["version"], json!(2));
    assert_eq!(overlay["diagnostics"], json!([]));
    assert_eq!(overlay["truncated"], json!(false));
    assert!(
        overlay["stages"]["ast"]["blocks"]
            .to_string()
            .contains("Unsaved Overlay"),
        "ast should reflect Layer 2 overlay: {overlay}"
    );
    assert!(
        overlay["stages"]["ast"]["declarations"]
            .as_array()
            .is_some_and(|d| d.len() == 1),
        "ast declarations should include import: {overlay}"
    );
    assert!(
        overlay["stages"]["lowered"]["blocks"]
            .as_array()
            .is_some_and(|b| b.len() == 2),
        "lowered blocks should match top-level blocks: {overlay}"
    );
    assert!(
        overlay["stages"]["lowered"]["symbols"]
            .as_object()
            .is_some_and(|syms| syms.values().any(|v| v == "ui::wrap")),
        "lowered symbols should resolve ui::wrap: {overlay}"
    );
    assert!(
        overlay["stages"]["evaluated"]["blocks"]
            .to_string()
            .contains("\"ctor\":\"badge\"")
            && overlay["stages"]["evaluated"]["blocks"]
                .to_string()
                .contains("\"label\":\"live\""),
        "evaluated should contain badge custom node: {overlay}"
    );

    // Layer 3: transient `text` overrides Layer 2 without mutating session state.
    let transient_resp = server.request(
        4,
        "notist/inspectDocument",
        json!({
            "uri": uri,
            "text": "#import \"./ui.not\" as ui\n\n# Transient Preview\n\nBody #ui.wrap(\"ephemeral\")\n",
            "stages": ["ast", "lowered", "evaluated"]
        }),
    );
    let transient = &transient_resp["result"];
    assert!(
        transient["version"].is_null(),
        "differing transient text must report null version: {transient}"
    );
    assert_eq!(transient["diagnostics"], json!([]));
    assert!(
        transient["stages"]["ast"]["blocks"]
            .to_string()
            .contains("Transient Preview")
            && transient["stages"]["evaluated"]["blocks"]
                .to_string()
                .contains("\"label\":\"ephemeral\""),
        "transient inspect should use Layer 3 text: {transient}"
    );

    // Verify Layer 3 did NOT pollute the session: inspecting without `text` still sees Layer 2.
    let after_resp = server.request(
        5,
        "notist/inspectDocument",
        json!({
            "uri": uri,
            "stages": ["ast", "evaluated"]
        }),
    );
    let after = &after_resp["result"];
    assert_eq!(after["version"], json!(2));
    let after_str = after["stages"].to_string();
    assert!(
        after_str.contains("Unsaved Overlay") && !after_str.contains("Transient Preview"),
        "Layer 3 transient text must not pollute session: {after}"
    );
}

#[test]
fn inspect_document_line_range_selector_and_max_nodes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let doc_path = root.join("long.md");
    let uri = url::Url::from_file_path(&doc_path).unwrap().to_string();
    let mut server = Lsp::initialized(root);

    let source = concat!(
        "# First Heading\n",                                        // L1
        "\n",                                                       // L2
        "@{ id: \"intro\", tags: \"alpha, beta\" }\n",              // L3
        "Intro **bold**.\n",                                        // L4
        "\n",                                                       // L5
        "## Second Heading\n",                                      // L6
        "\n",                                                       // L7
        "Second paragraph text.\n",                                 // L8
        "\n",                                                       // L9
        "Third paragraph text.\n",                                  // L10
        "\n",                                                       // L11
        "Fourth paragraph text.\n",                                 // L12
    );
    server.open(&uri, 1, source);

    // 1. `lineRange` trims ast, lowered, and evaluated to overlapping top-level blocks only (L3..L6).
    let ranged_resp = server.request(
        2,
        "notist/inspectDocument",
        json!({
            "uri": uri,
            "stages": ["ast", "lowered", "evaluated"],
            "lineRange": { "startLine": 3, "endLine": 6 }
        }),
    );
    let ranged = &ranged_resp["result"];
    assert_eq!(ranged["diagnostics"], json!([]));
    assert_eq!(ranged["truncated"], json!(false));
    assert_eq!(ranged["stages"]["ast"]["blocks"].as_array().unwrap().len(), 2);
    assert_eq!(
        ranged["stages"]["lowered"]["blocks"].as_array().unwrap().len(),
        2
    );
    let eval_blocks = ranged["stages"]["evaluated"]["blocks"].as_array().unwrap();
    assert_eq!(eval_blocks.len(), 2, "expected L3-L4 para and L6 heading: {ranged}");
    let eval_str = ranged["stages"]["evaluated"].to_string();
    assert!(eval_str.contains("Intro") && eval_str.contains("Second Heading"));
    assert!(!eval_str.contains("First Heading") && !eval_str.contains("Third paragraph"));

    // 2. `selector` filters evaluated stage via `notist::query`.
    let by_id = server.request(
        3,
        "notist/inspectDocument",
        json!({
            "uri": uri,
            "stages": ["evaluated"],
            "selector": "id:intro"
        }),
    );
    let id_matches = by_id["result"]["stages"]["evaluated"]["matches"]
        .as_array()
        .unwrap();
    assert_eq!(id_matches.len(), 1, "id:intro matches: {by_id}");
    assert_eq!(id_matches[0]["ctor"], json!("paragraph"));

    let by_tag = server.request(
        4,
        "notist/inspectDocument",
        json!({
            "uri": uri,
            "stages": ["evaluated"],
            "selector": "tag:beta"
        }),
    );
    let tag_matches = by_tag["result"]["stages"]["evaluated"]["matches"]
        .as_array()
        .unwrap();
    assert_eq!(tag_matches.len(), 1, "tag:beta matches: {by_tag}");
    assert_eq!(tag_matches[0]["ctor"], json!("paragraph"));

    let by_strong = server.request(
        5,
        "notist/inspectDocument",
        json!({
            "uri": uri,
            "stages": ["evaluated"],
            "selector": "ctor:strong",
            "lineRange": { "startLine": 1, "endLine": 5 }
        }),
    );
    let strong_matches = by_strong["result"]["stages"]["evaluated"]["matches"]
        .as_array()
        .unwrap();
    assert_eq!(strong_matches.len(), 1, "ctor:strong matches: {by_strong}");
    assert_eq!(strong_matches[0]["ctor"], json!("strong"));
    assert_eq!(strong_matches[0]["level"], json!("inline"));

    // 3. `maxNodes` truncates and sets `truncated: true`.
    let capped_resp = server.request(
        6,
        "notist/inspectDocument",
        json!({
            "uri": uri,
            "stages": ["ast", "lowered", "evaluated"],
            "maxNodes": 3
        }),
    );
    let capped = &capped_resp["result"];
    assert_eq!(capped["truncated"], json!(true), "expected truncation: {capped}");
    assert!(
        capped["stages"]["evaluated"]["blocks"]
            .as_array()
            .unwrap()
            .len()
            < 6,
        "evaluated blocks should be truncated: {capped}"
    );
    assert!(
        capped["stages"]["ast"]["blocks"].as_array().unwrap().len() < 6,
        "ast blocks should be truncated: {capped}"
    );

    // 4. Invalid params return JSON-RPC errors cleanly.
    let bad_range = server.request(
        7,
        "notist/inspectDocument",
        json!({
            "uri": uri,
            "lineRange": { "startLine": 0, "endLine": 5 }
        }),
    );
    assert!(bad_range.get("error").is_some(), "expected error for startLine 0: {bad_range}");

    let bad_selector = server.request(
        8,
        "notist/inspectDocument",
        json!({
            "uri": uri,
            "selector": "not-a-valid-selector"
        }),
    );
    assert!(
        bad_selector.get("error").is_some(),
        "expected error for invalid selector: {bad_selector}"
    );
}

#[test]
fn inspect_document_syntax_and_type_errors_return_diagnostics() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let doc_path = root.join("broken.md");
    let uri = url::Url::from_file_path(&doc_path).unwrap().to_string();
    let mut server = Lsp::initialized(root);

    // 1. Syntax error: returns parse diagnostics and recovered AST without panicking.
    let syntax_resp = server.request(
        2,
        "notist/inspectDocument",
        json!({
            "uri": uri,
            "text": "# Heading\n\n#(1 + )\n",
            "stages": ["ast", "lowered", "evaluated"]
        }),
    );
    let syntax = &syntax_resp["result"];
    let syntax_diags = syntax["diagnostics"].as_array().unwrap();
    assert!(!syntax_diags.is_empty(), "expected parse diagnostics: {syntax}");
    assert!(
        syntax_diags.iter().any(|d| d["source"] == "notc:parse"),
        "expected notc:parse diagnostic: {syntax}"
    );
    assert!(
        syntax["stages"].get("ast").is_some(),
        "recovered ast should still be present: {syntax}"
    );
    assert!(syntax["stages"].get("lowered").is_none());
    assert!(syntax["stages"].get("evaluated").is_none());

    // 2. Type error: returns type diagnostics and AST, omits lowered/evaluated without panicking.
    let type_resp = server.request(
        3,
        "notist/inspectDocument",
        json!({
            "uri": uri,
            "text": "# Heading\n\n#(1 + \"oops\")\n",
            "stages": ["ast", "lowered", "evaluated"]
        }),
    );
    let typed = &type_resp["result"];
    let type_diags = typed["diagnostics"].as_array().unwrap();
    assert!(!type_diags.is_empty(), "expected type diagnostics: {typed}");
    assert!(
        type_diags.iter().any(|d| d["source"] == "notc:type"),
        "expected notc:type diagnostic: {typed}"
    );
    assert!(typed["stages"].get("ast").is_some());
    assert!(typed["stages"].get("lowered").is_none());
    assert!(typed["stages"].get("evaluated").is_none());

    // 3. Runtime eval error: returns eval diagnostics while still providing ast & lowered!
    let eval_resp = server.request(
        4,
        "notist/inspectDocument",
        json!({
            "uri": uri,
            "text": "# Heading\n\n#(if 1 / 0 == 0 { para(text(\"a\")) } else { para(text(\"b\")) })\n",
            "stages": ["ast", "lowered", "evaluated"]
        }),
    );
    let eval = &eval_resp["result"];
    let eval_diags = eval["diagnostics"].as_array().unwrap();
    assert!(!eval_diags.is_empty(), "expected eval diagnostics: {eval}");
    assert!(
        eval_diags.iter().any(|d| d["source"] == "notc:eval"),
        "expected notc:eval diagnostic: {eval}"
    );
    assert!(eval["stages"].get("ast").is_some());
    assert!(eval["stages"].get("lowered").is_some());
    assert!(eval["stages"].get("evaluated").is_none());
}

fn decode_base64_for_test(input: &str) -> Vec<u8> {
    fn val(b: u8) -> u8 {
        match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("invalid base64 byte: {b}"),
        }
    }
    let bytes = input.as_bytes();
    assert_eq!(bytes.len() % 4, 0, "base64 length must be multiple of 4");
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

#[test]
fn inspect_document_package_assets_dependencies_and_unlimited_max_nodes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    // Path dependency package with a distinct package name vs root dependency alias.
    let pkg_dir = root.join("demo_pkg");
    std::fs::create_dir_all(pkg_dir.join("dist")).unwrap();
    std::fs::write(
        pkg_dir.join("Notist.toml"),
        "[package]\nname = \"demo_pkg\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(
        pkg_dir.join("lib.not"),
        concat!(
            "let ENTRY = p\"./dist/demo.js\";\n",
            "let EXTRA = p\"./dist/extra.json\";\n",
            "let ICON = p\"./dist/icon.svg\";\n",
            "\n",
            "struct DocMeta {\n",
            "    entry: Path,\n",
            "    extras: List<Path>,\n",
            "}\n",
            "\n",
            "struct BlockMeta {\n",
            "    icon: Path,\n",
            "}\n",
        ),
    )
    .unwrap();
    let demo_js_v1 = "export const version = 1;\n";
    let extra_json = "{\"ok\":true}\n";
    let icon_svg = "<svg xmlns=\"http://www.w3.org/2000/svg\"/>\n";
    std::fs::write(pkg_dir.join("dist/demo.js"), demo_js_v1).unwrap();
    std::fs::write(pkg_dir.join("dist/extra.json"), extra_json).unwrap();
    std::fs::write(pkg_dir.join("dist/icon.svg"), icon_svg).unwrap();
    std::fs::write(pkg_dir.join("dist/secret.js"), "export const secret = true;\n").unwrap();

    std::fs::write(
        root.join("Notist.toml"),
        concat!(
            "[package]\n",
            "name = \"app\"\n",
            "\n",
            "[dependencies]\n",
            "demo = { path = \"./demo_pkg\" }\n",
        ),
    )
    .unwrap();

    // Build a document with > 200 blocks so default maxNodes=200 truncates while maxNodes=0 does not.
    let mut doc_src = String::from(concat!(
        "#import \"demo\" as demo\n",
        "\n",
        "@!demo.DocMeta {\n",
        "    entry: demo.ENTRY,\n",
        "    extras: (demo.EXTRA,),\n",
        "}\n",
        "\n",
        "@demo.BlockMeta { icon: demo.ICON }\n",
        "Lead paragraph.\n",
    ));
    for i in 1..210 {
        doc_src.push_str(&format!("\nParagraph {i}.\n"));
    }

    let doc_path = root.join("note.md");
    std::fs::write(&doc_path, &doc_src).unwrap();
    let uri = url::Url::from_file_path(&doc_path).unwrap().to_string();

    let mut server = Lsp::initialized(root);

    // 1. Default `inspectDocument` (no `renderDocument` called beforehand):
    //    returns `dependencies`, `packageAssets`, authorizes assets for `readPackageAsset`,
    //    and truncates > 200 blocks under default `maxNodes = 200`.
    let resp = server.request(2, "notist/inspectDocument", json!({ "uri": uri }));
    assert!(resp["error"].is_null(), "inspectDocument failed: {resp}");
    let res = &resp["result"];
    assert_eq!(res["diagnostics"], json!([]));
    assert_eq!(
        res["truncated"],
        json!(true),
        "default maxNodes=200 should truncate 210 blocks: {res}"
    );

    // Verify `dependencies` maps alias `"demo"` -> canonical entry module path matching `$type`.
    let deps = res["dependencies"]
        .as_object()
        .expect("expected non-empty dependencies map");
    let demo_entry = deps
        .get("demo")
        .and_then(|v| v.as_str())
        .expect("expected `demo` alias in dependencies");
    assert!(
        demo_entry.ends_with("#lib.not"),
        "expected canonical entry module path for path dep, got: {demo_entry}"
    );

    let annotations = res["stages"]["evaluated"]["annotations"]
        .as_array()
        .expect("expected evaluated doc annotations");
    assert_eq!(annotations.len(), 1);
    assert_eq!(
        annotations[0]["$type"],
        json!(format!("{demo_entry}::DocMeta")),
        "dependencies entry must match canonical $type module prefix"
    );

    let entry_path_json = &annotations[0]["fields"]["entry"];
    let expected_pkg_id = entry_path_json["package"]
        .as_str()
        .expect("expected package field on Data::Path");
    assert_eq!(entry_path_json["path"], json!("dist/demo.js"));

    // Verify `packageAssets` contains all 3 referenced assets and excludes `dist/secret.js`.
    let pkg_assets = res["packageAssets"]
        .as_array()
        .expect("expected non-empty packageAssets");
    assert_eq!(
        pkg_assets.len(),
        3,
        "expected exactly 3 referenced packageAssets (demo.js, extra.json, icon.svg): {pkg_assets:?}"
    );
    assert!(
        !pkg_assets.iter().any(|a| a["relPath"] == "dist/secret.js"),
        "unreferenced secret.js must not appear in packageAssets: {pkg_assets:?}"
    );

    let demo_asset = pkg_assets
        .iter()
        .find(|a| a["relPath"] == "dist/demo.js")
        .expect("expected dist/demo.js in packageAssets");
    assert_eq!(demo_asset["packageId"], json!(expected_pkg_id));
    let demo_asset_path = demo_asset["assetPath"]
        .as_str()
        .expect("expected assetPath string")
        .to_owned();
    assert!(
        demo_asset_path.starts_with("_notist/pkgs/") && demo_asset_path.ends_with("/dist/demo.js"),
        "unexpected assetPath: {demo_asset_path}"
    );
    let demo_hash_v1 = demo_asset["assetHash"]
        .as_str()
        .expect("expected assetHash string")
        .to_owned();
    assert_eq!(demo_hash_v1.len(), 16, "expected 16-hex fnv1a64 hash: {demo_hash_v1}");

    let icon_asset_path = pkg_assets
        .iter()
        .find(|a| a["relPath"] == "dist/icon.svg")
        .expect("expected dist/icon.svg from block attrs in packageAssets")["assetPath"]
        .as_str()
        .unwrap()
        .to_owned();

    // 2. Immediately call `notist/readPackageAsset` WITHOUT calling `notist/renderDocument`!
    let read_js = server.request(
        3,
        "notist/readPackageAsset",
        json!({ "uri": uri, "assetPath": demo_asset_path }),
    );
    assert!(
        read_js["error"].is_null(),
        "readPackageAsset should succeed directly after inspectDocument: {read_js}"
    );
    assert_eq!(
        read_js["result"]["mimeType"],
        json!("text/javascript; charset=utf-8")
    );
    assert_eq!(read_js["result"]["encoding"], json!("base64"));
    assert_eq!(
        String::from_utf8(decode_base64_for_test(
            read_js["result"]["content"].as_str().unwrap()
        ))
        .unwrap(),
        demo_js_v1
    );

    let read_svg = server.request(
        4,
        "notist/readPackageAsset",
        json!({ "uri": uri, "assetPath": icon_asset_path }),
    );
    assert!(read_svg["error"].is_null(), "svg read failed: {read_svg}");
    assert_eq!(read_svg["result"]["mimeType"], json!("image/svg+xml"));

    // Unreferenced sibling asset in the same package MUST still be rejected.
    let pkg_prefix = demo_asset_path.strip_suffix("/dist/demo.js").unwrap();
    let read_secret = server.request(
        5,
        "notist/readPackageAsset",
        json!({ "uri": uri, "assetPath": format!("{pkg_prefix}/dist/secret.js") }),
    );
    assert!(
        !read_secret["error"].is_null(),
        "unreferenced package asset must be rejected: {read_secret}"
    );

    // 3. Edit `dist/demo.js` on disk and inspect with `maxNodes: 0` (unlimited):
    //    `truncated` MUST be `false`, all 210 blocks returned, and `assetHash` updated.
    let demo_js_v2 = "export const version = 2;\n";
    std::fs::write(pkg_dir.join("dist/demo.js"), demo_js_v2).unwrap();

    let unlimited_resp = server.request(
        6,
        "notist/inspectDocument",
        json!({
            "uri": uri,
            "stages": ["ast", "lowered", "evaluated"],
            "maxNodes": 0
        }),
    );
    assert!(
        unlimited_resp["error"].is_null(),
        "unlimited inspectDocument failed: {unlimited_resp}"
    );
    let unlimited = &unlimited_resp["result"];
    assert_eq!(
        unlimited["truncated"],
        json!(false),
        "maxNodes: 0 must disable truncation"
    );
    assert_eq!(
        unlimited["stages"]["evaluated"]["blocks"]
            .as_array()
            .unwrap()
            .len(),
        210,
        "maxNodes: 0 must return all 210 evaluated blocks"
    );
    assert_eq!(
        unlimited["stages"]["ast"]["blocks"]
            .as_array()
            .unwrap()
            .len(),
        210,
        "maxNodes: 0 must return all 210 AST blocks"
    );
    assert_eq!(
        unlimited["stages"]["lowered"]["blocks"]
            .as_array()
            .unwrap()
            .len(),
        210,
        "maxNodes: 0 must return all 210 lowered blocks"
    );

    let demo_hash_v2 = unlimited["packageAssets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["relPath"] == "dist/demo.js")
        .unwrap()["assetHash"]
        .as_str()
        .unwrap();
    assert_ne!(
        demo_hash_v2, demo_hash_v1,
        "editing package asset on disk must update assetHash"
    );

    let read_js_v2 = server.request(
        7,
        "notist/readPackageAsset",
        json!({ "uri": uri, "assetPath": demo_asset_path }),
    );
    assert_eq!(
        String::from_utf8(decode_base64_for_test(
            read_js_v2["result"]["content"].as_str().unwrap()
        ))
        .unwrap(),
        demo_js_v2
    );
}

#[test]
fn lsp_eval_widgets_and_render_document_render_video_embeds() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("docs/video")).unwrap();
    std::fs::create_dir_all(root.join("docs/images")).unwrap();
    std::fs::write(root.join("docs/video/demo.mp4"), b"fake-mp4").unwrap();
    std::fs::write(root.join("docs/video/clip.WEBM"), b"fake-webm").unwrap();
    std::fs::write(root.join("docs/images/pic.png"), b"fake-png").unwrap();

    let doc_path = root.join("docs/note.md");
    let doc_src = "\
# Media

![](video/demo.mp4)

![Demo \"A\" & B](video/clip.WEBM?v=1#t=2)

![Remote](https://example.com/reel.mp4#t=3)

![Pic](images/pic.png)
";
    std::fs::write(&doc_path, doc_src).unwrap();

    let mut server = Lsp::initialized(root);
    let doc_uri = url::Url::from_file_path(&doc_path).unwrap().to_string();
    let diags = server.open(&doc_uri, 1, doc_src);
    assert_eq!(diags["params"]["diagnostics"], json!([]));

    let eval_resp = server.request(
        10,
        "notist/evalWidgets",
        json!({ "uri": doc_uri }),
    );
    let widgets = render_eval_widgets(
        &eval_resp,
        "docs/note.md",
        Some("celestite-file://workspace/"),
        None,
    );
    assert_eq!(widgets.len(), 4, "widgets: {widgets:?}");

    let w0 = widgets[0].as_deref().unwrap();
    assert_eq!(
        w0,
        r#"<video controls preload="metadata" playsinline src="celestite-file://workspace/docs/video/demo.mp4" data-notist-src="video/demo.mp4" data-notist-asset="docs/video/demo.mp4"></video>"#
    );
    assert!(!w0.contains("loading="));
    assert!(!w0.contains("decoding="));
    assert!(!w0.contains("aria-label="));

    let w1 = widgets[1].as_deref().unwrap();
    assert_eq!(
        w1,
        r#"<video controls preload="metadata" playsinline src="celestite-file://workspace/docs/video/clip.WEBM" data-notist-src="video/clip.WEBM?v=1#t=2" data-notist-asset="docs/video/clip.WEBM" aria-label="Demo &quot;A&quot; &amp; B"></video>"#
    );

    let w2 = widgets[2].as_deref().unwrap();
    assert_eq!(
        w2,
        r#"<video controls preload="metadata" playsinline src="https://example.com/reel.mp4#t=3" data-notist-src="https://example.com/reel.mp4#t=3" aria-label="Remote"></video>"#
    );
    assert!(!w2.contains("data-notist-asset="));

    let w3 = widgets[3].as_deref().unwrap();
    assert_eq!(
        w3,
        r#"<img src="celestite-file://workspace/docs/images/pic.png" alt="Pic" data-notist-src="images/pic.png" data-notist-asset="docs/images/pic.png" loading="lazy" decoding="async">"#
    );

    let doc_resp = server.request(
        11,
        "notist/evaluateDocument",
        json!({ "uri": doc_uri }),
    );
    let html = render_eval_doc_html(&doc_resp, "docs/note.md", Some("celestite-file://workspace/"));
    assert!(html.contains(w0), "evaluateDocument missing w0: {html}");
    assert!(html.contains(w1), "evaluateDocument missing w1: {html}");
    assert!(html.contains(w2), "evaluateDocument missing w2: {html}");
    assert!(html.contains(w3), "evaluateDocument missing w3: {html}");
}

#[test]
fn workspace_member_prefixes_local_components_and_assets_under_workspace_root() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path();

    // Workspace root with two members (`book`, `website`) + local path dep member.
    std::fs::write(
        ws.join("Notist.toml"),
        "[workspace]\nmembers = [\"book\", \"website\", \"book/_components/item_tree\"]\n",
    )
    .unwrap();

    // Member 1: `book`
    let book = ws.join("book");
    std::fs::create_dir_all(book.join("understand/assets")).unwrap();
    std::fs::create_dir_all(book.join("shared")).unwrap();
    std::fs::create_dir_all(book.join("_components/ranim/example")).unwrap();
    std::fs::create_dir_all(book.join("_components/item_tree/components/item_tree")).unwrap();

    std::fs::write(
        book.join("Notist.toml"),
        r#"[package]
name = "ranim-book"

[dependencies]
item_tree = { path = "_components/item_tree" }
"#,
    )
    .unwrap();

    // Local relative component (directory entry + helper file) + one missing JS component.
    std::fs::write(
        book.join("_components/ranim/lib.not"),
        r#"fn example(name: String, data: Path) -> Block;
fn missing(name: String) -> Block;
"#,
    )
    .unwrap();
    std::fs::write(
        book.join("_components/ranim/example/index.js"),
        "import { label } from './helper.js';\nexport default class extends HTMLElement { connectedCallback() { this.textContent = label; } }\n",
    )
    .unwrap();
    std::fs::write(
        book.join("_components/ranim/example/helper.js"),
        "export const label = 'v1';\n",
    )
    .unwrap();

    // Path dependency package component (`item_tree`).
    std::fs::write(
        book.join("_components/item_tree/Notist.toml"),
        "[package]\nname = \"item_tree\"\n",
    )
    .unwrap();
    std::fs::write(
        book.join("_components/item_tree/lib.not"),
        "fn item_tree(title: String) -> Block;\n",
    )
    .unwrap();
    std::fs::write(
        book.join("_components/item_tree/components/item_tree/index.js"),
        "export default class extends HTMLElement {}\n",
    )
    .unwrap();

    // Local media & Path assets inside `book/`.
    std::fs::write(book.join("understand/assets/diagram.png"), b"fake-png").unwrap();
    std::fs::write(book.join("understand/assets/clip.mp4"), b"fake-mp4").unwrap();
    std::fs::write(book.join("shared/data.json"), br#"{"ok":true}"#).unwrap();

    // Member 2: `website`
    let website = ws.join("website");
    std::fs::create_dir_all(&website).unwrap();
    std::fs::write(
        website.join("Notist.toml"),
        "[package]\nname = \"ranim-website\"\n",
    )
    .unwrap();
    std::fs::write(website.join("index.md"), "# Website\n").unwrap();

    let doc_path = book.join("understand/demo.md");
    let doc_src = r#"#import "../_components/ranim/lib.not" as ranim
#import "item_tree" as tree

# Demo

#ranim.example("scene-a", p"../shared/data.json")

#ranim.missing("scene-b")

#tree.item_tree("root")

![Diagram](assets/diagram.png)

![Clip](assets/clip.mp4)

#image(p"./assets/diagram.png", "Typed") #link(p"../shared/data.json", text("Data"))
"#;
    std::fs::write(&doc_path, doc_src).unwrap();
    let doc_uri = url::Url::from_file_path(&doc_path).unwrap().to_string();

    // 1. Start LSP from workspace root (`ws`): local components & assets must carry `book/` prefix,
    //    while `_notist/pkgs/...` package components stay unchanged.
    {
        let mut server = Lsp::initialized(ws);
        let diags = server.open(&doc_uri, 1, doc_src);
        assert_eq!(diags["params"]["diagnostics"], json!([]));

        let eval_req = json!({ "uri": doc_uri });
        let eval_resp = server.request(10, "notist/evalWidgets", eval_req.clone());
        let doc_resp = server.request(11, "notist/evaluateDocument", eval_req);

        for (label, comps_val) in [
            ("evalWidgets", &eval_resp["result"]["components"]),
            ("evaluateDocument", &doc_resp["result"]["manifest"]["components"]),
        ] {
            let comps = comps_val
                .as_array()
                .unwrap_or_else(|| panic!("{label}: missing components"));

            // Local relative component: `entryPath` and `scriptCandidates` carry `book/` prefix.
            let example = comps
                .iter()
                .find(|c| c["name"] == "example")
                .unwrap_or_else(|| panic!("{label}: missing example component: {comps:?}"));
            let entry_path = example["entryPath"].as_str().unwrap();
            assert_eq!(entry_path, "book/_components/ranim/example/index.js", "{label}");
            assert!(
                ws.join(entry_path).is_file(),
                "{label}: resolved entryPath must exist under workspace root: {entry_path}"
            );
            assert_eq!(
                example["scriptCandidates"],
                json!([
                    "book/_components/ranim/example.js",
                    "book/_components/ranim/example/index.js"
                ]),
                "{label}"
            );
            let hash = example["assetHash"].as_str().expect("expected assetHash");
            assert_eq!(hash.len(), 16, "{label}: expected 16-char hex assetHash: {hash}");

            // Missing local component: `entryPath` is null, `scriptCandidates` still carry `book/` prefix.
            let missing = comps
                .iter()
                .find(|c| c["name"] == "missing")
                .unwrap_or_else(|| panic!("{label}: missing `missing` component: {comps:?}"));
            assert!(missing["entryPath"].is_null(), "{label}: {missing}");
            assert_eq!(
                missing["scriptCandidates"],
                json!([
                    "book/_components/ranim/missing.js",
                    "book/_components/ranim/missing/index.js"
                ]),
                "{label}"
            );

            // Package dependency component: keeps `_notist/pkgs/<slug>/...` untouched.
            let tree = comps
                .iter()
                .find(|c| c["name"] == "item_tree")
                .unwrap_or_else(|| panic!("{label}: missing item_tree component: {comps:?}"));
            let tree_entry = tree["entryPath"].as_str().unwrap();
            assert!(
                tree_entry.starts_with("_notist/pkgs/")
                    && tree_entry.ends_with("/components/item_tree/index.js"),
                "{label}: unexpected package entryPath: {tree_entry}"
            );
        }

        // Verify `assetHash` matches between evalWidgets and evaluateDocument, and updates on helper edit.
        let initial_hash = eval_resp["result"]["components"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "example")
            .unwrap()["assetHash"]
            .as_str()
            .unwrap()
            .to_owned();
        let doc_hash = doc_resp["result"]["manifest"]["components"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "example")
            .unwrap()["assetHash"]
            .as_str()
            .unwrap();
        assert_eq!(initial_hash, doc_hash);

        // Verify rendered HTML in both `evaluateDocument` and `evalWidgets` has `book/` prefix for
        // markdown image, markdown video, `ImagePath`, and component `Path` prop.
        let html = render_eval_doc_html(
            &doc_resp,
            "understand/demo.md",
            Some("celestite-file://workspace/"),
        );
        assert!(
            html.contains(
                r#"src="celestite-file://workspace/book/understand/assets/diagram.png""#
            ),
            "evaluateDocument image missing book/ prefix: {html}"
        );
        assert!(
            html.contains(r#"data-notist-asset="book/understand/assets/diagram.png""#),
            "evaluateDocument image data-notist-asset missing book/ prefix: {html}"
        );
        assert!(
            html.contains(
                r#"src="celestite-file://workspace/book/understand/assets/clip.mp4""#
            ),
            "evaluateDocument video missing book/ prefix: {html}"
        );
        assert!(
            html.contains(r#"data-notist-asset="book/understand/assets/clip.mp4""#),
            "evaluateDocument video data-notist-asset missing book/ prefix: {html}"
        );
        assert!(
            html.contains(r#"notist-data="celestite-file://workspace/book/shared/data.json""#),
            "evaluateDocument Path prop missing book/ prefix: {html}"
        );
        assert!(
            html.contains(
                r#"<img src="celestite-file://workspace/book/understand/assets/diagram.png" alt="Typed""#
            ),
            "evaluateDocument ImagePath missing book/ prefix: {html}"
        );
        assert!(
            html.contains(
                r#"href="celestite-file://workspace/book/shared/data.json""#
            ),
            "evaluateDocument LinkPath missing book/ prefix: {html}"
        );

        let widgets_html = render_eval_widgets(
            &eval_resp,
            "understand/demo.md",
            Some("celestite-file://workspace/"),
            None,
        )
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n");
        assert!(
            widgets_html.contains(
                r#"src="celestite-file://workspace/book/understand/assets/diagram.png""#
            ),
            "evalWidgets image missing book/ prefix: {widgets_html}"
        );
        assert!(
            widgets_html.contains(
                r#"src="celestite-file://workspace/book/understand/assets/clip.mp4""#
            ),
            "evalWidgets video missing book/ prefix: {widgets_html}"
        );
        assert!(
            widgets_html
                .contains(r#"notist-data="celestite-file://workspace/book/shared/data.json""#),
            "evalWidgets Path prop missing book/ prefix: {widgets_html}"
        );

        // Verify package asset still reads cleanly via `notist/readPackageAsset`.
        let tree_entry = doc_resp["result"]["manifest"]["components"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "item_tree")
            .unwrap()["entryPath"]
            .as_str()
            .unwrap()
            .to_owned();
        let pkg_asset = server.request(
            12,
            "notist/readPackageAsset",
            json!({ "uri": doc_uri, "assetPath": tree_entry }),
        );
        assert_eq!(pkg_asset["result"]["encoding"], json!("base64"));

        // Verify editing a helper inside the local component dir updates `assetHash`.
        std::fs::write(
            book.join("_components/ranim/example/helper.js"),
            "export const label = 'v2';\n",
        )
        .unwrap();
        let updated = server.request(
            13,
            "notist/evaluateDocument",
            json!({ "uri": doc_uri }),
        );
        let updated_hash = updated["result"]["manifest"]["components"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "example")
            .unwrap()["assetHash"]
            .as_str()
            .unwrap();
        assert_ne!(
            updated_hash, initial_hash,
            "editing local component helper in workspace member must change assetHash"
        );
    }

    // 2. Start LSP directly at `book/` (single-package root where `vroot == workspace_root`):
    //    local components and assets must NOT gain any extra prefix, and package components stay identical.
    {
        let mut server = Lsp::initialized(&book);
        let diags = server.open(&doc_uri, 1, doc_src);
        assert_eq!(diags["params"]["diagnostics"], json!([]));

        let doc_resp = server.request(
            20,
            "notist/evaluateDocument",
            json!({ "uri": doc_uri }),
        );
        let comps = doc_resp["result"]["manifest"]["components"].as_array().unwrap();
        let example = comps.iter().find(|c| c["name"] == "example").unwrap();
        assert_eq!(example["entryPath"], "_components/ranim/example/index.js");
        assert_eq!(
            example["scriptCandidates"],
            json!([
                "_components/ranim/example.js",
                "_components/ranim/example/index.js"
            ])
        );
        let tree = comps.iter().find(|c| c["name"] == "item_tree").unwrap();
        let tree_entry = tree["entryPath"].as_str().unwrap();
        assert!(
            tree_entry.starts_with("_notist/pkgs/")
                && tree_entry.ends_with("/components/item_tree/index.js")
        );

        let html = render_eval_doc_html(
            &doc_resp,
            "understand/demo.md",
            Some("celestite-file://workspace/"),
        );
        assert!(
            html.contains(r#"src="celestite-file://workspace/understand/assets/diagram.png""#),
            "single-package image should not have book/ prefix: {html}"
        );
        assert!(
            html.contains(r#"notist-data="celestite-file://workspace/shared/data.json""#),
            "single-package Path prop should not have book/ prefix: {html}"
        );
    }
}

#[test]
fn inspect_document_line_range_includes_leading_list_item_attr_line() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::write(root.join("tl.not"), "struct Stack;\nstruct Time { at: String = \"\" }\n").unwrap();
    let doc_path = root.join("plan.md");
    let uri = url::Url::from_file_path(&doc_path).unwrap().to_string();
    let mut server = Lsp::initialized(root);

    let source = concat!(
        "#import \"./tl.not\": Stack, Time\n",  // L1
        "\n",                                    // L2
        "# Title\n",                             // L3
        "\n",                                    // L4
        "@Stack\n",                              // L5
        "- first\n",                             // L6
        "@Time { at: \"+1s\" }\n",               // L7
        "- second\n",                            // L8
    );
    server.open(&uri, 1, source);

    // Selecting ONLY L5 (`@Stack`) must still include the list in ast, lowered, and evaluated stages.
    let resp = server.request(
        2,
        "notist/inspectDocument",
        json!({
            "uri": uri,
            "stages": ["ast", "lowered", "evaluated"],
            "lineRange": { "startLine": 5, "endLine": 5 }
        }),
    );
    let result = &resp["result"];
    assert_eq!(result["diagnostics"], json!([]));
    assert_eq!(
        result["stages"]["ast"]["blocks"].as_array().unwrap().len(),
        1,
        "ast should include list on L5: {result}"
    );
    assert_eq!(
        result["stages"]["lowered"]["blocks"].as_array().unwrap().len(),
        1,
        "lowered should include list on L5: {result}"
    );
    let eval_blocks = result["stages"]["evaluated"]["blocks"].as_array().unwrap();
    assert_eq!(eval_blocks.len(), 1, "evaluated should include list on L5: {result}");
    assert_eq!(eval_blocks[0]["ctor"], "list");
    let list_children = eval_blocks[0]["children"].as_array().unwrap();
    assert_eq!(list_children.len(), 2);
    assert_eq!(list_children[0]["ctor"], "list_item");
    assert_eq!(list_children[0]["annotations"][0]["$type"], "tl.not::Stack");
    assert_eq!(list_children[1]["ctor"], "list_item");
    assert_eq!(list_children[1]["annotations"][0]["$type"], "tl.not::Time");
}

#[test]
fn lsp_eval_widgets_and_render_document_render_audio_embeds() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("docs/audio")).unwrap();
    std::fs::create_dir_all(root.join("docs/video")).unwrap();
    std::fs::create_dir_all(root.join("docs/images")).unwrap();
    std::fs::write(root.join("docs/audio/voice.wav"), b"fake-wav").unwrap();
    std::fs::write(root.join("docs/audio/CLIP.MP3"), b"fake-mp3").unwrap();
    std::fs::write(root.join("docs/video/demo.mp4"), b"fake-mp4").unwrap();
    std::fs::write(root.join("docs/images/pic.png"), b"fake-png").unwrap();

    let doc_path = root.join("docs/note.md");
    let doc_src = "\
# Media

![](audio/voice.wav)

![Track \"A\" & B](audio/CLIP.MP3?v=1#t=2)

![Remote](https://example.com/podcast.opus#t=3)

![Video](video/demo.mp4)

![Pic](images/pic.png)
";
    std::fs::write(&doc_path, doc_src).unwrap();

    let mut server = Lsp::initialized(root);
    let doc_uri = url::Url::from_file_path(&doc_path).unwrap().to_string();
    let diags = server.open(&doc_uri, 1, doc_src);
    assert_eq!(diags["params"]["diagnostics"], json!([]));

    let eval_resp = server.request(
        10,
        "notist/evalWidgets",
        json!({ "uri": doc_uri }),
    );
    let widgets = render_eval_widgets(
        &eval_resp,
        "docs/note.md",
        Some("celestite-file://workspace/"),
        None,
    );
    assert_eq!(widgets.len(), 5, "widgets: {widgets:?}");

    let w0 = widgets[0].as_deref().unwrap();
    assert_eq!(
        w0,
        r#"<audio controls preload="metadata" src="celestite-file://workspace/docs/audio/voice.wav" data-notist-src="audio/voice.wav" data-notist-asset="docs/audio/voice.wav"></audio>"#
    );
    assert!(!w0.contains("loading="));
    assert!(!w0.contains("decoding="));
    assert!(!w0.contains("playsinline"));
    assert!(!w0.contains("aria-label="));

    let w1 = widgets[1].as_deref().unwrap();
    assert_eq!(
        w1,
        r#"<audio controls preload="metadata" src="celestite-file://workspace/docs/audio/CLIP.MP3" data-notist-src="audio/CLIP.MP3?v=1#t=2" data-notist-asset="docs/audio/CLIP.MP3" aria-label="Track &quot;A&quot; &amp; B"></audio>"#
    );
    assert!(!w1.contains("loading="));
    assert!(!w1.contains("decoding="));

    let w2 = widgets[2].as_deref().unwrap();
    assert_eq!(
        w2,
        r#"<audio controls preload="metadata" src="https://example.com/podcast.opus#t=3" data-notist-src="https://example.com/podcast.opus#t=3" aria-label="Remote"></audio>"#
    );
    assert!(!w2.contains("data-notist-asset="));

    let w3 = widgets[3].as_deref().unwrap();
    assert_eq!(
        w3,
        r#"<video controls preload="metadata" playsinline src="celestite-file://workspace/docs/video/demo.mp4" data-notist-src="video/demo.mp4" data-notist-asset="docs/video/demo.mp4" aria-label="Video"></video>"#
    );

    let w4 = widgets[4].as_deref().unwrap();
    assert_eq!(
        w4,
        r#"<img src="celestite-file://workspace/docs/images/pic.png" alt="Pic" data-notist-src="images/pic.png" data-notist-asset="docs/images/pic.png" loading="lazy" decoding="async">"#
    );

    let doc_resp = server.request(
        11,
        "notist/evaluateDocument",
        json!({ "uri": doc_uri }),
    );
    let html = render_eval_doc_html(&doc_resp, "docs/note.md", Some("celestite-file://workspace/"));
    assert!(html.contains(w0), "evaluateDocument missing w0: {html}");
    assert!(html.contains(w1), "evaluateDocument missing w1: {html}");
    assert!(html.contains(w2), "evaluateDocument missing w2: {html}");
    assert!(html.contains(w3), "evaluateDocument missing w3: {html}");
    assert!(html.contains(w4), "evaluateDocument missing w4: {html}");
}

#[test]
fn lsp_workspace_member_audio_embed_keeps_prefix_and_package_audio_mime() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path();

    std::fs::write(
        ws.join("Notist.toml"),
        "[workspace]\nmembers = [\"book\", \"book/_pkgs/audio_pkg\"]\n",
    )
    .unwrap();

    let book = ws.join("book");
    std::fs::create_dir_all(book.join("notes/audio")).unwrap();
    std::fs::create_dir_all(book.join("_pkgs/audio_pkg/assets")).unwrap();

    std::fs::write(
        book.join("Notist.toml"),
        "[package]\nname = \"book\"\n\n[dependencies]\naudio_pkg = { path = \"_pkgs/audio_pkg\" }\n",
    )
    .unwrap();
    std::fs::write(
        book.join("_pkgs/audio_pkg/Notist.toml"),
        "[package]\nname = \"audio_pkg\"\n",
    )
    .unwrap();
    std::fs::write(
        book.join("_pkgs/audio_pkg/lib.not"),
        "fn sample() -> Inline { image(p\"./assets/jingle.opus\", \"Jingle\") }\n",
    )
    .unwrap();
    std::fs::write(book.join("_pkgs/audio_pkg/assets/jingle.opus"), b"opus-bytes").unwrap();
    std::fs::write(book.join("notes/audio/VOICE.WAV"), b"wav-bytes").unwrap();

    let doc_path = book.join("notes/demo.md");
    let doc_src = "\
#import \"audio_pkg\" as ap

# Audio

![Voice](audio/VOICE.WAV?v=1#t=2)

#para(ap.sample())
";
    std::fs::write(&doc_path, doc_src).unwrap();
    let doc_uri = url::Url::from_file_path(&doc_path).unwrap().to_string();

    let mut server = Lsp::initialized(ws);
    let diags = server.open(&doc_uri, 1, doc_src);
    assert_eq!(diags["params"]["diagnostics"], json!([]));

    let req = json!({ "uri": doc_uri });
    let eval_resp = server.request(10, "notist/evalWidgets", req.clone());
    let doc_resp = server.request(11, "notist/evaluateDocument", req);

    let expected_local = r#"<audio controls preload="metadata" src="celestite-file://workspace/book/notes/audio/VOICE.WAV" data-notist-src="audio/VOICE.WAV?v=1#t=2" data-notist-asset="book/notes/audio/VOICE.WAV" aria-label="Voice"></audio>"#;
    let widgets_html = render_eval_widgets(
        &eval_resp,
        "notes/demo.md",
        Some("celestite-file://workspace/"),
        None,
    )
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n");
    assert!(
        widgets_html.contains(expected_local),
        "evalWidgets missing prefixed audio: {widgets_html}"
    );
    let html = render_eval_doc_html(&doc_resp, "notes/demo.md", Some("celestite-file://workspace/"));
    assert!(
        html.contains(expected_local),
        "evaluateDocument missing prefixed audio: {html}"
    );
    assert!(
        html.contains(r#"<audio controls preload="metadata" src="celestite-file://workspace/_notist/pkgs/"#)
            && html.contains(r#"/assets/jingle.opus" aria-label="Jingle"></audio>"#),
        "evaluateDocument missing package ImagePath audio: {html}"
    );

    // Extract the package asset path and verify `notist/readPackageAsset` reports `audio/opus`.
    let pkg_prefix = "celestite-file://workspace/";
    let pkg_start = html.find("_notist/pkgs/").unwrap();
    let pkg_end = html[pkg_start..].find('"').unwrap() + pkg_start;
    let pkg_asset_path = &html[pkg_start..pkg_end];
    assert!(!pkg_asset_path.starts_with(pkg_prefix));
    let asset_resp = server.request(
        12,
        "notist/readPackageAsset",
        json!({ "uri": doc_uri, "assetPath": pkg_asset_path }),
    );
    assert_eq!(asset_resp["result"]["mimeType"], json!("audio/opus"));
    assert_eq!(asset_resp["result"]["encoding"], json!("base64"));
}

#[test]
fn lsp_evaluate_document_and_eval_widgets_ir_authorize_assets_and_preserve_parity() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path();

    // Workspace with a path dependency exposing a component, a package asset, and an unauthorized secret.
    let ui_pkg = ws.join("packages/ui");
    std::fs::create_dir_all(ui_pkg.join("assets")).unwrap();
    std::fs::write(
        ui_pkg.join("Notist.toml"),
        "[package]\nname = \"ui\"\n\n[[component]]\nname = \"badge\"\npath = \"badge.js\"\n",
    )
    .unwrap();
    std::fs::write(
        ui_pkg.join("lib.not"),
        "fn badge(icon: Path) -> Block;\nfn logo() -> Inline { image(p\"./assets/logo.svg\", \"Logo\") }\n",
    )
    .unwrap();
    std::fs::write(
        ui_pkg.join("badge.js"),
        "export default class Badge extends HTMLElement {}\n",
    )
    .unwrap();
    std::fs::write(ui_pkg.join("assets/logo.svg"), "<svg/>").unwrap();
    std::fs::write(ui_pkg.join("assets/secret.txt"), "TOP SECRET").unwrap();

    std::fs::write(
        ws.join("Notist.toml"),
        "[package]\nname = \"demo\"\n\n[dependencies]\nui = { path = \"packages/ui\" }\n",
    )
    .unwrap();

    std::fs::create_dir_all(ws.join("docs")).unwrap();
    std::fs::write(ws.join("docs/slides.js"), "export default {};\n").unwrap();
    std::fs::write(ws.join("docs/cover.png"), "png").unwrap();
    let target_path = ws.join("docs/target.md");
    std::fs::write(
        &target_path,
        "# Target\n\n@{ id: \"custom-anchor\" }\n## Anchored Section\n",
    )
    .unwrap();

    let doc_path = ws.join("docs/page.md");
    let doc_src = "\
#import \"notist/ssg\": Page
#import \"notist/view\": View
#import \"ui\" as ui
@!Page { title: \"Eval Parity\" }
@!View { title: \"Slides\", entry: p\"./slides.js\" }

# Intro

See [[target#custom-anchor|Target Anchor]] and #ui.logo().

#ui.badge(p\"./cover.png\")
";
    std::fs::write(&doc_path, doc_src).unwrap();
    let doc_uri = url::Url::from_file_path(&doc_path).unwrap().to_string();

    let mut server = Lsp::initialized_with_capabilities(
        ws,
        json!({ "window": { "workDoneProgress": true } }),
    );
    loop {
        let msg = server.until(|m| m["method"] == "$/progress");
        if msg["params"]["value"]["kind"] == "end" {
            break;
        }
    }
    let diags = server.open(&doc_uri, 1, doc_src);
    assert_eq!(diags["params"]["diagnostics"], json!([]));

    // 1. Call ONLY `notist/evaluateDocument` (never `renderDocument`) first.
    let eval_doc = server.request(
        20,
        "notist/evaluateDocument",
        json!({ "uri": doc_uri }),
    );
    let res = &eval_doc["result"];
    assert!(res["error"].is_null(), "{res}");
    assert_eq!(res["version"], json!(1));
    assert_eq!(res["irVersion"], json!(1));
    assert_eq!(res["title"], json!("Eval Parity"));

    // Round-trip the wire IR back into `notist::Block`.
    let wire: notist::wire::BlockWire =
        serde_json::from_value(res["ir"].clone()).expect("valid BlockWire");
    let block = notist::Block::from_wire(wire).expect("reconstructed Block");
    assert!(
        block
            .doc_attrs()
            .unwrap()
            .has_typed(&notist::view_type_id()),
        "expected @!View annotation preserved in wire IR"
    );

    let manifest = &res["manifest"];
    assert_eq!(
        manifest["wikilinkHrefs"]["target#custom-anchor"],
        json!("./target.md#custom-anchor")
    );
    assert!(
        manifest["componentTags"]
            .as_object()
            .unwrap()
            .values()
            .any(|v| v.as_str().unwrap().contains("badge")),
        "manifest: {manifest}"
    );
    let mounts = manifest["verifiedPackageMounts"].as_array().unwrap();
    let logo_mount = mounts
        .iter()
        .find(|m| m["rel"] == "assets/logo.svg")
        .expect("logo.svg verified mount");
    let logo_mount_rel = logo_mount["mountRel"].as_str().unwrap().to_owned();

    // 2. Verify `notist/readPackageAsset` L4 authorization works directly after `evaluateDocument`
    //    and rejects unauthorized sibling package files.
    let allowed = server.request(
        21,
        "notist/readPackageAsset",
        json!({ "uri": doc_uri, "assetPath": logo_mount_rel }),
    );
    assert_eq!(allowed["result"]["mimeType"], json!("image/svg+xml"));

    let secret_mount_rel = logo_mount_rel.replace("assets/logo.svg", "assets/secret.txt");
    let denied = server.request(
        22,
        "notist/readPackageAsset",
        json!({ "uri": doc_uri, "assetPath": secret_mount_rel }),
    );
    assert!(denied["error"].is_object(), "expected L4 denial: {denied}");

    // 3. Layer 3 transient `text` isolation on `evaluateDocument` does not clobber open version.
    let transient = server.request(
        23,
        "notist/evaluateDocument",
        json!({ "uri": doc_uri, "text": "# Transient Title\n\nBody.\n" }),
    );
    assert!(transient["result"]["version"].is_null());
    assert_eq!(transient["result"]["title"], json!("Transient Title"));

    // 4. `notist/evalWidgets` always returns per-slot wire IR + merged manifest,
    //    both with no extra fields and when legacy clients pass optional `format: "ir"`.
    for (req_id, params) in [
        (24, json!({ "uri": doc_uri, "format": "ir" })),
        (25, json!({ "uri": doc_uri })),
    ] {
        let widgets_ir = server.request(req_id, "notist/evalWidgets", params);
        let wir = &widgets_ir["result"];
        assert_eq!(wir["version"], json!(1));
        assert_eq!(wir["irVersion"], json!(1));
        assert!(wir["manifest"].is_object(), "{wir}");
        let ir_slots = wir["widgets"].as_array().unwrap();
        assert!(!ir_slots.is_empty());
        assert!(ir_slots.iter().all(|w| w.get("html").is_none()));
        assert!(
            ir_slots
                .iter()
                .any(|w| w["ir"]["level"] == "inline" && w["ir"]["value"]["kind"] == "imagePath"),
            "ir_slots: {ir_slots:?}"
        );
        assert!(
            ir_slots
                .iter()
                .any(|w| w["ir"]["level"] == "block" && w["ir"]["value"]["kind"] == "custom"),
            "ir_slots: {ir_slots:?}"
        );
        let rendered_slots = render_eval_widgets(
            &widgets_ir,
            "docs/page.md",
            Some("celestite-file:///ws"),
            None,
        );
        assert!(
            rendered_slots
                .iter()
                .flatten()
                .any(|h| h.contains("<img") && h.contains("assets/logo.svg")),
            "rendered_slots: {rendered_slots:?}"
        );
    }

    // 5. Removed `notist/renderDocument` returns JSON-RPC Method Not Found (-32601).
    let removed = server.request(26, "notist/renderDocument", json!({ "uri": doc_uri }));
    assert_eq!(
        removed["error"]["code"],
        json!(-32601),
        "expected Method Not Found for removed notist/renderDocument: {removed}"
    );
}

#[test]
fn eval_widgets_merges_authorized_assets_without_clobbering_document_level_assets() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path();

    let deck_pkg = ws.join("packages/deck");
    std::fs::create_dir_all(deck_pkg.join("assets")).unwrap();
    std::fs::write(
        deck_pkg.join("Notist.toml"),
        "[package]\nname = \"deck\"\n",
    )
    .unwrap();
    std::fs::write(
        deck_pkg.join("lib.not"),
        "\
struct DeckMeta { cover: Path = p\"./assets/cover.svg\" }
fn badge() -> Inline { image(p\"./assets/badge.svg\", \"Badge\") }
",
    )
    .unwrap();
    std::fs::write(deck_pkg.join("assets/cover.svg"), "<svg id=\"cover\"/>").unwrap();
    std::fs::write(deck_pkg.join("assets/badge.svg"), "<svg id=\"badge\"/>").unwrap();
    std::fs::write(deck_pkg.join("assets/secret.txt"), "TOP SECRET").unwrap();

    std::fs::write(
        ws.join("Notist.toml"),
        "[package]\nname = \"demo\"\n\n[dependencies]\ndeck = { path = \"packages/deck\" }\n",
    )
    .unwrap();

    let doc_path = ws.join("slides.md");
    let doc_src = "\
#import \"deck\" as deck
@!deck.DeckMeta {}

# Slides

$$E = mc^2$$

Badge: #deck.badge()
";
    std::fs::write(&doc_path, doc_src).unwrap();
    let doc_uri = url::Url::from_file_path(&doc_path).unwrap().to_string();

    let mut server = Lsp::initialized(ws);
    let diags = server.open(&doc_uri, 1, doc_src);
    assert_eq!(diags["params"]["diagnostics"], json!([]));

    // 1. `notist/evaluateDocument` authorizes document-level asset A (`assets/cover.svg`).
    let eval_doc = server.request(10, "notist/evaluateDocument", json!({ "uri": doc_uri }));
    assert!(eval_doc["result"]["error"].is_null(), "{eval_doc}");
    let mounts = eval_doc["result"]["manifest"]["verifiedPackageMounts"]
        .as_array()
        .unwrap();
    let cover_mount = mounts
        .iter()
        .find(|m| m["rel"] == "assets/cover.svg")
        .expect("document-level assets/cover.svg must be authorized")
        ["mountRel"]
        .as_str()
        .unwrap()
        .to_owned();
    let badge_mount = mounts
        .iter()
        .find(|m| m["rel"] == "assets/badge.svg")
        .expect("widget-level assets/badge.svg must be authorized")
        ["mountRel"]
        .as_str()
        .unwrap()
        .to_owned();

    // 2. Follow immediately with `notist/evalWidgets` (which evaluates only local widget slots
    //    and does NOT include document-level `@!deck.DeckMeta` asset A).
    let eval_widgets = server.request(11, "notist/evalWidgets", json!({ "uri": doc_uri }));
    let widget_pkg_assets: Vec<&str> = eval_widgets["result"]["manifest"]["packageAssets"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        !widget_pkg_assets.contains(&cover_mount.as_str()),
        "evalWidgets subset should not itself include cover.svg: {widget_pkg_assets:?}"
    );
    assert!(
        widget_pkg_assets.contains(&badge_mount.as_str()),
        "evalWidgets subset should include badge.svg: {widget_pkg_assets:?}"
    );

    // 3. Reading document-level asset A via `notist/readPackageAsset` MUST still succeed!
    let cover_resp = server.request(
        12,
        "notist/readPackageAsset",
        json!({ "uri": doc_uri, "assetPath": cover_mount }),
    );
    assert_eq!(
        cover_resp["result"]["mimeType"],
        json!("image/svg+xml"),
        "evalWidgets must not clobber document-level authorized asset: {cover_resp}"
    );

    // Widget asset B is also readable.
    let badge_resp = server.request(
        13,
        "notist/readPackageAsset",
        json!({ "uri": doc_uri, "assetPath": badge_mount }),
    );
    assert_eq!(badge_resp["result"]["mimeType"], json!("image/svg+xml"));

    // 4. Unauthorized sibling file in the exact same directory is still rejected by L4.
    let secret_mount = cover_mount.replace("assets/cover.svg", "assets/secret.txt");
    let secret_resp = server.request(
        14,
        "notist/readPackageAsset",
        json!({ "uri": doc_uri, "assetPath": secret_mount }),
    );
    assert!(
        secret_resp["error"].is_object(),
        "unauthorized sibling file must still be rejected by L4: {secret_resp}"
    );

    // 5. Removing `@!deck.DeckMeta` and re-running `notist/evaluateDocument` replaces the
    //    allowlist and revokes `assets/cover.svg`.
    let updated_src = "\
#import \"deck\" as deck

# Slides

#deck.badge()
";
    let diags2 = server.change(&doc_uri, 2, updated_src);
    assert_eq!(diags2["params"]["diagnostics"], json!([]));
    let eval_doc2 = server.request(15, "notist/evaluateDocument", json!({ "uri": doc_uri }));
    assert!(eval_doc2["result"]["error"].is_null(), "{eval_doc2}");
    let revoked_resp = server.request(
        16,
        "notist/readPackageAsset",
        json!({ "uri": doc_uri, "assetPath": cover_mount }),
    );
    assert!(
        revoked_resp["error"].is_object(),
        "evaluateDocument must replace allowlist and revoke removed cover.svg: {revoked_resp}"
    );
}
