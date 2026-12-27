use notist::MemoryResources;
use notist_ssg::Vault;
use notist_ssg::{Builder, SiteConfig};
use std::path::Path;

fn vault(files: &[(&str, &str)]) -> Vault<MemoryResources> {
    let mut resources = MemoryResources::new("/site");
    for (path, text) in files {
        resources.insert(path, text.as_bytes().to_vec());
    }
    Vault::new(resources)
}

#[test]
fn structured_records_are_build_time_bodies_not_published_data() {
    let page = "#import \"../views/lib.not\" as view\n#view.show(p\"../private/items.json\")";
    let module = "fn show(source: Path) -> Block { let root = read_json(source); para(text(root.get(\"name\").as_string(\"\"))) }";
    let mut host = vault(&[
        ("content/index.md", page),
        ("content/two.md", page),
        ("views/lib.not", module),
        (
            "private/items.json",
            r#"{"name":"static <&>","private":"SECRET"}"#,
        ),
    ]);
    let site = Builder::default()
        .build(&mut host, &SiteConfig::default())
        .unwrap();
    for path in ["index.html", "two.html"] {
        let output = html(&site, path);
        assert!(output.contains("static &lt;&amp;&gt;"));
        assert!(!output.contains("SECRET"));
    }
    assert!(!site.files.keys().any(|p| p.ends_with("items.json")));

    // Invalid JSON reports a build diagnostic without publishing partial output.
    let mut bad_host = vault(&[
        ("content/index.md", page),
        ("views/lib.not", module),
        ("private/items.json", "{bad json"),
    ]);
    let err = Builder::default()
        .build(&mut bad_host, &SiteConfig::default())
        .unwrap_err();
    assert!(err.to_string().contains("invalid JSON"), "{err}");
}
fn html(site: &notist_ssg::BuildOutput, path: &str) -> String {
    String::from_utf8(site.files[Path::new(path)].clone()).unwrap()
}

#[test]
fn module_links_publish_assets_and_resolve_document_routes_from_the_caller() {
    let mut host = vault(&[
        (
            "content/pages/start.md",
            r#"#import "../../views/lib.not" as view

#view.forward("../guide.md#intro")

#view.download("../assets", "a%3Fb%23c%25")

#view.forward("https://example.test/path?q=1#part")"#,
        ),
        (
            "views/lib.not",
            r#"
fn forward(target: String) -> Inline { link(target, [打开]) }
fn download(directory: String, name: String) -> Inline {
    forward(directory + "/" + name + ".glb")
}"#,
        ),
        ("content/guide.md", "@{ id: \"intro\" }\n# Guide"),
        ("content/assets/a?b#c%.glb", "model"),
    ]);
    let site = Builder::default()
        .build(
            &mut host,
            &SiteConfig {
                directory_urls: true,
                copy_content_assets: false,
                ..SiteConfig::default()
            },
        )
        .unwrap();
    assert!(site.warnings.is_empty(), "{:?}", site.warnings);
    let output = html(&site, "pages/start/index.html");
    assert!(output.contains("href=\"../../guide/#intro\""), "{output}");
    assert!(
        output.contains("href=\"../../assets/a%3Fb%23c%25.glb\""),
        "{output}"
    );
    assert!(output.contains("href=\"https://example.test/path?q=1#part\""));
    assert_eq!(site.files[Path::new("assets/a?b#c%.glb")], b"model");
    assert!(!output.contains("/site"));
}

#[test]
fn images_do_not_publish_missing_private_or_outside_content_resources() {
    for source in [
        "![Missing](./missing.svg)",
        "![Private](./private.not)",
        "![Outside](../outside.svg)",
    ] {
        let result = Builder::default().build(
            &mut vault(&[
                ("content/index.md", source),
                ("content/private.not", "fn f() -> Int { 1 }"),
                ("outside.svg", "not published"),
            ]),
            &SiteConfig::default(),
        );
        assert!(result.is_err(), "{source}");
    }
}

#[test]
fn maps_sources_without_inventing_directory_pages_and_resolves_links() {
    let mut vault = vault(&[
        (
            "content/index.md",
            "# Home\n\n[Guide](guide/start.md?mode=1#topic)",
        ),
        (
            "content/guide/start.md",
            "# Start\n\n## Topic\n\n[Home](../index.md)\n\n![Picture](a%20b.svg)",
        ),
        ("content/guide/a b.svg", "<svg/>"),
        ("content/guide/module.not", "private module"),
        ("content/guide/.private", "private"),
        ("content/README.md", "# Readme"),
    ]);
    let site = Builder::default()
        .build(&mut vault, &SiteConfig::default())
        .unwrap();
    assert_eq!(site.pages.len(), 3);
    assert!(site.warnings.is_empty());
    assert!(html(&site, "index.html").contains("guide/start.html?mode=1#topic"));
    let guide = html(&site, "guide/start.html");
    assert!(guide.contains("href=\"../index.html\""));
    assert!(guide.contains("id=\"topic\""));
    assert!(guide.contains("<img src=\"a%20b.svg\" alt=\"Picture\" loading=\"lazy\" decoding=\"async\">"));
    assert!(site.files.contains_key(Path::new("README.html")));
    assert!(!site.files.contains_key(Path::new("guide/index.html")));
    assert!(!site.files.contains_key(Path::new("guide/module.not")));
    assert!(!site.files.contains_key(Path::new("guide/.private")));
}

