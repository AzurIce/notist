//! Serialization and selector queries over evaluated `notist-core` content trees.

use notist_core::{
    Block, BlockKind, CustomNode, CustomValue, Data, Inline, InlineKind, ResourcePath,
    ResourceRoot, Span, StructFields,
};
use serde_json::{Map, Value, json};

pub fn resource_path_json(p: &ResourcePath) -> Value {
    match p.root() {
        ResourceRoot::Workspace => Value::String(p.rel().to_owned()),
        ResourceRoot::Package(pkg) => {
            let mut map = Map::new();
            map.insert("package".into(), Value::String(pkg.as_str().to_owned()));
            map.insert("path".into(), Value::String(p.rel().to_owned()));
            Value::Object(map)
        }
    }
}

fn data_json(v: &Data) -> Value {
    match v {
        Data::Unit => Value::Null,
        Data::Bool(b) => Value::Bool(*b),
        Data::Int(n) => json!(n),
        Data::Float(f) => json!(f),
        Data::String(s) => Value::String(s.to_string()),
        Data::Path(p) => resource_path_json(p),
        Data::List(items) => Value::Array(items.iter().map(data_json).collect()),
        Data::Dict(entries) => {
            let mut map = Map::new();
            for (k, v) in entries.iter() {
                map.insert(k.to_string(), data_json(v));
            }
            Value::Object(map)
        }
        Data::Struct(type_id, fields) => {
            let mut map = Map::new();
            map.insert("$type".into(), Value::String(type_id.canonical()));
            match fields {
                StructFields::Unit => {
                    map.insert("kind".into(), Value::String("unit".into()));
                    map.insert("fields".into(), Value::Null);
                }
                StructFields::Tuple(items) => {
                    map.insert("kind".into(), Value::String("tuple".into()));
                    map.insert(
                        "fields".into(),
                        Value::Array(items.iter().map(data_json).collect()),
                    );
                }
                StructFields::Named(entries) => {
                    map.insert("kind".into(), Value::String("named".into()));
                    let mut f = Map::new();
                    for (k, v) in entries.iter() {
                        f.insert(k.to_string(), data_json(v));
                    }
                    map.insert("fields".into(), Value::Object(f));
                }
            }
            Value::Object(map)
        }
    }
}

pub fn attrs_json(attrs: &notist_core::Attrs) -> Value {
    let mut map = Map::new();
    for (k, v) in attrs.dict_entries() {
        map.insert(k.to_string(), data_json(&v));
    }
    Value::Object(map)
}

pub fn typed_annotations_json(attrs: &notist_core::Attrs) -> Option<Value> {
    let items: Vec<Value> = attrs
        .items()
        .iter()
        .filter(|d| matches!(d, Data::Struct(_, _)))
        .map(data_json)
        .collect();
    if items.is_empty() {
        None
    } else {
        Some(Value::Array(items))
    }
}

fn span_json(span: Span) -> Value {
    json!({ "start": span.start, "end": span.end })
}

fn source_slice(source: &str, span: Span) -> &str {
    let start = span.start as usize;
    let end = span.end as usize;
    if start <= end && end <= source.len() && source.is_char_boundary(start) && source.is_char_boundary(end) {
        &source[start..end]
    } else {
        ""
    }
}

fn custom_value_json(value: &CustomValue, source: &str) -> Value {
    match value {
        CustomValue::Unit => Value::Null,
        CustomValue::Bool(b) => Value::Bool(*b),
        CustomValue::Int(n) => json!(n),
        CustomValue::Float(f) => json!(f),
        CustomValue::String(s) => Value::String(s.to_string()),
        CustomValue::Path(p) => resource_path_json(p),
        CustomValue::Data(d) => data_json(d),
        CustomValue::Inline(inline) => serialize_inline(inline, source),
        CustomValue::Block(block) => serialize_block(block, source),
        CustomValue::DataList(items) | CustomValue::ContentList(items) => Value::Array(
            items
                .iter()
                .map(|item| custom_value_json(item, source))
                .collect(),
        ),
    }
}

fn custom_props_json(custom: &CustomNode, source: &str) -> Value {
    let mut map = Map::new();
    for (k, v) in custom.props.iter() {
        map.insert(k.to_string(), custom_value_json(v, source));
    }
    Value::Object(map)
}

