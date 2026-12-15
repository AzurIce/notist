//! Wave 1 audit regression tests for `notist`:
//! `S1`, `S2`, `R4`, `O4`.

#![cfg(all(feature = "fs", not(target_arch = "wasm32")))]

use std::path::Path;
use std::process::Command;

use notist::packages::{
    DiskFileTree, LockFile, ResolveMode, resolve_manifest_packages,
};
use notist::{DataHost, FileTree, FsDataHost, ResourcePath};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .args(args)
        .output()
        .expect("git command executes");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn init_git_repo_with_pkg(dir: &Path, pkg_name: &str, lib_src: &str, extra_files: &[(&str, &str)]) -> String {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-b", "main"]);
    std::fs::write(
        dir.join("Notist.toml"),
        format!("[package]\nname = \"{pkg_name}\"\n"),
    )
    .unwrap();
    std::fs::write(dir.join("lib.not"), lib_src).unwrap();
    for (rel, body) in extra_files {
        let p = dir.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&p, body).unwrap();
    }
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "initial"]);
    git(dir, &["rev-parse", "HEAD"])
}

// ---------------------------------------------------------------------------
// S1: Component-wise no-follow rooted reads in DiskFileTree & FsDataHost
// ---------------------------------------------------------------------------

#[test]
#[cfg(unix)]
fn s1_disk_file_tree_and_fs_data_host_reject_intermediate_and_leaf_symlinks() {
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.txt"), "TOP-SECRET").unwrap();
    std::fs::write(outside.path().join("secret.json"), r#"{"s":1}"#).unwrap();

    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("ok.txt"), "OK").unwrap();
    // Leaf symlink:
    std::os::unix::fs::symlink(
        outside.path().join("secret.txt"),
        root.path().join("leaf_link.txt"),
    )
    .unwrap();
    // Intermediate directory symlink:
    std::os::unix::fs::symlink(outside.path(), root.path().join("dir_link")).unwrap();

    let tree = DiskFileTree::new(root.path().to_path_buf());
    assert!(tree.exists("ok.txt"));
    assert_eq!(&*tree.read("ok.txt").unwrap(), b"OK");

    // Both `exists` and `read` must consistently reject leaf and intermediate dir symlinks!
    assert!(!tree.exists("leaf_link.txt"));
    assert!(tree.read("leaf_link.txt").is_err());
    assert!(!tree.exists("dir_link/secret.txt"));
    assert!(tree.read("dir_link/secret.txt").is_err());

    let host = FsDataHost::new(root.path().to_path_buf());
    assert_eq!(
        host.read_text(&ResourcePath::from_canonical("ok.txt").unwrap()).unwrap(),
        "OK"
    );
    assert!(
        host.read_text(&ResourcePath::from_canonical("leaf_link.txt").unwrap())
            .is_err()
    );
    assert!(
        host.read_text(&ResourcePath::from_canonical("dir_link/secret.txt").unwrap())
            .is_err()
    );
    assert!(
        host.read_json(&ResourcePath::from_canonical("dir_link/secret.json").unwrap())
            .is_err()
    );
}

// ---------------------------------------------------------------------------
// S2: Git cache never writes `.notist-checked-out` inside checkout tree
// ---------------------------------------------------------------------------

#[test]
fn s2_git_cache_stores_metadata_outside_checkout_and_preserves_repo_sentinel_file() {
    let tmp = tempfile::tempdir().unwrap();
    let repo_dir = tmp.path().join("upstream");
    let sha = init_git_repo_with_pkg(
        &repo_dir,
        "sentinelpkg",
        "fn v() -> Int { 1 }\n",
        &[(".notist-checked-out", "REPO-OWNED-CONTENT\n")],
    );

    let cache_dir = tmp.path().join("cache");
    let proj_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let url = format!("file://{}", repo_dir.display());
    std::fs::write(
        proj_dir.join("Notist.toml"),
        format!(
            "[package]\nname = \"app\"\n\n[dependencies]\nsentinel = {{ git = \"{url}\", rev = \"{sha}\", package = \"sentinelpkg\" }}\n"
        ),
    )
    .unwrap();

    let env = resolve_manifest_packages(
        &proj_dir.join("Notist.toml"),
        ResolveMode::OnlineFetch,
        Some(&cache_dir),
        None,
    )
    .expect("first fetch succeeds");

    // Verify the repo's own `.notist-checked-out` file was NOT overwritten!
    let pkg_root = env.dep_modules[0].fs_path.parent().unwrap();
    assert_eq!(
        std::fs::read_to_string(pkg_root.join(".notist-checked-out")).unwrap(),
        "REPO-OWNED-CONTENT\n"
    );

    // Verify sibling metadata file `<sha>.meta.toml` exists OUTSIDE checkout dir.
    let checkouts_dir = pkg_root.parent().unwrap();
    let meta_path = checkouts_dir.join(format!("{sha}.meta.toml"));
    assert!(
        meta_path.is_file(),
        "expected sibling checkout metadata at {}",
        meta_path.display()
    );
    let meta_text = std::fs::read_to_string(&meta_path).unwrap();
    assert!(meta_text.contains(&sha), "meta should record commit sha: {meta_text}");
}

