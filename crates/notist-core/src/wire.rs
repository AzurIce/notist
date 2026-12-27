//! Lossless wire serialization format for evaluated `notist-core` content IR.
//!
//! Unlike the compact human-oriented JSON projection in `notist::query` and the
//! one-way JSON projection implemented by `Data`'s own `serde` impls, every type
//! in this module uses explicit discriminants so `Block` and `Inline` trees
//! round-trip cleanly across process and WASM boundaries without losing
//! `WikiLink`/`LinkPath`/`ImagePath` distinctions, `ResourceRoot` anchoring,
//! `Attrs` attachment order, nominal `Data::Struct` identities, or
//! `CustomValue` variant boundaries.

use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::ast::{Span, TableAlign};
use crate::content::{Attrs, Block, BlockKind, CustomNode, CustomValue, Inline, InlineKind};
use crate::data::{Data, StructFields, TypeId};
use crate::package::PackageId;
use crate::path::{PathError, ResourcePath, ResourceRoot};

/// Current wire schema version emitted alongside evaluated IR payloads.
pub const WIRE_IR_VERSION: u32 = 1;

const JS_MAX_SAFE_INT: i64 = (1_i64 << 53) - 1;

/// Error returned when converting a wire payload back into validated
/// `notist-core` IR types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireError {
    InvalidPath {
        context: &'static str,
        error: PathError,
    },
    EmptyPackageId,
    InvalidTypeId {
        module: String,
        name: String,
    },
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPath { context, error } => {
                write!(f, "invalid wire resource path in {context}: {error}")
            }
            Self::EmptyPackageId => f.write_str("wire package resource path has empty package id"),
            Self::InvalidTypeId { module, name } => {
                write!(
                    f,
                    "invalid wire struct type id: module={module:?}, name={name:?}"
                )
            }
        }
    }
}

impl std::error::Error for WireError {}

/// Lossless `i64` wrapper for JSON/JS interoperability.
///
/// Values within the JavaScript safe integer range (`±(2^53 - 1)`) serialize as
/// JSON numbers; values outside that range serialize as decimal strings.
/// Deserialization accepts both JSON integers and decimal strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WireInt(pub i64);

impl From<i64> for WireInt {
    fn from(value: i64) -> Self {
        Self(value)
    }
}

impl From<WireInt> for i64 {
    fn from(value: WireInt) -> Self {
        value.0
    }
}

impl Serialize for WireInt {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if (-JS_MAX_SAFE_INT..=JS_MAX_SAFE_INT).contains(&self.0) {
            serializer.serialize_i64(self.0)
        } else {
            serializer.serialize_str(&self.0.to_string())
        }
    }
}

impl<'de> Deserialize<'de> for WireInt {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::{self, Visitor};

        struct WireIntVisitor;

        impl<'de> Visitor<'de> for WireIntVisitor {
            type Value = WireInt;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a 64-bit integer or decimal integer string")
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(WireInt(v))
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                i64::try_from(v)
                    .map(WireInt)
                    .map_err(|_| E::custom(format!("integer {v} exceeds i64 range")))
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                v.parse::<i64>()
                    .map(WireInt)
                    .map_err(|err| E::custom(format!("invalid i64 string {v:?}: {err}")))
            }

            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                if let Some((key, val)) = map.next_entry::<String, String>()?
                    && key == "$serde_json::private::Number"
                {
                    return val
                        .parse::<i64>()
                        .map(WireInt)
                        .map_err(|err| de::Error::custom(format!("invalid i64 number {val:?}: {err}")));
                }
                Err(de::Error::custom(
                    "expected a 64-bit integer or decimal integer string",
                ))
            }
        }

        deserializer.deserialize_any(WireIntVisitor)
    }
}

/// Lossless `f64` wrapper for JSON interoperability.
///
/// Finite numbers serialize as JSON numbers; non-finite values serialize as
/// `"NaN"`, `"Infinity"`, or `"-Infinity"`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WireFloat(pub f64);

