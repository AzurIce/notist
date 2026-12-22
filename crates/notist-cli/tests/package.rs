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
    Command::new(env!("CARGO_BIN_EXE_notist"))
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
const SITE: &str = "[package]\nname='manual'\n[site]";
const BOOK: &str = "[package]\nname='manual'\n[site]\ncontent='.'\ntheme='builtins.book'\ndirectory_urls=true\ncopy_content_assets=false\nextensions.builtins.book={select=true}";

#[test]
fn global_jobs_controls_builds_without_the_obsolete_evaluation_environment() {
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
    write(root, "Notist.toml", SITE);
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
    let output = root.join("notist-output/manual");
    let mut expected = None;
    for args in [&["ssg", "-j1", "build"][..], &["ssg", "build", "--jobs", "4"][..]] {
        let result = Command::new(env!("CARGO_BIN_EXE_notist"))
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
    failure(run(root, &["ssg", "build", "--jobs", "0"]), "invalid value");
}

#[test]
fn define_flags_expose_build_time_site_params_and_override_manifest_values() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "Notist.toml",
        "[package]\nname='manual'\n[site]\n[site.params]\ntarget='manifest'\n",
    );
    write(root, "content/index.md", "# Home");
    write(
        root,
        "templates/page.tera",
        "{{site.params.target}}|{{site.params.note}}|{{page.html | safe}}",
    );
    success(run(
        root,
        &["ssg", "build", "-D", "target=cn", "--define", "note=a=b"],
    ));
    assert!(
        std::fs::read_to_string(root.join("notist-output/manual/index.html"))
            .unwrap()
            .starts_with("cn|a=b|")
    );
    failure(run(root, &["ssg", "build", "-D", "broken"]), "expected KEY=VALUE");
}

#[test]
fn workspace_build_accepts_the_same_global_jobs_option() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "Notist.toml", "[workspace]\nmembers=['a','b']");
    for name in ["a", "b"] {
        write(
            root,
            &format!("{name}/Notist.toml"),
            &format!("[package]\nname='{name}'\n[site]"),
        );
        write(
            root,
            &format!("{name}/content/index.md"),
            &format!("# {name}"),
        );
    }
    success(run(root, &["ssg", "-j2", "build", "--workspace"]));
    for name in ["a", "b"] {
        assert!(
            root.join(format!("notist-output/{name}/index.html"))
                .is_file()
        );
    }
}

#[test]
fn nearest_package_builds_one_site_into_its_named_output_directory() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "Notist.toml", SITE);
    write(root, "content/deep/index.md", "# Home");
    success(run(&root.join("content/deep"), &["ssg", "build"]));
    assert!(root.join("notist-output/manual/deep/index.html").is_file());
    assert!(!root.join("dist").exists());
    assert!(!root.join(".notist-target-manual.toml").exists());
}

#[test]
fn explicit_config_roots_all_paths_at_the_manifest_not_the_callers_directory() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "docs/Notist.toml",
        &format!("{SITE}\noutput='../published'"),
    );
    write(root, "docs/content/index.md", "# Docs");
    success(run(root, &["ssg", "build", "--config", "docs/Notist.toml"]));
    assert!(root.join("published/index.html").is_file());
    success(run(
        root,
        &[
            "ssg",
            "build",
            "--config",
            "docs/Notist.toml",
            "--out-dir",
            "override",
        ],
    ));
    assert!(root.join("override/index.html").is_file());
    assert!(!root.join("docs/override").exists());
}

#[test]
fn parent_configuration_and_sibling_packages_do_not_participate_in_a_build() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "Notist.toml", "invalid TOML [");
    for directory in ["book", "website"] {
        write(root, &format!("{directory}/Notist.toml"), SITE);
        write(
            root,
            &format!("{directory}/content/index.md"),
            "# Independent",
        );
    }
    success(run(&root.join("book/content"), &["ssg", "build"]));
    assert!(root.join("book/notist-output/manual/index.html").is_file());
    assert!(!root.join("website/notist-output").exists());
    success(run(root, &["ssg", "build", "--config", "website/Notist.toml"]));
    assert!(
        root.join("website/notist-output/manual/index.html")
            .is_file()
    );
}

#[test]
fn document_extensions_belong_to_the_nearest_package_only() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "Notist.toml",
        "[package]\nname='parent'\n[[extensions]]\nkind='replace'\nimports={bad='missing.not'}\nfrom='notist.math'\nto='bad.math'",
    );
    write(root, "child/Notist.toml", BOOK);
    write(root, "child/README.md", "# Child\n\n$x$");
    success(run(&root.join("child"), &["ssg", "build"]));
    success(run(&root.join("child"), &["check", "README.md"]));
}

