use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::Duration,
};

fn command(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_notist"));
    command.current_dir(root);
    command
}
fn write(root: &Path, path: &str, source: &str) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, source).unwrap();
}

#[test]
fn verbose_build_reports_nested_stages_without_changing_stdout() {
    for (kind, page) in [("book", "README.md"), ("site", "content/index.md")] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        write(
            root,
            "Notist.toml",
            &format!(
                "[package]\nname='test'\n[site]\noutput='public'\n{}",
                if kind == "book" {
                    "content='.'\ntheme='builtins.book'\ndirectory_urls=true\ncopy_content_assets=false\nextensions.builtins.book={select=true}"
                } else {
                    ""
                }
            ),
        );
        write(root, page, "# Home");
        let normal = command(root).args(["ssg", "build"]).output().unwrap();
        assert!(
            normal.status.success(),
            "{}",
            String::from_utf8_lossy(&normal.stderr)
        );
        assert!(normal.stderr.is_empty());
        for args in [["-v", "ssg", "build"], ["ssg", "build", "--verbose"]] {
            let result = command(root).args(args).output().unwrap();
            let log = String::from_utf8_lossy(&result.stderr);
            assert!(result.status.success(), "{log}");
            assert_eq!(result.stdout, normal.stdout);
            for stage in [
                "Build test",
                "├─",
                "Load configuration",
                "Discover documents",
                "Analyze modules and 1 documents",
                "Evaluate and prepare 1 pages",
                "Publish files",
            ] {
                assert!(log.contains(stage), "missing {stage}: {log}");
            }
            assert!(!log.contains('\x1b'), "{log}");
            assert!(!log.contains('✗'), "{log}");
        }
        write(root, page, "# Broken\n\n![Missing](missing.png)");
        let result = command(root).args(["ssg", "build", "-v"]).output().unwrap();
        let log = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success());
        assert!(log.contains("✗ Build test"), "{log}");
        assert!(!log.contains('\x1b'), "{log}");
    }
}

#[test]
fn verbose_serve_reports_initial_build_and_watcher_rebuild() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "Notist.toml",
        "[package]\nname='test'\n[site]\ncontent='.'\ntheme='builtins.book'\ndirectory_urls=true\ncopy_content_assets=false\nextensions.builtins.book={select=true}\noutput='public'",
    );
    write(root, "README.md", "# Home");
    let server = Server::with_options(root, &["-v"]);
    let mut events = server.events();
    let ready = update(&mut events, |event| event["report"]["status"] == "ready");
    let initial = server.wait_for_log("✓ Rebuild test");
    assert!(initial.contains("Analyze modules and 1 documents"));
    write(root, "README.md", "# Updated");
    update(&mut events, |event| {
        event["revision"].as_u64() > ready["revision"].as_u64()
    });
    let log = server.wait_for_log("Updated");
    assert_eq!(log.matches("✓ Rebuild test").count(), 2, "{log}");
    assert_eq!(
        log.matches("… Analyze modules and 1 documents").count(),
        2,
        "{log}"
    );
    assert!(!log.contains('\x1b'), "{log}");
}