impl From<f64> for WireFloat {
    fn from(value: f64) -> Self {
        Self(value)
    }
}

impl From<WireFloat> for f64 {
    fn from(value: WireFloat) -> Self {
        value.0
    }
}

impl Serialize for WireFloat {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.0.is_finite() {
            serializer.serialize_f64(self.0)
        } else if self.0.is_nan() {
            serializer.serialize_str("NaN")
        } else if self.0.is_sign_positive() {
            serializer.serialize_str("Infinity")
        } else {
            serializer.serialize_str("-Infinity")
        }
    }
}

impl<'de> Deserialize<'de> for WireFloat {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::{self, Visitor};

        struct WireFloatVisitor;

        impl<'de> Visitor<'de> for WireFloatVisitor {
            type Value = WireFloat;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a finite JSON number or \"NaN\" / \"Infinity\" / \"-Infinity\"")
            }

            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
                Ok(WireFloat(v))
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(WireFloat(v as f64))
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(WireFloat(v as f64))
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                match v {
                    "NaN" => Ok(WireFloat(f64::NAN)),
                    "Infinity" => Ok(WireFloat(f64::INFINITY)),
                    "-Infinity" => Ok(WireFloat(f64::NEG_INFINITY)),
                    other => Err(E::custom(format!("invalid float sentinel {other:?}"))),
                }
            }

            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                if let Some((key, val)) = map.next_entry::<String, String>()?
                    && key == "$serde_json::private::Number"
                {
                    return val
                        .parse::<f64>()
                        .map(WireFloat)
                        .map_err(|err| de::Error::custom(format!("invalid f64 number {val:?}: {err}")));
                }
                Err(de::Error::custom(
                    "expected a finite JSON number or \"NaN\" / \"Infinity\" / \"-Infinity\"",
                ))
            }
        }

        deserializer.deserialize_any(WireFloatVisitor)
    }
}

/// Source byte offset range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpanWire {
    pub start: u32,
    pub end: u32,
}

impl From<Span> for SpanWire {
    fn from(span: Span) -> Self {
        Self {
            start: span.start,
            end: span.end,
        }
    }
}

impl From<SpanWire> for Span {
    fn from(span: SpanWire) -> Self {
        Self::new(span.start, span.end)
    }
}

/// Column alignment in a Markdown table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TableAlignWire {
    #[default]
    None,
    Left,
    Center,
    Right,
}

impl From<TableAlign> for TableAlignWire {
    fn from(align: TableAlign) -> Self {
        match align {
            TableAlign::None => Self::None,
            TableAlign::Left => Self::Left,
            TableAlign::Center => Self::Center,
            TableAlign::Right => Self::Right,
        }
    }
}

impl From<TableAlignWire> for TableAlign {
    fn from(align: TableAlignWire) -> Self {
        match align {
            TableAlignWire::None => Self::None,
            TableAlignWire::Left => Self::Left,
            TableAlignWire::Center => Self::Center,
            TableAlignWire::Right => Self::Right,
        }
    }
}

/// Explicitly tagged logical resource path distinguishing workspace and package roots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "root", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ResourcePathWire {
    Workspace { rel: String },
    Package { package: String, rel: String },
}

impl From<&ResourcePath> for ResourcePathWire {
    fn from(path: &ResourcePath) -> Self {
        match path.root() {
            ResourceRoot::Workspace => Self::Workspace {
                rel: path.rel().to_owned(),
            },
            ResourceRoot::Package(pkg) => Self::Package {
                package: pkg.as_str().to_owned(),
                rel: path.rel().to_owned(),
            },
        }
    }
}

impl ResourcePathWire {
    pub fn try_into_resource_path(self, context: &'static str) -> Result<ResourcePath, WireError> {
        match self {
            Self::Workspace { rel } => {
                ResourcePath::from_canonical(&rel).map_err(|error| WireError::InvalidPath {
                    context,
                    error,
                })
            }
            Self::Package { package, rel } => {
                if package.is_empty() {
                    return Err(WireError::EmptyPackageId);
                }
                ResourcePath::from_package_canonical(PackageId::new(package), &rel).map_err(
                    |error| WireError::InvalidPath { context, error },
                )
            }
        }
    }
}

