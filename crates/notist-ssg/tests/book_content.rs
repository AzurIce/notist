use notist::{
    MemoryResources, Resources,
    resources::{ResourceError, ResourceKind},
};
mod support;
use notist_ssg::{BuildOutput, DiagnosticCode, Error, SiteConfig, Vault};
use std::path::{Path, PathBuf};
use support::book::{book_config, build, overlay, serve};

fn resources(files: &[(&str, &str)]) -> MemoryResources {
    let mut resources = MemoryResources::new("/vault");
    for (path, source) in files {
        let source = if path.ends_with("templates/page.tera") {
            format!(
                "{{% set book = site.data.book.pages[page.route.path] %}}{{% set navigation = site.data.book.navigation %}}{{% set breadcrumbs = book.breadcrumbs %}}{{% set previous = book.previous %}}{{% set next = book.next %}}{source}"
            )
        } else {
            source.to_string()
        };
        resources.insert(path, source.as_bytes().to_vec());
    }
    resources
}
fn render(files: &[(&str, &str)]) -> BuildOutput {
    build(
        &mut Vault::new(resources(files)),
        &book_config("target/book"),
    )
    .unwrap()
}
fn html(site: &BuildOutput, path: &str) -> String {
    String::from_utf8(site.files[Path::new(path)].clone()).unwrap()
}

#[test]
fn text_inputs_become_body_content_without_becoming_published_assets_or_components() {
    let mut vault = Vault::new(resources(&[
        (
            "README.md",
            "#import \"./views/lib.not\" as view\n\n# Home\n\n#view.show(\"./private/input.txt\")",
        ),
        (
            "two.md",
            "#import \"./views/lib.not\" as view\n\n# Two\n\n#view.show(\"./private/input.txt\")",
        ),
        (
            "views/lib.not",
            "fn show(source: String) -> Block { para(text(read_text(source))) }",
        ),
        ("private/input.txt", "正文 <script> & private"),
    ]));
    let site = build(&mut vault, &book_config("target/book")).unwrap();
    assert!(html(&site, "index.html").contains("正文 &lt;script&gt; &amp; private"));
    assert!(html(&site, "two/index.html").contains("正文 &lt;script&gt; &amp; private"));
    assert!(!site.files.contains_key(Path::new("private/input.txt")));
    assert!(
        !site
            .files
            .keys()
            .any(|path| path.ends_with("components.js") || path.starts_with("_notist/modules"))
    );
}

#[test]
fn structured_inputs_are_shared_static_and_never_published() {
    let page = "#import \"./views/lib.not\" as view\n#view.show(\"./private/items.json\")";
    let module = "fn show(source: String) -> Block { let root = read_json(source); para(text(root.get(\"name\").as_string(\"\"))) }";
    let mut vault = Vault::new(resources(&[
        ("README.md", page),
        ("two.md", page),
        ("views/lib.not", module),
        (
            "private/items.json",
            r#"{"name":"静态正文 <&>","private":"SECRET"}"#,
        ),
    ]));
    let site = build(&mut vault, &book_config("target/book")).unwrap();
    for path in ["index.html", "two/index.html"] {
        let output = html(&site, path);
        assert!(output.contains("静态正文 &lt;&amp;&gt;"));
        assert!(!output.contains("SECRET"));
    }
    assert!(!site.files.keys().any(|p| p.ends_with("items.json")));
}

// Inspect opening tags without depending on attribute order or complete HTML snapshots.
fn tag_with<'a>(output: &'a str, name: &str, attribute: &str) -> Option<&'a str> {
    output.split('<').find_map(|part| {
        let tag = part.split('>').next()?;
        (tag.starts_with(&format!("{name} ")) && tag.contains(attribute)).then_some(tag)
    })
}