#[test]
fn build_replaces_owned_sites_prunes_stale_pages_and_preserves_output_on_errors() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "Notist.toml",
        "[package]\nname='test'\n[site]\ncontent='.'\ntheme='builtins.book'\ndirectory_urls=true\ncopy_content_assets=false\nextensions.builtins.book={select=true}\ntitle='Book'\noutput='public'",
    );
    write(root, "README.md", "# Home\n\n[Guide](guide/README.md)");
    write(root, "guide/README.md", "# Guide\n\nContent");
    let result = command(root).args(["ssg", "build"]).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let page = root.join("public/index.html");
    let original = std::fs::read(&page).unwrap();
    assert!(root.join("public/guide/index.html").is_file());
    write(root, "README.md", "# Home\n\n![Missing](bad.png)");
    let result = command(root).args(["ssg", "build"]).output().unwrap();
    assert!(!result.status.success());
    assert_eq!(std::fs::read(&page).unwrap(), original);
    write(root, "README.md", "# Updated");
    std::fs::remove_dir_all(root.join("guide")).unwrap();
    let result = command(root).args(["ssg", "build"]).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(!root.join("public/guide").exists());
    assert!(std::fs::read_to_string(page).unwrap().contains("Updated"));
    write(root, "unowned/keep.txt", "Preserve me");
    let result = command(root)
        .args(["ssg", "build", "--out-dir", "unowned"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert_eq!(
        std::fs::read_to_string(root.join("unowned/keep.txt")).unwrap(),
        "Preserve me"
    );
    let result = command(root)
        .args(["ssg", "build", "--out-dir", "."])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(root.join("README.md").is_file());
}

#[test]
fn book_build_defaults_output_and_resolves_cli_output_from_working_directory() {
    for config in [
        "[package]\nname='manual'\n[site]\ncontent='.'\ntheme='builtins.book'\ndirectory_urls=true\ncopy_content_assets=false\nextensions.builtins.book={select=true}",
        "[package]\nname='manual'\n[site]\ncontent='.'\ntheme='builtins.book'\ndirectory_urls=true\ncopy_content_assets=false\nextensions.builtins.book={select=true}\ntitle='Handbook'",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        write(root, "vault/README.md", "# Home");
        write(root, "vault/Notist.toml", config);
        let result = command(root)
            .args(["ssg", "build", "--config", "vault/Notist.toml"])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(root.join("vault/notist-output/manual/index.html").is_file());

        let result = command(root)
            .args([
                "ssg",
                "build",
                "--config",
                "vault/Notist.toml",
                "--out-dir",
                "published",
            ])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(root.join("published/index.html").is_file());
        assert!(!root.join("vault/published").exists());
    }
}

#[test]
fn book_build_publishes_mounted_assets_and_prunes_unreferenced_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "docs/Notist.toml",
        "[package]\nname='test'\n[site]\ncontent='.'\ntheme='builtins.book'\ndirectory_urls=true\ncopy_content_assets=false\nextensions.builtins.book={select=true}\noutput='../public'\n[[site.mounts]]\nsource='../art'\npath='art'",
    );
    write(
        root,
        "docs/README.md",
        "# Home\n\n[Drill](art/drill/README.md)",
    );
    write(
        root,
        "art/drill/README.md",
        "# Drill\n\n![Preview](renders/hero.png)\n\n[Download](model.glb)",
    );
    write(root, "art/drill/renders/hero.png", "image bytes");
    write(root, "art/drill/model.glb", "model bytes");
    write(root, "art/drill/private.blend", "unused");
    let result = command(root)
        .args(["ssg", "build", "--config", "docs/Notist.toml"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(root.join("public/art/drill/index.html").is_file());
    assert_eq!(
        std::fs::read(root.join("public/art/drill/model.glb")).unwrap(),
        b"model bytes"
    );
    assert!(!root.join("public/art/drill/private.blend").exists());
    write(root, "art/drill/README.md", "# Drill updated");
    let result = command(root)
        .args(["ssg", "build", "--config", "docs/Notist.toml"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(!root.join("public/art/drill/model.glb").exists());
    assert!(!root.join("public/art/drill/renders").exists());
    assert_eq!(
        std::fs::read(root.join("art/drill/model.glb")).unwrap(),
        b"model bytes"
    );
}

#[cfg(unix)]
#[test]
fn book_mounts_reject_symlink_sources_and_resources() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "docs/Notist.toml",
        "[package]\nname='test'\n[site]\ncontent='.'\ntheme='builtins.book'\ndirectory_urls=true\ncopy_content_assets=false\nextensions.builtins.book={select=true}\noutput='../public'\n[[site.mounts]]\nsource='../art'\npath='art'",
    );
    write(root, "real/README.md", "# Art");
    std::os::unix::fs::symlink(root.join("real"), root.join("art")).unwrap();
    let result = command(root)
        .args(["ssg", "build", "--config", "docs/Notist.toml"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("regular files or directories"));
    std::fs::remove_file(root.join("art")).unwrap();
    write(root, "art/README.md", "# Art\n\n![Image](image.png)");
    write(root, "outside.png", "image");
    std::os::unix::fs::symlink(root.join("outside.png"), root.join("art/image.png")).unwrap();
    let result = command(root)
        .args(["ssg", "build", "--config", "docs/Notist.toml"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("regular files or directories"));
}

#[cfg(unix)]
#[test]
fn site_publication_rejects_symlink_component_resources() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "Notist.toml",
        "[package]\nname='test'\n[site]\ncontent='.'\ntheme='builtins.book'\ndirectory_urls=true\ncopy_content_assets=false\nextensions.builtins.book={select=true}",
    );
    write(
        root,
        "README.md",
        "#import \"./widgets/lib.not\" as widgets\n#widgets.badge(\"Hello\")",
    );
    write(root, "widgets/lib.not", "fn badge(label: String) -> Inline;");
    write(
        root,
        "component.js",
        "export default class extends HTMLElement {}",
    );
    std::os::unix::fs::symlink(root.join("component.js"), root.join("widgets/badge.js")).unwrap();
    let result = command(root)
        .args(["ssg", "build", "--out-dir", "published"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("regular files or directories"));
    assert!(!root.join("published").exists());
}

#[test]
fn html_export_is_independent_of_book_structure_and_theme() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "Notist.toml",
        "[package]\nname='test'\n[site]\ncontent='.'\ntheme='missing-theme'\ndirectory_urls=true\ncopy_content_assets=false\nextensions.builtins.book={select=true}\nstyles=['missing.css']",
    );
    write(root, "README.md", "# Standalone\n\nBody");
    write(root, "SUMMARY.md", "Not a valid book structure.");
    let exported = command(root)
        .args(["html", "README.md", "--out-dir", "document"])
        .output()
        .unwrap();
    assert!(
        exported.status.success(),
        "{}",
        String::from_utf8_lossy(&exported.stderr)
    );
    let page = std::fs::read_to_string(root.join("document/index.html")).unwrap();
    assert!(page.contains("<h1>Standalone</h1>"));
    assert!(!page.contains("book-nav"));
    assert!(!root.join("document/_notist/theme").exists());
    let built = command(root).args(["ssg", "build"]).output().unwrap();
    assert!(!built.status.success());
}