impl TryFrom<ResourcePathWire> for ResourcePath {
    type Error = WireError;

    fn try_from(value: ResourcePathWire) -> Result<Self, Self::Error> {
        value.try_into_resource_path("ResourcePath")
    }
}

/// Payload fields of a nominal `Data::Struct` value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "structKind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum DataStructPayloadWire {
    Unit,
    Tuple { fields: Vec<DataWire> },
    Named { fields: Vec<(String, DataWire)> },
}

/// Nominal `Data::Struct` wire representation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataStructWire {
    pub module: String,
    pub name: String,
    #[serde(flatten)]
    pub payload: DataStructPayloadWire,
}

impl DataStructWire {
    pub fn from_parts(type_id: &TypeId, fields: &StructFields) -> Self {
        let payload = match fields {
            StructFields::Unit => DataStructPayloadWire::Unit,
            StructFields::Tuple(items) => DataStructPayloadWire::Tuple {
                fields: items.iter().map(DataWire::from).collect(),
            },
            StructFields::Named(entries) => DataStructPayloadWire::Named {
                fields: entries
                    .iter()
                    .map(|(k, v)| (k.to_string(), DataWire::from(v)))
                    .collect(),
            },
        };
        Self {
            module: type_id.module.to_string(),
            name: type_id.name.to_string(),
            payload,
        }
    }

    pub fn try_into_parts(self) -> Result<(TypeId, StructFields), WireError> {
        if self.module.is_empty() || self.name.is_empty() {
            return Err(WireError::InvalidTypeId {
                module: self.module,
                name: self.name,
            });
        }
        let type_id = TypeId::new(self.module, self.name);
        let fields = match self.payload {
            DataStructPayloadWire::Unit => StructFields::Unit,
            DataStructPayloadWire::Tuple { fields } => {
                let mut converted = Vec::with_capacity(fields.len());
                for item in fields {
                    converted.push(Data::try_from(item)?);
                }
                StructFields::Tuple(Arc::from(converted))
            }
            DataStructPayloadWire::Named { fields } => {
                let mut converted = Vec::with_capacity(fields.len());
                for (k, v) in fields {
                    converted.push((Arc::from(k), Data::try_from(v)?));
                }
                StructFields::Named(Arc::from(converted))
            }
        };
        Ok((type_id, fields))
    }
}

/// Explicitly tagged lossless wire representation of [`Data`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum DataWire {
    Unit,
    Bool { value: bool },
    Int { value: WireInt },
    Float { value: WireFloat },
    String { value: String },
    Path { value: ResourcePathWire },
    List { items: Vec<DataWire> },
    Dict { entries: Vec<(String, DataWire)> },
    Struct(DataStructWire),
}

impl From<&Data> for DataWire {
    fn from(data: &Data) -> Self {
        match data {
            Data::Unit => Self::Unit,
            Data::Bool(value) => Self::Bool { value: *value },
            Data::Int(value) => Self::Int {
                value: WireInt(*value),
            },
            Data::Float(value) => Self::Float {
                value: WireFloat(*value),
            },
            Data::String(value) => Self::String {
                value: value.to_string(),
            },
            Data::Path(path) => Self::Path {
                value: ResourcePathWire::from(path),
            },
            Data::List(items) => Self::List {
                items: items.iter().map(Self::from).collect(),
            },
            Data::Dict(entries) => Self::Dict {
                entries: entries
                    .iter()
                    .map(|(k, v)| (k.to_string(), Self::from(v)))
                    .collect(),
            },
            Data::Struct(type_id, fields) => {
                Self::Struct(DataStructWire::from_parts(type_id, fields))
            }
        }
    }
}