#[test]
fn default_theme_renders_semantic_shell_for_both_frontends() {
    for (source, content) in [
        (
            "README.md",
            "# Native title\n\n## Topic\n\nNative body\n\n```rust\nlet value = 1;\n```",
        ),
        (
            "README.md",
            "# Markdown title\n\n## Topic\n\nMarkdown body\n\n```rust\nlet value = 1;\n```",
        ),
    ] {
        let site = render(&[(source, content), ("next.md", "# Next")]);
        let output = html(&site, "index.html");
        assert!(tag_with(&output, "header", "class=\"book-header\"").is_some());
        assert!(tag_with(&output, "main", "id=\"page-content\"").is_some());
        let navigation = tag_with(&output, "nav", "id=\"book-nav\"").unwrap();
        assert!(navigation.contains("aria-label=\"Contents\""));
        assert!(tag_with(&output, "aside", "class=\"page-outline\"").is_some());
        assert!(tag_with(&output, "nav", "id=\"page-outline\"").is_some());
        assert!(tag_with(&output, "nav", "class=\"breadcrumbs\"").is_some());
        assert!(tag_with(&output, "footer", "class=\"book-footer\"").is_some());
        let toggle = tag_with(&output, "button", "id=\"nav-toggle\"").unwrap();
        assert!(toggle.contains("aria-controls=\"book-nav\""));
        assert!(toggle.contains("aria-expanded=\"false\""));
        assert!(tag_with(&output, "button", "id=\"nav-close\"").is_some());
        let resize = tag_with(&output, "div", "id=\"nav-resize\"").unwrap();
        assert!(resize.contains("role=\"separator\""));
        assert!(resize.contains("tabindex=\"0\""));
        assert!(resize.contains("aria-orientation=\"vertical\""));
        assert!(resize.contains("aria-controls=\"book-nav\""));
        let theme_toggle = tag_with(&output, "button", "id=\"theme-toggle\"").unwrap();
        assert!(theme_toggle.contains("aria-label=\""));
        assert!(output.contains(">Contents</button>"));
        assert!(output.contains(">Close</button>"));
        assert!(output.contains("class=\"theme-label\">Theme</span>"));
        assert!(!output.contains("<svg"));
        assert!(!output.contains("book-mark"));
        assert!(!output.contains(['←', '→', '↑']));
        let backdrop = output
            .split('<')
            .find(|tag| tag.contains("id=\"nav-backdrop\""))
            .unwrap();
        assert!(backdrop.split('>').next().unwrap().contains("hidden"));
        let progress = output
            .split('<')
            .find(|tag| tag.contains("id=\"reading-progress\""))
            .unwrap();
        assert!(
            progress
                .split('>')
                .next()
                .unwrap()
                .contains("aria-hidden=\"true\"")
        );
        assert!(
            tag_with(&output, "a", "rel=\"next\"")
                .unwrap()
                .contains("href=\"next/\"")
        );
        assert!(output.contains("href=\"#topic\""));
        let article = output
            .split("<article")
            .nth(1)
            .unwrap()
            .split("</article>")
            .next()
            .unwrap();
        assert_eq!(article.matches("<h1").count(), 1, "{article}");
        assert!(article.contains("body</p>"));
        assert!(article.contains("<pre>"));
        // Copy controls are a browser enhancement, not part of page.html.
        assert!(!article.contains("<button"));
    }
}

#[test]
fn default_theme_escapes_titles_and_encodes_explicit_outline_ids() {
    let site = render(&[
        (
            "README.md",
            "# \\<Home\\> & title\n\n[Native](%E4%B8%AD%E6%96%87%20%E6%96%87%E6%A1%A3.md)",
        ),
        (
            "中文 文档.md",
            "@{ id: \"中文 &?#/\" }\n# Native & title\n\nNative body",
        ),
    ]);
    let home = html(&site, "index.html");
    assert!(home.contains("&lt;Home&gt; &amp; title"));
    assert!(!home.contains("<Home>"));
    assert!(home.contains("href=\"%E4%B8%AD%E6%96%87%20%E6%96%87%E6%A1%A3/\""));
    let native = html(&site, "中文 文档/index.html");
    assert_eq!(
        site.pages
            .iter()
            .find(|page| page.title == "Native & title")
            .unwrap()
            .headings[0]
            .id,
        "中文 &?#/"
    );
    assert!(native.contains("id=\"中文 &amp;?#/\""));
    let outline = native
        .split("id=\"page-outline\"")
        .nth(1)
        .unwrap()
        .split("</nav>")
        .next()
        .unwrap();
    assert!(
        outline.contains("href=\"#%E4%B8%AD%E6%96%87%20&amp;%3F%23%2F\""),
        "{outline}"
    );
    assert!(outline.contains("Native &amp; title"));
    assert!(!native.contains("Native & title"));
    assert!(
        tag_with(&native, "a", "rel=\"prev\"")
            .unwrap()
            .contains("href=\"../\"")
    );
}

#[test]
fn rust_fence_attributes_do_not_disable_highlighting_in_either_frontend() {
    for source in ["README.md", "README.md"] {
        for info in [
            "rust,ignore",
            "rust,no_run",
            "rust,ignore,no_run",
            "rust ignore",
            "rust, ignore",
        ] {
            let site = render(&[(
                source,
                &format!("```{info}\nfn main() {{ let value = 1 < 2; }}\n```"),
            )]);
            let output = html(&site, "index.html");
            assert!(
                output.contains("<code class=\"language-rust\"><span class=\"z-source z-rust\">"),
                "{source} / {info}: {output}"
            );
            assert!(!output.contains("language-rust,"));
        }
    }
}

#[test]
fn code_highlighting_is_static_shared_by_frontends_and_theme_overridable() {
    for source in ["README.md", "README.md"] {
        let site = render(&[
            (
                source,
                "```toml\n[book]\ntitle = \"Example\"\n```\n\n```typescript\nconst n: number = 1;\n```\n\n```notc\nfn name() -> String { \"example\" }\n```\n\n```unknown\n<script>&\n```",
            ),
            ("guide/start.md", "```rust\nfn main() {}\n```"),
        ]);
        let output = html(&site, "index.html");
        assert!(output.contains("class=\"language-toml\"><span class="));
        assert!(output.contains("class=\"language-typescript\"><span class="));
        assert!(output.contains("class=\"z-source z-notc\""));
        assert!(output.contains("<code class=\"language-unknown\">&lt;script&gt;&amp;\n</code>"));
        assert!(output.contains("href=\"_notist/highlight.css\""));
        let nested = html(&site, "guide/start/index.html");
        assert!(nested.contains("href=\"../../_notist/highlight.css\""));
        assert!(nested.contains("class=\"z-source z-rust\""));
        assert_eq!(
            html(&site, "_notist/highlight.css"),
            notist_html::highlight::CSS
        );
    }
    let mut vault = Vault::new(resources(&[
        ("README.md", "```rust\nfn main() {}\n```"),
        ("theme/static/highlight.css", "pre code { color: purple; }"),
    ]));
    let mut config = book_config("public");
    overlay(&mut config, "theme");
    let site = build(&mut vault, &config).unwrap();
    assert_eq!(html(&site, "highlight.css"), "pre code { color: purple; }");
}