struct Server {
    child: Child,
    address: String,
    log: tempfile::NamedTempFile,
}
impl Server {
    fn start(root: &Path) -> Self {
        Self::with_options(root, &[])
    }
    fn with_options(root: &Path, options: &[&str]) -> Self {
        let log = tempfile::NamedTempFile::new().unwrap();
        let mut child = command(root)
            .args(["ssg", "serve", "--address", "127.0.0.1:0"])
            .args(options)
            .stdout(Stdio::piped())
            .stderr(log.reopen().unwrap())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            BufReader::new(stdout).read_line(&mut line).unwrap();
            let _ = sender.send(line);
        });
        let line = match receiver.recv_timeout(Duration::from_secs(15)) {
            Ok(line) => line,
            Err(error) => {
                let _ = child.kill();
                panic!("serve did not start: {error}");
            }
        };
        let address = line
            .trim()
            .strip_prefix("serve http://")
            .unwrap()
            .trim_end_matches('/')
            .into();
        Self {
            child,
            address,
            log,
        }
    }
    fn wait_for_log(&self, message: &str) -> String {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let log = std::fs::read_to_string(self.log.path()).unwrap();
            if log.contains(message) {
                return log;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "missing {message:?} in {log}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn connect(&self, path: &str) -> TcpStream {
        let mut stream = TcpStream::connect(&self.address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            self.address
        )
        .unwrap();
        stream
    }
    fn get(&self, path: &str) -> String {
        let mut text = String::new();
        self.connect(path).read_to_string(&mut text).unwrap();
        text
    }
    fn events(&self) -> BufReader<TcpStream> {
        let stream = self.connect("/_notist/serve/events");
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
        }
        reader
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
fn update(reader: &mut BufReader<TcpStream>, predicate: impl Fn(&Value) -> bool) -> Value {
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    let mut last = None;
    loop {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for SSE event; last={last:?}"
        );
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(!line.is_empty(), "SSE disconnected; last={last:?}");
        if let Some(data) = line.strip_prefix("data: ") {
            let event: Value = serde_json::from_str(data.trim()).unwrap();
            if predicate(&event) {
                return event;
            }
            last = Some(event);
        }
    }
}