impl TryFrom<DataWire> for Data {
    type Error = WireError;

    fn try_from(value: DataWire) -> Result<Self, Self::Error> {
        match value {
            DataWire::Unit => Ok(Self::Unit),
            DataWire::Bool { value } => Ok(Self::Bool(value)),
            DataWire::Int { value } => Ok(Self::Int(value.0)),
            DataWire::Float { value } => Ok(Self::Float(value.0)),
            DataWire::String { value } => Ok(Self::String(Arc::from(value))),
            DataWire::Path { value } => Ok(Self::Path(value.try_into_resource_path("Data::Path")?)),
            DataWire::List { items } => {
                let mut converted = Vec::with_capacity(items.len());
                for item in items {
                    converted.push(Self::try_from(item)?);
                }
                Ok(Self::List(Arc::from(converted)))
            }
            DataWire::Dict { entries } => {
                let mut converted = Vec::with_capacity(entries.len());
                for (k, v) in entries {
                    converted.push((Arc::from(k), Self::try_from(v)?));
                }
                Ok(Self::dict(converted))
            }
            DataWire::Struct(struct_wire) => {
                let (type_id, fields) = struct_wire.try_into_parts()?;
                Ok(Self::Struct(type_id, fields))
            }
        }
    }
}

/// Ordered list of node annotations (anonymous dicts and nominal structs).
pub type AttrsWire = Vec<DataWire>;

fn attrs_to_wire(attrs: &Attrs) -> AttrsWire {
    attrs.items().iter().map(DataWire::from).collect()
}

fn attrs_from_wire(items: AttrsWire) -> Result<Attrs, WireError> {
    if items.is_empty() {
        return Ok(Attrs::empty());
    }
    let mut converted = Vec::with_capacity(items.len());
    for item in items {
        converted.push(Data::try_from(item)?);
    }
    Ok(Attrs::from_items(converted))
}

/// Explicitly tagged lossless wire representation of [`CustomValue`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum CustomValueWire {
    Unit,
    Bool { value: bool },
    Int { value: WireInt },
    Float { value: WireFloat },
    String { value: String },
    Path { value: ResourcePathWire },
    Data { value: DataWire },
    Inline { value: InlineWire },
    Block { value: BlockWire },
    DataList { items: Vec<CustomValueWire> },
    ContentList { items: Vec<CustomValueWire> },
}

impl From<&CustomValue> for CustomValueWire {
    fn from(value: &CustomValue) -> Self {
        match value {
            CustomValue::Unit => Self::Unit,
            CustomValue::Bool(value) => Self::Bool { value: *value },
            CustomValue::Int(value) => Self::Int {
                value: WireInt(*value),
            },
            CustomValue::Float(value) => Self::Float {
                value: WireFloat(*value),
            },
            CustomValue::String(value) => Self::String {
                value: value.to_string(),
            },
            CustomValue::Path(path) => Self::Path {
                value: ResourcePathWire::from(path),
            },
            CustomValue::Data(data) => Self::Data {
                value: DataWire::from(data),
            },
            CustomValue::Inline(inline) => Self::Inline {
                value: InlineWire::from(inline),
            },
            CustomValue::Block(block) => Self::Block {
                value: BlockWire::from(block),
            },
            CustomValue::DataList(items) => Self::DataList {
                items: items.iter().map(Self::from).collect(),
            },
            CustomValue::ContentList(items) => Self::ContentList {
                items: items.iter().map(Self::from).collect(),
            },
        }
    }
}

impl TryFrom<CustomValueWire> for CustomValue {
    type Error = WireError;