#[test]
fn site_and_single_file_commands_use_the_same_module_imports() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "docs/Notist.toml", BOOK);
    write(
        root,
        "docs/custom.not",
        "fn formula(expr: String) -> Inline { [replaced] }",
    );
    write(
        root,
        "docs/README.md",
        "#import \"./custom.not\" as custom\n\n# Math\n\n#custom.formula(\"x\")",
    );
    success(run(root, &["ssg", "build", "--config", "docs/Notist.toml"]));
    success(run(
        root,
        &["html", "docs/README.md", "--out-dir", "single"],
    ));
    for path in ["docs/notist-output/manual/index.html", "single/index.html"] {
        assert!(
            std::fs::read_to_string(root.join(path))
                .unwrap()
                .contains("replaced")
        );
    }
    let entries: Vec<_> = std::fs::read_dir(root.join("docs"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(
        !entries
            .iter()
            .any(|n| n.to_string_lossy().starts_with(".notist-target-"))
    );
}

#[test]
fn module_only_packages_support_single_files_but_have_no_site_to_build_or_serve() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "Notist.toml", "[package]\nname='content-library'");
    write(root, "README.md", "# Library");
    success(run(root, &["check", "README.md"]));
    failure(run(root, &["ssg", "build"]), "has no [site]");
    failure(run(root, &["ssg", "serve"]), "has no [site]");
}

#[test]
fn site_requires_package_identity_but_does_not_accept_target_or_document_layers() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for (manifest, message) in [
        ("[site]", "require [package]"),
        ("[package]\nname='../bad'\n[site]", "invalid package name"),
        ("[package]\nname=''\n[site]", "invalid package name"),
        ("[package]\nname='p'\nunknown=true\n[site]", "unknown field"),
        ("[package]\nname='p'\n[site]\nroot='docs'", "unknown field"),
        (
            "[package]\nname='p'\n[site]\nname='target'",
            "unknown field",
        ),
        (
            "[package]\nname='p'\n[site]\ndocument_extensions=[]",
            "unknown field",
        ),
    ] {
        write(root, "Notist.toml", manifest);
        failure(run(root, &["ssg", "build"]), message);
    }
}

#[test]
fn obsolete_manifest_shapes_are_rejected_by_build() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "README.md", "# Home");
    for manifest in [
        "[project]\nname='p'\n[[site]]",
        "[package]\nname='p'\n[[site]]",
        "[book]\noutput='public'",
        "[ssg]\noutput='public'",
    ] {
        write(root, "Notist.toml", manifest);
        failure(run(root, &["ssg", "build"]), "use [package] and optional [site]");
    }
}

#[test]
fn obsolete_selection_flags_are_not_part_of_the_cli() {
    let temp = tempfile::tempdir().unwrap();
    for args in [
        vec!["ssg", "build", "--target", "p"],
        vec!["ssg", "serve", "--project", "p"],
    ] {
        failure(run(temp.path(), &args), "unexpected argument");
    }
}

#[test]
fn output_cannot_replace_package_inputs_and_publication_still_requires_ownership() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "Notist.toml", SITE);
    write(root, "content/index.md", "# Home");
    write(root, "unowned/keep.txt", "Keep");
    failure(
        run(root, &["ssg", "build", "--out-dir", "."]),
        "output would replace package inputs",
    );
    failure(
        run(root, &["ssg", "build", "--out-dir", "unowned"]),
        "refusing to replace",
    );
    assert_eq!(
        std::fs::read_to_string(root.join("unowned/keep.txt")).unwrap(),
        "Keep"
    );
    failure(
        run(root, &["ssg", "build", "--out-dir", ""]),
        "a value is required",
    );
}

#[test]
fn a_sibling_package_requires_an_explicit_publication_mount() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "book/Notist.toml", BOOK);
    write(
        root,
        "book/README.md",
        "# Home\n\n[Other](../website/content/index.md)",
    );
    write(root, "website/Notist.toml", SITE);
    write(root, "website/content/index.md", "# Other");
    let output = run(&root.join("book"), &["ssg", "build"]);
    assert!(String::from_utf8_lossy(&output.stderr).contains("outside the content directory"));
    success(output);
    assert!(!root.join("book/notist-output/manual/website").exists());
    write(
        root,
        "book/Notist.toml",
        &format!("{BOOK}\n[[site.mounts]]\nsource='../website/content'\npath='website'"),
    );
    write(
        root,
        "book/SUMMARY.md",
        "- [Home](README.md)\n- [Website](website/index.md)",
    );
    success(run(&root.join("book"), &["ssg", "build"]));
    assert!(
        root.join("book/notist-output/manual/website/index.html")
            .is_file()
    );
    assert!(!root.join("website/notist-output").exists());
}

fn workspace(root: &Path) {
    write(
        root,
        "Notist.toml",
        "[workspace]\nmembers=['a','b','library']",
    );
    for name in ["a", "b"] {
        write(
            root,
            &format!("{name}/Notist.toml"),
            &format!("[package]\nname='{name}'\n[site]"),
        );
        write(
            root,
            &format!("{name}/content/index.md"),
            &format!("# Package {name}"),
        );
    }
    write(root, "library/Notist.toml", "[package]\nname='library'");
}