#[test]
fn serve_watches_mounted_pages_resources_and_new_subdirectories() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "docs/Notist.toml",
        "[package]\nname='test'\n[site]\ncontent='.'\ntheme='builtins.book'\ndirectory_urls=true\ncopy_content_assets=false\nextensions.builtins.book={select=true}\noutput='../public'\n[[site.mounts]]\nsource='../art'\npath='art'",
    );
    write(root, "docs/README.md", "# Home");
    write(root, "art/README.md", "# Art\n\n![Image](image.png)");
    write(root, "art/image.png", "before");
    let server = Server::start(&root.join("docs"));
    let mut events = server.events();
    let baseline = update(&mut events, |_| true);
    assert!(server.get("/art/image.png").ends_with("before"));
    write(root, "art/image.png", "after");
    let changed = update(&mut events, |event| {
        event["revision"].as_u64() > baseline["revision"].as_u64()
    });
    assert!(changed["report"]["errors"].as_array().unwrap().is_empty());
    assert!(server.get("/art/image.png").ends_with("after"));
    write(root, "art/new/deep/README.md", "# New mounted chapter");
    let added = update(&mut events, |event| {
        event["revision"].as_u64() > changed["revision"].as_u64()
    });
    assert!(added["report"]["errors"].as_array().unwrap().is_empty());
    assert!(server.get("/art/new/deep/").contains("New mounted chapter"));
    write(root, "art/new/deep/README.md", "# Updated mounted chapter");
    update(&mut events, |event| {
        event["revision"].as_u64() > added["revision"].as_u64()
    });
    assert!(
        server
            .get("/art/new/deep/")
            .contains("Updated mounted chapter")
    );
}

#[test]
fn serve_exposes_clean_urls_reload_events_and_last_successful_build() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "Notist.toml",
        "[package]\nname='test'\n[site]\ncontent='.'\ntheme='builtins.book'\ndirectory_urls=true\ncopy_content_assets=false\nextensions.builtins.book={select=true}\noutput='public'",
    );
    write(root, "README.md", "# Home");
    write(root, "guide/README.md", "# Guide");
    let server = Server::start(root);
    let page = server.get("/guide/");
    assert!(page.starts_with("HTTP/1.1 200"));
    assert!(page.contains("../_notist/serve/client.js?v=1"));
    assert!(
        server
            .get("/_notist/serve/client.js")
            .contains("new EventSource")
    );
    assert!(server.get("/guide").starts_with("HTTP/1.1 308"));
    assert!(server.get("/missing/").starts_with("HTTP/1.1 404"));
    assert!(server.get("/%2e%2e/private").starts_with("HTTP/1.1 400"));
    assert!(server.get("/book.css").contains("Content-Type: text/css"));
    let mut events = server.events();
    let baseline = update(&mut events, |_| true);
    write(root, "README.md", "# Updated");
    let changed = update(&mut events, |event| {
        event["revision"].as_u64() > baseline["revision"].as_u64()
    });
    assert!(changed["report"]["errors"].as_array().unwrap().is_empty());
    assert!(server.get("/").contains("Updated"));
    write(root, "README.md", "# Broken\n\n![Missing](missing.png)");
    let failed = update(&mut events, |event| event["report"]["status"] == "failed");
    assert_eq!(failed["revision"], changed["revision"]);
    assert!(server.get("/").contains("Updated"));
    write(root, "new/README.md", "# New page");
    write(root, "README.md", "# Recovered\n\n[New](new/README.md)");
    update(&mut events, |event| {
        event["revision"].as_u64() > changed["revision"].as_u64()
    });
    assert!(server.get("/new/").contains("New page"));
    assert!(server.get("/").contains("href=\"new/\""));
    assert!(
        !root.join("public").exists(),
        "the server serves memory artifacts"
    );
}

