use notist::MemoryResources;
use notist_ssg::Vault;
mod support;
use notist_ssg::{BuildOutput, Error, SiteConfig};
use std::path::Path;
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
fn fail(files: &[(&str, &str)]) -> Error {
    build(
        &mut Vault::new(resources(files)),
        &book_config("target/book"),
    )
    .unwrap_err()
}
fn html(site: &BuildOutput, path: &str) -> String {
    String::from_utf8(site.files[Path::new(path)].clone()).unwrap()
}
fn section<'a>(output: &'a str, marker: &str) -> &'a str {
    output
        .split(marker)
        .nth(1)
        .unwrap()
        .split("</nav>")
        .next()
        .unwrap()
}

fn branch_open(output: &str, title: &str) -> bool {
    let navigation = section(output, "id=\"book-nav\"");
    let label = navigation.find(&format!(">{title}</")).unwrap();
    let opening = navigation[label..].split_once("<details").unwrap().1;
    opening.split('>').next().unwrap().contains(" open")
}

#[test]
fn markdown_summary_discovers_directories_and_supports_collapsed_branches() {
    for marker in ["-", "*", "+"] {
        let summary = format!(
            "#import \"notist/ssg/book\": Collapsed\n\n# Summary\n\n[Home](README.md)\n\n# Archive\n\n{marker} @Collapsed[History](_logs/)\n{marker} [Pinned](_logs/entry10.md)\n"
        );
        let site = render(&[
            ("README.md", "# Home"),
            ("_logs/entry10.md", "# Ten"),
            ("_logs/entry2.md", "# Two"),
            ("_logs/entry3.md", "# Three"),
            ("unlisted.md", "#missing[]"),
            ("SUMMARY.md", &summary),
        ]);
        assert_eq!(
            site.pages
                .iter()
                .map(|page| page.title.as_str())
                .collect::<Vec<_>>(),
            ["Home", "Two", "Three", "Ten"]
        );
        assert!(!branch_open(&html(&site, "index.html"), "History"));
        assert!(branch_open(
            &html(&site, "_logs/entry2/index.html"),
            "History"
        ));
        assert!(!site.files.contains_key(Path::new("SUMMARY/index.html")));
    }
}

#[test]
fn markdown_summary_is_loaded_outside_page_filters_in_build_and_serve() {
    for config in [
        SiteConfig {
            include: vec!["README.md".into()],
            ..book_config("public")
        },
        SiteConfig {
            exclude: vec!["SUMMARY.md".into()],
            ..book_config("public")
        },
    ] {
        for recover in [false, true] {
            let mut vault = Vault::new(resources(&[
                ("README.md", "# Body title"),
                ("unlisted.md", "#missing[]"),
                ("SUMMARY.md", "# Summary\n\n- [Declared title](README.md)"),
            ]));
            let site = if recover {
                serve(&mut vault, &config)
            } else {
                build(&mut vault, &config)
            }
            .unwrap();
            assert_eq!(site.pages.len(), 1);
            assert!(html(&site, "index.html").contains(">Declared title</span>"));
            assert!(!site.files.contains_key(Path::new("SUMMARY/index.html")));
        }
    }
}

#[test]
fn markdown_summary_reports_structural_errors_at_its_own_source() {
    for summary in [
        "# Summary\n\n- [Missing](missing.md)",
        "# Summary\n\n- [Home](README.md)\n- [Again](README.md)",
        "# Summary\n\nUnrelated paragraph\n\n- [Home](README.md)",
        "# Summary\n\n1. [Home](README.md)",
        "# Summary\n\n- [Outside](../outside.md)",
    ] {
        let error = fail(&[("README.md", "# Home"), ("SUMMARY.md", summary)]);
        let Error::Diagnostics(errors) = error else {
            panic!("expected source diagnostics: {error}")
        };
        assert!(!errors.is_empty());
        assert!(
            errors
                .iter()
                .all(|error| error.path == Path::new("/vault/SUMMARY.md")
                    && error.source == summary
                    && usize::from(error.diagnostic.span.end()) <= summary.len()),
            "{errors:?}"
        );
    }
}

#[test]
fn collapsed_branches_open_only_for_current_descendants_and_other_branches_default_open() {
    let site = render(&[
        ("README.md", "# Home"),
        ("guide/README.md", "# Guide"),
        ("guide/a.md", "# A"),
        ("_logs/README.md", "# Logs"),
        ("_logs/old.md", "# Old"),
        ("_logs/2026/new.md", "# New"),
        (
            "SUMMARY.md",
            "#import \"notist/ssg/book\": Collapsed\n\n- [Home](README.md)\n- [Guide](guide/)\n- @Collapsed[History](_logs/)\n  - @Collapsed[Year](_logs/2026/)",
        ),
    ]);
    let home = html(&site, "index.html");
    assert!(branch_open(&home, "Guide"));
    assert!(!branch_open(&home, "History"));
    assert!(!branch_open(&home, "Year"));
    let log_home = html(&site, "_logs/index.html");
    assert!(!branch_open(&log_home, "History"));
    assert!(!branch_open(&log_home, "Year"));
    let old = html(&site, "_logs/old/index.html");
    assert!(branch_open(&old, "History"));
    assert!(!branch_open(&old, "Year"));
    let new = html(&site, "_logs/2026/new/index.html");
    assert!(branch_open(&new, "History"));
    assert!(branch_open(&new, "Year"));
    assert!(branch_open(&new, "Guide"));
}