// ---------------------------------------------------------------------------
// R4: V1 single-version conflict diagnostics with both dependency chains +
//     duplicate workspace member name rejection
// ---------------------------------------------------------------------------

#[test]
fn r4_two_commits_of_same_git_package_fail_with_both_dependency_chains() {
    let tmp = tempfile::tempdir().unwrap();
    let repo_dir = tmp.path().join("shared_repo");
    let sha1 = init_git_repo_with_pkg(&repo_dir, "shared", "fn ver() -> Int { 1 }\n", &[]);
    git(&repo_dir, &["tag", "v1"]);
    std::fs::write(repo_dir.join("lib.not"), "fn ver() -> Int { 2 }\n").unwrap();
    git(&repo_dir, &["add", "."]);
    git(&repo_dir, &["commit", "-m", "v2"]);
    let _sha2 = git(&repo_dir, &["rev-parse", "HEAD"]);
    git(&repo_dir, &["tag", "v2"]);
    let _ = sha1;

    let cache_dir = tmp.path().join("cache");
    let proj_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let url = format!("file://{}", repo_dir.display());
    std::fs::write(
        proj_dir.join("Notist.toml"),
        format!(
            "[package]\nname = \"app\"\n\n[dependencies]\na = {{ git = \"{url}\", tag = \"v1\", package = \"shared\" }}\nb = {{ git = \"{url}\", tag = \"v2\", package = \"shared\" }}\n"
        ),
    )
    .unwrap();

    let err = resolve_manifest_packages(
        &proj_dir.join("Notist.toml"),
        ResolveMode::OnlineFetch,
        Some(&cache_dir),
        None,
    )
    .expect_err("two different commits of the same git package must fail");
    assert!(
        err.contains("version conflict") && err.contains("app -> a") && err.contains("app -> b"),
        "expected conflict diagnostic showing both dependency chains, got: {err}"
    );
}

#[test]
fn r4_git_workspace_duplicate_member_names_are_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let repo_dir = tmp.path().join("dup_ws");
    std::fs::create_dir_all(repo_dir.join("p1")).unwrap();
    std::fs::create_dir_all(repo_dir.join("p2")).unwrap();
    git(&repo_dir, &["init", "-b", "main"]);
    std::fs::write(
        repo_dir.join("Notist.toml"),
        "[workspace]\nmembers = [\"p1\", \"p2\"]\n",
    )
    .unwrap();
    std::fs::write(repo_dir.join("p1/Notist.toml"), "[package]\nname = \"dup\"\n").unwrap();
    std::fs::write(repo_dir.join("p1/lib.not"), "fn x() -> Int { 1 }\n").unwrap();
    std::fs::write(repo_dir.join("p2/Notist.toml"), "[package]\nname = \"dup\"\n").unwrap();
    std::fs::write(repo_dir.join("p2/lib.not"), "fn x() -> Int { 2 }\n").unwrap();
    git(&repo_dir, &["add", "."]);
    git(&repo_dir, &["commit", "-m", "dup"]);
    let sha = git(&repo_dir, &["rev-parse", "HEAD"]);

    let cache_dir = tmp.path().join("cache");
    let proj_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let url = format!("file://{}", repo_dir.display());
    std::fs::write(
        proj_dir.join("Notist.toml"),
        format!(
            "[package]\nname = \"app\"\n\n[dependencies]\ndup = {{ git = \"{url}\", rev = \"{sha}\" }}\n"
        ),
    )
    .unwrap();

    let err = resolve_manifest_packages(
        &proj_dir.join("Notist.toml"),
        ResolveMode::OnlineFetch,
        Some(&cache_dir),
        None,
    )
    .expect_err("duplicate package name in git workspace must fail");
    assert!(
        err.contains("duplicate") && err.contains("dup"),
        "expected duplicate member diagnostic, got: {err}"
    );
}

