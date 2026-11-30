use std::{
    path::Path,
    process::{Command, Output},
};

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_notist-ssg"))
        .current_dir(root)
        .args(args)
        .output()
        .unwrap()
}

fn success(output: Output) {
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn failure(output: Output, expected: &str) {
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(expected),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

const BOOK: &str = "content='.'\ntheme='builtins.book'\ndirectory_urls=true\ncopy_content_assets=false\nextensions.builtins.book={select=true}";

#[test]
fn global_jobs_controls_builds_deterministically() {
    use std::{collections::BTreeMap, path::PathBuf};
    fn inventory(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        fn visit(root: &Path, dir: &Path, result: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    visit(root, &path, result);
                } else {
                    result.insert(
                        path.strip_prefix(root).unwrap().into(),
                        std::fs::read(path).unwrap(),
                    );
                }
            }
        }
        let mut result = BTreeMap::new();
        visit(root, root, &mut result);
        result
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "notist-ssg.toml", "");
    write(
        root,
        "templates/page.tera",
        "{{page.title}}|{{page.html | safe}}",
    );
    for i in 0..521 {
        write(
            root,
            &format!("content/page-{i}.md"),
            &format!("# Page {i}\n\n*Body* {i}"),
        );
    }
    let output = root.join("public");
    let mut expected = None;
    for args in [&["-j1", "build"][..], &["build", "--jobs", "4"][..]] {
        let result = Command::new(env!("CARGO_BIN_EXE_notist-ssg"))
            .current_dir(root)
            .args(args)
            .env("NOTIST_EVAL_WORKERS", "not-a-number")
            .output()
            .unwrap();
        success(result);
        let files = inventory(&output);
        if let Some(expected) = &expected {
            assert_eq!(&files, expected);
        } else {
            expected = Some(files);
        }
    }
    failure(run(root, &["build", "--jobs", "0"]), "invalid value");
}

#[test]
fn define_flags_expose_build_time_site_params_and_override_manifest_values() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "notist-ssg.toml", "[params]\ntarget='manifest'\n");
    write(root, "content/index.md", "# Home");
    write(
        root,
        "templates/page.tera",
        "{{site.params.target}}|{{site.params.note}}|{{page.html | safe}}",
    );
    success(run(
        root,
        &["build", "-D", "target=cn", "--define", "note=a=b"],
    ));
    assert!(
        std::fs::read_to_string(root.join("public/index.html"))
            .unwrap()
            .starts_with("cn|a=b|")
    );
    failure(run(root, &["build", "-D", "broken"]), "expected KEY=VALUE");
}

#[test]
fn nearest_manifest_builds_into_default_public_output() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "notist-ssg.toml", "");
    write(root, "content/deep/index.md", "# Home");
    success(run(&root.join("content/deep"), &["build"]));
    assert!(root.join("public/deep/index.html").is_file());
    assert!(!root.join("dist").exists());
}

#[test]
fn explicit_config_roots_all_paths_at_the_manifest_not_the_callers_directory() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "docs/notist-ssg.toml", "output='../published'");
    write(root, "docs/content/index.md", "# Docs");
    success(run(root, &["build", "--config", "docs/notist-ssg.toml"]));
    assert!(root.join("published/index.html").is_file());
    success(run(
        root,
        &[
            "build",
            "--config",
            "docs/notist-ssg.toml",
            "--out-dir",
            "override",
        ],
    ));
    assert!(root.join("override/index.html").is_file());
    assert!(!root.join("docs/override").exists());
}

#[test]
fn parent_configuration_and_sibling_sites_do_not_participate_in_a_build() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "notist-ssg.toml", "invalid TOML [");
    for directory in ["book", "website"] {
        write(root, &format!("{directory}/notist-ssg.toml"), "");
        write(
            root,
            &format!("{directory}/content/index.md"),
            "# Independent",
        );
    }
    success(run(&root.join("book/content"), &["build"]));
    assert!(root.join("book/public/index.html").is_file());
    assert!(!root.join("website/public").exists());
    success(run(root, &["build", "--config", "website/notist-ssg.toml"]));
    assert!(root.join("website/public/index.html").is_file());
}

#[test]
fn wrapped_and_obsolete_manifest_shapes_are_rejected() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "content/index.md", "# Home");
    for manifest in [
        "[site]\ntitle='p'",
        "[package]\nname='p'\n[site]",
        "[workspace]\nmembers=['a']",
        "[project]\nname='p'",
        "[book]\noutput='public'",
        "[ssg]\noutput='public'",
    ] {
        write(root, "notist-ssg.toml", manifest);
        failure(run(root, &["build"]), "flat top-level site fields");
    }
    write(root, "notist-ssg.toml", "unknown=true");
    failure(run(root, &["build"]), "unknown field");
}

#[test]
fn output_cannot_replace_site_inputs_and_publication_requires_ownership() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "notist-ssg.toml", "");
    write(root, "content/index.md", "# Home");
    write(root, "unowned/keep.txt", "Keep");
    failure(
        run(root, &["build", "--out-dir", "."]),
        "output would replace site inputs",
    );
    failure(
        run(root, &["build", "--out-dir", "unowned"]),
        "refusing to replace",
    );
    assert_eq!(
        std::fs::read_to_string(root.join("unowned/keep.txt")).unwrap(),
        "Keep"
    );
    failure(
        run(root, &["build", "--out-dir", ""]),
        "a value is required",
    );
}