#[test]
fn default_theme_omits_outline_and_adjacency_for_headingless_single_pages() {
    for source in ["README.md", "README.md"] {
        let site = render(&[(source, "Only body text.")]);
        assert!(site.pages[0].headings.is_empty());
        let output = html(&site, "index.html");
        assert!(output.contains("<p>Only body text.</p>"));
        assert!(tag_with(&output, "aside", "class=\"page-outline\"").is_none());
        assert!(tag_with(&output, "nav", "id=\"page-outline\"").is_none());
        assert!(tag_with(&output, "nav", "class=\"adjacent\"").is_none());
        assert!(tag_with(&output, "a", "rel=\"prev\"").is_none());
        assert!(tag_with(&output, "a", "rel=\"next\"").is_none());
        assert!(
            !output.contains("<h1"),
            "the fallback title must not become a body heading"
        );
        assert!(!output.contains("src=\"./components.js\""));
    }
}

#[test]
fn mixed_frontends_share_directory_routes_anchors_and_assets() {
    let site = render(&[
        (
            "README.md",
            "# Home\n\n[Guide](guide/README.md?mode=1#topic)",
        ),
        (
            "guide/README.md",
            "# Guide\n\n## Topic\n\n[Home](../README.md) ![Picture](../media/a%20b.svg)",
        ),
        ("media/a b.svg", "<svg/>"),
    ]);
    assert_eq!(site.pages.len(), 2);
    assert!(html(&site, "index.html").contains("href=\"guide/?mode=1#topic\""));
    let guide = html(&site, "guide/index.html");
    assert!(guide.contains("href=\"../\""));
    assert!(guide.contains("<img src=\"../media/a%20b.svg\" alt=\"Picture\" loading=\"lazy\" decoding=\"async\">"));
    assert!(guide.contains("id=\"topic\""));
    assert!(guide.contains("href=\"#topic\""));
    assert_eq!(site.files[Path::new("media/a b.svg")], b"<svg/>");
}

#[test]
fn docs_vault_excludes_repository_content_but_loads_external_modules() {
    let mut files = MemoryResources::new("/repo/docs");
    for (path, source) in [
        ("/repo/README.md", "# Repository"),
        (
            "README.md",
            "#import \"../modules/widgets/lib.not\" as widgets\n# Documentation\n\n#widgets.badge(\"Ready\")",
        ),
        ("guide.md", "# Guide"),
        ("/repo/modules/widgets/Notist.toml", ""),
        (
            "/repo/modules/widgets/lib.not",
            "fn badge(label: String) -> Inline;",
        ),
        (
            "/repo/modules/widgets/badge.js",
            "export default class extends HTMLElement {}",
        ),
        ("/repo/modules/widgets/README.md", "# Widgets"),
    ] {
        files.insert(path, source.as_bytes().to_vec());
    }
    let mut vault = Vault::new(files.clone());
    let site = build(&mut vault, &book_config("target/book")).unwrap();
    assert_eq!(site.pages.len(), 2);
    assert_eq!(site.pages[0].route.url, "/");
    assert_eq!(site.pages[0].title, "Documentation");
    assert!(html(&site, "index.html").contains("notist-label=\"Ready\""));
    assert!(!html(&site, "index.html").contains("data-props="));
    assert!(site.files.keys().any(|p| p.ends_with("badge.js")));

    files.insert(
        "README.md",
        b"# Documentation\n\n[Widgets](../modules/widgets/README.md)".to_vec(),
    );
    let site = build(&mut Vault::new(files), &book_config("target/book")).unwrap();
    assert_eq!(site.warnings.len(), 1);
    assert!(
        site.warnings[0]
            .diagnostic
            .message
            .contains("outside the content directory")
    );
}

#[test]
fn titles_do_not_change_routes_and_unlinked_directory_chapters_do_not_create_pages() {
    let site = render(&[
        ("notes/10.md", "# Ten"),
        ("notes/2.md", "# Two"),
        ("中文 文档.md", "# Title"),
    ]);
    assert!(!site.files.contains_key(Path::new("notes/index.html")));
    assert_eq!(site.pages[0].title, "Two");
    assert_eq!(
        site.pages
            .iter()
            .find(|page| page.title == "Title")
            .unwrap()
            .route
            .url,
        "/%E4%B8%AD%E6%96%87%20%E6%96%87%E6%A1%A3/"
    );
    let page = html(&site, "notes/2/index.html");
    let navigation = page
        .split("id=\"book-nav\"")
        .nth(1)
        .unwrap()
        .split("</nav>")
        .next()
        .unwrap();
    assert!(navigation.contains(">notes</"), "{navigation}");
    assert!(
        !navigation.contains("href=\"../\""),
        "a directory chapter without content must not link to a synthetic page"
    );
    assert!(page.contains("rel=\"next\" href=\"../10/\""));
}

