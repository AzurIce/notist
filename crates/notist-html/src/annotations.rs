//! Nominal annotation dispatch. Registration order is significant.
use crate::HtmlAttrBuilder;
use notist_core::{Block, BlockKind, Data, Inline, StructFields, TypeId};
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
pub enum RenderNode<'a> {
    Block(&'a Block),
    Inline(&'a Inline),
}

#[cfg(not(target_arch = "wasm32"))]
type Handler = Box<dyn Fn(RenderNode<'_>, &Data, &mut HtmlAttrBuilder) + Send + Sync>;

#[cfg(target_arch = "wasm32")]
type Handler = Box<dyn Fn(RenderNode<'_>, &Data, &mut HtmlAttrBuilder)>;

#[derive(Default)]
pub struct Annotations(BTreeMap<TypeId, Vec<Handler>>);

impl Annotations {
    /// Run all handlers for this exact type in registration order, once per occurrence.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn register(
        &mut self,
        id: TypeId,
        handler: impl Fn(RenderNode<'_>, &Data, &mut HtmlAttrBuilder) + Send + Sync + 'static,
    ) {
        self.0.entry(id).or_default().push(Box::new(handler));
    }

    /// Run all handlers for this exact type in registration order, once per occurrence.
    #[cfg(target_arch = "wasm32")]
    pub fn register(
        &mut self,
        id: TypeId,
        handler: impl Fn(RenderNode<'_>, &Data, &mut HtmlAttrBuilder) + 'static,
    ) {
        self.0.entry(id).or_default().push(Box::new(handler));
    }

    pub(crate) fn apply(&self, node: RenderNode<'_>, value: &Data, attrs: &mut HtmlAttrBuilder) {
        if let Data::Struct(id, _) = value
            && let Some(handlers) = self.0.get(id)
        {
            for handler in handlers {
                handler(node, value, attrs);
            }
        }
    }

    /// Install the shared layout package using its resolved module key.
    pub fn layout(module: Option<String>) -> Self {
        let mut registry = Self::default();
        let Some(module) = module else {
            return registry;
        };
        let column = TypeId::new(module.as_str(), "Column");
        registry.register(column.clone(), |node, _, attrs| {
            if matches!(node, RenderNode::Block(_)) {
                attrs.push_class("notist-column");
            }
        });
        registry.register(TypeId::new(module.as_str(), "Center"), |_, _, attrs| {
            attrs.push_class("notist-center");
            attrs.style.insert("text-align".into(), "center".into());
        });
        registry.register(TypeId::new(module, "Columns"), move |node, data, attrs| {
            let RenderNode::Block(block) = node else {
                return;
            };
            let items = match &block.node().kind {
                BlockKind::Fragment(items) => items.as_ref(),
                _ => std::slice::from_ref(block),
            };
            let widths: Vec<_> = field(data, "widths").split_ascii_whitespace().collect();
            let explicit = widths.len() == items.len() && widths.iter().all(|w| dimension(w, true));
            let tracks = items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    let width = if explicit {
                        widths[index]
                    } else {
                        item.node()
                            .attrs
                            .items()
                            .iter()
                            .rev()
                            .find(|v| matches!(v, Data::Struct(id,_) if id == &column))
                            .map(|v| field(v, "width"))
                            .filter(|w| dimension(w, true))
                            .unwrap_or("1fr")
                    };
                    if width.ends_with("fr") {
                        format!("minmax(0,{width})")
                    } else {
                        width.to_owned()
                    }
                })
                .collect::<Vec<_>>();
            let gap = field(data, "gap");
            attrs.grid = true;
            attrs.push_class("notist-columns");
            attrs.style.insert("display".into(), "grid".into());
            attrs.style.insert(
                "gap".into(),
                if dimension(gap, false) { gap } else { "1em" }.into(),
            );
            attrs
                .style
                .insert("grid-template-columns".into(), tracks.join(" "));
        });
        registry
    }
}

fn field<'a>(data: &'a Data, key: &str) -> &'a str {
    if let Data::Struct(_, StructFields::Named(fields)) = data {
        for (k, v) in fields.iter() {
            if k.as_ref() == key
                && let Data::String(s) = v
            {
                return s;
            }
        }
    }
    ""
}

// A single unsigned decimal and a closed unit set. No escapes, functions or keywords.
pub(crate) fn dimension(value: &str, track: bool) -> bool {
    let i = value
        .bytes()
        .take_while(|b| b.is_ascii_digit() || *b == b'.')
        .count();
    let (number, unit) = value.split_at(i);
    !number.ends_with('.')
        && number.parse::<f64>().is_ok_and(|n| {
            n.is_finite()
                && (matches!(unit, "px" | "em" | "rem" | "%" | "vw" | "vh" | "ch")
                    || unit.is_empty() && n == 0.0
                    || track && unit == "fr")
        })
}