#[test]
fn serve_recovers_when_target_configuration_is_repaired() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "README.md", "# Home");
    write(
        root,
        "Notist.toml",
        "[package]\nname='test'\n[site]\ncontent='.'\ntheme='builtins.book'\ndirectory_urls=true\ncopy_content_assets=false\nextensions.builtins.book={select=true}\nunknown=true",
    );
    let server = Server::start(root);
    assert!(server.get("/").starts_with("HTTP/1.1 503"));
    let mut events = server.events();
    let failed = update(&mut events, |event| event["report"]["status"] == "failed");
    assert_eq!(failed["revision"], 0);
    assert!(
        failed["report"]["errors"][0]["message"]
            .as_str()
            .unwrap()
            .contains("unknown field")
    );
    write(
        root,
        "Notist.toml",
        "[package]\nname='test'\n[site]\ncontent='.'\ntheme='builtins.book'\ndirectory_urls=true\ncopy_content_assets=false\nextensions.builtins.book={select=true}\noutput='published'",
    );
    update(&mut events, |event| event["revision"].as_u64().unwrap() > 0);
    assert!(server.get("/").contains("Home"));
    assert!(!root.join("published").exists());
}

#[test]
fn serve_replaces_diagnostics_and_distinguishes_errors_from_warnings() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "Notist.toml",
        "[package]\nname='test'\n[site]\ncontent='.'\ntheme='builtins.book'\ndirectory_urls=true\ncopy_content_assets=false\nextensions.builtins.book={select=true}\noutput='public'",
    );
    write(
        root,
        "README.md",
        "#import \"./lib.not\" as demo\n#demo.content() #demo.other()",
    );
    write(
        root,
        "lib.not",
        "fn content() -> Inline { [before] }\nfn other() -> Inline { [other] }",
    );
    let server = Server::start(root);
    let mut events = server.events();
    let ready = update(&mut events, |_| true);
    assert_eq!(ready["report"]["status"], "ready");

    write(
        root,
        "lib.not",
        "fn content() -> Inline { 42 }\nfn other() -> Inline { [other] }",
    );
    let failed = update(&mut events, |event| event["report"]["status"] == "errors");
    let detail = failed["report"]["errors"][0]["detail"].as_str().unwrap();
    assert!(detail.contains("lib.not:1:"), "{detail}");
    assert!(
        !detail.contains('\x1b'),
        "browser code frames must be plain text"
    );
    assert_eq!(failed["report"]["resolved"], false);

    let latest = update(&mut server.events(), |_| true);
    assert_eq!(
        latest["report"], failed["report"],
        "new connections receive current diagnostics"
    );

    write(
        root,
        "README.md",
        "#import \"./lib.not\" as demo\n#demo.content() #demo.other()\n\n[Missing](missing.md)",
    );
    write(
        root,
        "lib.not",
        "fn content() -> Inline { [fixed] }\nfn other() -> Inline { [other] }",
    );
    let warning = update(&mut events, |event| event["report"]["status"] == "warnings");
    assert!(warning["report"]["errors"].as_array().unwrap().is_empty());
    assert!(!warning["report"]["warnings"].as_array().unwrap().is_empty());
    assert!(
        warning["report"]["warnings"][0]["detail"]
            .as_str()
            .unwrap()
            .contains("README.md:")
    );
    assert!(server.get("/").contains("fixed"));

    write(
        root,
        "README.md",
        "#import \"./lib.not\" as demo\n#demo.content() #demo.other()",
    );
    let clean = update(&mut events, |event| event["report"]["status"] == "ready");
    assert!(clean["report"]["errors"].as_array().unwrap().is_empty());
    assert!(clean["report"]["warnings"].as_array().unwrap().is_empty());
    assert!(clean["report"]["build"].as_u64() > failed["report"]["build"].as_u64());
}

