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

#[test]
fn notist_markdown_language_aliases_all_highlight_identically() {
    let source = "# 标题\n#task(false)[待办任务]\n@Note { kind: \"info\" }\n";
    let expected = highlight::highlight_str("md", source).unwrap();
    assert!(
        expected.starts_with("<span class=\"z-text z-markdown\">"),
        "{expected}"
    );
    assert_eq!(text(&expected), source);
    for lang in [
        "markdown",
        "notmd",
        "nmd",
        "notist-md",
        "notist-markdown",
        "MD",
        "NotMD,ignore",
        "notist-markdown flags",
    ] {
        let html = highlight::highlight_str(lang, source)
            .unwrap_or_else(|| panic!("missing language: {lang}"));
        assert_eq!(html, expected, "{lang}");
    }
}

#[test]
fn pure_markdown_snippet_highlights_standard_constructs() {
    let source = concat!(
        "# 一级标题\n",
        "> 引用文本\n",
        "普通、**加粗**、*斜体*\n",
        "- `行内代码` · [链接](url)",
    );
    let html = highlight::highlight_str("md", source).unwrap();
    assert_eq!(text(&html), source);
    assert!(
        html.starts_with("<span class=\"z-text z-markdown\">"),
        "{html}"
    );
    assert!(
        html.contains(
            "<span class=\"z-markup z-heading\"><span class=\"z-punctuation z-definition z-heading\">#</span> 一级标题</span>"
        ),
        "{html}"
    );
    assert!(
        html.contains(
            "<span class=\"z-markup z-quote\"><span class=\"z-punctuation z-definition z-quote\">&gt;</span> 引用文本</span>"
        ),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-markup z-bold\">**加粗**</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-markup z-italic\">*斜体*</span>"),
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
        html.contains("<span class=\"z-markup z-underline z-link\">[链接]</span>(<span class=\"z-string z-other z-link\">url</span>)"),
        "{html}"
    );
}

#[test]
fn gfm_and_obsidian_markdown_snippet_highlights_tasks_callouts_and_footnotes() {
    let source = concat!(
        "- [ ] 待办任务\n",
        "- [x] 已完成任务\n",
        "1. 有序列表\n",
        "> [!NOTE] 提示内容\n",
        "新增脚注[^1]\n",
        "```rust\nfn main() {}\n```",
    );
    let html = highlight::highlight_str("markdown", source).unwrap();
    assert_eq!(text(&html), source);
    assert!(
        html.contains("<span class=\"z-constant z-other z-checkbox\">[ ]</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-constant z-other z-checkbox\">[x]</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-punctuation z-definition z-list_item\">1.</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-support z-type\">[!NOTE]</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-constant z-other z-reference\">[^1]</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-markup z-raw\">```rust\nfn main() {}\n```</span>"),
        "{html}"
    );
}

#[test]
fn notist_markdown_snippet_highlights_directives_calls_attrs_wikilinks_comments_and_math() {
    let source = concat!(
        "#import \"./ui.not\": Note, task\n",
        "#task(false)[待办任务]\n",
        "@Note { kind: \"info\" }\n",
        "@!Presentation { theme: Academic }\n",
        "[[WikiLink]]\n",
        "%% comment %%\n",
        "$M + N$",
    );
    let html = highlight::highlight_str("notmd", source).unwrap();
    assert_eq!(text(&html), source);
    assert!(
        !html.contains("z-markup z-heading"),
        "#import and #task must not be highlighted as Markdown headings: {html}"
    );
    // #import "./ui.not": Note, task
    assert!(
        html.contains("<span class=\"z-keyword\">#</span><span class=\"z-keyword\">import</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-string\">\"./ui.not\"</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"z-storage z-type\">Note</span>"),
        "{html}"
    );
    // #task(false)[待办任务]
    assert!(
        html.contains(
            "<span class=\"z-keyword\">#</span><span class=\"z-entity z-name z-function\">task</span>(<span class=\"z-constant z-language\">false</span>)[待办任务]"
        ),
        "{html}"
    );
    // @Note { kind: "info" }
    assert!(
        html.contains(
            "<span class=\"z-keyword\">@</span><span class=\"z-support z-type\">Note</span> { <span class=\"z-variable z-parameter\">kind</span>: <span class=\"z-string\">\"info\"</span> }"
        ),
        "{html}"
    );
    // @!Presentation { theme: Academic }
    assert!(
        html.contains(
            "<span class=\"z-keyword\">@!</span><span class=\"z-support z-type\">Presentation</span> { <span class=\"z-variable z-parameter\">theme</span>: <span class=\"z-storage z-type\">Academic</span> }"
        ),
        "{html}"
    );
    // [[WikiLink]]
    assert!(
        html.contains("<span class=\"z-markup z-underline z-link\">[[<span class=\"z-constant\">WikiLink</span>]]</span>"),
        "{html}"
    );
    // %% comment %%
    assert!(
        html.contains("<span class=\"z-comment\">%% comment %%</span>"),
        "{html}"
    );
    // $M + N$
    assert!(
        html.contains("<span class=\"z-markup z-raw\">$M + N$</span>"),
        "{html}"
    );
    assert_eq!(
        html,
        concat!(
            "<span class=\"z-text z-markdown\">",
            "<span class=\"z-keyword\">#</span><span class=\"z-keyword\">import</span> <span class=\"z-string\">\"./ui.not\"</span>: <span class=\"z-storage z-type\">Note</span>, task\n",
            "<span class=\"z-keyword\">#</span><span class=\"z-entity z-name z-function\">task</span>(<span class=\"z-constant z-language\">false</span>)[待办任务]\n",
            "<span class=\"z-keyword\">@</span><span class=\"z-support z-type\">Note</span> { <span class=\"z-variable z-parameter\">kind</span>: <span class=\"z-string\">\"info\"</span> }\n",
            "<span class=\"z-keyword\">@!</span><span class=\"z-support z-type\">Presentation</span> { <span class=\"z-variable z-parameter\">theme</span>: <span class=\"z-storage z-type\">Academic</span> }\n",
            "<span class=\"z-markup z-underline z-link\">[[<span class=\"z-constant\">WikiLink</span>]]</span>\n",
            "<span class=\"z-comment\">%% comment %%</span>\n",
            "<span class=\"z-markup z-raw\">$M + N$</span>",
            "</span>",
        )
    );
}

