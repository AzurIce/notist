use notist::MemoryResources;
use notist_ssg::Vault;
use notist_ssg::{Builder, Error, ReplacementRule, SiteConfig};
use std::path::Path;

fn vault(files: &[(&str, &str)]) -> Vault<MemoryResources> {
    let mut resources = MemoryResources::new("/site");
    for (path, text) in files {
        resources.insert(path, *text);
    }
    Vault::new(resources)
}

fn html(output: &notist_ssg::BuildOutput, path: &str) -> String {
    String::from_utf8(output.files[Path::new(path)].clone()).unwrap()
}

#[test]
fn builds_full_site_with_notc_modules_generics_methods_links_and_images() {
    let ui_module = r#"
fn decorate<C: Type>[content: C] -> C
where C == Inline || C == Block
{
    match C {
        Inline => strong[⚡ #content],
        Block  => callout("tip", content),
        _      => compile_error("unreachable"),
    }
}

fn Block.banner(self) -> Block {
    callout("banner", self)
}
"#;
    let index_doc = r#"
@!Page { title: "Notist Home" }
#import "notist/ssg": Page
#import "../lib/ui.not" as ui

@{ id: "welcome" }
# Welcome to #ui.decorate[Notist]

Read [the architecture guide](./guide.md#arch) or view ![logo](./logo.svg).

#ui.decorate[
    Powered by the new statically typed `notist-core` engine.
]

```notc
fn id<T: Type>(x: T) -> T { x }
```
"#;
    let guide_doc = r#"
#import "../lib/ui.not" as ui

# Guide

@{ id: "arch" }
## Architecture

- Single-node immutable content trees
- Explicit `sectionize()` and bottom-up rewriting

> Zero runtime surprises.

---

#ui.decorate[
    Back to [Home](./index.md#welcome).
]
"#;

    let mut v = vault(&[
        ("lib/ui.not", ui_module),
        ("content/index.md", index_doc),
        ("content/guide.md", guide_doc),
        ("content/logo.svg", "<svg/>"),
    ]);

    let mut config = SiteConfig::default();
    config.title = "Notist Docs".into();
    config.directory_urls = true;
    config.copy_content_assets = false;

    let output = Builder::default()
        .build(&mut v, &config)
        .expect("site should build cleanly with notc");

    assert!(output.warnings.is_empty(), "warnings: {:?}", output.warnings);
    assert_eq!(output.pages.len(), 2);
    // Referenced image asset was copied automatically even with `copy_content_assets = false`
    assert!(output.files.contains_key(Path::new("logo.svg")));

    let index_html = html(&output, "index.html");
    assert!(index_html.contains("<title>Notist Home · Notist Docs</title>"));
    assert!(index_html.contains(r#"<section id="welcome"><h1>Welcome to <strong>⚡ Notist</strong></h1>"#));
    assert!(index_html.contains(r#"href="guide/#arch""#));
    assert!(index_html.contains(r#"<img src="logo.svg" alt="logo" loading="lazy" decoding="async">"#));
    assert!(index_html.contains(r#"<aside class="callout callout-tip"><p>Powered by the new statically typed <code>notist-core</code> engine.</p></aside>"#));
    assert!(index_html.contains(r#"class="language-notc""#));

    let guide_html = html(&output, "guide/index.html");
    assert!(guide_html.contains(r#"<section id="arch"><h2>Architecture</h2>"#));
    assert!(guide_html.contains(r#"<ul><li>Single-node immutable content trees</li><li>Explicit <code>sectionize()</code> and bottom-up rewriting</li></ul>"#));
    assert!(guide_html.contains(r#"<blockquote><p>Zero runtime surprises.</p></blockquote>"#));
    assert!(guide_html.contains("<hr>"));
    assert!(guide_html.contains(r#"href="../#welcome""#));
}

#[test]
fn rejects_static_type_error_in_notc_module_or_document_during_site_build() {
    let ui_module = "fn need_inline[x: Inline] -> Inline { strong(x) }";
    let bad_doc = r#"
#import "../lib/ui.not" as ui

# Broken Page

#ui.need_inline[
    Passing a Block to an Inline parameter fails statically!
]
"#;
    let mut v = vault(&[
        ("lib/ui.not", ui_module),
        ("content/index.md", bad_doc),
    ]);
    let err = Builder::default()
        .build(&mut v, &SiteConfig::default())
        .expect_err("type error must fail site build");
    let Error::Diagnostics(diags) = err else {
        panic!("expected Diagnostics error, got {err:?}");
    };
    assert_eq!(diags.len(), 1);
    assert!(diags[0].path.ends_with("content/index.md"));
    assert!(diags[0].diagnostic.message.contains("expected `Inline`, found `Block`"));
}

#[test]
fn ssg_loads_decoupled_web_components_by_convention_from_extern_notc_declarations() {
    let lib = r#"
fn badge(label: String, count: Int) -> Inline;
fn panel(title: String)[body: Block] -> Block;
fn fallback_box[body: Block] -> Block;
"#;
    let index_doc = r#"
#import "../components/lib.not" as ui

# Demo #ui.badge("new", 3)

#ui.panel("Details")[
    Inside a web component with $a^2 + b^2 = c^2$.
]

#ui.fallback_box[
    No JS file required: renders semantic fallback.
]
"#;

    let mut v = vault(&[
        ("components/lib.not", lib),
        ("components/badge.js", "export default class Badge extends HTMLElement {}"),
        ("components/panel/index.js", "export default class Panel extends HTMLElement {}"),
        ("components/panel/style.js", "export const css = '';"),
        ("content/index.md", index_doc),
    ]);

    let output = Builder::default()
        .build(&mut v, &SiteConfig::default())
        .expect("site with decoupled web components should build");

    let index_html = html(&output, "index.html");
    // Web components with JS files get custom element tags + registration script
    assert!(index_html.contains("<notist-components-badge "));
    assert!(index_html.contains("<notist-components-panel "));
    assert!(index_html.contains(r#"<script type="module" src="_notist/components.js"></script>"#));
    // Custom node without JS file renders semantic fallback without failing
    assert!(index_html.contains(r#"class="notist-component notist-fallback_box""#));
    // Math rendered cleanly inside component children
    assert!(index_html.contains(r#"<span class="notist-math">a^2 + b^2 = c^2</span>"#));

    // Published component JS files
    assert!(output.files.contains_key(Path::new("_notist/components/components/badge.js")));
    assert!(output.files.contains_key(Path::new("_notist/components/components/panel/index.js")));
    assert!(output.files.contains_key(Path::new("_notist/components/components/panel/style.js")));
    let reg_js = html(&output, "_notist/components.js");
    assert!(reg_js.contains("customElements.define(\"notist-components-badge\""));
    assert!(reg_js.contains("customElements.define(\"notist-components-panel\""));
    // Web component attributes include notist-<prop> and notist-content for modules/* compatibility
    assert!(index_html.contains(r#"notist-content="inline""#));
    assert!(index_html.contains(r#"notist-label="new""#));
    assert!(index_html.contains(r#"notist-count="3""#));
}

#[test]
fn ssg_routes_math_nodes_via_notc_replacement_and_supports_collapsed_plain_summary() {
    let mut v = vault(&[
        (
            "modules/katex/lib.not",
            "fn math<C: Type = Inline>(text: String) -> C where C == Inline || C == Block;\n",
        ),
        (
            "modules/katex/math/index.js",
            "export default class MathEl extends HTMLElement {}",
        ),
        ("modules/katex/math/helper.js", "export const ok = true;"),
        (
            "content/SUMMARY.md",
            "#import \"notist/ssg/book\": Collapsed\n\n# Book\n\n- @Collapsed\n  Section Group\n  - [Intro](./intro.md)\n",
        ),
        (
            "content/intro.md",
            "@!Page { title: \"Math Intro\" }\n#import \"notist/ssg\": Page\n\n# Math Intro\n\nInline $x + 1$ and block:\n\n$$\ny = x^2\n$$\n",
        ),
    ]);

    let config = SiteConfig::default();

    let output = Builder::default()
        .with_replacements(vec![ReplacementRule {
            from_module: None,
            from_name: "math".into(),
            to_module: Some("modules/katex/lib.not".into()),
            to_name: "math".into(),
        }])
        .build(&mut v, &config)
        .expect("site with math replacement and collapsed plain summary should build");

    let intro_html = html(&output, "intro.html");
    assert!(intro_html.contains("<title>Math Intro · Site</title>"));
    assert!(intro_html.contains(r#"<notist-modules-katex-math notist-content="inline""#));
    assert!(intro_html.contains(r#"notist-text="x + 1""#));
    assert!(intro_html.contains(r#"<notist-modules-katex-math notist-content="block""#));
    assert!(intro_html.contains(r#"notist-text="y = x^2""#));
    assert!(
        output
            .files
            .contains_key(Path::new("_notist/components/modules/katex/math/index.js"))
    );
    assert!(
        output
            .files
            .contains_key(Path::new("_notist/components/modules/katex/math/helper.js"))
    );
    let reg_js = html(&output, "_notist/components.js");
    assert!(reg_js.contains("customElements.define(\"notist-modules-katex-math\""));
}

#[test]
fn ssg_evaluates_data_driven_pages_with_cached_json_host_lists_tables_and_containers() {
    let views = r#"
fn item_page(source: Path, idx: Int) -> Block {
    let items = read_json(source);
    let rec = items.at(idx);
    let id = rec.at(0).as_string("");
    let name = rec.at(1).as_string("");
    [
        @{ id: "item-detail" }#section[
            #heading(1, text(name))
            @{ id: "meta", class: "item-meta" }#div[
                #para(strong[ID] + text(" " + id))
            ]
        ]
    ]
}

fn catalog_page(source: Path) -> Block {
    let page = read_json(source);
    let count = page.get("count").as_int(0);
    let rows = for rec in page.get("items").as_list() {
        let id = rec.at(0).as_string("");
        let name = rec.at(1).as_string("");
        (
            text(id).with_attr("class", "numeric"),
            link("/items/" + id + ".html", text(name)),
        )
    };
    [
        = Items

        #para(text(count.to_string() + " total"))

        @{ class: "table-scroll" }#div[
            #table((text("ID"), text("Name")), rows)
        ]

        @{ class: "pagination", aria-label: "Catalog Pages" }
        Page 1
    ]
}
"#;
    let mut v = vault(&[
        ("modules/views.not", views),
        ("content/.data/shard.json", r#"[["1","Gil"],["2","Fire Shard"]]"#),
        ("content/.data/catalog.json", r#"{"count":2,"items":[["1","Gil"],["2","Fire Shard"]]}"#),
        ("content/items/index.md", "#import \"../../modules/views.not\" as views;\n#views.catalog_page(p\"../.data/catalog.json\")\n"),
        ("content/items/1.md", "#import \"../../modules/views.not\" as views;\n#views.item_page(p\"../.data/shard.json\", 0)\n"),
        ("content/items/2.md", "#import \"../../modules/views.not\" as views;\n#views.item_page(p\"../.data/shard.json\", 1)\n"),
    ]);

    let output = Builder::default()
        .build(&mut v, &SiteConfig::default())
        .expect("data-driven site builds cleanly");

    assert!(output.warnings.is_empty(), "warnings: {:?}", output.warnings);
    assert_eq!(output.pages.len(), 3);

    let catalog = html(&output, "items/index.html");
    assert!(catalog.contains("<p>2 total</p>"));
    assert!(catalog.contains(r#"<div class="table-scroll"><table><thead><tr><th>ID</th><th>Name</th></tr></thead><tbody><tr><td class="numeric">1</td><td><a href="1.html">Gil</a></td></tr><tr><td class="numeric">2</td><td><a href="2.html">Fire Shard</a></td></tr></tbody></table></div>"#));
    assert!(catalog.contains(r#"<p class="pagination" aria-label="Catalog Pages">Page 1</p>"#));

    let item2 = html(&output, "items/2.html");
    assert!(item2.contains(r#"<section id="item-detail">"#));
    assert!(item2.contains(r#"<section id="fire-shard"><h1>Fire Shard</h1>"#));
    assert!(item2.contains(r#"<div id="meta" class="item-meta"><p><strong>ID</strong> 2</p></div>"#));
}

#[test]
fn static_analysis_barrier_rejects_type_errors_before_evaluating_any_document() {
    let views = r#"
fn load(source: Path) -> Block {
    let data = read_json(source);
    para(text(data.get("name").as_string("")))
}
"#;
    // `a.not` is statically valid, but evaluating it would fail with a runtime HostError
    // because `./does-not-exist.json` does not exist.
    // `b.not` has a static type error (`Int` passed where `Path` is required).
    // The static barrier between `site.analyze` and `site.evaluate` must report `b.not`'s
    // static type diagnostic and NEVER evaluate `a.not`.
    let mut v = vault(&[
        ("modules/views.not", views),
        (
            "content/a.md",
            "#import \"../modules/views.not\" as views\n#views.load(p\"./does-not-exist.json\")\n",
        ),
        (
            "content/b.md",
            "#import \"../modules/views.not\" as views\n#views.load(123)\n",
        ),
    ]);

    let err = Builder::default()
        .build(&mut v, &SiteConfig::default())
        .expect_err("static type error in b.md must fail build before evaluating a.md");
    let Error::Diagnostics(diags) = err else {
        panic!("expected static Error::Diagnostics (not runtime eval error), got {err:?}");
    };
    assert_eq!(diags.len(), 1);
    assert!(diags[0].path.ends_with("content/b.md"));
    assert!(
        diags[0]
            .diagnostic
            .message
            .contains("expected `Path`, found `Int`"),
        "unexpected diagnostic: {:?}",
        diags[0]
    );
}

#[test]
fn ssg_renders_strike_underline_list_start_table_alignments_read_text_and_mid_doc_imports() {
    let mut v = vault(&[
        (
            "modules/ui.not",
            r#"
fn note_from(path: Path) -> Block {
    para(underline(text(read_text(path))))
}
"#,
        ),
        ("content/.data/snippet.txt", "Hidden text payload"),
        (
            "content/index.md",
            r#"# Title

Some ~~struck~~ text.

3. Third
4. Fourth

| L | C | R |
| :--- | :---: | ---: |
| a | b | c |

#import "../modules/ui.not" as ui

#ui.note_from(p"./.data/snippet.txt")
"#,
        ),
    ]);

    let out = Builder::default()
        .build(&mut v, &SiteConfig::default())
        .expect("site with mid-doc import and read_text builds cleanly");
    let html = String::from_utf8(out.files[Path::new("index.html")].clone()).unwrap();
    assert!(html.contains("<del>struck</del>"), "html: {html}");
    assert!(html.contains("<ol start=\"3\">"), "html: {html}");
    assert!(html.contains("<th style=\"text-align:left\">L</th>"), "html: {html}");
    assert!(html.contains("<th style=\"text-align:center\">C</th>"), "html: {html}");
    assert!(html.contains("<th style=\"text-align:right\">R</th>"), "html: {html}");
    assert!(html.contains("<td style=\"text-align:right\">c</td>"), "html: {html}");
    assert!(html.contains("<u>Hidden text payload</u>"), "html: {html}");
}

#[test]
fn single_block_document_attrs_do_not_leak_into_page_title_or_html() {
    let meta = r#"
struct Wide;
struct Agent { human: Bool = false }
"#;
    let mut v = vault(&[
        ("modules/meta.not", meta),
        (
            "templates/page.html",
            "TITLE={{ page.title }}|DOC_ATTRS={{ page.attrs | json_encode() }}|HTML={{ page.html | safe }}",
        ),
        (
            "content/only_block.md",
            "@{ title: \"fig-title\", class: \"fig\" }\nSingle paragraph.\n",
        ),
        (
            "content/both.md",
            "@!Page { title: \"Real Doc\" }\n@!meta.Wide\n#import \"notist/ssg\": Page\n#import \"../modules/meta.not\" as meta\n\n@meta.Agent { human: true }\n@{ title: \"fig-title\", class: \"fig\" }\nSingle paragraph.\n",
        ),
    ]);

    let out = Builder::default()
        .build(&mut v, &SiteConfig::default())
        .expect("site builds cleanly");

    // 1. Single-block doc WITHOUT `@!` must NOT read block's `title: "fig-title"` as `page.title`
    let only_block_html =
        String::from_utf8(out.files[Path::new("only_block.html")].clone()).unwrap();
    assert!(
        only_block_html.contains("<title>only_block"),
        "expected file-stem title `only_block`, got: {only_block_html}"
    );
    assert!(
        !only_block_html.contains("fig-title"),
        "single-block attr leaked into page metadata or HTML: {only_block_html}"
    );
    assert!(
        only_block_html.contains(r#"<p class="fig">Single paragraph.</p>"#),
        "block html: {only_block_html}"
    );

    // 2. Single-block doc WITH `@!{ title: "Real Doc" }` and `@{ title: "fig-title" }`
    let both_html = String::from_utf8(out.files[Path::new("both.html")].clone()).unwrap();
    assert!(
        both_html.contains("<title>Real Doc"),
        "expected Real Doc title: {both_html}"
    );
    assert!(
        !both_html.contains("fig-title"),
        "block title must not overwrite doc title or leak into HTML: {both_html}"
    );
    assert!(
        !both_html.contains("human"),
        "typed struct attr must not leak into HTML: {both_html}"
    );
    assert!(
        both_html.contains(r#"<p class="fig">Single paragraph.</p>"#),
        "block html: {both_html}"
    );
}

#[test]
fn builtin_notist_ssg_page_struct_and_fallback_defaults() {
    let mut v = vault(&[
        (
            "templates/page.tera",
            "DEFAULT|TITLE={{ page.title }}|ATTRS={{ page.attrs | json_encode() }}",
        ),
        (
            "templates/custom.tera",
            "CUSTOM|TITLE={{ page.title }}|DRAFT={{ page.attrs.draft }}",
        ),
        (
            "content/custom_page.md",
            "@!Page { title: \"Protocol Page\", template: \"custom\", draft: true }\n#import \"notist/ssg\": Page\n\nBody.\n",
        ),
        (
            "content/fallback_page.md",
            "@!ssg.Page { draft: false }\n#import \"notist/ssg\" as ssg\n\n# Heading Title\n",
        ),
    ]);

    // Default build excludes `draft: true` pages.
    let out_default = Builder::default()
        .build(&mut v, &SiteConfig::default())
        .expect("notist/ssg Page builds cleanly");
    assert!(
        !out_default.files.contains_key(Path::new("custom_page.html")),
        "draft page must be excluded by default"
    );
    let fallback_html = html(&out_default, "fallback_page.html");
    assert!(
        fallback_html.starts_with("DEFAULT|TITLE=Heading Title|"),
        "expected Heading Title + default template fallback, got: {fallback_html}"
    );
    assert!(fallback_html.contains("\"draft\":false"));

    // Opting in with `include_drafts: true` includes the draft page.
    let out_drafts = Builder::default()
        .build(
            &mut v,
            &SiteConfig {
                include_drafts: true,
                ..SiteConfig::default()
            },
        )
        .expect("notist/ssg Page with drafts builds cleanly");
    let custom_html = html(&out_drafts, "custom_page.html");
    assert_eq!(custom_html, "CUSTOM|TITLE=Protocol Page|DRAFT=true");
}

#[test]
fn page_description_and_builtin_exp_agents_work_together_in_ssg() {
    // 1. Custom template verifying `page.description` for typed, stacked, omitted, and anonymous docs,
    //    plus simultaneous imports of `notist/ssg` and `notist/exp/agents`.
    let mut v = vault(&[
        (
            "templates/page.tera",
            "TITLE={{ page.title }}|DESC={{ page.description }}|HAS_DESC={% if page.description %}yes{% else %}no{% endif %}|HTML={{ page.html | safe }}",
        ),
        (
            "content/with_desc.md",
            r#"#import "notist/ssg": Page
#import "notist/exp/agents": Human, Readonly, Note
@!Page { title: "Agent Guide", description: "Guides & <rules> for agents" }
@!Human
@!Note("Human-maintained guide")

@Readonly
# Agent Guide

@Note("Keep exact wording")
Hello world.
"#,
        ),
        (
            "content/stacked.md",
            r#"#import "notist/ssg": Page
@!Page { title: "First", description: "First desc" }
@!Page { description: "Second desc" }
@!Page { title: "Final" }

Stacked body.
"#,
        ),
        (
            "content/omitted.md",
            r#"#import "notist/ssg": Page
@!Page { title: "Omitted" }

No description.
"#,
        ),
        (
            "content/anonymous.md",
            r#"@!{ description: "Ignored anonymous" }

# Anonymous Page
"#,
        ),
    ]);

    let out = Builder::default()
        .build(&mut v, &SiteConfig::default())
        .expect("SSG build with Page.description and notist/exp/agents succeeds");

    let with_desc = html(&out, "with_desc.html");
    assert!(
        with_desc.starts_with(
            "TITLE=Agent Guide|DESC=Guides &amp; &lt;rules&gt; for agents|HAS_DESC=yes|"
        ),
        "unexpected with_desc html: {with_desc}"
    );
    assert!(with_desc.contains("Hello world."));

    let stacked = html(&out, "stacked.html");
    assert!(
        stacked.starts_with("TITLE=Final|DESC=Second desc|HAS_DESC=yes|"),
        "unexpected stacked html: {stacked}"
    );

    let omitted = html(&out, "omitted.html");
    assert!(
        omitted.starts_with("TITLE=Omitted|DESC=|HAS_DESC=no|"),
        "unexpected omitted html: {omitted}"
    );

    let anon = html(&out, "anonymous.html");
    assert!(
        anon.starts_with("TITLE=Anonymous Page|DESC=|HAS_DESC=no|"),
        "anonymous @!{{ description }} must not populate page.description: {anon}"
    );

    // 2. Built-in default template emits `<meta name="description">` only when non-empty.
    let mut default_vault = vault(&[
        (
            "content/described.md",
            "#import \"notist/ssg\": Page\n@!Page { title: \"Described\", description: \"A & B\" }\n\nBody.\n",
        ),
        (
            "content/plain.md",
            "#import \"notist/ssg\": Page\n@!Page { title: \"Plain\" }\n\nBody.\n",
        ),
    ]);
    let default_out = Builder::default()
        .build(&mut default_vault, &SiteConfig::default())
        .expect("default template build succeeds");
    let described_html = html(&default_out, "described.html");
    assert!(
        described_html.contains(r#"<meta name="description" content="A &amp; B">"#),
        "expected escaped meta description, got: {described_html}"
    );
    let plain_html = html(&default_out, "plain.html");
    assert!(
        !plain_html.contains(r#"name="description""#),
        "empty description must not emit meta tag: {plain_html}"
    );
}

#[test]
fn package_components_discovery_overrides_assets_and_non_leak() {
    let mut v = vault(&[
        (
            "Notist.toml",
            "[package]\nname = \"site\"\n\n[dependencies]\nwidgetpkg = { path = \"packages/widgetpkg\" }\n",
        ),
        (
            "packages/widgetpkg/Notist.toml",
            "[package]\nname = \"widgetpkg\"\n\n[[component]]\nname = \"chart\"\npath = \"dist/custom_chart.js\"\n",
        ),
        (
            "packages/widgetpkg/lib.not",
            "\
fn card(label: String) -> Block;
fn badge(text: String) -> Inline;
fn chart(title: String) -> Block;
",
        ),
        (
            "packages/widgetpkg/components/card.js",
            "import './shared.js'; export default class Card extends HTMLElement {}",
        ),
        (
            "packages/widgetpkg/components/badge/index.js",
            "export default class Badge extends HTMLElement {}",
        ),
        (
            "packages/widgetpkg/components/shared.js",
            "export const theme = 'dark';",
        ),
        (
            "packages/widgetpkg/dist/custom_chart.js",
            "import './chart_core.js'; export default class Chart extends HTMLElement {}",
        ),
        (
            "packages/widgetpkg/dist/chart_core.js",
            "export const v = 1;",
        ),
        ("packages/widgetpkg/tests/spec.js", "console.log('leak');"),
        ("packages/widgetpkg/README.md", "# Private Readme"),
        ("packages/widgetpkg/src/internal.js", "export const secret = 1;"),
        (
            "modules/reexport.not",
            "import \"widgetpkg\" as wp;\nfn make_chart(t: String) -> Block { wp.chart(t) }\n",
        ),
        (
            "content/index.md",
            "\
#import \"widgetpkg\" as w
#import \"../modules/reexport.not\" as r

#w.card(\"Alpha\")
Hello #w.badge(\"v1\").
#r.make_chart(\"Sales\")
",
        ),
    ]);

    let out = Builder::default()
        .build(&mut v, &SiteConfig::default())
        .expect("package components build cleanly");

    let pkg_id = notist::PackageId::path("packages/widgetpkg");
    let slug = notist::package_slug(&pkg_id, "widgetpkg");
    let card_tag = format!("notist-{slug}-card");
    let badge_tag = format!("notist-{slug}-badge");
    let chart_tag = format!("notist-{slug}-chart");

    let page = html(&out, "index.html");
    assert!(page.contains(&format!("<{card_tag} ")), "page: {page}");
    assert!(page.contains(&format!("<{badge_tag} ")), "page: {page}");
    assert!(page.contains(&format!("<{chart_tag} ")), "page: {page}");

    let reg = html(&out, "_notist/components.js");
    assert!(reg.contains(&format!("_notist/pkgs/{slug}/components/card.js"))
        || reg.contains(&format!("pkgs/{slug}/components/card.js")), "reg: {reg}");
    assert!(reg.contains(&format!("pkgs/{slug}/components/badge/index.js")), "reg: {reg}");
    assert!(reg.contains(&format!("pkgs/{slug}/dist/custom_chart.js")), "reg: {reg}");
    assert!(reg.contains(&format!("customElements.define(\"{card_tag}\"")), "reg: {reg}");
    assert!(reg.contains(&format!("customElements.define(\"{badge_tag}\"")), "reg: {reg}");
    assert!(reg.contains(&format!("customElements.define(\"{chart_tag}\"")), "reg: {reg}");

    // Entire `components/` tree + `dist/` parent dir for `[[component]]` travel; `tests/`, `README.md`, `src/` never leak!
    assert!(out.files.contains_key(Path::new(&format!("_notist/pkgs/{slug}/components/card.js"))));
    assert!(out.files.contains_key(Path::new(&format!("_notist/pkgs/{slug}/components/shared.js"))));
    assert!(out.files.contains_key(Path::new(&format!("_notist/pkgs/{slug}/components/badge/index.js"))));
    assert!(out.files.contains_key(Path::new(&format!("_notist/pkgs/{slug}/dist/custom_chart.js"))));
    assert!(out.files.contains_key(Path::new(&format!("_notist/pkgs/{slug}/dist/chart_core.js"))));

    for key in out.files.keys() {
        let s = key.to_string_lossy();
        assert!(!s.contains("tests/"), "unexpected leaked test file: {s}");
        assert!(!s.contains("README"), "unexpected leaked readme: {s}");
        assert!(!s.contains("src/internal"), "unexpected leaked src file: {s}");
    }
}

#[test]
fn package_component_ambiguity_and_missing_override_errors() {
    // 1. Ambiguity error when both `components/dup.js` and `components/dup/index.js` exist
    let mut amb_vault = vault(&[
        (
            "Notist.toml",
            "[package]\nname = \"amb\"\n",
        ),
        ("lib.not", "fn dup() -> Block;\n"),
        ("components/dup.js", "export default class A extends HTMLElement {}"),
        ("components/dup/index.js", "export default class B extends HTMLElement {}"),
        ("content/index.md", "# Doc\n"),
    ]);
    let err = Builder::default()
        .build(&mut amb_vault, &SiteConfig::default())
        .unwrap_err();
    assert!(
        err.to_string().contains("ambiguous component `dup`"),
        "expected ambiguity error, got: {err}"
    );

    // 2. Missing `[[component]].path` is a hard error (never falls back to `components/foo.js`)
    let mut missing_vault = vault(&[
        (
            "Notist.toml",
            "[package]\nname = \"miss\"\n\n[[component]]\nname = \"foo\"\npath = \"dist/missing.js\"\n",
        ),
        ("lib.not", "fn foo() -> Block;\n"),
        ("components/foo.js", "export default class Foo extends HTMLElement {}"),
        ("content/index.md", "# Doc\n"),
    ]);
    let err = Builder::default()
        .build(&mut missing_vault, &SiteConfig::default())
        .unwrap_err();
    assert!(
        err.to_string().contains("dist/missing.js"),
        "expected missing component override error, got: {err}"
    );
}

#[test]
fn path_package_extensionless_submodules_and_ambiguity_in_ssg() {
    let mut v = vault(&[
        (
            "Notist.toml",
            "[package]\nname = \"site\"\n\n[dependencies]\nui = { path = \"packages/ui\" }\n",
        ),
        ("packages/ui/Notist.toml", "[package]\nname = \"ui\"\n"),
        (
            "packages/ui/lib.not",
            "fn label() -> Inline { text(\"root\") }\n",
        ),
        (
            "packages/ui/card.not",
            "fn badge() -> Inline { text(\"card-sub\") }\n",
        ),
        (
            "packages/ui/layout/grid/lib.not",
            "fn grid_tag() -> Inline { text(\"grid-nested\") }\n",
        ),
        (
            "packages/ui/dup.not",
            "fn which() -> Inline { text(\"file\") }\n",
        ),
        (
            "packages/ui/dup/lib.not",
            "fn which() -> Inline { text(\"dir\") }\n",
        ),
        (
            "content/index.md",
            "\
#import \"ui\" as ui
#import \"ui/card\" as card
#import \"ui/layout/grid\" as grid
#import \"ui/dup.not\" as dup_file
#import \"ui/dup/lib.not\" as dup_dir

#ui.label()|#card.badge()|#grid.grid_tag()|#dup_file.which()|#dup_dir.which()
",
        ),
    ]);

    let out = Builder::default()
        .build(&mut v, &SiteConfig::default())
        .expect("path package submodules build cleanly");
    let page = html(&out, "index.html");
    assert!(
        page.contains("root|card-sub|grid-nested|file|dir"),
        "unexpected rendered page: {page}"
    );

    // Ambiguous extensionless `ui/dup` fails with a clear ambiguity error.
    let mut amb_vault = vault(&[
        (
            "Notist.toml",
            "[package]\nname = \"site\"\n\n[dependencies]\nui = { path = \"packages/ui\" }\n",
        ),
        ("packages/ui/Notist.toml", "[package]\nname = \"ui\"\n"),
        ("packages/ui/lib.not", ""),
        ("packages/ui/dup.not", "fn which() -> String { \"file\" }\n"),
        (
            "packages/ui/dup/lib.not",
            "fn which() -> String { \"dir\" }\n",
        ),
        (
            "content/index.md",
            "#import \"ui/dup\" as d\n\n#d.which()\n",
        ),
    ]);
    let err = Builder::default()
        .build(&mut amb_vault, &SiteConfig::default())
        .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("ambiguous") && msg.contains("dup.not") && msg.contains("dup/lib.not"),
        "expected ambiguity diagnostic, got: {msg}"
    );
}