#[test]
fn a_default_book_without_a_home_page_uses_the_book_title_for_its_container() {
    let mut config = book_config("public");
    config.title = "Handbook".into();
    overlay(&mut config, "theme");
    let site = build(&mut Vault::new(resources(&[
        ("a.md", "# 5. A"),
        ("b.md", "# B"),
        ("theme/templates/page.tera", "{% for node in navigation %}[{{node.kind}}:{{node.title}}{% for child in node.children %}[{{child.kind}}:{{child.title}}]{% endfor %}]{% endfor %}"),
    ])), &config).unwrap();
    assert_eq!(
        html(&site, "a/index.html"),
        "[chapter:Handbook[chapter:5. A][chapter:B]]"
    );
    assert!(!site.files.contains_key(Path::new("index.html")));
}

#[test]
fn colliding_readmes_and_file_directory_routes_fail() {
    for sources in [["README.md", "README.markdown"], ["foo.md", "foo/README.md"]] {
        let files: Vec<_> = sources.iter().map(|path| (*path, "# Page")).collect();
        let error = build(&mut Vault::new(resources(&files)), &book_config("public")).unwrap_err();
        assert!(error.to_string().contains("route collision"));
    }
}

#[test]
fn explicit_section_ids_and_duplicate_slugs_use_one_outline() {
    let site = render(&[(
        "README.md",
        "@{ id: \"hello\" }\n# Custom\n\n## Hello\n\n## Hello\n\n[Link](#hello-3)",
    )]);
    let page = &site.pages[0];
    assert_eq!(
        page.headings
            .iter()
            .map(|heading| heading.id.as_str())
            .collect::<Vec<_>>(),
        ["hello", "hello-2", "hello-3"]
    );
    let output = html(&site, "index.html");
    assert_eq!(output.matches("id=\"hello\"").count(), 1);
    assert!(output.contains("<section id=\"hello\""));
    assert!(output.contains("href=\"#hello-3\""));
}

#[test]
fn invalid_references_return_source_diagnostics_and_no_site() {
    for (target, message) in [
        ("_notist/missing.png", "reserved"),
        ("missing%5cfile.png", "invalid local link path"),
    ] {
        let source = format!("# Home\n\n[Target]({target})");
        let mut files = resources(&[("README.md", &source), ("other.md", "# Other")]);
        files.insert("/secret.md", b"# Secret".to_vec());
        let error = build(&mut Vault::new(files), &book_config("target/book")).unwrap_err();
        let Error::Diagnostics(errors) = error else {
            panic!("expected source diagnostics: {error}");
        };
        assert!(
            errors
                .iter()
                .any(|error| error.diagnostic.message.contains(message)),
            "{errors:?}"
        );
        assert!(
            errors
                .iter()
                .all(|error| error.path == Path::new("/vault/README.md")
                    && usize::from(error.diagnostic.span.end()) <= source.len())
        );
    }
}

struct NoOutsideContentReads(MemoryResources);
impl Resources for NoOutsideContentReads {
    fn root(&self) -> &Path {
        self.0.root()
    }
    fn read(&self, path: &Path) -> Result<Vec<u8>, ResourceError> {
        assert!(
            self.resolve(path).starts_with(self.root()),
            "outside read: {path:?}"
        );
        self.0.read(path)
    }
    fn kind(&self, path: &Path) -> Result<Option<ResourceKind>, ResourceError> {
        assert!(
            self.resolve(path).starts_with(self.root()),
            "outside metadata: {path:?}"
        );
        self.0.kind(path)
    }
    fn entries(&self, path: &Path) -> Result<Vec<PathBuf>, ResourceError> {
        assert!(
            self.resolve(path).starts_with(self.root()),
            "outside discovery: {path:?}"
        );
        self.0.entries(path)
    }
}