    fn try_from(value: CustomValueWire) -> Result<Self, Self::Error> {
        match value {
            CustomValueWire::Unit => Ok(Self::Unit),
            CustomValueWire::Bool { value } => Ok(Self::Bool(value)),
            CustomValueWire::Int { value } => Ok(Self::Int(value.0)),
            CustomValueWire::Float { value } => Ok(Self::Float(value.0)),
            CustomValueWire::String { value } => Ok(Self::String(Arc::from(value))),
            CustomValueWire::Path { value } => {
                Ok(Self::Path(value.try_into_resource_path("CustomValue::Path")?))
            }
            CustomValueWire::Data { value } => Ok(Self::Data(Data::try_from(value)?)),
            CustomValueWire::Inline { value } => Ok(Self::Inline(Inline::try_from(value)?)),
            CustomValueWire::Block { value } => Ok(Self::Block(Block::try_from(value)?)),
            CustomValueWire::DataList { items } => {
                let mut converted = Vec::with_capacity(items.len());
                for item in items {
                    converted.push(Self::try_from(item)?);
                }
                Ok(Self::DataList(Arc::from(converted)))
            }
            CustomValueWire::ContentList { items } => {
                let mut converted = Vec::with_capacity(items.len());
                for item in items {
                    converted.push(Self::try_from(item)?);
                }
                Ok(Self::ContentList(Arc::from(converted)))
            }
        }
    }
}

/// Custom external content node wire payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomNodeWire {
    pub module: String,
    pub name: String,
    pub props: Vec<(String, CustomValueWire)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_slot: Option<Box<CustomValueWire>>,
}

impl From<&CustomNode> for CustomNodeWire {
    fn from(custom: &CustomNode) -> Self {
        Self {
            module: custom.module.to_string(),
            name: custom.name.to_string(),
            props: custom
                .props
                .iter()
                .map(|(k, v)| (k.to_string(), CustomValueWire::from(v)))
                .collect(),
            default_slot: custom
                .default_slot
                .as_deref()
                .map(|slot| Box::new(CustomValueWire::from(slot))),
        }
    }
}

impl TryFrom<CustomNodeWire> for CustomNode {
    type Error = WireError;

    fn try_from(custom: CustomNodeWire) -> Result<Self, Self::Error> {
        let mut props = Vec::with_capacity(custom.props.len());
        for (k, v) in custom.props {
            props.push((Arc::from(k), CustomValue::try_from(v)?));
        }
        let default_slot = match custom.default_slot {
            Some(slot) => Some(Box::new(CustomValue::try_from(*slot)?)),
            None => None,
        };
        Ok(Self {
            module: Arc::from(custom.module),
            name: Arc::from(custom.name),
            props: Arc::from(props),
            default_slot,
        })
    }
}

/// Lossless wire representation of [`InlineKind`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum InlineKindWire {
    Fragment {
        children: Vec<InlineWire>,
    },
    Text {
        value: String,
    },
    Strong {
        child: Box<InlineWire>,
    },
    Emph {
        child: Box<InlineWire>,
    },
    Strike {
        child: Box<InlineWire>,
    },
    Underline {
        child: Box<InlineWire>,
    },
    Raw {
        value: String,
    },
    Math {
        value: String,
    },
    Link {
        target: String,
        label: Box<InlineWire>,
    },
    WikiLink {
        target: String,
        label: Box<InlineWire>,
    },
    LinkPath {
        target: ResourcePathWire,
        label: Box<InlineWire>,
    },
    Image {
        target: String,
        alt: String,
    },
    ImagePath {
        target: ResourcePathWire,
        alt: String,
    },
    Custom(CustomNodeWire),
}

/// Lossless wire representation of [`Inline`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InlineWire {
    pub span: SpanWire,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attrs: AttrsWire,
    #[serde(flatten)]
    pub kind: InlineKindWire,
}