#[test]
fn workspace_outputs_are_shared_and_member_builds_remain_isolated() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    workspace(root);
    success(run(&root.join("a/content"), &["ssg", "build"]));
    assert!(root.join("notist-output/a/index.html").is_file());
    assert!(!root.join("a/notist-output").exists());
    assert!(!root.join("notist-output/b").exists());
    success(run(root, &["ssg", "build"]));
    assert!(root.join("notist-output/b/index.html").is_file());
    assert!(!root.join("notist-output/library").exists());
    write(root, "b/content/index.md", "# Changed B");
    success(run(root, &["ssg", "build", "--config", "a/Notist.toml"]));
    assert!(
        !std::fs::read_to_string(root.join("notist-output/b/index.html"))
            .unwrap()
            .contains("Changed B")
    );
    success(run(&root.join("a"), &["ssg", "build", "--workspace"]));
    assert!(
        std::fs::read_to_string(root.join("notist-output/b/index.html"))
            .unwrap()
            .contains("Changed B")
    );
}

#[test]
fn package_names_select_members_from_root_and_siblings() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    workspace(root);
    success(run(root, &["ssg", "build", "-p", "a"]));
    assert!(root.join("notist-output/a/index.html").is_file());
    assert!(!root.join("notist-output/b").exists());
    success(run(&root.join("a"), &["ssg", "build", "--package", "b"]));
    assert!(root.join("notist-output/b/index.html").is_file());
    success(run(root, &["ssg", "build", "-p", "a", "-p", "b"]));
    failure(run(root, &["ssg", "build", "-p", "missing"]), "unknown package");
    failure(run(root, &["ssg", "build", "-p", "library"]), "has no [site]");
    failure(run(root, &["ssg", "serve", "-p", "missing"]), "package not found");
    failure(
        run(root, &["ssg", "build", "-p", "a", "--workspace"]),
        "cannot be used with",
    );
    failure(
        run(root, &["ssg", "build", "-p", "a", "-p", "b", "--out-dir", "out"]),
        "exactly one package site",
    );
}

#[test]
fn workspace_root_package_is_automatic_but_default_build_only_selects_it() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    workspace(root);
    write(
        root,
        "Notist.toml",
        "[workspace]\nmembers=['a','b','library']\n[package]\nname='root'\n[site]",
    );
    write(root, "content/index.md", "# Root");
    success(run(root, &["ssg", "build"]));
    assert!(root.join("notist-output/root/index.html").is_file());
    assert!(!root.join("notist-output/a").exists());
    success(run(root, &["ssg", "build", "--workspace"]));
    assert!(root.join("notist-output/a/index.html").is_file());
    assert!(root.join("notist-output/b/index.html").is_file());
}

#[test]
fn workspace_output_setting_changes_only_the_default_collection_root() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    workspace(root);
    write(
        root,
        "Notist.toml",
        "[workspace]\nmembers=['a','b','library']\noutput='artifacts'",
    );
    write(
        root,
        "b/Notist.toml",
        "[package]\nname='b'\n[site]\noutput='../published'",
    );
    success(run(root, &["ssg", "build"]));
    assert!(root.join("artifacts/a/index.html").is_file());
    assert!(root.join("published/index.html").is_file());
    assert!(!root.join("artifacts/b").exists());
    success(run(
        root,
        &[
            "ssg",
            "build",
            "--config",
            "a/Notist.toml",
            "--out-dir",
            "override",
        ],
    ));
    assert!(root.join("override/index.html").is_file());
    assert!(!root.join("override/a").exists());
    failure(
        run(root, &["ssg", "build", "--out-dir", "shared"]),
        "requires exactly one package site",
    );
}

#[test]
fn workspace_checks_every_output_and_name_before_publishing_selected_packages() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    workspace(root);
    write(
        root,
        "b/Notist.toml",
        "[package]\nname='b'\n[site]\noutput='../notist-output/a/nested'",
    );
    failure(
        run(&root.join("a"), &["ssg", "build"]),
        "overlapping package outputs",
    );
    assert!(!root.join("notist-output").exists());
    write(root, "b/Notist.toml", "[package]\nname='a'\n[site]");
    failure(run(root, &["ssg", "build"]), "duplicate package name");
    write(root, "b/Notist.toml", "[package]\nname='b'\n[site]");
    failure(
        run(&root.join("a"), &["ssg", "build", "--out-dir", "../b"]),
        "output would replace package inputs",
    );
    failure(
        run(
            &root.join("a"),
            &["ssg", "build", "--out-dir", "../notist-output/b"],
        ),
        "overlapping package outputs",
    );
}

#[test]
fn workspace_membership_is_explicit_and_nested_workspaces_are_rejected() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    workspace(root);
    write(
        root,
        "unlisted/Notist.toml",
        "[package]\nname='unlisted'\n[site]",
    );
    failure(run(&root.join("unlisted"), &["ssg", "build"]), "is not a member");
    write(root, "Notist.toml", "[workspace]\nmembers=['a','./a']");
    failure(run(root, &["ssg", "build"]), "duplicate workspace member");
    write(root, "Notist.toml", "[workspace]\nmembers=['missing']");
    failure(run(root, &["ssg", "build"]), "invalid workspace member");
    write(root, "Notist.toml", "[workspace]\nmembers=['a']");
    write(
        root,
        "a/Notist.toml",
        "[workspace]\nmembers=[]\n[package]\nname='a'\n[site]",
    );
    failure(run(root, &["ssg", "build"]), "nested workspaces");
}