pub fn inline_ctor_name(kind: &InlineKind) -> &str {
    match kind {
        InlineKind::Fragment(_) => "fragment",
        InlineKind::Text(_) => "text",
        InlineKind::Strong(_) => "strong",
        InlineKind::Emph(_) => "emph",
        InlineKind::Strike(_) => "strike",
        InlineKind::Underline(_) => "underline",
        InlineKind::Raw(_) => "raw",
        InlineKind::Math(_) => "math",
        InlineKind::Link { .. } | InlineKind::WikiLink { .. } | InlineKind::LinkPath { .. } => {
            "link"
        }
        InlineKind::Image { .. } | InlineKind::ImagePath { .. } => "image",
        InlineKind::Custom(custom) => custom.name.as_ref(),
    }
}

pub fn block_ctor_name(kind: &BlockKind) -> &str {
    match kind {
        BlockKind::Document(_) => "document",
        BlockKind::Fragment(_) => "fragment",
        BlockKind::Paragraph(_) => "paragraph",
        BlockKind::Heading { .. } => "heading",
        BlockKind::Callout { .. } => "callout",
        BlockKind::CodeBlock { .. } => "code_block",
        BlockKind::Math(_) => "math",
        BlockKind::List { .. } => "list",
        BlockKind::ListItem(_) => "list_item",
        BlockKind::Quote(_) => "quote",
        BlockKind::Divider => "divider",
        BlockKind::Table { .. } => "table",
        BlockKind::Div(_) => "div",
        BlockKind::SectionBox(_) => "section",
        BlockKind::Section { .. } => "section",
        BlockKind::Custom(custom) => custom.name.as_ref(),
    }
}

pub fn serialize_inline(inline: &Inline, source: &str) -> Value {
    let node = inline.node();
    let mut obj = Map::new();
    obj.insert("ctor".into(), json!(inline_ctor_name(&node.kind)));
    obj.insert("level".into(), json!("inline"));
    obj.insert("attrs".into(), attrs_json(&node.attrs));
    if let Some(annotations) = typed_annotations_json(&node.attrs) {
        obj.insert("annotations".into(), annotations);
    }
    obj.insert("span".into(), span_json(node.span));
    obj.insert("text".into(), json!(source_slice(source, node.span)));
    match &node.kind {
        InlineKind::Fragment(items) => {
            obj.insert(
                "children".into(),
                Value::Array(items.iter().map(|i| serialize_inline(i, source)).collect()),
            );
        }
        InlineKind::Text(t) => {
            obj.insert("value".into(), json!(t.as_ref()));
        }
        InlineKind::Strong(inner)
        | InlineKind::Emph(inner)
        | InlineKind::Strike(inner)
        | InlineKind::Underline(inner) => {
            obj.insert("children".into(), Value::Array(vec![serialize_inline(inner, source)]));
        }
        InlineKind::Raw(code) | InlineKind::Math(code) => {
            obj.insert("value".into(), json!(code.as_ref()));
        }
        InlineKind::Link { target, label } | InlineKind::WikiLink { target, label } => {
            obj.insert("target".into(), json!(target.as_ref()));
            obj.insert("children".into(), Value::Array(vec![serialize_inline(label, source)]));
        }
        InlineKind::LinkPath { target, label } => {
            obj.insert("target".into(), resource_path_json(target));
            obj.insert("children".into(), Value::Array(vec![serialize_inline(label, source)]));
        }
        InlineKind::Image { target, alt } => {
            obj.insert("target".into(), json!(target.as_ref()));
            obj.insert("alt".into(), json!(alt.as_ref()));
        }
        InlineKind::ImagePath { target, alt } => {
            obj.insert("target".into(), resource_path_json(target));
            obj.insert("alt".into(), json!(alt.as_ref()));
        }
        InlineKind::Custom(custom) => {
            obj.insert("module".into(), json!(custom.module.as_ref()));
            obj.insert("function".into(), json!(format!("{}::{}", custom.module, custom.name)));
            obj.insert("props".into(), custom_props_json(custom, source));
            if let Some(slot) = &custom.default_slot {
                obj.insert("default_slot".into(), custom_value_json(slot, source));
            }
        }
    }
    Value::Object(obj)
}

