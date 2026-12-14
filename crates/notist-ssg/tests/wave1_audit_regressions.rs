//! Wave 1 audit regression tests for `notist-ssg`:
//! `O1`, `O2`, `D5`.

use std::path::Path;

use notist::MemoryResources;
use notist_ssg::{Builder, SiteConfig, Vault};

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

// ---------------------------------------------------------------------------
// O1: `@!{ id: "invisible" }` is NOT a DOM anchor & does not hide broken links
// ---------------------------------------------------------------------------

#[test]
fn o1_invisible_doc_and_transparent_ids_do_not_claim_slugs_or_satisfy_fragments() {
    let mut v = vault(&[(
        "content/index.md",
        r#"@!{ id: "invisible" }
@!{ id: "hello" }

# Hello

@{ id: "div-id" }
---

@{ id: "code-id" }
```txt
hi
```

- [broken doc anchor](#invisible)
- [broken divider anchor](#div-id)
- [broken code anchor](#code-id)
- [valid heading anchor](#hello)
"#,
    )]);

    let out = Builder::default()
        .build(&mut v, &SiteConfig::default())
        .expect("site builds cleanly");
    let page_html = html(&out, "index.html");
    assert!(
        page_html.contains(r#"<section id="hello"><h1>Hello</h1>"#),
        "heading slug must be `hello`, not shifted to `hello-2`: {page_html}"
    );
    // The 3 links to non-DOM transparent IDs must produce broken anchor warnings,
    // while `#hello` must NOT warn!
    let warn_msgs: Vec<&str> = out
        .warnings
        .iter()
        .map(|w| w.diagnostic.message.as_str())
        .collect();
    assert_eq!(
        warn_msgs.len(),
        3,
        "expected exactly 3 broken-anchor warnings (invisible, div-id, code-id), got: {warn_msgs:?}"
    );
}

// ---------------------------------------------------------------------------
// O2: Custom element tag collision (`Chart` vs `chart`) fails build
// ---------------------------------------------------------------------------

#[test]
fn o2_custom_element_tag_collision_fails_site_build() {
    let mut v = vault(&[
        (
            "modules/ui/lib.not",
            "fn Chart(label: String) -> Block;\nfn chart(label: String) -> Block;\n",
        ),
        (
            "modules/ui/Chart.js",
            "export default class ChartA extends HTMLElement {}",
        ),
        (
            "modules/ui/chart.js",
            "export default class ChartB extends HTMLElement {}",
        ),
        (
            "content/index.md",
            "#import \"../modules/ui/lib.not\" as ui\n\n#ui.Chart(\"A\")\n\n#ui.chart(\"B\")\n",
        ),
    ]);

    let err = Builder::default()
        .build(&mut v, &SiteConfig::default())
        .expect_err("Chart vs chart tag collision must fail site build")
        .to_string();
    assert!(
        err.contains("collision") && err.contains("notist-modules-ui-chart"),
        "expected tag collision diagnostic naming the conflicting tag, got: {err}"
    );
}

// ---------------------------------------------------------------------------
// D5: Legacy anonymous SSG keys ignored & `Page.draft = true` skipping
// ---------------------------------------------------------------------------

#[test]
fn d5_legacy_anonymous_ssg_keys_are_ignored_and_typed_draft_is_skipped_by_default() {
    let mut v = vault(&[
        (
            "templates/page.tera",
            "PAGE|{{ page.title }}|{{ page.draft }}",
        ),
        (
            "content/legacy.md",
            "@!{ title: \"Legacy Title\", template: \"does_not_exist\", draft: true }\n# Real Heading\n",
        ),
        (
            "content/typed_draft.md",
            "#import \"notist/ssg\": Page\n@!Page { title: \"Secret Draft\", draft: true }\n# Draft Body\n",
        ),
        (
            "content/published.md",
            "#import \"notist/ssg\": Page\n@!Page { title: \"Published Page\" }\n# Published Body\n",
        ),
    ]);

    // Default build: legacy.md ignores anonymous title/template/draft -> builds with `page` template and title "Real Heading";
    // typed_draft.md is EXCLUDED!
    let out_default = Builder::default()
        .build(&mut v, &SiteConfig::default())
        .expect("default build succeeds");
    assert_eq!(html(&out_default, "legacy.html"), "PAGE|Real Heading|false");
    assert_eq!(html(&out_default, "published.html"), "PAGE|Published Page|false");
    assert!(
        !out_default.files.contains_key(Path::new("typed_draft.html")),
        "typed draft page must be skipped by default"
    );

    // With `include_drafts: true`: typed_draft.md IS built!
    let out_drafts = Builder::default()
        .build(
            &mut v,
            &SiteConfig {
                include_drafts: true,
                ..SiteConfig::default()
            },
        )
        .expect("build with include_drafts succeeds");
    assert_eq!(html(&out_drafts, "typed_draft.html"), "PAGE|Secret Draft|true");
}

// ---------------------------------------------------------------------------
// D3 (serde): Plain JSON never deserializes into nominal `Data::Struct`
// ---------------------------------------------------------------------------

#[test]
fn d3_serde_deserialization_of_plain_json_produces_dict_not_struct() {
    let spoof = r#"{"$type": "notist/ssg::Page", "kind": "unit", "fields": null}"#;
    let data: notist::Data = serde_json::from_str(spoof).unwrap();
    assert!(
        matches!(data, notist::Data::Dict(_)),
        "untrusted JSON must deserialize as Data::Dict, got: {data:?}"
    );
}