#[test]
fn collapsing_applies_to_explicit_pages_unlinked_chapters_and_drafts_without_changing_page_order() {
    let files = [
        ("README.md", "# Home"),
        ("a.md", "# A"),
        ("b.md", "# B"),
        ("c.md", "# C"),
        ("d.md", "# D"),
        ("e.md", "# E"),
        (
            "SUMMARY.md",
            "#import \"notist/ssg/book\": Collapsed\n\n- [Home](README.md)\n- @Collapsed[A](a.md)\n  - [B](b.md)\n- @Collapsed\n  Group\n  - [C](c.md)\n- @Collapsed[Draft]()\n  - [D](d.md)\n- [Open group]()\n  - [E](e.md)",
        ),
    ];
    let site = render(&files);
    assert_eq!(
        site.pages
            .iter()
            .map(|page| page.title.as_str())
            .collect::<Vec<_>>(),
        ["Home", "A", "B", "C", "D", "E"]
    );
    let home = html(&site, "index.html");
    for title in ["A", "Group", "Draft"] {
        assert!(!branch_open(&home, title), "{title}");
    }
    assert!(branch_open(&home, "Open group"));
    assert!(!branch_open(&html(&site, "a/index.html"), "A"));
    for (path, title) in [
        ("b/index.html", "A"),
        ("c/index.html", "Group"),
        ("d/index.html", "Draft"),
    ] {
        assert!(branch_open(&html(&site, path), title), "{path}");
    }
}

#[test]
fn legacy_anonymous_collapsed_keys_are_ignored_in_favor_of_typed_protocol() {
    let summary = "- [Home](README.md)\n- @{ collapsed: true }[History](_logs/)\n  - [A](_logs/a.md)";
    let site = render(&[
        ("README.md", "# Home"),
        ("_logs/a.md", "# A"),
        ("SUMMARY.md", summary),
    ]);
    // Legacy anonymous `@{ collapsed: true }` is ignored; branch remains open by default.
    assert!(branch_open(&html(&site, "index.html"), "History"));
}

#[test]
fn declared_structure_orders_pages_and_chapters_without_pages() {
    let site = render(&[
        ("README.md", "# Home"),
        ("b.md", "# B"),
        ("c/d.md", "# D"),
        ("a.md", "# A"),
        (
            "SUMMARY.md",
            "# 站点结构\n\n- [Home](README.md)\n- [Bee](b.md)\n- Group\n  - [D](c/d.md)\n  - [A](a.md)\n- [Draft]()",
        ),
    ]);
    assert_eq!(
        site.pages
            .iter()
            .map(|page| page.title.as_str())
            .collect::<Vec<_>>(),
        ["Home", "B", "D", "A"]
    );
    assert!(!site.files.contains_key(Path::new("SUMMARY/index.html")));

    let home = html(&site, "index.html");
    let navigation = section(&home, "id=\"book-nav\"");
    assert!(navigation.contains("aria-current=\"page\""));
    assert!(navigation.contains(">Bee</span>"), "{navigation}");
    assert!(
        navigation.contains("<span class=\"nav-chapter\"><span class=\"nav-title\">Group</span>")
    );
    assert!(navigation.contains("class=\"nav-draft\" role=\"link\" aria-disabled=\"true\""));
    assert!(home.contains("rel=\"next\" href=\"b/\""), "{home}");

    let page = html(&site, "c/d/index.html");
    assert!(page.contains("rel=\"prev\" href=\"../../b/\""), "{page}");
    assert!(page.contains("rel=\"next\" href=\"../../a/\""));
    let breadcrumbs = section(&page, "class=\"breadcrumbs\"");
    assert!(!breadcrumbs.contains(">Home</a>"), "{breadcrumbs}");
    assert!(breadcrumbs.contains(">Group</span>"), "{breadcrumbs}");
}