impl From<&Inline> for InlineWire {
    fn from(inline: &Inline) -> Self {
        let node = inline.node();
        let kind = match &node.kind {
            InlineKind::Fragment(children) => InlineKindWire::Fragment {
                children: children.iter().map(Self::from).collect(),
            },
            InlineKind::Text(value) => InlineKindWire::Text {
                value: value.to_string(),
            },
            InlineKind::Strong(child) => InlineKindWire::Strong {
                child: Box::new(Self::from(child)),
            },
            InlineKind::Emph(child) => InlineKindWire::Emph {
                child: Box::new(Self::from(child)),
            },
            InlineKind::Strike(child) => InlineKindWire::Strike {
                child: Box::new(Self::from(child)),
            },
            InlineKind::Underline(child) => InlineKindWire::Underline {
                child: Box::new(Self::from(child)),
            },
            InlineKind::Raw(value) => InlineKindWire::Raw {
                value: value.to_string(),
            },
            InlineKind::Math(value) => InlineKindWire::Math {
                value: value.to_string(),
            },
            InlineKind::Link { target, label } => InlineKindWire::Link {
                target: target.to_string(),
                label: Box::new(Self::from(label)),
            },
            InlineKind::WikiLink { target, label } => InlineKindWire::WikiLink {
                target: target.to_string(),
                label: Box::new(Self::from(label)),
            },
            InlineKind::LinkPath { target, label } => InlineKindWire::LinkPath {
                target: ResourcePathWire::from(target),
                label: Box::new(Self::from(label)),
            },
            InlineKind::Image { target, alt } => InlineKindWire::Image {
                target: target.to_string(),
                alt: alt.to_string(),
            },
            InlineKind::ImagePath { target, alt } => InlineKindWire::ImagePath {
                target: ResourcePathWire::from(target),
                alt: alt.to_string(),
            },
            InlineKind::Custom(custom) => InlineKindWire::Custom(CustomNodeWire::from(custom)),
        };
        Self {
            span: SpanWire::from(node.span),
            attrs: attrs_to_wire(&node.attrs),
            kind,
        }
    }
}

impl TryFrom<InlineWire> for Inline {
    type Error = WireError;

    fn try_from(wire: InlineWire) -> Result<Self, Self::Error> {
        let attrs = attrs_from_wire(wire.attrs)?;
        let span = Span::from(wire.span);
        let kind = match wire.kind {
            InlineKindWire::Fragment { children } => {
                let mut converted = Vec::with_capacity(children.len());
                for child in children {
                    converted.push(Self::try_from(child)?);
                }
                InlineKind::Fragment(Arc::from(converted))
            }
            InlineKindWire::Text { value } => InlineKind::Text(Arc::from(value)),
            InlineKindWire::Strong { child } => InlineKind::Strong(Self::try_from(*child)?),
            InlineKindWire::Emph { child } => InlineKind::Emph(Self::try_from(*child)?),
            InlineKindWire::Strike { child } => InlineKind::Strike(Self::try_from(*child)?),
            InlineKindWire::Underline { child } => InlineKind::Underline(Self::try_from(*child)?),
            InlineKindWire::Raw { value } => InlineKind::Raw(Arc::from(value)),
            InlineKindWire::Math { value } => InlineKind::Math(Arc::from(value)),
            InlineKindWire::Link { target, label } => InlineKind::Link {
                target: Arc::from(target),
                label: Self::try_from(*label)?,
            },
            InlineKindWire::WikiLink { target, label } => InlineKind::WikiLink {
                target: Arc::from(target),
                label: Self::try_from(*label)?,
            },
            InlineKindWire::LinkPath { target, label } => InlineKind::LinkPath {
                target: target.try_into_resource_path("InlineKind::LinkPath")?,
                label: Self::try_from(*label)?,
            },
            InlineKindWire::Image { target, alt } => InlineKind::Image {
                target: Arc::from(target),
                alt: Arc::from(alt),
            },
            InlineKindWire::ImagePath { target, alt } => InlineKind::ImagePath {
                target: target.try_into_resource_path("InlineKind::ImagePath")?,
                alt: Arc::from(alt),
            },
            InlineKindWire::Custom(custom) => InlineKind::Custom(CustomNode::try_from(custom)?),
        };
        Ok(Self::new(kind, attrs, span))
    }
}