#[test]
fn templates_consume_the_directory_tree_data_and_override_the_theme() {
    let mut vault = vault(&[
        (
            "content/index.md",
            "@!Page { title: \"Home & more\", template: \"home\" }\n#import \"notist/ssg\": Page\n# Body",
        ),
        ("content/folder/a.md", "# A"),
        ("content/empty/asset.txt", "asset"),
        ("theme/templates/home.tera", "theme"),
        ("theme/templates/part.tera", "{{site.data.example.name}}"),
        ("theme/static/style.css", "theme css"),
        ("static/style.css", "site css"),
        ("data/example.toml", "name='Example'"),
        (
            "templates/home.tera",
            "{{page.title}}|{% include 'part' %}|{{url(path='style.css')}}|{% for path, dir in site.directories %}{{dir.path}};{% endfor %}|{{page.html | safe}}",
        ),
    ]);
    let config =
        toml::from_str::<SiteConfig>("base_url='https://example.com/project'\ntheme='theme'")
            .unwrap();
    let site = Builder::default().build(&mut vault, &config).unwrap();
    let home = html(&site, "index.html");
    assert!(home.contains("Home &amp; more|Example|https://example.com/project/style.css"));
    assert!(home.contains("folder;"));
    assert!(home.contains("empty;"));
    assert!(home.contains("<section id=\"body\"><h1>Body</h1>"));
    assert_eq!(site.files[Path::new("style.css")], b"site css");
}