// ---------------------------------------------------------------------------
// O4: Lockfile integrity, explicit 40-char rev vs lock mismatch, credential
//     stripping, option-like git args rejected
// ---------------------------------------------------------------------------

#[test]
fn o4_manifest_full_rev_mismatch_with_lockfile_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let repo_dir = tmp.path().join("rev_repo");
    let sha1 = init_git_repo_with_pkg(&repo_dir, "revpkg", "fn v() -> Int { 1 }\n", &[]);
    std::fs::write(repo_dir.join("lib.not"), "fn v() -> Int { 2 }\n").unwrap();
    git(&repo_dir, &["add", "."]);
    git(&repo_dir, &["commit", "-m", "v2"]);
    let sha2 = git(&repo_dir, &["rev-parse", "HEAD"]);

    let cache_dir = tmp.path().join("cache");
    let proj_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let url = format!("file://{}", repo_dir.display());
    std::fs::write(
        proj_dir.join("Notist.toml"),
        format!(
            "[package]\nname = \"app\"\n\n[dependencies]\nrevpkg = {{ git = \"{url}\", rev = \"{sha2}\" }}\n"
        ),
    )
    .unwrap();
    // Tampered lockfile maps `ref = { rev = sha2 }` to `rev = sha1`!
    std::fs::write(
        proj_dir.join("Notist.lock"),
        format!(
            "version = 1\n\n[[git]]\nurl = \"{url}\"\nref = {{ rev = \"{sha2}\" }}\nrev = \"{sha1}\"\n"
        ),
    )
    .unwrap();

    let err = resolve_manifest_packages(
        &proj_dir.join("Notist.toml"),
        ResolveMode::Offline,
        Some(&cache_dir),
        None,
    )
    .expect_err("mismatched 40-char rev vs Notist.lock commit must be rejected");
    assert!(
        err.contains("mismatch") || err.contains("differs") || err.contains("does not match"),
        "expected rev/lock mismatch error, got: {err}"
    );
}

#[test]
fn o4_lockfile_rejects_duplicate_entries_and_malformed_default_false() {
    let tmp = tempfile::tempdir().unwrap();
    let sha = "a".repeat(40);

    let dup_lock = tmp.path().join("dup.lock");
    std::fs::write(
        &dup_lock,
        format!(
            "version = 1\n\n[[git]]\nurl = \"https://example.com/a/b\"\nref = {{ tag = \"v1\" }}\nrev = \"{sha}\"\n\n[[git]]\nurl = \"https://example.com/a/b\"\nref = {{ tag = \"v1\" }}\nrev = \"{sha}\"\n"
        ),
    )
    .unwrap();
    let dup_err = LockFile::load(&dup_lock)
        .expect_err("duplicate (url, ref) in Notist.lock must be rejected");
    assert!(dup_err.contains("duplicate"), "got: {dup_err}");

    let non_canon_lock = tmp.path().join("non_canon.lock");
    std::fs::write(
        &non_canon_lock,
        format!(
            "version = 1\n\n[[git]]\nurl = \"https://example.com/a/b.git\"\nref = {{ tag = \"v1\" }}\nrev = \"{sha}\"\n"
        ),
    )
    .unwrap();
    let nc_err = LockFile::load(&non_canon_lock)
        .expect_err("non-canonical .git URL in Notist.lock must be rejected");
    assert!(nc_err.contains("non-canonical"), "got: {nc_err}");

    let bad_default = tmp.path().join("bad_default.lock");
    std::fs::write(
        &bad_default,
        format!(
            "version = 1\n\n[[git]]\nurl = \"https://example.com/a/b\"\nref = {{ default = false }}\nrev = \"{sha}\"\n"
        ),
    )
    .unwrap();
    let def_err = LockFile::load(&bad_default).expect_err("default = false in Notist.lock must be rejected");
    assert!(def_err.contains("default"), "got: {def_err}");
}

#[test]
fn o4_git_validation_rejects_option_like_args_and_strips_userinfo_credentials() {
    assert!(notist::validate_git_url("--upload-pack=evil").is_err());
    assert!(notist::validate_git_url("ext::sh -c id").is_err());
    assert!(notist::validate_git_ref_name("-v1", "tag").is_err());
    assert!(notist::validate_git_ref_name("--all", "branch").is_err());

    let normalized = notist::normalize_git_url("https://user:supersecret@github.com/Org/Repo.git");
    assert!(
        !normalized.contains("supersecret") && !normalized.contains("user@"),
        "userinfo credentials must be stripped from normalized URL: {normalized}"
    );
    assert_eq!(normalized, "https://github.com/Org/Repo");
}