/// Lossless wire representation of [`BlockKind`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum BlockKindWire {
    Document {
        body: Box<BlockWire>,
    },
    Fragment {
        children: Vec<BlockWire>,
    },
    Paragraph {
        content: InlineWire,
    },
    Heading {
        level: u8,
        title: InlineWire,
    },
    Callout {
        callout_kind: String,
        body: Box<BlockWire>,
    },
    CodeBlock {
        lang: String,
        text: String,
    },
    List {
        ordered: bool,
        start: u64,
        items: Vec<BlockWire>,
    },
    ListItem {
        body: Box<BlockWire>,
    },
    Quote {
        body: Box<BlockWire>,
    },
    Divider,
    Table {
        headers: Vec<InlineWire>,
        alignments: Vec<TableAlignWire>,
        rows: Vec<Vec<InlineWire>>,
    },
    Math {
        expr: String,
    },
    Custom(CustomNodeWire),
    Div {
        body: Box<BlockWire>,
    },
    SectionBox {
        body: Box<BlockWire>,
    },
    Section {
        heading: Box<BlockWire>,
        body: Box<BlockWire>,
    },
}

/// Lossless wire representation of [`Block`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockWire {
    pub span: SpanWire,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attrs: AttrsWire,
    #[serde(flatten)]
    pub kind: BlockKindWire,
}

impl From<&Block> for BlockWire {
    fn from(block: &Block) -> Self {
        let node = block.node();
        let kind = match &node.kind {
            BlockKind::Document(body) => BlockKindWire::Document {
                body: Box::new(Self::from(body)),
            },
            BlockKind::Fragment(children) => BlockKindWire::Fragment {
                children: children.iter().map(Self::from).collect(),
            },
            BlockKind::Paragraph(content) => BlockKindWire::Paragraph {
                content: InlineWire::from(content),
            },
            BlockKind::Heading { level, title } => BlockKindWire::Heading {
                level: *level,
                title: InlineWire::from(title),
            },
            BlockKind::Callout { kind, body } => BlockKindWire::Callout {
                callout_kind: kind.to_string(),
                body: Box::new(Self::from(body)),
            },
            BlockKind::CodeBlock { lang, text } => BlockKindWire::CodeBlock {
                lang: lang.to_string(),
                text: text.to_string(),
            },
            BlockKind::List {
                ordered,
                start,
                items,
            } => BlockKindWire::List {
                ordered: *ordered,
                start: *start,
                items: items.iter().map(Self::from).collect(),
            },
            BlockKind::ListItem(body) => BlockKindWire::ListItem {
                body: Box::new(Self::from(body)),
            },
            BlockKind::Quote(body) => BlockKindWire::Quote {
                body: Box::new(Self::from(body)),
            },
            BlockKind::Divider => BlockKindWire::Divider,
            BlockKind::Table {
                headers,
                alignments,
                rows,
            } => BlockKindWire::Table {
                headers: headers.iter().map(InlineWire::from).collect(),
                alignments: alignments.iter().copied().map(TableAlignWire::from).collect(),
                rows: rows
                    .iter()
                    .map(|row| row.iter().map(InlineWire::from).collect())
                    .collect(),
            },
            BlockKind::Math(expr) => BlockKindWire::Math {
                expr: expr.to_string(),
            },
            BlockKind::Custom(custom) => BlockKindWire::Custom(CustomNodeWire::from(custom)),
            BlockKind::Div(body) => BlockKindWire::Div {
                body: Box::new(Self::from(body)),
            },
            BlockKind::SectionBox(body) => BlockKindWire::SectionBox {
                body: Box::new(Self::from(body)),
            },
            BlockKind::Section { heading, body } => BlockKindWire::Section {
                heading: Box::new(Self::from(heading)),
                body: Box::new(Self::from(body)),
            },
        };
        Self {
            span: SpanWire::from(node.span),
            attrs: attrs_to_wire(&node.attrs),
            kind,
        }
    }
}

impl TryFrom<BlockWire> for Block {
    type Error = WireError;