#[test]
fn relative_base_url_exposes_page_roots_params_and_safe_json_filters() {
    let mut vault = vault(&[
        ("content/index.md", "# Home"),
        ("content/items/a.md", "# A"),
        ("content/items/page/2.md", "# Two"),
        ("data/raw.toml", "text = '</script><&>'"),
        (
            "templates/page.tera",
            "{{page.root}}|{{url(path='style.css')}}|{{url(path='/')}}|{{url(path='next.html')}}|{{site.params.target}}|{{site.data.raw | to_json}}|{{site.data.raw | json_encode}}",
        ),
    ]);
    let mut config = SiteConfig {
        base_url: SiteConfig::RELATIVE_BASE_URL.into(),
        ..SiteConfig::default()
    };
    config
        .params
        .insert("target".into(), serde_json::Value::from("cn"));
    let site = Builder::default().build(&mut vault, &config).unwrap();
    assert!(html(&site, "index.html").starts_with("./|./style.css|./|./next.html|cn|"));
    assert!(html(&site, "items/a.html").starts_with("../|../style.css|../|../next.html|cn|"));
    assert!(
        html(&site, "items/page/2.html")
            .starts_with("../../|../../style.css|../../|../../next.html|cn|")
    );
    for path in ["index.html", "items/a.html", "items/page/2.html"] {
        let output = html(&site, path);
        assert!(output.contains(r#"{"text":"<\/script><&>"}"#), "{output}");
        assert!(!output.contains("</script>"), "{output}");
    }
}

#[test]
fn relative_base_url_rejects_external_urls_from_page_relative_rewrites() {
    let mut vault = vault(&[
        ("content/index.md", "# Home"),
        (
            "templates/page.tera",
            "{{url(path='https://example.test/a')}}|{{url(path='//cdn.test/a.js')}}",
        ),
    ]);
    let site = Builder::default()
        .build(
            &mut vault,
            &SiteConfig {
                base_url: SiteConfig::RELATIVE_BASE_URL.into(),
                ..SiteConfig::default()
            },
        )
        .unwrap();
    assert_eq!(
        html(&site, "index.html"),
        "https://example.test/a|//cdn.test/a.js"
    );
}

#[test]
fn shared_template_context_keeps_page_directory_and_root_lookups_isolated() {
    let mut vault = vault(&[
        ("content/index.md", "# Home"),
        ("content/items/a.md", "@!{ id: \"a\" }\n# A"),
        ("content/items/b.md", "@!{ id: \"b\" }\n# B"),
        ("content/other/c.md", "@!{ id: \"c\" }\n# C"),
        (
            "data/items.json",
            r#"{"a":"Apple & pear","b":"Berry","c":"Cherry"}"#,
        ),
        (
            "templates/page.tera",
            "{{page.title}}|{{directory.path}}|{% for sibling in directory.pages %}{{sibling.title}};{% endfor %}|{% if page.attrs.id %}{{site.data.items[page.attrs.id]}}/{{page.title}}{% endif %}|{% for other in site.pages %}{{other.title}};{% endfor %}|{{assets.highlight}}",
        ),
    ]);
    let site = Builder::default()
        .build(&mut vault, &SiteConfig::default())
        .unwrap();
    assert!(html(&site, "items/a.html").starts_with("A|items|A;B;|Apple &amp; pear/A|"));
    assert!(html(&site, "items/b.html").starts_with("B|items|A;B;|Berry/B|"));
    assert!(html(&site, "other/c.html").starts_with("C|other|C;|Cherry/C|"));
    for path in ["items/a.html", "items/b.html", "other/c.html"] {
        assert!(html(&site, path).ends_with("../_notist/highlight.css"));
    }
    assert!(html(&site, "index.html").ends_with("_notist/highlight.css"));
}

#[test]
fn shared_context_preserves_page_bodies_directory_indexes_and_nested_data() {
    let mut vault = vault(&[
        ("content/index.md", "# Home"),
        ("content/folder/index.md", "# Folder"),
        ("content/folder/leaf.md", "# Leaf"),
        ("content/empty/asset.txt", "asset"),
        (
            "data/values.json",
            r#"{"nested":{"enabled":true,"number":42,"text":"<unsafe>"},"list":["one","two"]}"#,
        ),
        (
            "templates/page.tera",
            "{{page.title}}|{{site.directories[''].index.title}}|{{site.directories.folder.index.title}}|{% for sibling in site.directories.folder.pages %}{{sibling.title}};{% endfor %}|{{directory.path}}/{% if directory.index %}{{directory.index.title}}{% endif %}|{% for other in site.pages %}{% if other.title == page.title %}{{other.html | safe}}/{{other.headings[0].anchor}}/{{other.route.url}}{% endif %}{% endfor %}|{{site.data.values.nested.enabled}}/{{site.data.values.nested.number}}/{{site.data.values.nested.text}}/{{site.data.values.list[1]}}|{{site.directories.empty.name}}",
        ),
    ]);
    let site = Builder::default()
        .build(&mut vault, &SiteConfig::default())
        .unwrap();
    for (path, title, directory, heading) in [
        ("index.html", "Home", "/Home", "home"),
        ("folder/index.html", "Folder", "folder/Folder", "folder"),
        ("folder/leaf.html", "Leaf", "folder/Folder", "leaf"),
    ] {
        let output = html(&site, path);
        assert!(
            output.starts_with(&format!("{title}|Home|Folder|Leaf;|{directory}|")),
            "{output}"
        );
        assert!(
            output.contains(&format!("<section id=\"{heading}\"><h1>{title}</h1>"))
                && output.contains(&format!("</section>/{heading}/")),
            "{output}"
        );
        assert!(
            output.ends_with("|true/42/&lt;unsafe&gt;/two|empty"),
            "{output}"
        );
    }
}

#[test]
fn tera_inheritance_and_native_expressions_keep_html_escaped() {
    let mut vault = vault(&[
        (
            "content/index.md",
            "@!Page { title: \"<Home> & title\" }\n#import \"notist/ssg\": Page\n# Body",
        ),
        (
            "templates/page.tera",
            "{% extends 'layouts/base' %}{% block body %}{% if page.title == '<Home> & title' and page.title is starting_with(pat='<') %}{{page.title ~ '!'}}{% endif %}|{{page.html}}|{{url(path='next.html?a=1&b=2')}}|{{page.html | safe}}{% endblock body %}",
        ),
        (
            "templates/layouts/base.tera",
            "<main>{% block body %}base{% endblock body %}</main>",
        ),
    ]);
    let site = Builder::default()
        .build(&mut vault, &SiteConfig::default())
        .unwrap();
    let output = html(&site, "index.html");
    assert!(
        output.starts_with("<main>&lt;Home&gt; &amp; title!|"),
        "{output}"
    );
    assert!(output.contains("&lt;section id=&quot;body&quot;&gt;&lt;h1&gt;Body&lt;/h1&gt;"));
    assert!(output.contains("next.html?a=1&amp;b=2"));
    assert!(output.contains("<section id=\"body\"><h1>Body</h1>"));
}

#[test]
fn tera_errors_and_unsafe_helper_urls_abort_publication() {
    for template in [
        "{{page.missing}}",
        "{% if page.title %}unclosed",
        "{{url(path='javascript:alert(1)')}}",
        "{{url()}}",
        "{{markdown()}}",
        "{{markdown(source='**bold**') | safe}}",
        "{% include 'missing' %}",
    ] {
        let result = Builder::default().build(
            &mut vault(&[
                ("content/index.md", "# Home"),
                ("templates/page.tera", template),
            ]),
            &SiteConfig::default(),
        );
        assert!(result.is_err(), "{template}");
    }
}

#[test]
fn sass_uses_the_supplied_resources_including_partials() {
    let mut vault = vault(&[
        ("content/index.md", "# Home"),
        ("sass/index.scss", "@import 'colors'; body { color: $ink; }"),
        ("sass/_colors.scss", "$ink: #123456;"),
    ]);
    let site = Builder::default()
        .build(&mut vault, &SiteConfig::default())
        .unwrap();
    assert!(html(&site, "index.css").contains("color: #123456"));
    assert!(!site.files.contains_key(Path::new("_colors.css")));
}

#[test]
fn rejects_all_output_collisions_and_overlapping_sources() {
    for files in [
        vec![("content/a.markdown", "# A"), ("content/a.md", "# A")],
        vec![("content/a.nmd", "# A"), ("content/a.notmd", "# A")],
        vec![("content/a.md", "# A"), ("static/a.html", "collision")],
        vec![
            ("content/a.md", "# A"),
            ("static/a.html/image.png", "collision"),
        ],
        vec![
            ("content/a.md", "# A"),
            ("content/_notist/data.txt", "reserved"),
        ],
    ] {
        let error = Builder::default()
            .build(&mut vault(&files), &SiteConfig::default())
            .unwrap_err();
        assert!(
            error.to_string().contains("collision") || error.to_string().contains("reserved"),
            "{error}"
        );
    }
    let config = SiteConfig {
        output: "content".into(),
        ..SiteConfig::default()
    };
    assert!(
        Builder::default()
            .build(&mut vault(&[("content/a.md", "# A")]), &config)
            .unwrap_err()
            .to_string()
            .contains("overlap")
    );
}

#[test]
fn broken_links_warn_but_missing_embeds_and_invalid_templates_fail() {
    let site = Builder::default()
        .build(
            &mut vault(&[(
                "content/index.md",
                "# Home\n\n[Missing](missing.md) [Draft](draft.nmd)",
            )]),
            &SiteConfig::default(),
        )
        .unwrap();
    assert_eq!(site.warnings.len(), 2);
    assert!(html(&site, "index.html").contains("href=\"draft.html\""));
    assert!(
        Builder::default()
            .build(
                &mut vault(&[("content/index.md", "# Home\n\n![Missing](missing.svg)")]),
                &SiteConfig::default()
            )
            .is_err()
    );
    assert!(
        Builder::default()
            .build(
                &mut vault(&[(
                    "content/index.md",
                    "@!Page { template: \"missing\" }\n#import \"notist/ssg\": Page\n# Home",
                )]),
                &SiteConfig::default()
            )
            .is_err()
    );
    assert!(
        Builder::default()
            .build(
                &mut vault(&[(
                    "content/index.md",
                    "@{ id: \"x\" }\n# One\n\n@{ id: \"x\" }\n## Two"
                )]),
                &SiteConfig::default()
            )
            .is_err()
    );
}

#[test]
fn native_components_publish_their_resources_and_registration_script() {
    let mut vault = vault(&[
        (
            "content/index.md",
            "#import \"../module/lib.not\" as panel\n#panel.panel[\nContent\n]",
        ),
        (
            "module/lib.not",
            "fn panel[children: Block] -> Block;",
        ),
        (
            "module/panel/index.js",
            "export default class extends HTMLElement {}",
        ),
    ]);
    let site = Builder::default()
        .build(&mut vault, &SiteConfig::default())
        .unwrap();
    let page = html(&site, "index.html");
    assert!(page.contains("notist-content=\"block\""), "{page}");
    assert!(!page.contains("data-props="), "{page}");
    assert!(page.contains("src=\"_notist/components.js\""), "{page}");
    let registrations = html(&site, "_notist/components.js");
    assert!(registrations.contains("customElements.define"));
    assert!(
        site.files
            .keys()
            .any(|p| p.starts_with("_notist/components") && p.ends_with("panel/index.js"))
    );
}

#[test]
fn evaluated_heading_ids_and_code_highlighting_are_rendered_from_content() {
    let mut vault = vault(&[
        (
            "content/index.md",
            "@{ id: \"explicit\" }\n# One\n\n## One\n\n## One\n\n```rust\nlet x = 1 < 2;\n```",
        ),
        (
            "templates/page.tera",
            "<link rel=\"stylesheet\" href=\"{{assets.highlight}}\">{{page.html | safe}}",
        ),
    ]);
    let site = Builder::default()
        .build(&mut vault, &SiteConfig::default())
        .unwrap();
    let page = html(&site, "index.html");
    assert_eq!(page.matches("id=\"explicit\"").count(), 1);
    assert!(page.contains("id=\"one\""));
    assert!(page.contains("id=\"one-2\""));
    assert_eq!(page.matches("class=\"z-source z-rust\"").count(), 1);
    assert!(page.contains("&lt;"));
    assert!(page.contains("href=\"_notist/highlight.css\""));
    assert_eq!(
        html(&site, "_notist/highlight.css"),
        notist_html::highlight::CSS
    );
}

#[test]
fn default_template_loads_highlight_styles_relative_to_nested_pages() {
    let mut vault = vault(&[(
        "content/guide/start.md",
        "```toml\n[book]\ntitle = \"Example\"\n```",
    )]);
    let site = Builder::default()
        .build(&mut vault, &SiteConfig::default())
        .unwrap();
    let page = html(&site, "guide/start.html");
    assert!(page.contains("href=\"../_notist/highlight.css\""));
    assert!(page.contains("class=\"language-toml\"><span class="));
}

#[test]
fn template_highlight_filter_highlights_known_languages_and_escapes_fallbacks() {
    let mut vault = vault(&[
        ("content/index.md", "# Home"),
        (
            "data/code.toml",
            "rust = 'fn main() { let x = 1 < 2; }'\nwgsl = 'fn shade() -> vec4<f32> {}'\nraw = '<script>&\"'",
        ),
        (
            "templates/page.tera",
            "{{site.data.code.rust | highlight(lang='rust')}}|{{site.data.code.wgsl | highlight(lang='wgsl')}}|{{site.data.code.raw | highlight(lang='unknown')}}|{{site.data.code.raw | highlight}}",
        ),
    ]);
    let site = Builder::default()
        .build(&mut vault, &SiteConfig::default())
        .unwrap();
    let page = html(&site, "index.html");
    let parts: Vec<&str> = page.split('|').collect();
    assert_eq!(parts.len(), 4, "{page}");
    assert!(parts[0].contains("<span class=\"z-source z-rust\">"), "{}", parts[0]);
    assert!(parts[0].contains("&lt;"), "{}", parts[0]);
    assert!(parts[1].contains("<span class=\"z-source z-wgsl\">"), "{}", parts[1]);
    assert!(parts[1].contains("&lt;"), "{}", parts[1]);
    assert_eq!(parts[2], "&lt;script&gt;&amp;\"");
    assert_eq!(parts[3], "&lt;script&gt;&amp;\"");
}

#[test]
fn no_theme_uses_the_minimal_page_template() {
    assert_eq!(SiteConfig::default().theme, None);
    let parsed: SiteConfig = toml::from_str("").unwrap();
    assert_eq!(parsed.theme, SiteConfig::default().theme);
    let mut input = vault(&[
        ("content/index.md", "# Home"),
        ("content/guide/start.md", "# Start"),
    ]);
    let implicit = Builder::default()
        .build(&mut input, &SiteConfig::default())
        .unwrap();
    let config = SiteConfig {
        theme: Some("builtins.default".into()),
        ..Default::default()
    };
    let explicit = Builder::default().build(&mut input, &config).unwrap();
    for output in [&implicit, &explicit] {
        let nested = html(output, "guide/start.html");
        assert!(nested.contains("<title>Start · Site</title>"));
        assert!(nested.contains("href=\"../_notist/highlight.css\""));
    }
}

#[test]
fn default_theme_templates_can_be_overridden_or_used_as_disk_theme_fallback() {
    let mut input = vault(&[
        ("content/index.md", "# Home"),
        ("theme/templates/partial.tera", "Unrelated template"),
        ("custom/page.tera", "Override: {{page.title}}"),
    ]);
    let config = SiteConfig {
        theme: Some("theme".into()),
        ..Default::default()
    };
    let fallback = Builder::default().build(&mut input, &config).unwrap();
    assert!(html(&fallback, "index.html").contains("<main><section id=\"home\"><h1>"));
    let config = SiteConfig {
        theme: Some("builtins.default".into()),
        templates: "custom".into(),
        ..Default::default()
    };
    let custom = Builder::default().build(&mut input, &config).unwrap();
    assert_eq!(html(&custom, "index.html"), "Override: Home");
}

#[test]
fn notist_markdown_extensions_publish_html_and_resolve_links() {
    let mut input = vault(&[
        (
            "content/index.md",
            "[One](one.nmd#first) and [[two#second]]",
        ),
        ("content/one.nmd", "# First"),
        ("content/two.notmd", "# Second"),
    ]);
    let site = Builder::default()
        .build(&mut input, &SiteConfig::default())
        .unwrap();
    assert!(site.warnings.is_empty(), "{:?}", site.warnings);
    let index = html(&site, "index.html");
    assert!(index.contains("href=\"one.html#first\""), "{index}");
    assert!(index.contains("href=\"two.html#second\""), "{index}");
    for source in ["one.nmd", "two.notmd"] {
        assert!(site.files.contains_key(&Path::new(source).with_extension("html")));
        assert!(!site.files.contains_key(Path::new(source)));
    }
}

#[test]
fn wikilinks_resolve_extensionless_shortest_unique_suffix_and_headings_in_ssg() {
    let mut input = vault(&[
        (
            "content/notes/index.md",
            "# Index\n\nSee [[毕设Draft#三个关键问题]] and [[Rua/毕设Draft|草稿]].\n",
        ),
        (
            "content/scopes/学校/Rua/毕设Draft.md",
            "# 毕设\n\n## 三个关键问题\n\n正文。\n",
        ),
    ]);
    let site = Builder::default()
        .build(&mut input, &SiteConfig::default())
        .unwrap();
    assert!(
        site.warnings.is_empty(),
        "expected zero warnings for valid wikilinks, got: {:?}",
        site.warnings
    );
    let rendered = html(&site, "notes/index.html");
    assert!(
        rendered.contains("../scopes/") && rendered.contains("#%E4%B8%89%E4%B8%AA%E5%85%B3%E9%94%AE%E9%97%AE%E9%A2%98"),
        "expected resolved routed href with encoded CJK heading anchor, got: {rendered}"
    );
    assert!(
        !rendered.contains("href=\"毕设Draft"),
        "raw wikilink target must not leak into href: {rendered}"
    );
}

#[test]
fn portable_book_mode_emits_only_relative_file_urls_without_root_or_directory_slashes() {
    let mut input = vault(&[
        (
            "content/SUMMARY.md",
            "# Summary\n\n- [Home](index.md)\n- [Core](core/layout.md)\n- [Slides](slides/README.md)\n- [Deep](a/b/page.md)\n",
        ),
        (
            "content/index.md",
            "# Home\n\n[Layout](core/layout.md#grid) · [Slides](slides/README.md) · [Deep](a/b/page.md)",
        ),
        (
            "content/core/layout.md",
            "# Layout\n\n## Grid\n\n[Home](../index.md) · [Slides](../slides/README.md)",
        ),
        (
            "content/slides/README.md",
            "# Slides\n\n![Pic](pic.png)\n\n[Back](../index.md)",
        ),
        ("content/slides/pic.png", "png-bytes"),
        (
            "content/a/b/page.md",
            "# Deep\n\n[Home](../../index.md) · [Layout](../../core/layout.md#grid)",
        ),
    ]);
    let mut config = SiteConfig {
        theme: Some("builtins.book".into()),
        base_url: SiteConfig::RELATIVE_BASE_URL.into(),
        directory_urls: false,
        copy_content_assets: false,
        ..SiteConfig::default()
    };
    config.extensions.builtins.book = Some(notist_ssg::builtins::book::BookConfig {
        select: true,
        ..Default::default()
    });
    let site = Builder::default().build(&mut input, &config).unwrap();
    assert!(site.warnings.is_empty(), "{:?}", site.warnings);

    let expected_pages = [
        "index.html",
        "core/layout.html",
        "slides/README.html",
        "a/b/page.html",
    ];
    for page_path in expected_pages {
        assert!(
            site.files.contains_key(Path::new(page_path)),
            "missing flat page `{page_path}`"
        );
        let output = html(&site, page_path);
        let page_dir = Path::new(page_path).parent().unwrap_or(Path::new(""));
        for attr in ["href=\"", "src=\""] {
            for rest in output.split(attr).skip(1) {
                let target = rest.split('"').next().unwrap();
                if target.starts_with('#')
                    || target.starts_with("http://")
                    || target.starts_with("https://")
                {
                    continue;
                }
                assert!(
                    !target.starts_with('/'),
                    "{page_path}: leaked root-relative URL `{target}`"
                );
                let without_frag = target.split(['?', '#']).next().unwrap();
                assert!(
                    !without_frag.ends_with('/'),
                    "{page_path}: leaked directory trailing-slash URL `{target}`"
                );
                let resolved = notist::resources::normalize(&page_dir.join(without_frag));
                assert!(
                    site.files.contains_key(&resolved),
                    "{page_path}: target `{target}` resolved to missing file `{}`",
                    resolved.display()
                );
            }
        }
    }
    // Check explicit cross-level links.
    let layout = html(&site, "core/layout.html");
    assert!(layout.contains("rel=\"home\" href=\"../index.html\""), "{layout}");
    assert!(layout.contains("class=\"book-brand\" href=\"../index.html\""), "{layout}");
    assert!(layout.contains("href=\"../slides/README.html\""), "{layout}");
    let deep = html(&site, "a/b/page.html");
    assert!(deep.contains("href=\"../../index.html\""), "{deep}");
    assert!(deep.contains("href=\"../../core/layout.html#grid\""), "{deep}");
}

#[test]
fn bundle_mode_invokes_host_bundler_emits_expected_script_tags_and_serve_stays_raw() {
    use notist_ssg::{BundleMode, BundledComponents, ComponentBundler, ComponentEntry};
    use std::sync::{Arc, Mutex};

    #[derive(Debug, Default)]
    struct MockBundler {
        calls: Mutex<Vec<(BundleMode, Vec<String>)>>,
    }
    impl ComponentBundler for MockBundler {
        fn bundle(
            &self,
            mode: BundleMode,
            entries: &[ComponentEntry],
        ) -> Result<BundledComponents, String> {
            let tags: Vec<String> = entries.iter().map(|e| e.tag.clone()).collect();
            self.calls.lock().unwrap().push((mode, tags.clone()));
            Ok(BundledComponents {
                code: format!("/* bundled:{mode}:{} */", tags.join(",")),
                warnings: if mode == BundleMode::Iife {
                    vec!["mock-iife-warning".into()]
                } else {
                    Vec::new()
                },
                inputs: Vec::new(),
            })
        }
    }

    let files = [
        (
            "content/index.md",
            "#import \"../module/lib.not\" as panel\n#panel.panel[\nContent\n]",
        ),
        ("module/lib.not", "fn panel[children: Block] -> Block;"),
        (
            "module/panel/index.js",
            "export default class extends HTMLElement {}",
        ),
    ];

    // 1. Raw mode copies raw files and never invokes the bundler.
    let mock = Arc::new(MockBundler::default());
    let raw_site = Builder::default()
        .with_component_bundler(mock.clone())
        .build(
            &mut vault(&files),
            &SiteConfig {
                bundle: BundleMode::Raw,
                ..SiteConfig::default()
            },
        )
        .unwrap();
    assert!(mock.calls.lock().unwrap().is_empty());
    assert!(html(&raw_site, "index.html").contains("<script type=\"module\" src=\"_notist/components.js\"></script>"));
    assert!(raw_site.files.keys().any(|p| p.ends_with("panel/index.js")));

    // 2. ESM bundle mode invokes bundler, omits raw files, keeps type="module".
    let esm_site = Builder::default()
        .with_component_bundler(mock.clone())
        .build(
            &mut vault(&files),
            &SiteConfig {
                bundle: BundleMode::Esm,
                ..SiteConfig::default()
            },
        )
        .unwrap();
    assert!(html(&esm_site, "index.html").contains("<script type=\"module\" src=\"_notist/components.js\"></script>"));
    assert!(html(&esm_site, "_notist/components.js").starts_with("/* bundled:esm:"));
    assert!(!esm_site.files.keys().any(|p| p.ends_with("panel/index.js")));

    // 3. IIFE bundle mode invokes bundler, omits raw files, emits <script defer> without type="module".
    let iife_site = Builder::default()
        .with_component_bundler(mock.clone())
        .build(
            &mut vault(&files),
            &SiteConfig {
                bundle: BundleMode::Iife,
                ..SiteConfig::default()
            },
        )
        .unwrap();
    let iife_html = html(&iife_site, "index.html");
    assert!(iife_html.contains("<script defer src=\"_notist/components.js\"></script>"), "{iife_html}");
    assert!(!iife_html.contains("type=\"module\""), "{iife_html}");
    assert!(html(&iife_site, "_notist/components.js").starts_with("/* bundled:iife:"));
    assert!(!iife_site.files.keys().any(|p| p.ends_with("panel/index.js")));
    assert_eq!(iife_site.bundle_warnings, vec!["mock-iife-warning"]);

    // 4. serve() ALWAYS stays raw even when config.bundle = Iife.
    let call_count_before = mock.calls.lock().unwrap().len();
    let served = Builder::default()
        .with_component_bundler(mock.clone())
        .serve(
            &mut vault(&files),
            &SiteConfig {
                bundle: BundleMode::Iife,
                ..SiteConfig::default()
            },
        )
        .unwrap();
    assert_eq!(mock.calls.lock().unwrap().len(), call_count_before);
    assert!(html(&served, "index.html").contains("<script type=\"module\" src=\"_notist/components.js\"></script>"));
    assert!(served.files.keys().any(|p| p.ends_with("panel/index.js")));

    // 5. Bundle mode without a host bundler errors when components exist, succeeds when none exist.
    let missing_bundler = Builder::default().build(
        &mut vault(&files),
        &SiteConfig {
            bundle: BundleMode::Iife,
            ..SiteConfig::default()
        },
    );
    assert!(missing_bundler.unwrap_err().to_string().contains("bundler"));
    let no_comp_ok = Builder::default().build(
        &mut vault(&[("content/index.md", "# Plain")]),
        &SiteConfig {
            bundle: BundleMode::Iife,
            ..SiteConfig::default()
        },
    );
    assert!(no_comp_ok.is_ok());
}

#[test]
fn numeric_json_values_render_identically_across_data_params_attrs_extensions_and_to_json() {
    use notist_ssg::extensions::{SiteContext, SiteExtension, TemplateInput};

    #[derive(Debug, Clone)]
    struct GalleryData;

    impl SiteExtension for GalleryData {
        fn name(&self) -> &str {
            "gallery-data"
        }

        fn before_template(
            &mut self,
            _context: &SiteContext<'_>,
            input: &mut TemplateInput<'_>,
        ) -> Result<(), notist_ssg::Error> {
            input.data.insert(
                "blog".into(),
                serde_json::from_str(
                    r#"{
                        "categories": [
                            {
                                "count": 306,
                                "images": [
                                    {"exposure": -0.5, "height": 1080, "rating": 5, "title": "Sunset", "width": 1920}
                                ],
                                "name": "VRChat"
                            }
                        ]
                    }"#,
                )
                .unwrap(),
            );
            Ok(())
        }
    }

    let mut host = vault(&[
        (
            "content/index.md",
            "@!{ rating: 5, width: 1920, delta: -7, ratio: 1.5, counts: (42, 99) }\n# Gallery",
        ),
        (
            "data/gallery.json",
            r#"{"closing":"</script>","height":1080,"neg":-3,"ratio":1.25,"width":1920}"#,
        ),
        (
            "data/metrics.toml",
            "total = 306\noffset = -12\nscale = 2.5\n",
        ),
        (
            "templates/page.tera",
            concat!(
                "{% set img = site.data.blog.categories[0].images[0] %}",
                "<img width=\"{{img.width}}\" height=\"{{img.height}}\" data-rating=\"{{img.rating}}\" data-exposure=\"{{img.exposure}}\">",
                "|count={{site.data.blog.categories[0].count}}",
                "|sum={{img.width + img.height}}",
                "|cmp={% if img.width == 1920 and img.height > 0 and site.data.gallery.neg < 0 %}yes{% endif %}",
                "|toml={{site.data.metrics.total}},{{site.data.metrics.offset}},{{site.data.metrics.scale}}",
                "|param={{site.params.limit}},{{site.params.offset}},{{site.params.factor}}",
                "|attr={{page.attrs.width}},{{page.attrs.delta}},{{page.attrs.ratio}},{{page.attrs.counts[0]}}",
                "|json={{site.data.gallery | to_json}}",
                "|ext={{site.data.blog.categories[0] | json_encode}}",
                "|params_json={{site.params | to_json}}",
                "|attrs_json={{page.attrs | to_json}}",
            ),
        ),
    ]);

    let mut config = SiteConfig::default();
    config.params.insert("limit".into(), serde_json::json!(25));
    config.params.insert("offset".into(), serde_json::json!(-5));
    config
        .params
        .insert("factor".into(), serde_json::json!(0.75));

    let site = Builder::default()
        .with_extension(GalleryData)
        .build(&mut host, &config)
        .unwrap();
    let output = html(&site, "index.html");
    assert!(
        !output.contains("$serde_json::private::Number"),
        "output leaked serde_json arbitrary_precision wrapper: {output}"
    );
    assert!(
        output.contains(r#"<img width="1920" height="1080" data-rating="5" data-exposure="-0.5">"#),
        "{output}"
    );
    assert!(
        output.contains("|count=306|sum=3000|cmp=yes|toml=306,-12,2.5|param=25,-5,0.75|attr=1920,-7,1.5,42|"),
        "{output}"
    );
    assert!(
        output.contains(r#"|json={"closing":"<\/script>","height":1080,"neg":-3,"ratio":1.25,"width":1920}"#),
        "{output}"
    );
    assert!(
        output.contains(r#"|ext={"count":306,"images":[{"exposure":-0.5,"height":1080,"rating":5,"title":"Sunset","width":1920}],"name":"VRChat"}"#),
        "{output}"
    );
    assert!(
        output.contains(r#"|params_json={"factor":0.75,"limit":25,"offset":-5}"#),
        "{output}"
    );
    assert!(
        output.contains(r#"|attrs_json={"counts":[42,99],"delta":-7,"rating":5,"ratio":1.5,"width":1920}"#),
        "{output}"
    );
}

#[test]
fn copies_local_videos_and_renders_native_video_elements_in_prerendered_and_deferred_pages() {
    for copy_content_assets in [true, false] {
        let mut host = vault(&[
            (
                "content/index.md",
                "# Home\n\n![](video/demo.mp4)\n\n![Demo & \"Clip\"](video/CLIP.MP4?v=1#t=2)\n\n![Pic](images/pic.png)\n",
            ),
            (
                "content/deferred.md",
                "# Deferred\n\n![](video/demo.mp4)\n\n#para(image(p\"./video/demo.mp4\", \"Typed Video\"))\n",
            ),
            ("content/video/demo.mp4", "mp4-demo-bytes"),
            ("content/video/CLIP.MP4", "mp4-clip-bytes"),
            ("content/images/pic.png", "png-bytes"),
        ]);
        let config = SiteConfig {
            copy_content_assets,
            ..SiteConfig::default()
        };
        let site = Builder::default().build(&mut host, &config).unwrap();
        assert!(site.warnings.is_empty(), "{:?}", site.warnings);

        // Referenced local video files are collected and copied into the build output.
        assert_eq!(
            site.files.get(Path::new("video/demo.mp4")).map(Vec::as_slice),
            Some(b"mp4-demo-bytes".as_slice()),
            "copy_content_assets={copy_content_assets}"
        );
        assert_eq!(
            site.files.get(Path::new("video/CLIP.MP4")).map(Vec::as_slice),
            Some(b"mp4-clip-bytes".as_slice()),
            "copy_content_assets={copy_content_assets}"
        );

        let index = html(&site, "index.html");
        assert!(
            index.contains(
                r#"<video controls preload="metadata" playsinline src="video/demo.mp4"></video>"#
            ),
            "copy_content_assets={copy_content_assets}: {index}"
        );
        assert!(
            index.contains(
                r#"<video controls preload="metadata" playsinline src="video/CLIP.MP4?v=1#t=2" aria-label="Demo &amp; &quot;Clip&quot;"></video>"#
            ),
            "copy_content_assets={copy_content_assets}: {index}"
        );
        assert!(
            index.contains(
                r#"<img src="images/pic.png" alt="Pic" loading="lazy" decoding="async">"#
            ),
            "copy_content_assets={copy_content_assets}: {index}"
        );

        let deferred = html(&site, "deferred.html");
        assert!(
            deferred.contains(
                r#"<video controls preload="metadata" playsinline src="video/demo.mp4"></video>"#
            ),
            "copy_content_assets={copy_content_assets}: {deferred}"
        );
        assert!(
            deferred.contains(
                r#"<video controls preload="metadata" playsinline src="video/demo.mp4" aria-label="Typed Video"></video>"#
            ),
            "copy_content_assets={copy_content_assets}: {deferred}"
        );
    }

    // Missing local video reference fails the build just like missing images.
    let mut missing = vault(&[("content/index.md", "![](video/missing.mp4)")]);
    assert!(Builder::default().build(&mut missing, &SiteConfig::default()).is_err());
}

#[test]
fn copies_local_audio_and_renders_native_audio_elements_in_prerendered_and_deferred_pages() {
    for copy_content_assets in [true, false] {
        let mut host = vault(&[
            (
                "content/index.md",
                "# Home\n\n![](audio/voice.wav)\n\n![Track & \"Mix\"](audio/CLIP.MP3?v=1#t=2)\n\n![Video](video/demo.mp4)\n\n![Pic](images/pic.png)\n",
            ),
            (
                "content/deferred.md",
                "# Deferred\n\n![](audio/voice.wav)\n\n#para(image(p\"./audio/voice.wav\", \"Typed Audio\"))\n",
            ),
            ("content/audio/voice.wav", "wav-voice-bytes"),
            ("content/audio/CLIP.MP3", "mp3-clip-bytes"),
            ("content/video/demo.mp4", "mp4-demo-bytes"),
            ("content/images/pic.png", "png-bytes"),
        ]);
        let config = SiteConfig {
            copy_content_assets,
            ..SiteConfig::default()
        };
        let site = Builder::default().build(&mut host, &config).unwrap();
        assert!(site.warnings.is_empty(), "{:?}", site.warnings);

        // Referenced local audio files are collected and copied into the build output.
        assert_eq!(
            site.files.get(Path::new("audio/voice.wav")).map(Vec::as_slice),
            Some(b"wav-voice-bytes".as_slice()),
            "copy_content_assets={copy_content_assets}"
        );
        assert_eq!(
            site.files.get(Path::new("audio/CLIP.MP3")).map(Vec::as_slice),
            Some(b"mp3-clip-bytes".as_slice()),
            "copy_content_assets={copy_content_assets}"
        );

        let index = html(&site, "index.html");
        assert!(
            index.contains(
                r#"<audio controls preload="metadata" src="audio/voice.wav"></audio>"#
            ),
            "copy_content_assets={copy_content_assets}: {index}"
        );
        assert!(
            index.contains(
                r#"<audio controls preload="metadata" src="audio/CLIP.MP3?v=1#t=2" aria-label="Track &amp; &quot;Mix&quot;"></audio>"#
            ),
            "copy_content_assets={copy_content_assets}: {index}"
        );
        assert!(
            index.contains(
                r#"<video controls preload="metadata" playsinline src="video/demo.mp4" aria-label="Video"></video>"#
            ),
            "copy_content_assets={copy_content_assets}: {index}"
        );
        assert!(
            index.contains(
                r#"<img src="images/pic.png" alt="Pic" loading="lazy" decoding="async">"#
            ),
            "copy_content_assets={copy_content_assets}: {index}"
        );

        let deferred = html(&site, "deferred.html");
        assert!(
            deferred.contains(
                r#"<audio controls preload="metadata" src="audio/voice.wav"></audio>"#
            ),
            "copy_content_assets={copy_content_assets}: {deferred}"
        );
        assert!(
            deferred.contains(
                r#"<audio controls preload="metadata" src="audio/voice.wav" aria-label="Typed Audio"></audio>"#
            ),
            "copy_content_assets={copy_content_assets}: {deferred}"
        );
    }

    // Missing local audio reference fails the build just like missing images.
    let mut missing = vault(&[("content/index.md", "![](audio/missing.wav)")]);
    assert!(Builder::default().build(&mut missing, &SiteConfig::default()).is_err());
}