#[test]
fn plain_list_entries_keep_labels_and_hierarchy_in_both_summary_formats() {
    let native = "#import \"notist/ssg/book\": Collapsed\n\n# 目录\n\n- [架构](architecture.md)\n- 玩法设计\n  - [Demo 策划案](gameplay/demo.md)\n  - [多层地形与物流规则](gameplay/rules.md)\n- 资产与表现\n  - 模型\n    - [建筑模型管线](assets/models.md)\n- 测试与发布\n  - [综合工厂验收](testing/check.md)\n\n---\n\n# 附录\n\n- @Collapsed\n  Notist 组件\n  - [组件](components/widget.md)\n- 空章节\n- [草稿]()";
    let markdown = native
        .replace("# 目录", "# 目录")
        .replace("# 附录", "# 附录");
    for (name, summary) in [("SUMMARY.md", native), ("SUMMARY.md", markdown.as_str())] {
        let mut config = book_config("public");
        overlay(&mut config, "theme");
        let site = build(&mut Vault::new(resources(&[
            ("architecture.md", "# Architecture"),
            ("gameplay/demo.md", "# Demo"),
            ("gameplay/rules.md", "# Rules"),
            ("assets/models.md", "# Models"),
            ("testing/check.md", "# Check"),
            ("components/widget.md", "# Widget"),
            (name, summary),
            ("theme/templates/page.tera", "{% for node in navigation %}{{<tree node={node} ancestors={book.ancestors}/>}}{% endfor %}|{% for crumb in breadcrumbs %}[{{crumb.title}}]{% endfor %}|{% if previous %}{{previous.title}}{% endif %}>{% if next %}{{next.title}}{% endif %}"),
            ("theme/templates/tree.tera", "{% component tree(node, ancestors) %}[{{node.kind}}:{{node.title}}:{{node.expanded or node.id in ancestors}}{% for child in node.children %}{{<tree node={child} ancestors={ancestors}/>}}{% endfor %}]{% endcomponent tree %}"),
        ])), &config).unwrap();
        let architecture = html(&site, "architecture/index.html");
        assert!(architecture.starts_with("[chapter:架构:true][chapter:玩法设计:true[chapter:Demo 策划案:true][chapter:多层地形与物流规则:true]][chapter:资产与表现:true[chapter:模型:true[chapter:建筑模型管线:true]]][chapter:测试与发布:true[chapter:综合工厂验收:true]][separator::true][part:附录:true][chapter:Notist 组件:false[chapter:组件:true]][chapter:空章节:true][draft:草稿:true]"), "{name}: {architecture}");
        let rules = html(&site, "gameplay/rules/index.html");
        assert!(
            rules.ends_with("|[玩法设计][多层地形与物流规则]|Demo>Models"),
            "{name}: {rules}"
        );
        let widget = html(&site, "components/widget/index.html");
        assert!(
            widget.contains("[chapter:Notist 组件:true[chapter:组件:true]]"),
            "{name}: {widget}"
        );
        assert_eq!(
            site.pages
                .iter()
                .map(|page| page.title.as_str())
                .collect::<Vec<_>>(),
            ["Architecture", "Demo", "Rules", "Models", "Check", "Widget"]
        );
        assert!(!site.files.contains_key(Path::new("SUMMARY/index.html")));
    }
}

#[test]
fn root_page_keeps_its_declared_peers_children_and_position() {
    for (summary, navigation, titles) in [
        (
            "#import \"notist/ssg/book\": Collapsed\n\n- @Collapsed[Home](README.md)\n  - [Intro](intro.md)\n- Guide\n  - [Start](guide/start.md)\n- [Last](last.md)",
            "[Home:(Intro)][Guide:(Start)][Last:]",
            vec!["Home body", "Intro body", "Start body", "Last body"],
        ),
        (
            "#import \"notist/ssg/book\": Collapsed\n\n- Guide\n  - [Start](guide/start.md)\n- @Collapsed[Home](README.md)\n  - [Intro](intro.md)\n- [Last](last.md)",
            "[Guide:(Start)][Home:(Intro)][Last:]",
            vec!["Start body", "Home body", "Intro body", "Last body"],
        ),
    ] {
        let mut config = book_config("public");
        config.title = "Book title".into();
        overlay(&mut config, "theme");
        let site = build(&mut Vault::new(resources(&[
            ("README.md", "# Home body"),
            ("intro.md", "# Intro body"),
            ("guide/start.md", "# Start body"),
            ("last.md", "# Last body"),
            ("SUMMARY.md", summary),
            ("theme/templates/page.tera", "{% for node in navigation %}[{{node.title}}:{% for child in node.children %}({{child.title}}){% endfor %}]{% endfor %}|{% for crumb in breadcrumbs %}[{{crumb.title}}]{% endfor %}|{% for node in navigation %}{% if node.url %}{{node.title}}={{node.expanded or node.id in book.ancestors}};{% endif %}{% endfor %}"),
        ])), &config).unwrap();
        assert_eq!(
            site.pages
                .iter()
                .map(|page| page.title.as_str())
                .collect::<Vec<_>>(),
            titles
        );
        let start = html(&site, "guide/start/index.html");
        assert!(
            start.starts_with(&format!("{navigation}|[Guide][Start]|")),
            "{start}"
        );
        assert!(start.contains("Home=false;"), "{start}");
        let intro = html(&site, "intro/index.html");
        assert!(
            intro.starts_with(&format!("{navigation}|[Home][Intro]|")),
            "{intro}"
        );
        assert!(intro.contains("Home=true;"), "{intro}");
        let last = html(&site, "last/index.html");
        assert!(last.starts_with(&format!("{navigation}|[Last]|")), "{last}");
    }
}