pub fn serialize_block(block: &Block, source: &str) -> Value {
    let node = block.node();
    let mut obj = Map::new();
    obj.insert("ctor".into(), json!(block_ctor_name(&node.kind)));
    obj.insert("level".into(), json!("block"));
    obj.insert("attrs".into(), attrs_json(&node.attrs));
    if let Some(annotations) = typed_annotations_json(&node.attrs) {
        obj.insert("annotations".into(), annotations);
    }
    obj.insert("span".into(), span_json(node.span));
    obj.insert("text".into(), json!(source_slice(source, node.span)));
    match &node.kind {
        BlockKind::Document(body) => {
            obj.insert("children".into(), Value::Array(vec![serialize_block(body, source)]));
        }
        BlockKind::Fragment(items) => {
            obj.insert(
                "children".into(),
                Value::Array(items.iter().map(|b| serialize_block(b, source)).collect()),
            );
        }
        BlockKind::Paragraph(inline) => {
            obj.insert("children".into(), Value::Array(vec![serialize_inline(inline, source)]));
        }
        BlockKind::Heading { level, title } => {
            obj.insert("heading_level".into(), json!(level));
            obj.insert("children".into(), Value::Array(vec![serialize_inline(title, source)]));
        }
        BlockKind::Callout { kind, body } => {
            obj.insert("kind".into(), json!(kind.as_ref()));
            obj.insert("children".into(), Value::Array(vec![serialize_block(body, source)]));
        }
        BlockKind::CodeBlock { lang, text } => {
            obj.insert("lang".into(), json!(lang.as_ref()));
            obj.insert("value".into(), json!(text.as_ref()));
        }
        BlockKind::Math(expr) => {
            obj.insert("value".into(), json!(expr.as_ref()));
        }
        BlockKind::List {
            ordered,
            start,
            items,
        } => {
            obj.insert("ordered".into(), json!(ordered));
            if *ordered && *start != 1 {
                obj.insert("start".into(), json!(start));
            }
            obj.insert(
                "children".into(),
                Value::Array(items.iter().map(|b| serialize_block(b, source)).collect()),
            );
        }
        BlockKind::ListItem(body)
        | BlockKind::Quote(body)
        | BlockKind::Div(body)
        | BlockKind::SectionBox(body) => {
            obj.insert("children".into(), Value::Array(vec![serialize_block(body, source)]));
        }
        BlockKind::Divider => {}
        BlockKind::Table {
            headers,
            alignments,
            rows,
        } => {
            obj.insert(
                "headers".into(),
                Value::Array(headers.iter().map(|c| serialize_inline(c, source)).collect()),
            );
            obj.insert(
                "alignments".into(),
                Value::Array(
                    alignments
                        .iter()
                        .map(|a| match a {
                            notist_core::TableAlign::None => json!("none"),
                            notist_core::TableAlign::Left => json!("left"),
                            notist_core::TableAlign::Center => json!("center"),
                            notist_core::TableAlign::Right => json!("right"),
                        })
                        .collect(),
                ),
            );
            obj.insert(
                "rows".into(),
                Value::Array(
                    rows.iter()
                        .map(|r| Value::Array(r.iter().map(|c| serialize_inline(c, source)).collect()))
                        .collect(),
                ),
            );
        }
        BlockKind::Section { heading, body } => {
            obj.insert("heading".into(), serialize_block(heading, source));
            obj.insert("children".into(), Value::Array(vec![serialize_block(body, source)]));
        }
        BlockKind::Custom(custom) => {
            obj.insert("module".into(), json!(custom.module.as_ref()));
            obj.insert("function".into(), json!(format!("{}::{}", custom.module, custom.name)));
            obj.insert("props".into(), custom_props_json(custom, source));
            if let Some(slot) = &custom.default_slot {
                obj.insert("default_slot".into(), custom_value_json(slot, source));
            }
        }
    }
    Value::Object(obj)
}

fn matches_attr_id(attrs: &notist_core::Attrs, needle: &str) -> bool {
    matches!(attrs.get("id"), Some(Data::String(id)) if id.as_ref() == needle)
}

fn matches_attr_tag(attrs: &notist_core::Attrs, needle: &str) -> bool {
    match attrs.get("tags").or_else(|| attrs.get("tag")) {
        Some(Data::String(s)) => s.split(',').map(str::trim).any(|t| t == needle),
        Some(Data::List(items)) => items
            .iter()
            .any(|v| matches!(v, Data::String(s) if s.as_ref() == needle)),
        _ => false,
    }
}

fn matches_custom(custom: &CustomNode, needle: &str) -> bool {
    custom.name.as_ref() == needle || format!("{}::{}", custom.module, custom.name) == needle
}