#[test]
fn book_and_site_rebuilds_refresh_runtime_data_and_missing_results() {
    for (target, page, import, data_arg) in [
        ("book", "README.md", "./view.not", "./private/input.json"),
        (
            "site",
            "content/index.md",
            "../view.not",
            "../private/input.json",
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        write(
            root,
            "Notist.toml",
            &format!(
                "[package]\nname='test'\n[site]\noutput='public'\n{}",
                if target == "book" {
                    "content='.'\ntheme='builtins.book'\ndirectory_urls=true\ncopy_content_assets=false\nextensions.builtins.book={select=true}"
                } else {
                    ""
                }
            ),
        );
        write(
            root,
            page,
            &format!("#import \"{import}\" as view\n#view.show(p\"{data_arg}\")"),
        );
        write(
            root,
            "view.not",
            r#"fn show(path: Path) -> Inline {
            text(read_json(path).get("name").as_string("missing"))
        }"#,
        );
        write(root, "private/input.json", r#"{"name":"first batch"}"#);
        let server = Server::start(root);
        let mut events = server.events();
        let mut previous = update(&mut events, |event| event["report"]["status"] == "ready");
        assert!(server.get("/").contains("first batch"));

        write(root, "private/input.json", r#"{"name":"next batch"}"#);
        previous = update(&mut events, |event| {
            event["revision"].as_u64() > previous["revision"].as_u64()
        });
        assert!(previous["report"]["errors"].as_array().unwrap().is_empty());
        assert!(server.get("/").contains("next batch"), "{target}");

        std::fs::remove_file(root.join("private/input.json")).unwrap();
        update(&mut events, |event| event["report"]["status"] == "errors");

        write(root, "private/input.json", r#"{"name":"repaired batch"}"#);
        previous = update(&mut events, |event| {
            event["report"]["status"] == "ready"
                && event["revision"].as_u64() > previous["revision"].as_u64()
        });
        assert!(previous["report"]["errors"].as_array().unwrap().is_empty());
        assert!(server.get("/").contains("repaired batch"), "{target}");
        assert!(
            server
                .get("/private/input.json")
                .starts_with("HTTP/1.1 404")
        );
        assert!(!root.join("public").exists());
    }
}

#[test]
fn serve_no_clear_screen_keeps_failed_and_resolved_build_output() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "Notist.toml",
        "[package]\nname='test'\n[site]\ncontent='.'\ntheme='builtins.book'\ndirectory_urls=true\ncopy_content_assets=false\nextensions.builtins.book={select=true}\noutput='public'",
    );
    write(root, "README.md", "# Home");
    let server = Server::with_options(root, &["--no-clear-screen"]);
    let mut events = server.events();
    let ready = update(&mut events, |_| true);
    write(root, "README.md", "# Broken\n\n![Missing](missing.png)");
    let failed = update(&mut events, |event| event["report"]["status"] == "failed");
    assert_eq!(failed["revision"], ready["revision"]);
    assert!(
        failed["summary"]
            .as_str()
            .unwrap()
            .contains("showing previous preview")
    );
    assert!(server.get("/").contains("Home"));
    write(root, "README.md", "# Fixed");
    let fixed = update(&mut events, |event| event["report"]["status"] == "ready");
    assert_eq!(fixed["report"]["resolved"], true);
    assert!(fixed["report"]["errors"].as_array().unwrap().is_empty());
    let log = server.wait_for_log("All errors resolved");
    assert!(log.contains("Build failed"));
    assert!(log.contains("Updated"));
    assert!(!log.contains('\x1b'));
}

#[test]
fn summary_limits_build_output_and_served_pages() {
    for summary in ["SUMMARY.md", "SUMMARY.md"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        write(
            root,
            "Notist.toml",
            "[package]\nname='test'\n[site]\ncontent='.'\ntheme='builtins.book'\ndirectory_urls=true\ncopy_content_assets=false\nextensions.builtins.book={select=true}\noutput='public'",
        );
        write(root, "README.md", "# Home");
        write(root, "README.md", "# Unlisted route collision");
        write(root, "ai/broken.md", "#missing[]");
        write(root, "_logs/entry.md", "# Log entry");
        write(root, "later.md", "# Later");
        write(root, summary, "- [Home](README.md)\n- [Logs](_logs/)");
        let result = command(root).args(["ssg", "build"]).output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(root.join("public/index.html").is_file());
        assert!(root.join("public/_logs/entry/index.html").is_file());
        assert!(!root.join("public/ai").exists());

        let server = Server::start(root);
        assert!(server.get("/").starts_with("HTTP/1.1 200"));
        assert!(server.get("/_logs/entry/").contains("Log entry"));
        assert!(server.get("/ai/broken/").starts_with("HTTP/1.1 404"));
        assert!(server.get("/later/").starts_with("HTTP/1.1 404"));
        let mut events = server.events();
        let baseline = update(&mut events, |_| true);
        write(
            root,
            summary,
            "- [Home](README.md)\n- [Logs](_logs/)\n- [Later](later.md)",
        );
        let changed = update(&mut events, |event| {
            event["revision"].as_u64() > baseline["revision"].as_u64()
                || event["report"]["status"] == "failed"
        });
        assert!(
            changed["report"]["errors"].as_array().unwrap().is_empty(),
            "{changed}"
        );
        let page = server.get("/later/");
        assert!(page.starts_with("HTTP/1.1 200"), "{page}");
        assert!(page.contains(">Later</h1>"), "{page}");
    }
}

#[test]
fn broken_hyperlinks_warn_without_failing_build_or_live_reload() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "Notist.toml",
        "[package]\nname='test'\n[site]\ncontent='.'\ntheme='builtins.book'\ndirectory_urls=true\ncopy_content_assets=false\nextensions.builtins.book={select=true}\noutput='public'",
    );
    write(
        root,
        "README.md",
        "# Home\n\n[Missing](missing.md?view=full#section)",
    );
    let result = command(root).args(["ssg", "build"]).output().unwrap();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(result.status.success(), "{stderr}");
    assert!(stderr.contains("warning[semantic]"), "{stderr}");
    assert!(!stderr.contains("error["), "{stderr}");
    assert!(
        std::fs::read_to_string(root.join("public/index.html"))
            .unwrap()
            .contains("href=\"missing/?view=full#section\"")
    );
    assert!(!root.join("public/missing").exists());

    let server = Server::start(root);
    assert!(server.get("/").starts_with("HTTP/1.1 200"));
    assert!(server.get("/missing/").starts_with("HTTP/1.1 404"));
    let mut events = server.events();
    let baseline = update(&mut events, |_| true);
    assert!(baseline["report"]["errors"].as_array().unwrap().is_empty());
    write(root, "README.md", "# Updated\n\n[Missing](another.md)");
    let changed = update(&mut events, |event| {
        event["revision"].as_u64() > baseline["revision"].as_u64()
            || event["report"]["status"] == "failed"
    });
    assert!(
        changed["revision"].as_u64() > baseline["revision"].as_u64(),
        "{changed}"
    );
    assert!(
        changed["report"]["errors"].as_array().unwrap().is_empty(),
        "{changed}"
    );
    assert!(server.get("/").contains("Updated"));
    assert!(server.get("/another/").starts_with("HTTP/1.1 404"));
}

