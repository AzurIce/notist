use notist_core::{CustomNode, Data, StructFields, TypeId, check_project};
use notist_html::{Annotations, HtmlAttrBuilder, RenderHooks, RenderNode, render_block_to};

struct Host(Annotations);
impl RenderHooks for Host {
    fn annotations(&self) -> Option<&Annotations> {
        Some(&self.0)
    }
    fn web_component_tag(&self, _: &CustomNode) -> Option<&str> {
        Some("demo-card")
    }
    fn render_math(&mut self, _: &str, _: bool, attrs: &HtmlAttrBuilder, out: &mut String) {
        out.push_str("<math");
        attrs.write_to(out);
        out.push_str("></math>");
    }
}

fn render(doc: &str, handlers: Annotations) -> String {
    let project = check_project(&[
        ("mark.not", "struct Mark(String); fn card() -> Block;"),
        ("other.not", "struct Mark(String); struct Columns;"),
        (
            "layout.not",
            include_str!("../../../packages/layout/lib.not"),
        ),
        ("index.md", doc),
    ])
    .expect("check");
    let doc = project.eval_document("index.md").unwrap();
    let mut out = String::new();
    render_block_to(&doc, &mut Host(handlers), &mut out);
    out
}

#[test]
fn compose_nominal_handlers_on_fragments_components_and_host_tags() {
    let mut handlers = Annotations::default();
    let id = TypeId::new("mark.not", "Mark");
    handlers.register(id.clone(), |node, data, attrs| {
        let Data::Struct(_, StructFields::Tuple(args)) = data else {
            panic!()
        };
        let Data::String(text) = &args[0] else {
            panic!()
        };
        attrs.push_class(match node {
            RenderNode::Block(_) => "block",
            RenderNode::Inline(_) => "inline",
        });
        assert!(attrs.data("Label", text));
    });
    handlers.register(id, |_, _, attrs| {
        attrs.push_class("marked");
        assert!(attrs.css_var("scale", "1.5em"));
    });
    let html = render(
        r#"#import "./mark.not" as m
#import "./other.not" as other

@other.Mark("ignore")
#[
    one

    two
]

@m.Mark("first")
@m.Mark("last")
@{ class: "base", data-label: "original" }
#[
    a @m.Mark("inline")**word** and @m.Mark("math")$x$

    @m.Mark("card")
    #m.card()
]
"#,
        handlers,
    );
    assert!(html.starts_with("<p>one</p><p>two</p><div "), "{html}");
    assert!(
        html.contains(r#"class="base block marked block marked" data-label="last""#),
        "{html}"
    );
    for tag in ["strong", "math", "demo-card"] {
        let attrs = html
            .split_once(&format!("<{tag}"))
            .unwrap_or_else(|| panic!("{html}"))
            .1
            .split('>')
            .next()
            .unwrap();
        assert_eq!(attrs.matches("class=").count(), 1, "{html}");
        assert!(
            attrs.contains("--scale:1.5em") && attrs.contains("marked"),
            "{html}"
        );
    }
}

#[test]
fn builder_rejects_css_and_html_injection_and_reserved_names() {
    let mut attrs = HtmlAttrBuilder::default();
    for name in ["", "notist", "Notist-src", "x onclick", "x\"", "xxxxxx中"] {
        assert!(!attrs.data(name, "unsafe"));
    }
    for value in [
        "url(x)",
        "1em;display:none",
        "1px\\9",
        "1fr\">",
        "1/**/px",
        "1e9px",
        "var(--x)",
        "-1em",
        "NaN",
        "1px 2px",
    ] {
        assert!(!attrs.css_var("track", value));
    }
    assert!(!attrs.css_var("x:1;y", "1fr"));
    attrs.push_class("a\" onmouseover=\"x");
    attrs.data("X", "a");
    attrs.data("x", "<b>&");
    attrs.css_var("space", "0");
    attrs.css_var("space", "2em");
    let mut out = String::new();
    attrs.write_to(&mut out);
    assert_eq!(
        out,
        r#" style="--space:2em" class="a&quot; onmouseover=&quot;x" data-x="&lt;b&gt;&amp;""#
    );
}

#[test]
fn layout_rejects_injection_wrong_arity_and_unrelated_types() {
    let html = render(
        r#"#import "./layout.not" as l
#import "./other.not" as other

@other.Columns
#[
    a

    b
]

@l.Columns { widths: "2fr 4fr 6fr", gap: "0;position:fixed" }
#[
    @l.Column { width: "3fr" }
    first

    @l.Column { width: "url(x)" }
    second
]

@l.Columns { widths: "1fr;display:none" }
#[
    **single**
]
"#,
        Annotations::layout(Some("layout.not".into())),
    );
    assert_eq!(html.matches("display:grid").count(), 2, "{html}");
    assert!(
        html.contains("gap:1em;grid-template-columns:minmax(0,3fr) minmax(0,1fr)"),
        "{html}"
    );
    assert!(html.contains("<p><strong>single</strong></p>"), "{html}");
    assert!(!html.contains("position") && !html.contains("url(") && !html.contains("display:none"));
}