#[test]
fn notist_markdown_advanced_constructs_and_edge_cases() {
    let source = concat!(
        "#let title = \"hello\"\n",
        "#fn greet(name: String) -> Inline { [Hi **#name**] }\n",
        "#struct Badge { count: Int = 1 }\n",
        "#if true { [yes] } else { [no] }\n",
        "#for x in items { [- #x] }\n",
        "#task(done: true)[**完成** `代码` · [文档](https://example.com) · [[dir/note|别名]]]\n",
        "#[**内联内容块**]\n",
        "$$E = mc^2$$\n",
        "%% escaped \\%% still comment %%\n",
        "%% unclosed comment on one line\n",
        "# 下一行依然是标题\n",
        "Prose: foo_bar_baz, 2 * 3 * 4, Price is $5 and $10, user@example.com, contact @Alice, #tag\n",
    );
    let html = highlight::highlight_str("notist-md", source).unwrap();
    assert_eq!(text(&html), source);
    for kw in ["let", "fn", "struct", "if", "else", "for", "in"] {
        assert!(
            html.contains(&format!("<span class=\"z-keyword\">{kw}</span>")),
            "missing keyword {kw}: {html}"
        );
    }
    assert!(
        html.contains("<span class=\"z-markup z-bold\">**完成**</span>"),
        "recursive bold inside #[...] failed: {html}"
    );
    assert!(
        html.contains("<span class=\"z-markup z-raw\">`代码`</span>"),
        "recursive code inside #[...] failed: {html}"
    );
    assert!(
        html.contains("<span class=\"z-markup z-underline z-link\">[[<span class=\"z-constant\">dir/note</span>|<span class=\"z-string\">别名</span>]]</span>"),
        "wikilink with alias failed: {html}"
    );
    assert!(
        html.contains("<span class=\"z-markup z-bold\">**内联内容块**</span>"),
        "#[...] content block failed: {html}"
    );
    assert!(
        html.contains("<span class=\"z-markup z-raw\">$$E = mc^2$$</span>"),
        "display math failed: {html}"
    );
    assert!(
        html.contains("<span class=\"z-comment\">%% escaped \\%% still comment %%</span>"),
        "escaped %% inside comment failed: {html}"
    );
    assert!(
        html.contains("<span class=\"z-comment\">%% unclosed comment on one line</span>\n<span class=\"z-markup z-heading\"><span class=\"z-punctuation z-definition z-heading\">#</span> 下一行依然是标题</span>"),
        "unclosed %% must not swallow subsequent heading: {html}"
    );
    assert!(
        !html.contains("<span class=\"z-markup z-italic\">_bar_</span>"),
        "snake_case should not trigger italic: {html}"
    );
    assert!(
        !html.contains("<span class=\"z-markup z-raw\">$5 and $</span>"),
        "currency should not trigger math: {html}"
    );
    assert!(
        !html.contains("z-support z-type\">Alice<"),
        "prose @Alice should not trigger attribute: {html}"
    );
}

#[test]
fn cjk_and_utf8_stress_test_for_native_and_markdown_never_panics() {
    let inputs = [
        "> 提示内容",
        "> [!NOTE] 提示内容\n> 多行中文引用 🚀✨\n",
        "中文开头 -> 中文箭头 => 中文双箭头 == 中文 != 中文 <= 中文 >= 中文 && 中文 || 中文",
        "fn 演示() { /* 嵌套 /* 中文注释 🚀 */ 未闭合",
        "let x = \"转义\\中文\"; [未闭合内容块 **加粗 *斜体 `代码",
        "#task(false)[待办任务 🚀 #inner[嵌套 **粗体** [[中文链接|别名]] <script>&\"']]",
        "@!演示 { 键: \"值\", 主题: Academic }\n@笔记 { 内容: [> 提示内容] }",
        "%% 未闭合中文注释\n$$未闭合公式\n```not\n> 提示内容",
        "éàü 日本語 한국어 👨‍👩‍👧‍👦 𠀀",
    ];
    let deeply_nested = "#a[".repeat(120) + "中文🚀" + &"]".repeat(120);

    for lang in ["not", "notc", "notist", "md", "markdown", "notmd", "nmd"] {
        for input in inputs.iter().copied().chain(std::iter::once(deeply_nested.as_str())) {
            let html = highlight::highlight_str(lang, input)
                .unwrap_or_else(|| panic!("missing language: {lang}"));
            assert_eq!(text(&html), input, "lossy output for {lang} on {input:?}: {html}");
            assert!(!html.contains("<script>"), "unescaped script for {lang}: {html}");
        }
    }
}