#[test]
fn aggregate_outputs_are_never_discovered_as_source_content() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "Notist.toml",
        "[package]\nname='manual'\n[site]\ncontent='.'",
    );
    write(root, "index.md", "# Home");
    write(root, "notist-output/other/stale.md", "#missing()");
    success(run(root, &["ssg", "build"]));
    assert!(root.join("notist-output/manual/index.html").is_file());
    assert!(!root.join("notist-output/manual/notist-output").exists());
}

#[test]
fn custom_workspace_collections_are_excluded_and_cannot_contain_package_inputs() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "Notist.toml",
        "[workspace]\nmembers=[]\noutput='artifacts'\n[package]\nname='manual'\n[site]\ncontent='.'",
    );
    write(root, "index.md", "# Home");
    write(root, "artifacts/other/stale.md", "#missing()");
    success(run(root, &["ssg", "build"]));
    assert!(root.join("artifacts/manual/index.html").is_file());
    write(
        root,
        "Notist.toml",
        "[workspace]\nmembers=[]\noutput='.'\n[package]\nname='manual'\n[site]",
    );
    failure(
        run(root, &["ssg", "build"]),
        "output collection must not contain package inputs",
    );
}

#[test]
fn replace_extensions_apply_across_build_check_and_standalone_html_with_web_components() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "Notist.toml",
        r#"
[package]
name = "math-demo"

[[extensions]]
kind = "replace"
imports = { katex = "./modules/katex/lib.not" }
from = "notist.math"
to = "katex.math"