#[test]
fn mdbook_summary_supports_parts_prefix_suffix_drafts_and_separators() {
    let native = "# Summary\n\n[Introduction](README.md)\n[Preface](preface.md)\n\n---\n\n# User guide\n\n- [Installation](install.md)\n- [Guide](guide.md)\n  - [Advanced](advanced.md)\n  - [Draft]()\n\n## Ignored heading\n\n---\n\n# Reference guide\n\n- [Reference](reference.md)\n\n---\n\n[Contributors](thanks.md)\n\n[License](license.md)\n\n---";
    let markdown = native.replace("## ", "## ").replace("# ", "# ");
    for (name, summary) in [("SUMMARY.md", native), ("SUMMARY.md", markdown.as_str())] {
        let mut config = book_config("public");
        overlay(&mut config, "theme");
        let site = build(&mut Vault::new(resources(&[
        ("README.md", "# Introduction body"),
        ("preface.md", "# Preface body"),
        ("install.md", "# Installation body"),
        ("guide.md", "# Guide body"),
        ("advanced.md", "# Advanced body"),
        ("reference.md", "# Reference body"),
        ("thanks.md", "# Contributors body"),
        ("license.md", "# License body"),
        (name, summary),
        ("theme/templates/page.tera", "{% for node in navigation %}[{{node.kind}}:{{node.title}}{% for child in node.children %}({{child.kind}}:{{child.title}}){% endfor %}]{% endfor %}|{% for crumb in breadcrumbs %}[{{crumb.title}}]{% endfor %}|{% if previous %}{{previous.title}}{% endif %}>{% if next %}{{next.title}}{% endif %}"),
    ])), &config).unwrap();
        let home = html(&site, "index.html");
        let expected = "[chapter:Introduction][chapter:Preface][separator:][part:User guide][chapter:Installation][chapter:Guide(chapter:Advanced)(draft:Draft)][separator:][part:Reference guide][chapter:Reference][separator:][chapter:Contributors][chapter:License][separator:]";
        assert!(home.starts_with(expected), "{home}");
        assert!(!home.contains("Summary"));
        assert!(!home.contains("Ignored heading"));
        let advanced = html(&site, "advanced/index.html");
        assert!(advanced.contains("|[Guide][Advanced]|"), "{advanced}");
        assert!(
            advanced.ends_with("|Guide body>Reference body"),
            "{advanced}"
        );
        assert_eq!(
            site.pages
                .iter()
                .map(|page| page.title.as_str())
                .collect::<Vec<_>>(),
            [
                "Introduction body",
                "Preface body",
                "Installation body",
                "Guide body",
                "Advanced body",
                "Reference body",
                "Contributors body",
                "License body"
            ]
        );
    }
}

#[test]
fn chapter_labels_and_order_follow_lists_parts_and_directory_discovery() {
    let mut config = book_config("public");
    overlay(&mut config, "theme");
    let site = build(&mut Vault::new(resources(&[
        ("README.md", "# Introduction"),
        ("guide/README.md", "# Guide"),
        ("guide/a.md", "# A"),
        ("guide/b.md", "# B"),
        ("end.md", "# End"),
        ("SUMMARY.md", "# Summary\n\n[Introduction](README.md)\n\n# Guide\n\n- [Guide](guide/)\n\n---\n\n- [Draft]()\n\n# Reference\n\n- [End](end.md)"),
        ("theme/templates/page.tera", "{% for node in navigation %}[{{node.title}}{% for child in node.children %}({{child.title}}){% endfor %}]{% endfor %}"),
    ])), &config).unwrap();
    assert_eq!(
        html(&site, "index.html"),
        "[Introduction][Guide][Guide(A)(B)][][Draft][Reference][End]"
    );
}

#[test]
fn directory_chapters_keep_their_hierarchy_with_or_without_home_pages() {
    for has_home in [false, true] {
        let mut files = vec![
            ("README.md", "# Home"),
            ("_logs/old.md", "# Old"),
            ("_logs/2026/new.md", "# New"),
            ("empty/placeholder.txt", "Not a chapter"),
            ("after.md", "# After"),
            (
                "SUMMARY.md",
                "# Summary\n\n[Home](README.md)\n\n- [History](_logs/)\n- [Empty](empty/)\n- [After](after.md)",
            ),
            (
                "theme/templates/page.tera",
                "{% for node in navigation %}{{<tree node={node}/>}}{% endfor %}|{% for crumb in breadcrumbs %}[{{crumb.kind}}:{{crumb.title}}]{% endfor %}",
            ),
            (
                "theme/templates/tree.tera",
                "{% component tree(node) %}[{{node.kind}}:{{node.title}}:{% if node.url %}linked{% else %}unlinked{% endif %}{% for child in node.children %}{{<tree node={child}/>}}{% endfor %}]{% endcomponent tree %}",
            ),
        ];
        if has_home {
            files.extend([
                ("_logs/README.md", "# Logs home"),
                ("_logs/2026/README.md", "# 2026"),
            ]);
        }
        let mut config = book_config("public");
        overlay(&mut config, "theme");
        let site = build(&mut Vault::new(resources(&files)), &config).unwrap();
        let link = if has_home { "linked" } else { "unlinked" };
        let expected = format!(
            "[chapter:Home:linked][chapter:History:{link}[chapter:2026:{link}[chapter:New:linked]][chapter:Old:linked]][chapter:Empty:unlinked][chapter:After:linked]"
        );
        let home = html(&site, "index.html");
        assert!(home.starts_with(&expected), "{home}");
        let child = html(&site, "_logs/2026/new/index.html");
        assert!(
            child.ends_with("|[chapter:History][chapter:2026][chapter:New]"),
            "{child}"
        );
        assert_eq!(
            site.files.contains_key(Path::new("_logs/index.html")),
            has_home
        );
        assert!(!site.files.contains_key(Path::new("empty/index.html")));
    }
}