#[test]
fn output_inside_content_is_never_discovered_as_source_content() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "notist-ssg.toml", "content='.'\noutput='public'");
    write(root, "index.md", "# Home");
    write(root, "public/other/stale.md", "#missing()");
    write(
        root,
        "public/_notist/publication.json",
        r#"{"format":"notist-publication","version":1}"#,
    );
    success(run(root, &["build"]));
    assert!(root.join("public/index.html").is_file());
    assert!(!root.join("public/public").exists());
}

#[test]
fn a_sibling_directory_requires_an_explicit_mount() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "book/notist-ssg.toml", BOOK);
    write(
        root,
        "book/README.md",
        "# Home\n\n[Other](../website/content/index.md)",
    );
    write(root, "website/notist-ssg.toml", "");
    write(root, "website/content/index.md", "# Other");
    let output = run(&root.join("book"), &["build"]);
    assert!(String::from_utf8_lossy(&output.stderr).contains("outside the content directory"));
    success(output);
    assert!(!root.join("book/public/website").exists());
    write(
        root,
        "book/notist-ssg.toml",
        &format!("{BOOK}\n[[mounts]]\nsource='../website/content'\npath='website'"),
    );
    write(
        root,
        "book/SUMMARY.md",
        "- [Home](README.md)\n- [Website](website/index.md)",
    );
    success(run(&root.join("book"), &["build"]));
    assert!(root.join("book/public/website/index.html").is_file());
    assert!(!root.join("website/public").exists());
}

#[test]
fn check_dry_runs_site_without_writing_output() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "notist-ssg.toml",
        "content = \"content\"\noutput = \"public\"\n",
    );
    write(root, "content/index.md", "# Home\n\n[Missing](./nope.md)\n");

    let ok = run(root, &["check"]);
    assert!(ok.status.success(), "stderr: {}", String::from_utf8_lossy(&ok.stderr));
    assert!(String::from_utf8_lossy(&ok.stdout).contains("checked 1 pages"));
    assert!(String::from_utf8_lossy(&ok.stderr).contains("missing local reference"));
    assert!(
        !root.join("public").exists(),
        "dry-run check must not write site output"
    );

    // Missing embedded image is a site-level error caught by `notist-ssg check`.
    write(root, "content/index.md", "# Home\n\n![Missing](./gone.png)\n");
    let bad = run(root, &["check"]);
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("gone.png"));
    assert!(!root.join("public").exists());
}

#[test]
fn sibling_notist_toml_replacements_apply_to_site_check_and_build() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "notist-ssg.toml", "content = 'content'\noutput = 'public'\n");
    write(
        root,
        "Notist.toml",
        r#"
[[extensions]]
kind = "replace"
imports = { katex = "./modules/katex/lib.not" }
from = "notist.math"
to = "katex.math"
"#,
    );
    write(
        root,
        "modules/katex/lib.not",
        "fn math<C: Type = Inline>(text: String) -> C where C == Inline || C == Block;\n",
    );
    write(
        root,
        "modules/katex/math.js",
        "export default class KatexMath extends HTMLElement {}\n",
    );
    write(
        root,
        "content/index.md",
        "# Demo\n\nInline $a + b$.\n\n$$\nc = d\n$$\n",
    );

    success(run(root, &["check"]));
    success(run(root, &["build"]));
    let site_html = std::fs::read_to_string(root.join("public/index.html")).unwrap();
    assert!(site_html.contains(r#"<notist-modules-katex-math notist-content="inline""#));
    assert!(site_html.contains(r#"notist-text="a + b""#));
    assert!(site_html.contains(r#"<notist-modules-katex-math notist-content="block""#));
    assert!(site_html.contains(r#"notist-text="c = d""#));
    assert!(
        root.join("public/_notist/components/modules/katex/math.js")
            .is_file()
    );

    // Invalid replacement target fails site build
    write(
        root,
        "Notist.toml",
        r#"
[[extensions]]
kind = "replace"
imports = { bad = "./missing.not" }
from = "notist.math"
to = "bad.math"
"#,
    );
    failure(run(root, &["build"]), "missing.not");

    // Child site ignores unrelated parent Notist.toml
    write(root, "child/notist-ssg.toml", BOOK);
    write(root, "child/README.md", "# Child\n\n$x$");
    success(run(&root.join("child"), &["build"]));
}

#[test]
#[cfg(unix)]
fn serve_rebuilds_live_on_external_not_and_hidden_data_file_changes() {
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
    write(root, "notist-ssg.toml", "");
    write(
        root,
        "modules/ui.not",
        r#"
fn banner(txt_path: String, json_path: String) -> Block {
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

#ui.banner("./.data/value.txt", "./.data/value.json")
"#,
    );

    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let address = format!("127.0.0.1:{port}");
    let child = Command::new(env!("CARGO_BIN_EXE_notist-ssg"))
        .current_dir(root)
        .args(["serve", "--address", &address, "--no-clear-screen"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _guard = ChildGuard(child);

    wait_for_body(&address, "/", "V1:alpha:j1");

    write(
        root,
        "modules/ui.not",
        r#"
fn banner(txt_path: String, json_path: String) -> Block {
    let raw = read_text(txt_path);
    let data = read_json(json_path);
    let tag = data.get("tag").as_string("none");
    para(text("V2:" + raw + ":" + tag))
}
"#,
    );
    wait_for_body(&address, "/", "V2:alpha:j1");

    write(root, "content/.data/value.txt", "beta");
    write(root, "content/.data/value.json", r#"{"tag":"j2"}"#);
    wait_for_body(&address, "/", "V2:beta:j2");
}