[site]
content = "content"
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

    // Static check, dry-run build, and full site build
    success(run(root, &["check"]));
    success(run(root, &["ssg", "build", "--dry-run"]));
    success(run(root, &["ssg", "build"]));
    let site_html = std::fs::read_to_string(root.join("notist-output/math-demo/index.html")).unwrap();
    assert!(site_html.contains(r#"<notist-modules-katex-math notist-content="inline""#));
    assert!(site_html.contains(r#"notist-text="a + b""#));
    assert!(site_html.contains(r#"<notist-modules-katex-math notist-content="block""#));
    assert!(site_html.contains(r#"notist-text="c = d""#));
    assert!(
        root.join("notist-output/math-demo/_notist/components/modules/katex/math.js")
            .is_file()
    );

    // Single-file check & html export with Web Component bundling
    success(run(root, &["check", "content/index.md"]));
    success(run(
        root,
        &["html", "content/index.md", "--out-dir", "single-html"],
    ));
    let single_html = std::fs::read_to_string(root.join("single-html/index.html")).unwrap();
    assert!(single_html.contains(r#"<notist-modules-katex-math notist-content="inline""#));
    assert!(single_html.contains(r#"<notist-modules-katex-math notist-content="block""#));
    assert!(single_html.contains(r#"<script type="module" src="./_notist/page.js"></script>"#));
    assert!(
        root.join("single-html/_notist/components/modules/katex/math.js")
            .is_file()
    );
    let reg_js = std::fs::read_to_string(root.join("single-html/_notist/page.js")).unwrap();
    assert!(reg_js.contains("customElements.define(\"notist-modules-katex-math\""));

    // Invalid replacement target fails both build and single-file check
    write(
        root,
        "Notist.toml",
        r#"
[package]
name = "math-demo"

[[extensions]]
kind = "replace"
imports = { bad = "./missing.not" }
from = "notist.math"
to = "bad.math"

[site]
content = "content"
"#,
    );
    failure(run(root, &["ssg", "build"]), "missing.not");
    failure(run(root, &["check", "content/index.md"]), "missing.not");
}

fn run_with_env(root: &Path, args: &[&str], env: &[(&str, &Path)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_notist"));
    cmd.current_dir(root).args(args);
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.output().unwrap()
}

fn git_ok(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Notist Test")
        .env("GIT_AUTHOR_EMAIL", "test@notist.example")
        .env("GIT_COMMITTER_NAME", "Notist Test")
        .env("GIT_COMMITTER_EMAIL", "test@notist.example")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?} failed:\n{}\n{}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn make_bare_repo(parent: &Path, name: &str, files: &[(&str, &str)]) -> (std::path::PathBuf, String) {
    let work = parent.join(format!("{name}-work"));
    let bare = parent.join(format!("{name}.git"));
    std::fs::create_dir_all(&work).unwrap();
    for (rel, text) in files {
        write(&work, rel, text);
    }
    git_ok(&work, &["init", "-b", "main"]);
    git_ok(&work, &["add", "."]);
    git_ok(&work, &["commit", "-m", "initial"]);
    let sha = git_ok(&work, &["rev-parse", "HEAD"]);
    git_ok(
        parent,
        &[
            "clone",
            "--bare",
            work.to_str().unwrap(),
            bare.to_str().unwrap(),
        ],
    );
    (bare, sha)
}

#[test]
fn workspace_globs_path_dependencies_and_extension_package_specifier() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    write(
        root,
        "Notist.toml",
        "[workspace]\nmembers = [\"modules/*\", \"site\"]\n",
    );
    write(
        root,
        "modules/katex/Notist.toml",
        "[package]\nname = \"katex\"\n",
    );
    write(
        root,
        "modules/katex/lib.not",
        "fn math<C: Type = Inline>(text: String) -> C where C == Inline || C == Block;\n",
    );
    write(
        root,
        "modules/katex/components/math.js",
        "import './shared.js'; export default class KatexMath extends HTMLElement {}\n",
    );
    write(
        root,
        "modules/katex/components/shared.js",
        "export const FONT = 'katex';\n",
    );
    write(
        root,
        "modules/katex/tests/leak_check.js",
        "throw new Error('must not publish');\n",
    );

    write(
        root,
        "site/Notist.toml",
        r#"
[package]
name = "site"

[dependencies]
katex = { path = "../modules/katex" }

[[extensions]]
kind = "replace"
imports = { katex = "katex" }
from = "notist.math"
to = "katex.math"

[site]
content = "content"
"#,
    );
    write(
        root,
        "site/content/index.md",
        "# Title\n\nFormula $e^{i\\pi} + 1 = 0$.\n",
    );

    success(run(&root.join("site"), &["check"]));
    success(run(&root.join("site"), &["ssg", "build"]));

    let out_site = root.join("notist-output/site");
    let pkg_root = std::fs::canonicalize(root.join("modules/katex")).unwrap();
    let ws_root = std::fs::canonicalize(root).unwrap();
    let pkg_id = notist::PackageId::path(&pkg_root.strip_prefix(&ws_root).unwrap().to_string_lossy().replace('\\', "/"));
    let slug = notist::package_slug(&pkg_id, "katex");
    let expected_tag = format!("notist-{slug}-math");

    let html = std::fs::read_to_string(out_site.join("index.html")).unwrap();
    assert!(
        html.contains(&format!("<{expected_tag} ")),
        "expected <{expected_tag}> in site html: {html}"
    );
    assert!(
        out_site
            .join(format!("_notist/pkgs/{slug}/components/math.js"))
            .is_file()
    );
    assert!(
        out_site
            .join(format!("_notist/pkgs/{slug}/components/shared.js"))
            .is_file()
    );
    assert!(
        !out_site
            .join(format!("_notist/pkgs/{slug}/tests/leak_check.js"))
            .exists()
    );

    // `html` command also mounts `/_notist/pkgs/<slug>/...`
    success(run(
        &root.join("site"),
        &["html", "content/index.md", "--out-dir", "single-html"],
    ));
    let single_dir = root.join("site/single-html");
    let single_html = std::fs::read_to_string(single_dir.join("index.html")).unwrap();
    assert!(single_html.contains(&format!("<{expected_tag} ")));
    assert!(
        single_dir
            .join(format!("_notist/pkgs/{slug}/components/math.js"))
            .is_file()
    );

    // Path dependencies are live-read without caching: breaking the signature is noticed immediately
    write(
        root,
        "modules/katex/lib.not",
        "fn math(wrong: Int) -> Inline;\n",
    );
    failure(run(&root.join("site"), &["check"]), "math");
}

#[test]
fn git_dependencies_workspace_discovery_lockfile_fetch_update_and_offline() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repos_dir = root.join("repos");
    let cache_dir = root.join("xdg-cache");
    std::fs::create_dir_all(&cache_dir).unwrap();
    let env = [("XDG_CACHE_HOME", cache_dir.as_path())];

    // Bare repo 1: Cargo-style multi-package workspace (`pkgs/*`)
    let (bare1, sha1_v1) = make_bare_repo(
        &repos_dir,
        "suite",
        &[
            (
                "Notist.toml",
                "[workspace]\nmembers = [\"pkgs/*\"]\n",
            ),
            (
                "pkgs/pele/Notist.toml",
                "[package]\nname = \"pele\"\nversion = \"0.1.0\"\n",
            ),
            (
                "pkgs/pele/lib.not",
                "\
struct Card { label: String = \"default\" }
fn show_card(c: Card) -> Block;
fn badge_v() -> Inline { text(\"v1\") }
",
            ),
            (
                "pkgs/pele/components/show_card.js",
                "export default class ShowCard extends HTMLElement {}\n",
            ),
            (
                "pkgs/wrapper/Notist.toml",
                "[package]\nname = \"wrapper\"\n\n[dependencies]\npele_inner = { path = \"../pele\" }\n",
            ),
            (
                "pkgs/wrapper/lib.not",
                "\
import \"pele_inner\" as pi;
fn accept(c: pi.Card) -> Block { pi.show_card(c) }
",
            ),
        ],
    );

    // Bare repo 2: non-workspace repo resolved via `subdir = "plugins/badge"`
    let (bare2, sha2) = make_bare_repo(
        &repos_dir,
        "extras",
        &[
            (
                "plugins/badge/lib.not",
                "fn pill(text: String) -> Inline;\n",
            ),
            (
                "plugins/badge/components/pill/index.js",
                "export default class Pill extends HTMLElement {}\n",
            ),
        ],
    );

    let url1 = url::Url::from_directory_path(&bare1).unwrap().to_string();
    let url2 = url::Url::from_directory_path(&bare2).unwrap().to_string();

    let proj = root.join("consumer");
    write(
        &proj,
        "Notist.toml",
        &format!(
            r#"
[package]
name = "consumer"

[dependencies]
diag = {{ git = "{url1}", branch = "main", package = "pele" }}
wrapper = {{ git = "{url1}", branch = "main" }}
badge = {{ git = "{url2}", rev = "{sha2}", subdir = "plugins/badge" }}

[site]
content = "content"
"#
        ),
    );
    write(
        &proj,
        "content/index.md",
        r#"
#import "diag" as diag
#import "wrapper" as wrap
#import "badge" as badge

# Version #diag.badge_v() #badge.pill("ok")

#wrap.accept(diag.Card { label: "canonical-struct" })
"#,
    );

    // 1. `--offline` fails before `fetch`
    failure(
        run_with_env(&proj, &["--offline", "ssg", "build"], &env),
        "Notist.lock",
    );

    // 2. `notist fetch` generates `Notist.lock` with exact 40-char SHA & populates XDG cache
    success(run_with_env(&proj, &["fetch"], &env));
    let lock_text = std::fs::read_to_string(proj.join("Notist.lock")).unwrap();
    assert!(lock_text.contains(&sha1_v1), "lock: {lock_text}");
    assert!(lock_text.contains(&sha2), "lock: {lock_text}");

    // 3. Offline `check`, `build`, and `html` work cleanly from cache + Notist.lock
    success(run_with_env(&proj, &["--offline", "check"], &env));
    success(run_with_env(&proj, &["--offline", "ssg", "build"], &env));
    success(run_with_env(
        &proj,
        &["--offline", "html", "content/index.md", "--out-dir", "html-out"],
        &env,
    ));

    let built_html = std::fs::read_to_string(proj.join("notist-output/consumer/index.html")).unwrap();
    assert!(built_html.contains("Version v1"), "html: {built_html}");
    let norm_url1 = notist::normalize_git_url(&url1);
    let norm_url2 = notist::normalize_git_url(&url2);
    let pele_id = notist::PackageId::git(&norm_url1, "pele");
    let pele_slug = notist::package_slug(&pele_id, "pele");
    let card_tag = format!("notist-{pele_slug}-show-card");
    assert!(built_html.contains(&format!("<{card_tag} ")), "html: {built_html}");
    assert!(
        proj.join(format!(
            "notist-output/consumer/_notist/pkgs/{pele_slug}/components/show_card.js"
        ))
        .is_file()
    );

    let badge_id = notist::PackageId::git(&norm_url2, "plugins/badge");
    let badge_slug = notist::package_slug(&badge_id, "badge");
    assert!(
        proj.join(format!(
            "notist-output/consumer/_notist/pkgs/{badge_slug}/components/pill/index.js"
        ))
        .is_file()
    );

    // 4. Advance upstream `bare1` `main` branch (`v1` -> `v2`)
    let work1 = repos_dir.join("suite-work");
    write(
        &work1,
        "pkgs/pele/lib.not",
        "\
struct Card { label: String = \"default\" }
fn show_card(c: Card) -> Block;
fn badge_v() -> Inline { text(\"v2\") }
",
    );
    git_ok(&work1, &["add", "."]);
    git_ok(&work1, &["commit", "-m", "bump to v2"]);
    let sha1_v2 = git_ok(&work1, &["rev-parse", "HEAD"]);
    git_ok(&work1, &["push", &url1, "main"]);
    assert_ne!(sha1_v1, sha1_v2);

    // Normal `build` stays PINNED to locked `sha1_v1`!
    success(run_with_env(&proj, &["ssg", "build"], &env));
    let pinned_html =
        std::fs::read_to_string(proj.join("notist-output/consumer/index.html")).unwrap();
    assert!(pinned_html.contains("Version v1"), "pinned: {pinned_html}");

    // `notist update --offline` is rejected
    failure(
        run_with_env(&proj, &["--offline", "update"], &env),
        "--offline",
    );

    // `notist update diag` moves lockfile to `sha1_v2` and rebuilt output renders `v2`!
    success(run_with_env(&proj, &["update", "diag"], &env));
    let updated_lock = std::fs::read_to_string(proj.join("Notist.lock")).unwrap();
    assert!(updated_lock.contains(&sha1_v2), "lock: {updated_lock}");
    success(run_with_env(&proj, &["--offline", "ssg", "build"], &env));
    let updated_html =
        std::fs::read_to_string(proj.join("notist-output/consumer/index.html")).unwrap();
    assert!(updated_html.contains("Version v2"), "updated: {updated_html}");
}

#[test]
fn cli_unified_submodules_notist_protocols_and_reserved_name_checks() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repos_dir = root.join("repos");
    let cache_dir = root.join("xdg-cache");
    std::fs::create_dir_all(&cache_dir).unwrap();
    let env = [("XDG_CACHE_HOME", cache_dir.as_path())];

    // Git package with extensionless submodules (`sub.not`, `nested/lib.not`, and ambiguous `dup`).
    let (bare_ui, _) = make_bare_repo(
        &repos_dir,
        "uikit",
        &[
            ("Notist.toml", "[package]\nname = \"uikit\"\n"),
            ("lib.not", "fn root_fn() -> Inline { text(\"git-root\") }\n"),
            ("sub.not", "fn sub_fn() -> Inline { text(\"git-sub\") }\n"),
            (
                "nested/lib.not",
                "fn nested_fn() -> Inline { text(\"git-nested\") }\n",
            ),
            ("dup.not", "fn pick() -> Inline { text(\"dup-file\") }\n"),
            ("dup/lib.not", "fn pick() -> Inline { text(\"dup-dir\") }\n"),
        ],
    );
    let git_url = url::Url::from_directory_path(&bare_ui).unwrap().to_string();

    // Local path package with extensionless submodules.
    write(
        root,
        "local-ui/Notist.toml",
        "[package]\nname = \"local-ui\"\n",
    );
    write(
        root,
        "local-ui/lib.not",
        "fn root_fn() -> Inline { text(\"path-root\") }\n",
    );
    write(
        root,
        "local-ui/card.not",
        "fn card_fn() -> Inline { text(\"path-card\") }\n",
    );
    write(
        root,
        "local-ui/layout/grid/lib.not",
        "fn grid_fn() -> Inline { text(\"path-grid\") }\n",
    );

    let site = root.join("site");
    write(
        &site,
        "Notist.toml",
        &format!(
            r#"
[package]
name = "site"

[dependencies]
git_ui = {{ git = "{git_url}", branch = "main", package = "uikit" }}
path_ui = {{ path = "../local-ui" }}

[site]
content = "content"
"#
        ),
    );
    write(
        &site,
        "content/index.md",
        r#"
@!Page { title: "Unified Submodules" }
#import "notist/ssg": Page
#import "notist/ssg/book": Collapsed
#import "git_ui" as gu
#import "git_ui/sub" as gsub
#import "git_ui/nested" as gnest
#import "git_ui/dup.not" as gdup_f
#import "git_ui/dup/lib.not" as gdup_d
#import "path_ui/card" as pcard
#import "path_ui/layout/grid" as pgrid

- @Collapsed [Home](index.md)

#gu.root_fn()|#gsub.sub_fn()|#gnest.nested_fn()|#gdup_f.pick()|#gdup_d.pick()|#pcard.card_fn()|#pgrid.grid_fn()
"#,
    );

    success(run_with_env(&site, &["fetch"], &env));
    success(run_with_env(&site, &["--offline", "check"], &env));
    success(run_with_env(&site, &["--offline", "ssg", "build"], &env));
    let html = std::fs::read_to_string(site.join("notist-output/site/index.html")).unwrap();
    assert!(
        html.contains("git-root|git-sub|git-nested|dup-file|dup-dir|path-card|path-grid"),
        "unexpected html: {html}"
    );

    // Ambiguous extensionless submodule `git_ui/dup` fails cleanly in both `check` and `build`.
    write(
        &site,
        "content/ambiguous.md",
        "#import \"git_ui/dup\" as d\n\n#d.pick()\n",
    );
    failure(
        run_with_env(&site, &["--offline", "check", "content/ambiguous.md"], &env),
        "ambiguous",
    );
    std::fs::remove_file(site.join("content/ambiguous.md")).unwrap();

    // Legacy removed `notist/book` fails cleanly.
    write(
        &site,
        "content/legacy.md",
        "#import \"notist/book\": Collapsed\n\nHi\n",
    );
    failure(
        run_with_env(&site, &["--offline", "check", "content/legacy.md"], &env),
        "notist/book",
    );
    std::fs::remove_file(site.join("content/legacy.md")).unwrap();

    // Reserved package name `"notist"` is rejected in `[package].name` and `[dependencies]`.
    let bad_pkg = root.join("bad-pkg");
    write(&bad_pkg, "Notist.toml", "[package]\nname = \"notist\"\n");
    write(&bad_pkg, "index.md", "# Hi\n");
    failure(run(&bad_pkg, &["check", "index.md"]), "reserved");

    let bad_dep = root.join("bad-dep");
    write(
        &bad_dep,
        "Notist.toml",
        "[package]\nname = \"app\"\n\n[dependencies]\nnotist = { path = \"../local-ui\" }\n",
    );
    write(&bad_dep, "index.md", "# Hi\n");
    failure(run(&bad_dep, &["check", "index.md"]), "reserved");
}

#[test]
fn cli_html_and_build_emit_only_referenced_package_assets_and_serde_roundtrips_resource_paths() {
    // 1. Verify lossless serde JSON round-trip for Workspace & Package ResourcePaths.
    let ws = notist::ResourcePath::from_canonical("docs/banner.png").unwrap();
    let ws_json = serde_json::to_string(&ws).unwrap();
    assert_eq!(ws_json, r#""docs/banner.png""#);
    assert_eq!(serde_json::from_str::<notist::ResourcePath>(&ws_json).unwrap(), ws);

    let pkg_id = notist::PackageId::git("https://example.com/org/foo", "foo");
    let pkg_path = notist::ResourcePath::from_package_canonical(pkg_id.clone(), "assets/logo.png").unwrap();
    let pkg_json = serde_json::to_string(&pkg_path).unwrap();
    assert_eq!(
        pkg_json,
        r#"{"package":"git+https://example.com/org/foo#foo","path":"assets/logo.png"}"#
    );
    assert_eq!(
        serde_json::from_str::<notist::ResourcePath>(&pkg_json).unwrap(),
        pkg_path
    );
    assert_ne!(ws, pkg_path);

    // 2. Consumer workspace calling package `foo` via `notist check`, `notist html`, and `notist build`.
    let temp = tempfile::tempdir().unwrap();
    let ws_root = temp.path();

    write(
        ws_root,
        "Notist.toml",
        "\
[package]
name = \"consumer\"

[dependencies]
foo = { path = \"vendor/foo\" }

[site]
title = \"Consumer\"
content = \"content\"
",
    );
    write(ws_root, "vendor/foo/Notist.toml", "[package]\nname = \"foo\"\n");
    write(
        ws_root,
        "vendor/foo/lib.not",
        r#"
fn widget(asset: Path) -> Block;

fn render_all() -> Block {
    let label = read_json(p"./data.json").get("label").as_string("");
    let note = read_text(p"./text.txt");
    blocks((
        para(inlines((
            text(label + ":" + note + " "),
            image(p"./logo.png", "logo"),
            text(" "),
            link(p"/docs/guide.pdf")[Guide],
        ))),
        widget(p"./asset.bin"),
    ))
}
"#,
    );
    write(
        ws_root,
        "vendor/foo/components/widget.js",
        "export default class FooWidget extends HTMLElement {}\n",
    );
    write(ws_root, "vendor/foo/data.json", r#"{"label": "CLI-JSON"}"#);
    write(ws_root, "vendor/foo/text.txt", "CLI-TEXT");
    write(ws_root, "vendor/foo/logo.png", "png-data");
    write(ws_root, "vendor/foo/docs/guide.pdf", "pdf-data");
    write(ws_root, "vendor/foo/asset.bin", "bin-data");
    write(ws_root, "vendor/foo/tests/private.txt", "do-not-leak");
    write(ws_root, "vendor/foo/README.md", "# Do not leak");

    write(
        ws_root,
        "content/index.md",
        "#import \"foo\" as foo\n\n# Demo\n\n#foo.render_all()\n",
    );

    // `notist check` passes with 0 errors.
    success(run(ws_root, &["check", "content/index.md"]));

    // `notist html` emits ONLY referenced package assets + component JS and rewrites URLs cleanly.
    let html_out = ws_root.join("html-out");
    success(run(
        ws_root,
        &[
            "html",
            "content/index.md",
            "--out-dir",
            html_out.to_str().unwrap(),
        ],
    ));

    let foo_id = notist::PackageId::path("vendor/foo");
    let slug = notist::package_slug(&foo_id, "foo");
    let index_html = std::fs::read_to_string(html_out.join("index.html")).unwrap();
    assert!(index_html.contains("CLI-JSON:CLI-TEXT"), "{index_html}");
    assert!(
        index_html.contains(&format!(
            r#"<img src="_notist/pkgs/{slug}/logo.png" alt="logo""#
        )),
        "{index_html}"
    );
    assert!(
        index_html.contains(&format!(
            r#"<a href="_notist/pkgs/{slug}/docs/guide.pdf">Guide</a>"#
        )),
        "{index_html}"
    );
    assert!(
        index_html.contains(&format!(
            r#"notist-asset="_notist/pkgs/{slug}/asset.bin""#
        )),
        "{index_html}"
    );

    for expected in [
        format!("_notist/pkgs/{slug}/components/widget.js"),
        format!("_notist/pkgs/{slug}/logo.png"),
        format!("_notist/pkgs/{slug}/docs/guide.pdf"),
        format!("_notist/pkgs/{slug}/asset.bin"),
    ] {
        assert!(
            html_out.join(&expected).is_file(),
            "expected emitted html asset `{expected}`"
        );
    }
    for forbidden in [
        format!("_notist/pkgs/{slug}/tests/private.txt"),
        format!("_notist/pkgs/{slug}/README.md"),
        format!("_notist/pkgs/{slug}/data.json"),
        format!("_notist/pkgs/{slug}/text.txt"),
    ] {
        assert!(
            !html_out.join(&forbidden).exists(),
            "unreferenced package file leaked in `notist html`: `{forbidden}`"
        );
    }
}