#[test]
fn outside_hyperlinks_warn_once_and_keep_urls_without_accessing_the_target() {
    for target in [
        "../../outside/secret.md?view=full#anchor",
        "%2e%2e/%2e%2e/outside/secret.svg",
        "../../vault-other/secret.md",
    ] {
        for extension in ["md", "markdown"] {
            for recover in [false, true] {
                let source = format!("[Outside]({target})");
                let path = format!("guide/start.{extension}");
                let mut files = resources(&[("Notist.toml", ""), (&path, &source)]);
                files.insert("/outside/secret.md", vec![255]);
                files.insert("/outside/secret.svg", b"private asset".to_vec());
                files.insert("/vault-other/secret.md", vec![255]);
                let mut vault = Vault::new(NoOutsideContentReads(files));
                let config = book_config("public");
                let site = if recover {
                    serve(&mut vault, &config)
                } else {
                    build(&mut vault, &config)
                }
                .unwrap();
                assert!(site.diagnostics.is_empty());
                assert_eq!(site.warnings.len(), 1, "{target}: {:?}", site.warnings);
                let warning = &site.warnings[0];
                assert_eq!(warning.path, Path::new("/vault").join(&path));
                assert_eq!(warning.diagnostic.code, Some(DiagnosticCode::OutsideVault));
                assert!(warning.diagnostic.message.contains("outside the content directory"));
                let output = html(&site, "guide/start/index.html");
                assert!(
                    output.contains(&format!("href=\"{target}\"")),
                    "{target}: {output}"
                );
                assert_eq!(site.pages.len(), 1);
                assert!(
                    !site
                        .files
                        .keys()
                        .any(|path| path.starts_with("outside") || path.starts_with("vault-other"))
                );
            }
        }
    }
}

#[test]
fn broken_hyperlinks_warn_and_preserve_normalized_urls_in_build_and_serve() {
    for (target, expected, message) in [
        (
            "../missing.md?mode=full#section",
            "../../missing/?mode=full#section",
            "not published",
        ),
        ("../missing/README.md", "../../missing/", "not published"),
        ("missing%20page.md", "../missing%20page/", "not published"),
        ("missing.png", "../missing.png", "missing local reference"),
        ("other.md#absent", "../other/#absent", "missing anchor"),
        ("#absent", "#absent", "missing anchor"),
    ] {
        for recover in [false, true] {
            let source = format!("# Start\n\n[Target]({target})");
            let mut vault = Vault::new(resources(&[
                ("guide/start.md", &source),
                ("guide/other.md", "# Other"),
            ]));
            let config = book_config("public");
            let site = if recover {
                serve(&mut vault, &config)
            } else {
                build(&mut vault, &config)
            }
            .unwrap();
            assert!(site.diagnostics.is_empty());
            assert_eq!(site.warnings.len(), 1, "{target}: {:?}", site.warnings);
            let warning = &site.warnings[0];
            assert_eq!(warning.path, Path::new("/vault/guide/start.md"));
            assert_eq!(warning.source, source);
            assert!(warning.diagnostic.message.contains(message), "{warning:?}");
            let span = warning.diagnostic.span;
            assert!(source[usize::from(span.start())..usize::from(span.end())].contains(target));
            let output = html(&site, "guide/start/index.html");
            assert!(
                output.contains(&format!("href=\"{expected}\"")),
                "{target}: {output}"
            );
            assert_eq!(site.pages.len(), 2);
            assert!(!site.files.contains_key(Path::new("guide/missing.png")));
            assert!(!site.files.contains_key(Path::new("missing/index.html")));
        }
    }
}