#[test]
fn invalid_summary_phase_transitions_and_blocks_report_source_diagnostics() {
    for (summary, message) in [
        (
            "- [Home](README.md)\n\n[After](after.md)\n\n- [Again](again.md)",
            "chapter lists cannot follow suffix chapters",
        ),
        (
            "- [Home](README.md)\n\n[After](after.md)\n\n# Too late",
            "part titles cannot follow suffix chapters",
        ),
        (
            "[Directory](guide/)\n\n- [Home](README.md)",
            "must reference a single document",
        ),
        ("1. [Home](README.md)", "use unordered markers"),
        (
            "# Summary\n\n```text\nUnexpected\n```\n\n- [Home](README.md)",
            "structure allows only",
        ),
        ("# Summary\n\n# Only a part\n\n---", "declares no entries"),
    ] {
        let error = fail(&[
            ("README.md", "# Home"),
            ("after.md", "# After"),
            ("again.md", "# Again"),
            ("guide/README.md", "# Guide"),
            ("SUMMARY.md", summary),
        ]);
        let Error::Diagnostics(errors) = error else {
            panic!("expected diagnostics: {error}")
        };
        assert!(
            errors
                .iter()
                .any(|error| error.path == Path::new("/vault/SUMMARY.md")
                    && error.diagnostic.message.contains(message)),
            "{summary}: {errors:?}"
        );
    }
}

#[test]
fn summary_selects_pages_before_analysis_and_route_validation() {
    let files = [
        ("README.md", "# Home"),
        ("a.md", "# A"),
        ("README.markdown", "# Unlisted root route collision"),
        ("a/README.md", "# Unlisted chapter route collision"),
        (
            "ai/broken.md",
            "#import \"missing.not\" as missing;\n#missing[]",
        ),
        ("_notist/private.md", "# Unlisted reserved route"),
        ("future.md", "#missing[]"),
        (
            "SUMMARY.md",
            "- [Home](README.md)\n- [A](a.md)\n- [Future]()",
        ),
    ];
    for recover in [false, true] {
        let mut vault = Vault::new(resources(&files));
        let config = book_config("target/book");
        let site = if recover {
            serve(&mut vault, &config)
        } else {
            build(&mut vault, &config)
        }
        .unwrap();
        assert_eq!(
            site.pages
                .iter()
                .map(|page| page.title.as_str())
                .collect::<Vec<_>>(),
            ["Home", "A"]
        );
        assert!(site.diagnostics.is_empty());
        for path in [
            "ai/broken/index.html",
            "_notist/private/index.html",
            "future/index.html",
        ] {
            assert!(!site.files.contains_key(Path::new(path)), "{path}");
        }
    }
}

#[test]
fn selected_routes_still_reject_collisions() {
    for summary in [
        "- [Home](README.md)\n- [A](a.md)\n- [Directory home](a/README.md)",
        "- [All](./)",
    ] {
        let error = fail(&[
            ("README.md", "# Home"),
            ("a.md", "# A"),
            ("a/README.md", "# Directory home"),
            ("SUMMARY.md", summary),
        ]);
        assert!(error.to_string().contains("route collision"), "{error}");
    }
}

#[test]
fn content_links_do_not_publish_unlisted_documents() {
    let site = render(&[
        ("README.md", "# Home\n\n[Private](ai/private.md)"),
        ("ai/private.md", "# Private"),
        ("SUMMARY.md", "- [Home](README.md)"),
    ]);
    assert!(
        site.warnings.iter().any(|error| {
            error.path == Path::new("/vault/README.md")
                && error.diagnostic.message.contains("not published")
        }),
        "{:?}",
        site.warnings
    );
    assert_eq!(site.pages.len(), 1);
    assert!(!site.files.contains_key(Path::new("ai/private/index.html")));
    assert!(html(&site, "index.html").contains("href=\"ai/private/\""));
}

#[test]
fn explicit_summary_pages_must_pass_include_and_exclude_filters() {
    for config in [
        SiteConfig {
            include: vec!["README.md".into()],
            ..book_config("public")
        },
        SiteConfig {
            exclude: vec!["ai/**".into()],
            ..book_config("public")
        },
    ] {
        let mut vault = Vault::new(resources(&[
            ("README.md", "# Home"),
            ("ai/private.md", "# Private"),
            (
                "SUMMARY.md",
                "- [Home](README.md)\n- [Private](ai/private.md)",
            ),
        ]));
        let error = build(&mut vault, &config).unwrap_err();
        assert!(
            error.to_string().contains("not a published page"),
            "{error}"
        );
    }
}