fn collect_inline_matches(
    inline: &Inline,
    kind: &str,
    needle: &str,
    source: &str,
    out: &mut Vec<Value>,
) {
    let node = inline.node();
    let matched = match kind {
        "id" => matches_attr_id(&node.attrs, needle),
        "tag" => matches_attr_tag(&node.attrs, needle),
        "ctor" => match &node.kind {
            InlineKind::Custom(c) => matches_custom(c, needle),
            other => inline_ctor_name(other).eq_ignore_ascii_case(needle),
        },
        "function" => matches!(&node.kind, InlineKind::Custom(c) if matches_custom(c, needle)),
        "level" => needle.eq_ignore_ascii_case("inline"),
        _ => false,
    };
    if matched {
        out.push(serialize_inline(inline, source));
    }
    match &node.kind {
        InlineKind::Fragment(items) => {
            for item in items.iter() {
                collect_inline_matches(item, kind, needle, source, out);
            }
        }
        InlineKind::Strong(inner)
        | InlineKind::Emph(inner)
        | InlineKind::Strike(inner)
        | InlineKind::Underline(inner) => {
            collect_inline_matches(inner, kind, needle, source, out);
        }
        InlineKind::Link { label, .. }
        | InlineKind::WikiLink { label, .. }
        | InlineKind::LinkPath { label, .. } => {
            collect_inline_matches(label, kind, needle, source, out);
        }
        InlineKind::Custom(custom) => {
            for (_, v) in custom.props.iter() {
                collect_custom_value_matches(v, kind, needle, source, out);
            }
            if let Some(slot) = &custom.default_slot {
                collect_custom_value_matches(slot, kind, needle, source, out);
            }
        }
        InlineKind::Text(_)
        | InlineKind::Raw(_)
        | InlineKind::Math(_)
        | InlineKind::Image { .. }
        | InlineKind::ImagePath { .. } => {}
    }
}

fn collect_block_matches(
    block: &Block,
    kind: &str,
    needle: &str,
    source: &str,
    out: &mut Vec<Value>,
) {
    let node = block.node();
    let matched = match kind {
        "id" => matches_attr_id(&node.attrs, needle),
        "tag" => matches_attr_tag(&node.attrs, needle),
        "ctor" => match &node.kind {
            BlockKind::Custom(c) => matches_custom(c, needle),
            other => block_ctor_name(other).eq_ignore_ascii_case(needle),
        },
        "function" => matches!(&node.kind, BlockKind::Custom(c) if matches_custom(c, needle)),
        "level" => needle.eq_ignore_ascii_case("block"),
        _ => false,
    };
    if matched {
        out.push(serialize_block(block, source));
    }
    match &node.kind {
        BlockKind::Fragment(items) | BlockKind::List { items, .. } => {
            for item in items.iter() {
                collect_block_matches(item, kind, needle, source, out);
            }
        }
        BlockKind::Paragraph(inline) | BlockKind::Heading { title: inline, .. } => {
            collect_inline_matches(inline, kind, needle, source, out);
        }
        BlockKind::Document(body)
        | BlockKind::Callout { body, .. }
        | BlockKind::ListItem(body)
        | BlockKind::Quote(body)
        | BlockKind::Div(body)
        | BlockKind::SectionBox(body) => {
            collect_block_matches(body, kind, needle, source, out);
        }
        BlockKind::Table { headers, rows, .. } => {
            for cell in headers.iter() {
                collect_inline_matches(cell, kind, needle, source, out);
            }
            for row in rows.iter() {
                for cell in row.iter() {
                    collect_inline_matches(cell, kind, needle, source, out);
                }
            }
        }
        BlockKind::Section { heading, body } => {
            collect_block_matches(heading, kind, needle, source, out);
            collect_block_matches(body, kind, needle, source, out);
        }
        BlockKind::Custom(custom) => {
            for (_, v) in custom.props.iter() {
                collect_custom_value_matches(v, kind, needle, source, out);
            }
            if let Some(slot) = &custom.default_slot {
                collect_custom_value_matches(slot, kind, needle, source, out);
            }
        }
        BlockKind::CodeBlock { .. } | BlockKind::Math(_) | BlockKind::Divider => {}
    }
}

