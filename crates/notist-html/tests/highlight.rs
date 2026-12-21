#![cfg(feature = "highlight")]

use notist_html::highlight;

// Inspect the text represented by the generated spans, rather than depending
// on a grammar's exact span boundaries or nesting.
fn text(html: &str) -> String {
    let mut inside = false;
    html.chars()
        .filter(|c| match c {
            '<' => {
                inside = true;
                false
            }
            '>' => {
                inside = false;
                false
            }
            _ => !inside,
        })
        .collect::<String>()
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

#[test]
fn common_languages_and_aliases_preserve_exact_code_text() {
    for (languages, source) in [
        (
            &[
                "rust",
                "rs",
                "Rust flags",
                "rust,ignore",
                "rust,no_run",
                "rust,ignore,no_run",
                " Rust, ignore",
            ][..],
            "fn main() { let x = 1 < 2; }\n",
        ),
        (&["typescript", "ts"], "const name: string = \"你好\";\n"),
        (&["tsx"], "const view = <div title=\"你好\">Hello</div>;\n"),
        (
            &["javascript", "js"],
            "const text = '<script>&lt;</script>';\n",
        ),
        (&["json"], "{\"name\": \"你好\", \"ok\": true}\n"),
        (&["html"], "<div title=\"你好\">Hello &amp; goodbye</div>\n"),
        (&["markdown", "md"], "# Heading\n\n**Bold** and `code`\n"),
        (&["toml"], "[book]\ntitle = \"你好\"\n"),
        (&["bash", "sh", "shell"], "echo \"<script>&\"\n"),
        (&["yaml", "yml"], "name: hello\n"),
        (&["dockerfile", "docker"], "FROM alpine:3\nRUN echo hi\n"),
        (
            &["typst", "typ", "Typst,ignore"],
            "= 标题\n#set page(margin: 2cm)\n",
        ),
    ] {
        for language in languages {
            for source in [source, source.trim_end_matches('\n')] {
                let html = highlight::highlight_str(language, source)
                    .unwrap_or_else(|| panic!("missing language: {language}"));
                assert!(html.contains("<span class="), "{language}: {html}");
                assert_eq!(text(&html), source, "{language}: {html}");
                assert!(!html.contains("<script>"));
                assert!(!html.contains("style="), "palette must remain CSS-driven");
            }
        }
    }
}

#[test]
fn plain_and_unknown_languages_fall_back_to_none() {
    for language in [
        "",
        " ",
        "text",
        "text,ignore",
        "txt",
        "plaintext",
        "plain",
        "none",
        "nohighlight",
        "unknown-language",
    ] {
        assert!(
            highlight::highlight_str(language, "<script> &\n").is_none(),
            "{language}"
        );
    }
}

#[test]
fn native_let_declarations_highlight_the_binding() {
    let source = "let Cover: Layout = Layout {};";
    let html = highlight::highlight_str("not", source).unwrap();
    assert_eq!(text(&html), source);
    assert!(html.contains(r#"class="z-constant">Cover</span>"#));
}

#[test]
fn native_snippets_preserve_exact_bytes_and_highlight_scopes() {
    for (language, source, scopes) in [
        (
            "not",
            "import \"missing.not\" as demo;\nfn badge(label: String) -> Inline { [你好 #demo.f(label)] }\n",
            &["z-keyword", "z-type", "z-function"][..],
        ),
        (
            "not",
            "fn unfinished(label: String = r#\"<script>&\"#",
            &["z-keyword", "z-string"],
        ),
        (
            "not",
            "fn source(p: String) -> String { read_text(\"./missing.json\") }",
            &["z-type", "z-string"],
        ),
    ] {
        let html = highlight::highlight_str(language, source).unwrap();
        assert_eq!(text(&html), source, "{language}: {html}");
        for scope in scopes {
            assert!(html.contains(scope), "missing {scope}: {html}");
        }
        assert!(!html.contains("<script>"));
    }
}

#[test]
fn code_content_literals_keep_native_markup_highlighting() {
    let source = "fn content() -> Inline { [**你好** #missing(\"world\")] }\n";
    let html = highlight::highlight_str("not", source).unwrap();
    assert_eq!(text(&html), source);
    assert!(html.contains("z-markup z-bold"), "{html}");
    assert!(html.contains("class=\"z-string\">\"world\""), "{html}");
    assert!(html.contains("class=\"z-keyword\">#</span>"), "{html}");
}

#[test]
fn typst_markup_and_code_defense_snippets() {
    let markup = concat!(
        "= 一级标题\n",
        "#quote(block: true)[引用文本]\n",
        "普通、*加粗*、_斜体_\n",
        "- `行内代码` · #link(\"url\")[链接]",
    );
    let html = highlight::highlight_str("typst", markup).unwrap();
    assert_eq!(text(&html), markup);
    assert!(
        html.starts_with("<span class=\"z-source z-typst\">"),
        "{html}"
    );
    assert_eq!(highlight::highlight_str("typ", markup).unwrap(), html);
    assert!(
        html.contains(
            "<span class=\"z-markup z-heading\"><span class=\"z-punctuation z-definition z-heading\">=</span> 一级标题</span>"
        ),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-entity z-name z-function\">quote</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-constant\">true</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-markup z-bold\">*加粗*</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-markup z-italic\">_斜体_</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-punctuation z-definition z-list_item\">-</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-markup z-raw\">`行内代码`</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-entity z-name z-function\">link</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-string\">&quot;url&quot;</span>"),
        "{html}"
    );

    let code = concat!(
        "#set page(paper: \"a4\", margin: 2cm)\n",
        "#let callout(kind: \"note\", body) = block(\n",
        "  inset: 10pt, radius: 4pt, fill: rgb(\"#fff7ed\"),\n",
        ")[*#upper(kind):* #body]",
    );
    let html = highlight::highlight_str("typst", code).unwrap();
    assert_eq!(text(&html), code);
    assert!(
        html.starts_with("<span class=\"z-source z-typst\">"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-keyword\">#set</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-keyword\">#let</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-entity z-name z-function\">page</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-entity z-name z-function\">callout</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-entity z-name z-function\">block</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-entity z-name z-function\">rgb</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-entity z-name z-function\">upper</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-entity z-name z-function\">body</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-variable z-parameter\">paper</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-variable z-parameter\">margin</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-variable z-parameter\">inset</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-string\">&quot;a4&quot;</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-string\">&quot;note&quot;</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-string\">&quot;#fff7ed&quot;</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-constant\">2cm</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-constant\">10pt</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-constant\">4pt</span>"),
        "{html}"
    );
    assert!(html.contains("<span class=\"z-markup z-bold\">*"), "{html}");
}

#[test]
fn typst_nested_comments_dual_modes_literals_and_escaping() {
    let source = concat!(
        "// line comment <tag> & \"q\"\n",
        "/* outer /* nested */ still comment */\n",
        "== Section <sec-intro>\n",
        "+ item with @sec-intro and $x^2 + 100%$\n",
        "/ Term: see https://typst.app and foo_bar_baz\n",
        "```rs\nfn main() {}\n```\n",
        "#import \"lib.typ\": helper as h\n",
        "#show heading: it => if it != none and not false { auto }\n",
        "#context {\n",
        "  for x in (100%, 1.5fr, 45deg) {\n",
        "    if x < 2cm or false { continue } else { break }\n",
        "  }\n",
        "  return \"<script>&\\\"quoted\\\"\"\n",
        "}\n",
        "Escape check: <script> & \"attr\" > 0\n",
    );
    let html = highlight::highlight_str("typ", source).unwrap();
    assert_eq!(text(&html), source);
    assert!(!html.contains("<script>"), "{html}");
    assert!(html.contains("&lt;script&gt;"), "{html}");
    assert!(html.contains("&amp;"), "{html}");
    assert!(html.contains("&quot;"), "{html}");
    assert!(
        html.contains("<span class=\"z-comment\">/* outer /* nested */ still comment */</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-punctuation z-definition z-heading\">==</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-constant\">&lt;sec-intro&gt;</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-constant\">@sec-intro</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-punctuation z-definition z-list_item\">+</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-punctuation z-definition z-list_item\">/</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-markup z-raw\">$x^2 + 100%$</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-markup z-raw\">```rs\nfn main() {}\n```</span>"),
        "{html}"
    );
    assert!(
        !html.contains("<span class=\"z-markup z-italic\">_bar_</span>"),
        "snake_case should not trigger italic: {html}"
    );
    for kw in [
        "#import", "as", "#show", "if", "and", "not", "#context", "for", "in", "or", "continue",
        "else", "break", "return",
    ] {
        assert!(
            html.contains(&format!("<span class=\"z-keyword\">{kw}</span>")),
            "missing keyword {kw}: {html}"
        );
    }
    for constant in ["none", "false", "auto", "100%", "1.5fr", "45deg", "2cm"] {
        assert!(
            html.contains(&format!("<span class=\"z-constant\">{constant}</span>")),
            "missing constant {constant}: {html}"
        );
    }
}

#[test]
fn typst_unclosed_and_malformed_snippets_remain_lossless() {
    for source in [
        "/* unclosed /* nested */ still open",
        "#let s = \"unclosed <script> &",
        "```typ\nunclosed raw block",
        "#quote(block: true)[unclosed content *bold",
        "Price is $5 and 2 * 3 = 6; email user@example.com",
    ] {
        let html = highlight::highlight_str("typst", source).unwrap();
        assert_eq!(text(&html), source, "{html}");
        assert!(!html.contains("<script>"), "{html}");
    }
}