    fn try_from(wire: BlockWire) -> Result<Self, Self::Error> {
        let attrs = attrs_from_wire(wire.attrs)?;
        let span = Span::from(wire.span);
        let kind = match wire.kind {
            BlockKindWire::Document { body } => BlockKind::Document(Self::try_from(*body)?),
            BlockKindWire::Fragment { children } => {
                let mut converted = Vec::with_capacity(children.len());
                for child in children {
                    converted.push(Self::try_from(child)?);
                }
                BlockKind::Fragment(Arc::from(converted))
            }
            BlockKindWire::Paragraph { content } => {
                BlockKind::Paragraph(Inline::try_from(content)?)
            }
            BlockKindWire::Heading { level, title } => BlockKind::Heading {
                level,
                title: Inline::try_from(title)?,
            },
            BlockKindWire::Callout { callout_kind, body } => BlockKind::Callout {
                kind: Arc::from(callout_kind),
                body: Self::try_from(*body)?,
            },
            BlockKindWire::CodeBlock { lang, text } => BlockKind::CodeBlock {
                lang: Arc::from(lang),
                text: Arc::from(text),
            },
            BlockKindWire::List {
                ordered,
                start,
                items,
            } => {
                let mut converted = Vec::with_capacity(items.len());
                for item in items {
                    converted.push(Self::try_from(item)?);
                }
                BlockKind::List {
                    ordered,
                    start,
                    items: Arc::from(converted),
                }
            }
            BlockKindWire::ListItem { body } => BlockKind::ListItem(Self::try_from(*body)?),
            BlockKindWire::Quote { body } => BlockKind::Quote(Self::try_from(*body)?),
            BlockKindWire::Divider => BlockKind::Divider,
            BlockKindWire::Table {
                headers,
                alignments,
                rows,
            } => {
                let mut converted_headers = Vec::with_capacity(headers.len());
                for cell in headers {
                    converted_headers.push(Inline::try_from(cell)?);
                }
                let converted_alignments: Vec<TableAlign> =
                    alignments.into_iter().map(TableAlign::from).collect();
                let mut converted_rows: Vec<Arc<[Inline]>> = Vec::with_capacity(rows.len());
                for row in rows {
                    let mut converted_row = Vec::with_capacity(row.len());
                    for cell in row {
                        converted_row.push(Inline::try_from(cell)?);
                    }
                    converted_rows.push(Arc::from(converted_row));
                }
                BlockKind::Table {
                    headers: Arc::from(converted_headers),
                    alignments: Arc::from(converted_alignments),
                    rows: Arc::from(converted_rows),
                }
            }
            BlockKindWire::Math { expr } => BlockKind::Math(Arc::from(expr)),
            BlockKindWire::Custom(custom) => BlockKind::Custom(CustomNode::try_from(custom)?),
            BlockKindWire::Div { body } => BlockKind::Div(Self::try_from(*body)?),
            BlockKindWire::SectionBox { body } => BlockKind::SectionBox(Self::try_from(*body)?),
            BlockKindWire::Section { heading, body } => BlockKind::Section {
                heading: Self::try_from(*heading)?,
                body: Self::try_from(*body)?,
            },
        };
        Ok(Self::new(kind, attrs, span))
    }
}

impl Block {
    /// Convert this evaluated [`Block`] tree into its lossless wire representation.
    pub fn to_wire(&self) -> BlockWire {
        BlockWire::from(self)
    }

    /// Reconstruct a validated [`Block`] tree from its lossless wire representation.
    pub fn from_wire(wire: BlockWire) -> Result<Self, WireError> {
        Self::try_from(wire)
    }
}

impl Inline {
    /// Convert this evaluated [`Inline`] tree into its lossless wire representation.
    pub fn to_wire(&self) -> InlineWire {
        InlineWire::from(self)
    }

    /// Reconstruct a validated [`Inline`] tree from its lossless wire representation.
    pub fn from_wire(wire: InlineWire) -> Result<Self, WireError> {
        Self::try_from(wire)
    }
}