fn collect_custom_value_matches(
    value: &CustomValue,
    kind: &str,
    needle: &str,
    source: &str,
    out: &mut Vec<Value>,
) {
    match value {
        CustomValue::Inline(inl) => collect_inline_matches(inl, kind, needle, source, out),
        CustomValue::Block(blk) => collect_block_matches(blk, kind, needle, source, out),
        CustomValue::DataList(items) | CustomValue::ContentList(items) => {
            for item in items.iter() {
                collect_custom_value_matches(item, kind, needle, source, out);
            }
        }
        _ => {}
    }
}

/// Select descendants of `block` using an `id:` / `tag:` / `ctor:` / `function:` / `level:`
/// selector and return serialized JSON values.
pub fn select_values(block: &Block, selector: &str, source: &str) -> Vec<Value> {
    let mut matches = Vec::new();
    if let Some((kind, needle)) = selector.split_once(':') {
        collect_block_matches(block, kind, needle, source, &mut matches);
    }
    matches
}

/// Select descendants of `block` using an `id:` / `tag:` / `ctor:` / `function:` / `level:`
/// selector and render matches as a JSON array.
pub fn select_json(block: &Block, selector: &str, source: &str) -> Result<String, serde_json::Error> {
    serde_json::to_string(&select_values(block, selector, source))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_selects_by_id_tag_ctor_and_level_on_notc_block() {
        let source = "@{ id: \"x\", tags: \"a, b\" }_目标_\n\n**粗**\n";
        let project = notist_core::check_project(&[("test.md", source)]).expect("checks");
        let block = project.eval_document("test.md").expect("evaluates");

        let by_id: Value = serde_json::from_str(&select_json(&block, "id:x", source).unwrap()).unwrap();
        assert_eq!(by_id.as_array().unwrap().len(), 1);
        assert_eq!(by_id[0]["ctor"], "emph");
        assert_eq!(by_id[0]["attrs"]["tags"], "a, b");
        assert!(by_id[0]["text"].as_str().unwrap().contains("目标"));

        let by_tag: Value = serde_json::from_str(&select_json(&block, "tag:b", source).unwrap()).unwrap();
        assert_eq!(by_tag.as_array().unwrap().len(), 1);
        assert_eq!(by_tag[0]["ctor"], "emph");

        let by_ctor: Value = serde_json::from_str(&select_json(&block, "ctor:strong", source).unwrap()).unwrap();
        assert_eq!(by_ctor.as_array().unwrap().len(), 1);
        assert_eq!(by_ctor[0]["level"], "inline");
    }

    #[test]
    fn query_selects_list_item_ctor_with_attrs_and_annotations() {
        let defs = "struct Stack;\nstruct Time { at: String = \"\" }\n";
        let source = "#import \"./defs.not\": Stack, Time\n\n@Stack\n@{ id: \"first\" }\n- One\n@Time { at: \"+1s\" }\n- Two\n";
        let project =
            notist_core::check_project(&[("defs.not", defs), ("test.md", source)]).expect("checks");
        let block = project.eval_document("test.md").expect("evaluates");

        let items: Value =
            serde_json::from_str(&select_json(&block, "ctor:list_item", source).unwrap()).unwrap();
        let arr = items.as_array().unwrap();
        assert_eq!(arr.len(), 2, "expected 2 list_item nodes: {items}");
        assert_eq!(arr[0]["ctor"], "list_item");
        assert_eq!(arr[0]["attrs"]["id"], "first");
        assert_eq!(arr[0]["annotations"][0]["$type"], "defs.not::Stack");
        assert_eq!(arr[1]["ctor"], "list_item");
        assert_eq!(arr[1]["annotations"][0]["$type"], "defs.not::Time");
        assert_eq!(arr[1]["annotations"][0]["fields"]["at"], "+1s");

        let by_id: Value =
            serde_json::from_str(&select_json(&block, "id:first", source).unwrap()).unwrap();
        assert_eq!(by_id.as_array().unwrap().len(), 1);
        assert_eq!(by_id[0]["ctor"], "list_item");
    }

    #[test]
    fn output_serialization_handles_deep_notc_blocks() {
        let mut block = Block::empty(Span::DUMMY);
        for _ in 0..80 {
            block = Block::new(BlockKind::Div(block), notist_core::Attrs::empty(), Span::DUMMY);
        }
        let json = serde_json::to_string(&serialize_block(&block, "")).unwrap();
        assert!(json.contains("\"ctor\":\"div\""));
    }
}