#[test]
fn images_render_with_published_urls_in_build_and_serve_for_both_frontends() {
    for extension in ["md", "markdown"] {
        for recover in [false, true] {
            let root = format!("README.{extension}");
            let nested = format!("guide/start.{extension}");
            let source = r#"![A & "B"](assets/a%20b.SVG?raw=1&v=2#icon)

![](https://example.com/image.PNG?size=2&v=3#detail)

[Document](file.pdf)

[Endpoint](https://example.com/image?format=png)"#;
            let mut vault = Vault::new(resources(&[
                (&root, source),
                (
                    &nested,
                    &source
                        .replace("assets/", "../assets/")
                        .replace("file.pdf", "../file.pdf"),
                ),
                ("assets/a b.SVG", "<svg/>"),
                ("file.pdf", "document"),
            ]));
            let config = book_config("public");
            let site = if recover {
                serve(&mut vault, &config)
            } else {
                build(&mut vault, &config)
            }
            .unwrap();
            assert!(site.diagnostics.is_empty(), "{:?}", site.diagnostics);
            assert!(site.warnings.is_empty(), "{:?}", site.warnings);
            for (page, prefix) in [("index.html", ""), ("guide/start/index.html", "../../")] {
                let output = html(&site, page);
                assert!(output.contains(&format!(
                    "<img src=\"{prefix}assets/a%20b.SVG?raw=1&amp;v=2#icon\" alt=\"A &amp; &quot;B&quot;\" loading=\"lazy\" decoding=\"async\">"
                )), "{extension} {page}: {output}");
                assert!(output.contains(
                    "<img src=\"https://example.com/image.PNG?size=2&amp;v=3#detail\" alt=\"\" loading=\"lazy\" decoding=\"async\">"
                ));
                assert!(output.contains(&format!("<a href=\"{prefix}file.pdf\">Document</a>")));
                assert!(
                    output
                        .contains("<a href=\"https://example.com/image?format=png\">Endpoint</a>")
                );
            }
            assert_eq!(site.files[Path::new("assets/a b.SVG")], b"<svg/>");
            assert_eq!(site.files[Path::new("file.pdf")], b"document");
        }
    }
}

#[test]
fn image_embeds_filter_unsafe_javascript_urls() {
    for extension in ["md", "markdown"] {
        for recover in [false, true] {
            let path = format!("README.{extension}");
            let mut vault = Vault::new(resources(&[(&path, "![Picture](javascript:bad.png)")]));
            let config = book_config("public");
            let site = if recover {
                serve(&mut vault, &config)
            } else {
                build(&mut vault, &config)
            }
            .unwrap();
            let output = html(&site, "index.html");
            assert!(!output.contains("javascript:"), "{output}");
            assert!(!output.contains("<img"), "{output}");
        }
    }
}

#[test]
fn missing_or_outside_embedded_content_still_fails_build_and_serve() {
    for target in ["missing.png", "missing.md", "../outside/private.png"] {
        for recover in [false, true] {
            let source = format!("# Home\n\n![Picture]({target})");
            let mut vault = Vault::new(resources(&[("README.md", &source)]));
            let config = book_config("public");
            let result = if recover {
                serve(&mut vault, &config)
            } else {
                build(&mut vault, &config)
            };
            assert!(
                matches!(result, Err(Error::Diagnostics(_))),
                "{target}: {result:?}"
            );
        }
    }
}

#[test]
fn excluded_documents_remain_inside_vault_but_are_unpublished() {
    let config = SiteConfig {
        exclude: vec!["draft/**".into()],
        ..book_config("target/book")
    };
    let mut vault = Vault::new(resources(&[
        ("README.md", "# Home\n\n[Draft](draft/secret.md)"),
        ("draft/secret.md", "# Secret"),
    ]));
    let site = build(&mut vault, &config).unwrap();
    assert_eq!(site.pages.len(), 1);
    assert!(
        !site
            .files
            .contains_key(Path::new("draft/secret/index.html"))
    );
    assert!(
        site.warnings
            .iter()
            .any(|warning| warning.diagnostic.message.contains("not published"))
    );
    assert!(html(&site, "index.html").contains("href=\"draft/secret/\""));
}

#[test]
fn exclude_globs_match_vault_relative_paths_at_explicit_depths() {
    let files = [
        ("README.md", "# Home"),
        ("AGENTS.md", "# Root instructions"),
        ("guide/README.md", "# Guide"),
        ("guide/AGENTS.md", "# Guide instructions"),
        ("guide/deep/AGENTS.md", "# Nested instructions"),
        ("guide/notes.tmp.md", "# Temporary"),
    ];
    for (pattern, expected) in [
        (
            "**/AGENTS.md",
            vec!["README.md", "guide/README.md", "guide/notes.tmp.md"],
        ),
        (
            "AGENTS.md",
            vec![
                "README.md",
                "guide/README.md",
                "guide/AGENTS.md",
                "guide/deep/AGENTS.md",
                "guide/notes.tmp.md",
            ],
        ),
        ("guide/**", vec!["README.md", "AGENTS.md"]),
        (
            "**/*.tmp.md",
            vec![
                "README.md",
                "AGENTS.md",
                "guide/README.md",
                "guide/AGENTS.md",
                "guide/deep/AGENTS.md",
            ],
        ),
    ] {
        let mut config = book_config("public");
        config.exclude = vec![pattern.into()];
        let output = build(&mut Vault::new(resources(&files)), &config).unwrap();
        let actual: std::collections::BTreeSet<_> = output
            .pages
            .iter()
            .map(|page| {
                page.route
                    .source
                    .strip_prefix("/vault")
                    .unwrap()
                    .to_path_buf()
            })
            .collect();
        let expected = expected.into_iter().map(PathBuf::from).collect();
        assert_eq!(actual, expected, "exclude = {pattern:?}");
    }
    let mut config = book_config("public");
    config.exclude = vec!["[".into()];
    assert!(
        build(&mut Vault::new(resources(&files)), &config)
            .unwrap_err()
            .to_string()
            .contains("invalid site glob")
    );
}

#[test]
fn theme_overrides_use_tera_includes_and_escape_metadata() {
    let mut vault = Vault::new(resources(&[
        ("README.md", "# \\<Home\\> & title\n\nBody"),
        (
            "theme/templates/page.tera",
            "{% include 'title' %}|{{page.html | safe}}|book.css|status.css|{% for style in assets.styles %}{{style}}{% endfor %}",
        ),
        ("theme/templates/title.tera", "{{page.title}}"),
        ("theme/static/custom.css", "body { color: green; }"),
    ]));
    let config = SiteConfig {
        templates: "theme/templates".into(),
        static_dir: "theme/static".into(),
        styles: vec!["custom.css".into()],
        ..book_config("target/book")
    };
    let site = build(&mut vault, &config).unwrap();
    let output = html(&site, "index.html");
    assert!(output.starts_with("&lt;Home&gt; &amp; title|"), "{output}");
    assert!(output.contains("<p>Body</p>"));
    assert!(site.files.contains_key(Path::new("custom.css")));
    assert!(site.files.contains_key(Path::new("book.css")));
    assert!(site.files.contains_key(Path::new("status.css")));
    let site_css = output.find("book.css").unwrap();
    let status_css = output.find("status.css").unwrap();
    let custom_css = output.find("custom.css").unwrap();
    assert!(site_css < status_css && status_css < custom_css);
}

#[test]
fn document_annotations_reach_page_navigation_and_breadcrumb_templates() {
    let mut vault = Vault::new(resources(&[
        (
            "README.md",
            "@!{ model_id: \"<home> & root\" }\n@!{ enabled: false }\n@!{ rank: 7 }\n@!{ tags: (\"one\", \"two\") }\n# Home\n\n@{ heading_only: \"private\" }\n## Topic",
        ),
        ("child.md", "@!{ model_id: \"child\" }\n# Child"),
        (
            "SUMMARY.md",
            "- [Named home](README.md)\n  - [Child](child.md)\n- Future\n",
        ),
        (
            "theme/templates/page.tera",
            "{{page.attrs.model_id}}|{% for node in navigation %}{% if node.attrs.model_id %}{{node.title}}={{node.attrs.model_id}}/{{node.attrs.enabled}}/{{node.attrs.rank}}/{% if node.attrs.tags %}{% for tag in node.attrs.tags %}{{tag}},{% endfor %}{% endif %}{% for child in node.children %};{{child.attrs.model_id}}{% endfor %}{% endif %}{% endfor %}|{% for crumb in breadcrumbs %}{{crumb.attrs.model_id}};{% endfor %}",
        ),
    ]));
    let config = SiteConfig {
        templates: "theme/templates".into(),
        static_dir: "theme/static".into(),
        ..book_config("target/book")
    };
    let site = build(&mut vault, &config).unwrap();
    let output = html(&site, "index.html");
    assert!(
        output.starts_with(
            "&lt;home&gt; &amp; root|Named home=&lt;home&gt; &amp; root/false/7/one,two,;child"
        ),
        "{output}"
    );
    assert!(html(&site, "child/index.html").ends_with("|&lt;home&gt; &amp; root;child;"));
    assert!(!site.pages[0].attrs.contains_key("heading_only"));
    assert_eq!(site.pages[0].attrs["enabled"], serde_json::json!(false));
}

#[test]
fn template_errors_fail_build_instead_of_publishing_empty_values() {
    for template in ["{{page.missing}}", "{% if page.title %}oops"] {
        let mut vault = Vault::new(resources(&[
            ("README.md", "# Home"),
            ("theme/templates/page.tera", template),
        ]));
        let config = SiteConfig {
            templates: "theme/templates".into(),
            static_dir: "theme/static".into(),
            ..book_config("target/book")
        };
        assert!(matches!(build(&mut vault, &config), Err(Error::Message(_))));
    }
}

#[test]
fn additional_styles_and_scripts_preserve_declared_order_and_nested_urls() {
    let files = resources(&[
        ("README.md", "# Home"),
        ("guide/start.md", "# Start"),
        ("theme/static/extra.css", ":root { --accent: red; }"),
        ("styles/first.css", ":root { --accent: purple; }"),
        ("styles/last.css", ":root { --accent: blue; }"),
        ("scripts/first.js", "window.first = true;"),
        ("scripts/last.js", "window.last = window.first;"),
    ]);
    let mut config = book_config("public");
    overlay(&mut config, "theme");
    config.styles = vec![
        "extra.css".into(),
        "styles/first.css".into(),
        "styles/last.css".into(),
    ];
    config.scripts = vec!["scripts/first.js".into(), "scripts/last.js".into()];
    let output = build(&mut Vault::new(files), &config).unwrap();
    let nested = html(&output, "guide/start/index.html");
    for paths in [
        vec![
            "../../book.css",
            "../../status.css",
            "../../extra.css",
            "../../styles/first.css",
            "../../styles/last.css",
        ],
        vec![
            "../../book.js",
            "../../scripts/first.js",
            "../../scripts/last.js",
        ],
    ] {
        let positions: Vec<_> = paths
            .iter()
            .map(|path| nested.find(path).unwrap())
            .collect();
        assert!(
            positions.windows(2).all(|pair| pair[0] < pair[1]),
            "{nested}"
        );
    }
    assert_eq!(
        output.files[Path::new("scripts/last.js")],
        b"window.last = window.first;"
    );
    assert_eq!(
        output.files[Path::new("styles/last.css")],
        b":root { --accent: blue; }"
    );
    assert!(nested.contains("src=\"../../scripts/last.js\" defer"));
}

#[test]
fn additional_theme_assets_require_local_files_and_cannot_overlap_output() {
    for asset in [
        "missing.css",
        "styles",
        "../outside.css",
        "target/book/extra.css",
        "_notist/extra.css",
    ] {
        let files = resources(&[
            ("README.md", "# Home"),
            ("styles/extra.css", "body {}"),
            ("/outside.css", "body {}"),
            ("target/book/extra.css", "body {}"),
            ("_notist/extra.css", "body {}"),
        ]);
        for css in [true, false] {
            let mut config = book_config("target/book");
            if css {
                config.styles.push(asset.into());
            } else {
                config.scripts.push(asset.into());
            }
            assert!(
                build(&mut Vault::new(files.clone()), &config).is_err(),
                "{asset}"
            );
        }
    }
}

#[test]
fn math_replacement_publishes_shared_resources_per_used_page() {
    let config = book_config("target/book");
    let mut vault = Vault::new(resources(&[
        (
            "/math/lib.not",
            "fn formula<C: Type = Inline>(text: String) -> C where C == Inline || C == Block;\n",
        ),
        (
            "/math/formula/index.js",
            "export default class extends HTMLElement {}",
        ),
        ("/math/formula/helper.js", "export const value=1;"),
        ("README.md", "# Home\n\n$x$"),
        ("other.md", "# Other\n\n$y$"),
        ("guide/deep/README.md", "# Nested\n\n$z$"),
        ("plain.md", "# Plain"),
    ]));
    let site = notist_ssg::Builder::default()
        .with_replacements(vec![notist_ssg::ReplacementRule {
            from_module: None,
            from_name: "math".into(),
            to_module: Some("../math/lib.not".into()),
            to_name: "formula".into(),
        }])
        .build(&mut vault, &config)
        .unwrap();
    assert!(html(&site, "index.html").contains("<notist-math-formula "));
    assert!(
        site.files
            .contains_key(Path::new("_notist/components/math/formula/helper.js"))
    );
    assert!(site.files.contains_key(Path::new("_notist/components.js")));
    assert!(
        !site
            .files
            .keys()
            .any(|p| p.starts_with("_notist/pages"))
    );
    assert!(!html(&site, "plain/index.html").contains("_notist/components.js"));
    let nested = html(&site, "guide/deep/index.html");
    assert!(nested.contains("href=\"../../book.css\""));
    assert!(nested.contains("src=\"../../book.js\""));
    assert!(nested.contains("src=\"../../_notist/components.js\""));
}

#[test]
fn site_configuration_is_separate_from_context_configuration() {
    let config: SiteConfig = toml::from_str(
        "output='public'\ntitle='Book'\ninclude=['docs/**']\nexclude=['docs/drafts/**']\ntheme='theme'",
    )
    .unwrap();
    assert_eq!(config.title, "Book");
    assert_eq!(config.theme, Some(PathBuf::from("theme")));
    assert!(toml::from_str::<SiteConfig>("output='public'\nunknown=true").is_err());
}

#[test]
fn site_options_default_output_and_reject_invalid_explicit_values() {
    for source in ["", "title='Handbook'"] {
        let config: SiteConfig = toml::from_str(source).unwrap();
        assert_eq!(config.output, Path::new("public"));
    }
    let config: SiteConfig = toml::from_str("output='configured'").unwrap();
    assert_eq!(config.output, Path::new("configured"));
    let config = book_config("");
    let mut vault = Vault::new(resources(&[("README.md", "# Home")]));
    assert!(
        build(&mut vault, &config)
            .unwrap_err()
            .to_string()
            .contains("must not be empty")
    );
    assert!(toml::from_str::<SiteConfig>("output=42").is_err());
}

#[test]
fn component_sources_cannot_contain_site_output() {
    let mut vault = Vault::new(resources(&[
        (
            "/widgets/lib.not",
            "fn panel[children: Block] -> Block;",
        ),
        (
            "/widgets/panel/index.js",
            "export default class extends HTMLElement {}",
        ),
        (
            "README.md",
            "#import \"../widgets/lib.not\" as widgets\n#widgets.panel[\nHello\n]",
        ),
    ]));
    let config = SiteConfig {
        output: "/widgets/panel/site".into(),
        ..book_config("target/book")
    };
    assert!(
        build(&mut vault, &config)
            .unwrap_err()
            .to_string()
            .contains("source and site output overlap")
    );
}

#[test]
fn page_routes_cannot_use_a_published_asset_as_a_directory() {
    let mut vault = Vault::new(resources(&[
        ("README.md", "# Home\n\n[File](foo)"),
        ("foo", "file"),
        ("foo.md", "# Foo"),
    ]));
    assert!(
        build(&mut vault, &book_config("target/book"))
            .unwrap_err()
            .to_string()
            .contains("output collision")
    );
}

#[test]
fn same_named_modules_in_different_page_contexts_publish_distinct_resources() {
    let mut vault = Vault::new(resources(&[
        (
            "one/README.md",
            "#import \"../../first/lib.not\" as widgets\n#widgets.badge(\"One\")",
        ),
        (
            "two/README.md",
            "#import \"../../second/lib.not\" as widgets\n#widgets.badge(\"Two\")",
        ),
        ("/first/lib.not", "fn badge(label: String) -> Inline;"),
        ("/second/lib.not", "fn badge(label: String) -> Inline;"),
        (
            "/first/badge.js",
            "export default class extends HTMLElement {}",
        ),
        (
            "/second/badge.js",
            "export default class extends HTMLElement {}",
        ),
    ]));
    let site = build(&mut vault, &book_config("target/book")).unwrap();
    let badge_files: Vec<_> = site
        .files
        .keys()
        .filter(|p| p.ends_with("badge.js"))
        .collect();
    assert_eq!(badge_files.len(), 2, "{badge_files:?}");
    let one_html = html(&site, "one/index.html");
    let two_html = html(&site, "two/index.html");
    assert!(one_html.contains("first") && two_html.contains("second"));
}
