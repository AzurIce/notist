use notist::MemoryResources;
use notist_ssg::{Builder, DiagnosticCode, Error, SiteConfig, Vault};
use std::path::Path;

fn vault(files: &[(&str, &str)]) -> Vault<MemoryResources> {
    let mut resources = MemoryResources::new("/site");
    resources.insert("templates/page.tera", "{{page.html | safe}}");
    for (path, content) in files {
        resources.insert(*path, *content);
    }
    Vault::new(resources)
}

fn html(site: &notist_ssg::BuildOutput, path: &str) -> String {
    String::from_utf8(site.files[Path::new(path)].clone()).unwrap()
}

#[test]
fn ssg_resolves_static_doc_and_special_char_paths_for_both_directory_url_modes() {
    let component_mod = r#"
struct AssetBundle {
    data: Path,
    doc: Path,
}

fn view(source: Path, doc_link: Path, special: Path, bundle: AssetBundle) -> Block;
"#;
    let component_js = "export default class AssemblyView extends HTMLElement {}\n";
    let doc = r#"
#import "../../modules/assembly/lib.not" as assembly

# Render Inventory

#assembly.view(
    p"./item-assembly.json.gz",
    p"./guide.md",
    p"./数据 #1?v=2 100%.json",
    assembly.AssetBundle {
        data: p"./item-assembly.json.gz",
        doc: p"./guide.md",
    },
)
"#;
    let files = [
        ("modules/assembly/lib.not", component_mod),
        ("modules/assembly/view.js", component_js),
        ("content/docs/render-inventory.md", doc),
        ("content/docs/guide.md", "# Guide"),
        ("content/docs/item-assembly.json.gz", "gz-bytes"),
        ("content/docs/数据 #1?v=2 100%.json", "{}"),
    ];

    // 1. directory_urls = true -> `docs/render-inventory/index.html`
    let dir_config = SiteConfig {
        directory_urls: true,
        ..SiteConfig::default()
    };
    let dir_site = Builder::default()
        .build(&mut vault(&files), &dir_config)
        .expect("directory_urls=true build succeeds");

    let dir_html = html(&dir_site, "docs/render-inventory/index.html");
    assert!(
        dir_html.contains(r#"notist-source="../item-assembly.json.gz""#),
        "{dir_html}"
    );
    assert!(
        dir_html.contains(r#"notist-doc-link="../guide/""#),
        "{dir_html}"
    );
    assert!(
        dir_html.contains(r#"notist-special="../%E6%95%B0%E6%8D%AE%20%231%3Fv=2%20100%25.json""#),
        "{dir_html}"
    );
    assert!(
        dir_html.contains(r#"&quot;data&quot;:&quot;../item-assembly.json.gz&quot;"#),
        "{dir_html}"
    );
    assert!(
        dir_html.contains(r#"&quot;doc&quot;:&quot;../guide/&quot;"#),
        "{dir_html}"
    );
    assert!(dir_site.files.contains_key(Path::new("docs/item-assembly.json.gz")));
    assert!(dir_site.files.contains_key(Path::new("docs/数据 #1?v=2 100%.json")));

    // 2. directory_urls = false -> `docs/render-inventory.html`
    let flat_config = SiteConfig {
        directory_urls: false,
        ..SiteConfig::default()
    };
    let flat_site = Builder::default()
        .build(&mut vault(&files), &flat_config)
        .expect("directory_urls=false build succeeds");

    let flat_html = html(&flat_site, "docs/render-inventory.html");
    assert!(
        flat_html.contains(r#"notist-source="item-assembly.json.gz""#),
        "{flat_html}"
    );
    assert!(
        flat_html.contains(r#"notist-doc-link="guide.html""#),
        "{flat_html}"
    );
    assert!(
        flat_html.contains(r#"notist-special="%E6%95%B0%E6%8D%AE%20%231%3Fv=2%20100%25.json""#),
        "{flat_html}"
    );
}

#[test]
fn ssg_allows_private_read_json_but_rejects_exposing_private_or_missing_path_to_components() {
    let component_mod = r#"
fn view(source: Path) -> Block;

fn read_private(source: Path) -> Block {
    let data = read_json(source);
    para(text(data.get("title").as_string("")))
}
"#;

    // 1. Reading workspace-private file outside `content/` via `read_json(Path)` succeeds
    //    and never publishes `private/secret.json`.
    let read_only = Builder::default()
        .build(
            &mut vault(&[
                ("modules/lib.not", component_mod),
                ("private/secret.json", r#"{"title": "Private OK"}"#),
                (
                    "content/docs/page.md",
                    "#import \"../../modules/lib.not\" as lib\n#lib.read_private(p\"../../private/secret.json\")\n",
                ),
            ]),
            &SiteConfig::default(),
        )
        .expect("read_json on workspace private file succeeds");
    assert!(html(&read_only, "docs/page.html").contains("Private OK"));
    assert!(!read_only.files.keys().any(|p| p.ends_with("secret.json")));

    // 2. Passing workspace-private file outside `content/` to a Web Component fails with OutsideVault.
    let err = Builder::default()
        .build(
            &mut vault(&[
                ("modules/lib.not", component_mod),
                ("private/secret.json", r#"{"title": "Secret"}"#),
                (
                    "content/docs/page.md",
                    "#import \"../../modules/lib.not\" as lib\n#lib.view(p\"../../private/secret.json\")\n",
                ),
            ]),
            &SiteConfig::default(),
        )
        .expect_err("private path in Web Component must be rejected");
    let Error::Diagnostics(diags) = err else {
        panic!("expected Diagnostics, got {err:?}");
    };
    assert!(
        diags
            .iter()
            .any(|d| d.diagnostic.code == Some(DiagnosticCode::OutsideVault)),
        "expected OutsideVault diagnostic, got {diags:?}"
    );

    // 3. Missing static file inside `content/` passed to a Web Component fails with diagnostic.
    let missing_err = Builder::default()
        .build(
            &mut vault(&[
                ("modules/lib.not", component_mod),
                (
                    "content/docs/page.md",
                    "#import \"../../modules/lib.not\" as lib\n#lib.view(p\"./missing.json\")\n",
                ),
            ]),
            &SiteConfig::default(),
        )
        .expect_err("missing path in Web Component must be rejected");
    let Error::Diagnostics(missing_diags) = missing_err else {
        panic!("expected Diagnostics, got {missing_err:?}");
    };
    assert!(
        missing_diags
            .iter()
            .any(|d| d.diagnostic.message.contains("missing") || d.diagnostic.message.contains("unpublished")),
        "unexpected diagnostics: {missing_diags:?}"
    );
}

#[test]
fn ssg_package_component_mounting_works_with_path_props_structs_and_document_attrs() {
    let media_toml = "[package]\nname = \"media\"\n";
    let media_lib = r#"
struct MediaSpec {
    src: Path,
    fallback: Path = p"/content/docs/default.json",
}

fn viewer(source: Path, spec: MediaSpec, meta: Data) -> Block;
"#;
    let media_js = "export default class MediaViewer extends HTMLElement {}\n";
    let root_toml = r#"[package]
name = "site"

[dependencies]
media = { path = "vendor/media" }
"#;
    let doc = r#"@!ssg.Page { title: "Package Media" }
@!{ cover: p"./cover.png" }
#import "notist/ssg" as ssg
#import "media" as media

#media.viewer(
    p"./model.glb",
    media.MediaSpec { src: p"./preview.png" },
    Data { asset: p"./data.json", label: "ok" },
)
"#;

    let files = [
        ("Notist.toml", root_toml),
        ("vendor/media/Notist.toml", media_toml),
        ("vendor/media/lib.not", media_lib),
        ("vendor/media/components/viewer.js", media_js),
        ("content/docs/page.md", doc),
        ("content/docs/model.glb", "glb-bytes"),
        ("content/docs/preview.png", "png-bytes"),
        ("content/docs/default.json", "{}"),
        ("content/docs/data.json", "{}"),
        ("content/docs/cover.png", "cover-bytes"),
    ];

    let config = SiteConfig {
        directory_urls: true,
        ..SiteConfig::default()
    };
    let site = Builder::default()
        .build(&mut vault(&files), &config)
        .expect("package + Path SSG build succeeds");

    let pkg_id = notist::PackageId::path("vendor/media");
    let slug = notist::package_slug(&pkg_id, "media");
    let expected_tag = format!("notist-{slug}-viewer");
    let expected_js = format!("_notist/pkgs/{slug}/components/viewer.js");

    assert!(
        site.files.contains_key(Path::new(&expected_js)),
        "missing mounted component JS `{expected_js}`; files: {:?}",
        site.files.keys().collect::<Vec<_>>()
    );
    let comp_reg = html(&site, "_notist/components.js");
    assert!(comp_reg.contains(&expected_tag), "components.js: {comp_reg}");
    assert!(comp_reg.contains(&format!("pkgs/{slug}/components/viewer.js")), "components.js: {comp_reg}");

    let page_html = html(&site, "docs/page/index.html");
    assert!(page_html.contains(&format!("<{expected_tag} ")), "html: {page_html}");
    assert!(page_html.contains(r#"notist-source="../model.glb""#), "html: {page_html}");
    assert!(page_html.contains(r#"&quot;src&quot;:&quot;../preview.png&quot;"#), "html: {page_html}");
    assert!(page_html.contains(r#"&quot;fallback&quot;:&quot;../default.json&quot;"#), "html: {page_html}");
    assert!(page_html.contains(r#"&quot;asset&quot;:&quot;../data.json&quot;"#), "html: {page_html}");
    // Document `@!` attrs stay isolated from HTML DOM output.
    assert!(!page_html.contains("cover.png"), "doc attr must not leak to HTML: {page_html}");

    for published in [
        "docs/model.glb",
        "docs/preview.png",
        "docs/default.json",
        "docs/data.json",
    ] {
        assert!(
            site.files.contains_key(Path::new(published)),
            "expected published asset `{published}`"
        );
    }
    let page = site
        .pages
        .iter()
        .find(|p| p.route.path == Path::new("docs/page.md"))
        .expect("page present");
    assert_eq!(page.title, "Package Media");
    assert_eq!(
        page.attrs.get("cover"),
        Some(&serde_json::Value::String("content/docs/cover.png".into()))
    );
}