#[test]
fn outside_hyperlinks_warn_and_stay_out_of_build_and_serve() {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path();
    let root = parent.join("docs");
    write(
        &root,
        "Notist.toml",
        "[package]\nname='test'\n[site]\ncontent='.'\ntheme='builtins.book'\ndirectory_urls=true\ncopy_content_assets=false\nextensions.builtins.book={select=true}\noutput='public'",
    );
    write(
        &root,
        "README.md",
        "# Home\n\n[Outside](../private/secret.md?view=full#section)",
    );
    write(
        parent,
        "private/secret.md",
        "# Private content must stay outside the book",
    );
    let result = command(&root).args(["ssg", "build"]).output().unwrap();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(result.status.success(), "{stderr}");
    assert!(stderr.contains("warning[semantic]"), "{stderr}");
    assert!(stderr.contains("outside the content directory"), "{stderr}");
    assert!(!stderr.contains("error["), "{stderr}");
    let output = std::fs::read_to_string(root.join("public/index.html")).unwrap();
    assert!(output.contains("href=\"../private/secret.md?view=full#section\""));
    assert!(!output.contains("Private content"));
    assert!(!root.join("public/private").exists());

    let server = Server::start(&root);
    assert!(server.get("/").starts_with("HTTP/1.1 200"));
    assert!(server.get("/private/secret.md").starts_with("HTTP/1.1 404"));
    let mut events = server.events();
    let baseline = update(&mut events, |_| true);
    assert!(baseline["report"]["errors"].as_array().unwrap().is_empty());
    write(
        &root,
        "README.md",
        "# Updated\n\n[Outside](../private/missing.md)",
    );
    let changed = update(&mut events, |event| {
        event["revision"].as_u64() > baseline["revision"].as_u64()
            || event["report"]["status"] == "failed"
    });
    assert!(
        changed["report"]["errors"].as_array().unwrap().is_empty(),
        "{changed}"
    );
    assert!(changed["revision"].as_u64() > baseline["revision"].as_u64());
    assert!(server.get("/").contains("Updated"));
}