#[test]
fn structure_entries_validate_targets() {
    for (entry, message) in [
        ("- [Missing](none.md)", "not a published page"),
        ("- [Outside](../outside.md)", "outside Vault"),
        (
            "- [External](https://example.com)",
            "must reference a local document",
        ),
        (
            "- [Anchor](README.md#top)",
            "must not carry a query or fragment",
        ),
        (
            "- [Home](README.md)\n- [Again](README.md)",
            "duplicate structure entry",
        ),
    ] {
        let source = format!("# S\n\n{entry}");
        let error = fail(&[("README.md", "# Home"), ("SUMMARY.md", &source)]);
        let Error::Diagnostics(errors) = error else {
            panic!("expected source diagnostics: {error}")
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
                .all(|error| error.path == Path::new("/vault/SUMMARY.md")
                    && usize::from(error.diagnostic.span.end()) <= source.len())
        );
    }
}

#[test]
fn structure_is_data_not_code() {
    for (source, message) in [
        (
            "# S\n\nSome text\n\n- [Home](README.md)",
            "standalone links",
        ),
        (
            "- [A](a.md) extra\n\n- [Home](README.md)",
            "must be the whole label",
        ),
        (
            "- [A](a.md) [B](b.md)\n\n- [Home](README.md)",
            "at most one link",
        ),
        (
            "- one\n\n  two\n\n- [Home](README.md)",
            "at most one nested list",
        ),
    ] {
        let error = fail(&[
            ("README.md", "# Home"),
            ("a.md", "# A"),
            ("b.md", "# B"),
            ("SUMMARY.md", source),
        ]);
        let Error::Diagnostics(errors) = error else {
            panic!("expected source diagnostics: {error}")
        };
        assert!(
            errors
                .iter()
                .any(|error| error.diagnostic.message.contains(message)),
            "{source}: {errors:?}"
        );
    }
}

#[test]
fn the_structure_file_is_not_a_page() {
    let site = render(&[
        ("README.md", "# Home\n\n[S](SUMMARY.md)"),
        ("a.md", "# A"),
        ("SUMMARY.md", "- [Home](README.md)\n- [A](a.md)"),
    ]);
    assert!(
        site.warnings
            .iter()
            .any(|warning| warning.diagnostic.message.contains("not published"))
    );
    assert!(!site.files.contains_key(Path::new("SUMMARY/index.html")));
}

#[test]
fn directories_discover_recursive_natural_order_and_directory_home_pages() {
    let site = render(&[
        ("README.md", "# Home"),
        ("_logs/README.md", "# Log home"),
        ("_logs/entry10.md", "# Ten"),
        ("_logs/entry2.md", "# Two"),
        ("_logs/no-home/one.md", "# Archived"),
        ("_logs/part/README.md", "# Nested"),
        ("_logs/part/child.md", "# Child"),
        ("SUMMARY.md", "- [Home](README.md)\n- [History](_logs/)"),
    ]);
    let titles: Vec<_> = site.pages.iter().map(|page| page.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "Home", "Log home", "Two", "Ten", "Archived", "Nested", "Child"
        ]
    );
    let home = html(&site, "index.html");
    let navigation = section(&home, "id=\"book-nav\"");
    assert!(
        navigation.contains("href=\"_logs/\"") && navigation.contains(">History</span>"),
        "{navigation}"
    );
    assert!(!navigation.contains(">Log home</span>"), "{navigation}");
    let archived = html(&site, "_logs/no-home/one/index.html");
    let breadcrumbs = section(&archived, "class=\"breadcrumbs\"");
    assert!(breadcrumbs.contains(">History</a>"), "{breadcrumbs}");
    assert!(breadcrumbs.contains(">no-home</span>"), "{breadcrumbs}");
    assert!(archived.contains("rel=\"prev\" href=\"../../entry10/\""));
    assert!(archived.contains("rel=\"next\" href=\"../../part/\""));
}

#[test]
fn root_directory_discovery_without_a_label_matches_default_navigation() {
    let mut files = vec![
        ("README.md", "# Home"),
        ("guide/README.md", "# Guide"),
        ("guide/ch10.md", "# Ten"),
        ("guide/ch2.md", "# Two"),
        ("_logs/one.md", "# Log"),
    ];
    let default = render(&files);
    files.push(("SUMMARY.md", "- [](./)"));
    let declared = render(&files);
    assert_eq!(declared.files, default.files);
}

#[test]
fn explicit_pages_win_before_after_and_inside_directory_entries() {
    for (summary, expected) in [
        (
            "- [Home](README.md)\n- [History](_logs/)\n- Pinned\n  - [Featured](_logs/entry2.md)",
            vec!["Home", "Log home", "Ten", "Two"],
        ),
        (
            "- [Home](README.md)\n- Pinned\n  - [Featured](_logs/entry2.md)\n- [History](_logs/)",
            vec!["Home", "Two", "Log home", "Ten"],
        ),
        (
            "- [Home](README.md)\n- [History](_logs/)\n  - [Featured](_logs/entry10.md)",
            vec!["Home", "Log home", "Ten", "Two"],
        ),
    ] {
        let site = render(&[
            ("README.md", "# Home"),
            ("_logs/README.md", "# Log home"),
            ("_logs/entry2.md", "# Two"),
            ("_logs/entry10.md", "# Ten"),
            ("SUMMARY.md", summary),
        ]);
        assert_eq!(
            site.pages
                .iter()
                .map(|page| page.title.as_str())
                .collect::<Vec<_>>(),
            expected
        );
        let home = html(&site, "index.html");
        let navigation = section(&home, "id=\"book-nav\"");
        assert_eq!(
            navigation.matches(">Featured</span>").count(),
            1,
            "{navigation}"
        );
    }
}

#[test]
fn an_explicit_directory_home_elsewhere_keeps_an_unlinked_chapter() {
    let site = render(&[
        ("README.md", "# Home"),
        ("_logs/README.md", "# Log home"),
        ("_logs/a.md", "# A"),
        (
            "SUMMARY.md",
            "- [Home](README.md)\n- [History](_logs/)\n- [Overview](_logs/README.md)",
        ),
    ]);
    assert_eq!(
        site.pages
            .iter()
            .map(|page| page.title.as_str())
            .collect::<Vec<_>>(),
        ["Home", "A", "Log home"]
    );
    let home = html(&site, "index.html");
    let navigation = section(&home, "id=\"book-nav\"");
    assert!(
        navigation.contains("<span class=\"nav-chapter\"><span class=\"nav-title\">History</span>"),
        "{navigation}"
    );
    assert!(
        navigation.contains("href=\"_logs/\"") && navigation.contains(">Overview</span>"),
        "{navigation}"
    );
}

#[test]
fn nested_directory_claims_win_regardless_of_declaration_order() {
    for (summary, expected) in [
        (
            "- [Home](README.md)\n- [Rest](./)\n- [History](_logs/)\n- [Year](_logs/2026/)",
            vec!["Home", "Guide", "Old", "New"],
        ),
        (
            "- [Home](README.md)\n- [Year](_logs/2026/)\n- [History](_logs/)\n- [Rest](./)",
            vec!["Home", "New", "Old", "Guide"],
        ),
    ] {
        let site = render(&[
            ("README.md", "# Home"),
            ("guide.md", "# Guide"),
            ("_logs/old.md", "# Old"),
            ("_logs/2026/new.md", "# New"),
            ("SUMMARY.md", summary),
        ]);
        assert_eq!(
            site.pages
                .iter()
                .map(|page| page.title.as_str())
                .collect::<Vec<_>>(),
            expected
        );
        assert!(!site.files.contains_key(Path::new("SUMMARY/index.html")));
    }
}

#[test]
fn directory_discovery_uses_selected_pages_and_allows_empty_chapters() {
    let files = [
        ("README.md", "# Home"),
        ("_logs/a.md", "# A"),
        ("_logs/excluded/README.md", "#missing[]"),
        ("_logs/skip.md", "#missing[]"),
        ("_logs/.hidden.md", "#missing[]"),
        ("_logs/target/build.md", "#missing[]"),
        ("unselected.md", "#missing[]"),
        (
            "SUMMARY.md",
            "- [Home](README.md)\n- [History](_logs/)\n- [Empty](_logs/excluded/)",
        ),
    ];
    let config = SiteConfig {
        include: vec!["README.md".into(), "_logs/**".into()],
        exclude: vec!["_logs/excluded/**".into(), "_logs/skip.md".into()],
        ..book_config("target/book")
    };
    for recover in [false, true] {
        let mut vault = Vault::new(resources(&files));
        let site = if recover {
            serve(&mut vault, &config)
        } else {
            build(&mut vault, &config)
        }
        .unwrap();
        assert_eq!(
            site.pages
                .iter()
                .map(|page| page.title.as_str())
                .collect::<Vec<_>>(),
            ["Home", "A"]
        );
        let home = html(&site, "index.html");
        let navigation = section(&home, "id=\"book-nav\"");
        assert!(
            navigation
                .contains("<span class=\"nav-chapter\"><span class=\"nav-title\">Empty</span>"),
            "{navigation}"
        );
    }
}

#[test]
fn directory_entries_select_their_subtree_in_build_and_serve() {
    let files = [
        ("README.md", "# Home"),
        ("_logs/a.md", "# A"),
        ("_logs-other/b.md", "#missing[]"),
        ("_logs-other/b.md", "# Unlisted route collision"),
        ("SUMMARY.md", "- [Home](README.md)\n- [History](_logs/)"),
    ];
    for recover in [false, true] {
        let mut vault = Vault::new(resources(&files));
        let site = if recover {
            serve(&mut vault, &book_config("target/book"))
        } else {
            build(&mut vault, &book_config("target/book"))
        }
        .unwrap();
        assert_eq!(
            site.pages
                .iter()
                .map(|page| page.title.as_str())
                .collect::<Vec<_>>(),
            ["Home", "A"]
        );
        assert!(
            !site
                .files
                .contains_key(Path::new("_logs-other/b/index.html"))
        );
    }
}