#[test]
fn serve_recovers_from_initial_template_errors_and_watches_external_modules() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("vault");
    write(
        &root,
        "Notist.toml",
        "[package]\nname='test'\n[site]\ncontent='.'\ntheme='builtins.book'\ndirectory_urls=true\ncopy_content_assets=false\nextensions.builtins.book={select=true}\noutput='public'\ntemplates='theme'",
    );
    write(
        &root,
        "README.md",
        "#import \"../widgets/lib.not\" as widgets\n# Home\n\n#widgets.badge(\"Hello\")",
    );
    write(&root, "theme/page.tera", "{{page.missing}}");
    write(temp.path(), "widgets/lib.not", "fn badge(label: String) -> Inline;");
    write(
        temp.path(),
        "widgets/badge.js",
        "export default class extends HTMLElement { /* before */ }",
    );
    let server = Server::start(&root);
    assert!(server.get("/").starts_with("HTTP/1.1 503"));
    let mut events = server.events();
    update(&mut events, |event| event["report"]["status"] == "failed");
    write(
        &root,
        "theme/page.tera",
        "{{page.title}} {{page.html | safe}}",
    );
    let good = update(&mut events, |event| event["revision"].as_u64().unwrap() > 0);
    let path = "/_notist/components/widgets/badge.js";
    assert!(server.get(path).contains("before"));
    write(
        temp.path(),
        "widgets/badge.js",
        "export default class extends HTMLElement { /* after */ }",
    );
    update(&mut events, |event| {
        event["revision"].as_u64() > good["revision"].as_u64()
    });
    assert!(server.get(path).contains("after"));
}

#[test]
fn serve_reloads_the_package_manifest_and_preserves_preview_on_identity_errors() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let config = "[package]\nname='test'\n[site]\ncontent='.'\ntheme='builtins.book'\ndirectory_urls=true\ncopy_content_assets=false\nextensions.builtins.book={select=true}\ntitle='Original title'";
    write(root, "Notist.toml", config);
    write(root, "README.md", "# Home");
    let server = Server::start(root);
    let mut events = server.events();
    let initial = update(&mut events, |event| event["report"]["status"] == "ready");
    let updated = config.replace("Original title", "Updated title");
    write(root, "Notist.toml", &updated);
    let ready = update(&mut events, |event| {
        event["revision"].as_u64() > initial["revision"].as_u64()
    });
    assert!(server.get("/").contains("Updated title"));
    write(
        root,
        "Notist.toml",
        &updated.replace("name='test'", "name='other'"),
    );
    let failed = update(&mut events, |event| event["report"]["status"] == "failed");
    assert!(
        failed["report"]
            .to_string()
            .contains("package name changed")
    );
    assert!(server.get("/").contains("Updated title"));
    write(root, "Notist.toml", config);
    update(&mut events, |event| {
        event["revision"].as_u64() > ready["revision"].as_u64()
    });
    assert!(server.get("/").contains("Original title"));
    assert!(!root.join("public").exists());
}

#[test]
fn member_preview_watches_workspace_configuration_and_recovers_without_disk_outputs() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "Notist.toml", "[workspace]\nmembers=['a']");
    write(
        root,
        "a/Notist.toml",
        "[package]\nname='test'\n[site]\ncontent='.'\ntheme='builtins.book'\ndirectory_urls=true\ncopy_content_assets=false\nextensions.builtins.book={select=true}",
    );
    write(root, "a/README.md", "# Member");
    let server = Server::with_options(root, &["-p", "test"]);
    let mut events = server.events();
    let initial = update(&mut events, |event| event["report"]["status"] == "ready");
    write(
        root,
        "Notist.toml",
        "[workspace]\nmembers=['a']\noutput='artifacts'",
    );
    let ready = update(&mut events, |event| {
        event["revision"].as_u64() > initial["revision"].as_u64()
    });
    write(root, "Notist.toml", "[workspace]\nmembers=['a']\noutput=''");
    update(&mut events, |event| event["report"]["status"] == "failed");
    assert!(server.get("/").contains("Member"));
    write(root, "Notist.toml", "[workspace]\nmembers=['a']");
    update(&mut events, |event| {
        event["revision"].as_u64() > ready["revision"].as_u64()
    });
    assert!(!root.join("notist-output").exists());
    assert!(!root.join("artifacts").exists());
}