#[test]
fn directory_targets_report_source_diagnostics() {
    for (entry, message) in [
        ("- [Missing](missing/)", "is not a directory"),
        ("- [File](README.md/)", "is not a directory"),
        (
            "- [Query](_logs/?sort=new)",
            "must not carry a query or fragment",
        ),
        (
            "- [Anchor](_logs/#top)",
            "must not carry a query or fragment",
        ),
        ("- [Outside](../)", "outside Vault"),
        (
            "- [External](https://example.com/)",
            "must reference a local document",
        ),
        (
            "- [History](_logs/)\n- [Again](./_logs/)",
            "duplicate structure directory",
        ),
    ] {
        let source = format!("- [Home](README.md)\n{entry}");
        let error = fail(&[
            ("README.md", "# Home"),
            ("_logs/a.md", "# A"),
            ("SUMMARY.md", &source),
        ]);
        let Error::Diagnostics(errors) = error else {
            panic!("expected source diagnostics: {error}")
        };
        assert!(
            errors
                .iter()
                .any(|error| error.diagnostic.message.contains(message)),
            "{source}: {errors:?}"
        );
        assert!(
            errors
                .iter()
                .all(|error| error.path == Path::new("/vault/SUMMARY.md")
                    && usize::from(error.diagnostic.span.end()) <= source.len()),
            "{errors:?}"
        );
    }
}

#[test]
fn handwritten_numbers_are_preserved_in_navigation_and_breadcrumbs() {
    for name in ["SUMMARY.md", "SUMMARY.md"] {
        let title = if name.ends_with(".md") { "#" } else { "=" };
        let summary = format!(
            "{title} Summary\n\n[首页](README.md)\n\n- [2. 指南](guide.md)\n  - [2.7. 深入](deep.md)\n- [附录 B]()\n- [](archive/)"
        );
        let site = render(&[
            ("README.md", "# Home"),
            ("guide.md", "# Guide body"),
            ("deep.md", "# Deep body"),
            ("archive/README.md", "# 9. Archive"),
            (name, &summary),
        ]);
        let deep = html(&site, "deep/index.html");
        let navigation = section(&deep, "id=\"book-nav\"");
        for label in ["首页", "2. 指南", "2.7. 深入", "附录 B", "9. Archive"] {
            assert!(
                navigation.contains(&format!(">{label}</span>")),
                "{name}: {navigation}"
            );
        }
        assert!(!navigation.contains("nav-number"), "{name}: {navigation}");
        let breadcrumbs = section(&deep, "class=\"breadcrumbs\"");
        assert!(
            breadcrumbs.contains(">2. 指南</a>"),
            "{name}: {breadcrumbs}"
        );
        assert!(
            breadcrumbs.contains(">2.7. 深入</span>"),
            "{name}: {breadcrumbs}"
        );
        assert_eq!(
            site.pages
                .iter()
                .map(|page| page.title.as_str())
                .collect::<Vec<_>>(),
            ["Home", "Guide body", "Deep body", "9. Archive"]
        );
    }
}

#[test]
fn builtin_notist_ssg_book_collapsed_annotation_works_in_summary_and_rejects_legacy_notist_book() {
    let summary = "\
#import \"notist/ssg/book\": Collapsed
#import \"notist/ssg/book\" as b

# Summary

[Home](README.md)

@Collapsed
- [Prefixed](_prefixed/)
- @Collapsed[History](_logs/)
- @b.Collapsed[Notes](_notes/)
- @{ collapsed: true }[Archive](_archive/)
";
    let site = render(&[
        ("README.md", "# Home"),
        ("_prefixed/entry1.md", "# Zero"),
        ("_logs/entry1.md", "# One"),
        ("_notes/note1.md", "# Note One"),
        ("_archive/old.md", "# Old"),
        ("SUMMARY.md", summary),
    ]);
    let index = html(&site, "index.html");
    assert!(!branch_open(&index, "Prefixed"));
    assert!(!branch_open(&index, "History"));
    assert!(!branch_open(&index, "Notes"));
    // Legacy anonymous `@{ collapsed: true }` is ignored by SSG book protocol.
    assert!(branch_open(&index, "Archive"));
    assert!(branch_open(&html(&site, "_prefixed/entry1/index.html"), "Prefixed"));
    assert!(branch_open(&html(&site, "_logs/entry1/index.html"), "History"));
    assert!(branch_open(&html(&site, "_notes/note1/index.html"), "Notes"));
    assert!(branch_open(&html(&site, "_archive/old/index.html"), "Archive"));

    // Legacy removed `"notist/book"` produces a clean missing-module error.
    let legacy_summary = "\
#import \"notist/book\": Collapsed

# Summary

- @Collapsed[History](_logs/)
";
    let err = fail(&[
        ("README.md", "# Home"),
        ("_logs/entry1.md", "# One"),
        ("SUMMARY.md", legacy_summary),
    ]);
    assert!(
        err.to_string().contains("notist/book"),
        "expected missing module error for legacy notist/book, got: {err}"
    );
}
