//! Unified, zero-dependency, immutable POD `Data` value model, nominal `TypeId`,
//! `StructValue`, RFC 8259 JSON parsing/serialization, and read-only `DataHost`
//! trait for `notist-core`.

use crate::path::{ResourcePath, ResourceRoot};
use std::fmt;
use std::sync::Arc;

/// Canonical nominal type identifier for a user-defined POD `struct`:
/// normalized module path + struct name (e.g. `meta.not::Agent`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TypeId {
    pub module: Arc<str>,
    pub name: Arc<str>,
}

impl TypeId {
    pub fn new(module: impl Into<Arc<str>>, name: impl Into<Arc<str>>) -> Self {
        Self {
            module: module.into(),
            name: name.into(),
        }
    }

    pub fn canonical(&self) -> String {
        format!("{}::{}", self.module, self.name)
    }

    pub fn parse_canonical(s: &str) -> Option<Self> {
        let (module, name) = s.rsplit_once("::")?;
        if module.is_empty() || name.is_empty() {
            return None;
        }
        Some(Self::new(module, name))
    }
}

impl fmt::Display for TypeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}::{}", self.module, self.name)
    }
}

/// Payload fields of a nominal POD `struct` value.
#[derive(Debug, Clone, PartialEq)]
pub enum StructFields {
    Unit,
    Tuple(Arc<[Data]>),
    Named(Arc<[(Arc<str>, Data)]>),
}

/// Immutable value-semantics instance of a nominal POD `struct`.
#[derive(Debug, Clone, PartialEq)]
pub struct StructValue {
    pub type_id: TypeId,
    pub fields: StructFields,
}

impl StructValue {
    pub fn unit(type_id: TypeId) -> Self {
        Self {
            type_id,
            fields: StructFields::Unit,
        }
    }

    pub fn tuple(type_id: TypeId, items: Vec<Data>) -> Self {
        Self {
            type_id,
            fields: StructFields::Tuple(Arc::from(items)),
        }
    }

    pub fn named(type_id: TypeId, fields: Vec<(Arc<str>, Data)>) -> Self {
        Self {
            type_id,
            fields: StructFields::Named(Arc::from(fields)),
        }
    }

    pub fn to_data(&self) -> Data {
        Data::Struct(self.type_id.clone(), self.fields.clone())
    }

    pub fn field(&self, name: &str) -> Option<&Data> {
        if let StructFields::Named(fields) = &self.fields {
            fields
                .iter()
                .find(|(k, _)| k.as_ref() == name)
                .map(|(_, v)| v)
        } else {
            None
        }
    }

    pub fn tuple_field(&self, index: usize) -> Option<&Data> {
        if let StructFields::Tuple(items) = &self.fields {
            items.get(index)
        } else {
            None
        }
    }
}

impl fmt::Display for StructValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.fields {
            StructFields::Unit => write!(f, "{}", self.type_id.name),
            StructFields::Tuple(items) => {
                write!(f, "{}(", self.type_id.name)?;
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{item}")?;
                }
                write!(f, ")")
            }
            StructFields::Named(entries) => {
                write!(f, "{} {{", self.type_id.name)?;
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    } else {
                        write!(f, " ")?;
                    }
                    write!(f, "{k}: {v}")?;
                }
                if !entries.is_empty() {
                    write!(f, " ")?;
                }
                write!(f, "}}")
            }
        }
    }
}

/// Unified POD-scoped tagged dynamic value used for structured data (`read_json`,
/// `Data { ... }`, `data(x)`) and content node annotations (`Attrs`).
///
/// Preserves nominal `Struct` `TypeId` without flattening.
///
/// `Data::Dict` has **map semantics**: duplicate keys are deduplicated on
/// insertion (last write wins) while preserving deterministic insertion order
/// for display/serialization, and `==` / `!=` compares dictionaries
/// key-order-independently.
#[derive(Debug, Clone)]
pub enum Data {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(Arc<str>),
    Path(ResourcePath),
    List(Arc<[Data]>),
    Dict(Arc<[(Arc<str>, Data)]>),
    Struct(TypeId, StructFields),
}

impl PartialEq for Data {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Unit, Self::Unit) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::Float(a), Self::Float(b)) => a == b,
            (Self::String(a), Self::String(b)) => a == b,
            (Self::Path(a), Self::Path(b)) => a == b,
            (Self::List(a), Self::List(b)) => a == b,
            (Self::Dict(a), Self::Dict(b)) => dicts_equal(a, b),
            (Self::Struct(ta, fa), Self::Struct(tb, fb)) => ta == tb && fa == fb,
            _ => false,
        }
    }
}

fn dicts_equal(a: &[(Arc<str>, Data)], b: &[(Arc<str>, Data)]) -> bool {
    // Compare effective last-write-wins key->value maps independent of key order.
    fn last_value<'a>(entries: &'a [(Arc<str>, Data)], key: &str) -> Option<&'a Data> {
        entries
            .iter()
            .rev()
            .find(|(k, _)| k.as_ref() == key)
            .map(|(_, v)| v)
    }

    // Fast check: every key's effective value in `a` matches its effective value in `b`.
    for (idx, (k, _)) in a.iter().enumerate() {
        // Only evaluate each distinct key once (at its last occurrence).
        if a[idx + 1..].iter().any(|(later_k, _)| later_k == k) {
            continue;
        }
        let va = &a[idx].1;
        match last_value(b, k) {
            Some(vb) if va == vb => {}
            _ => return false,
        }
    }
    // Ensure `b` has no extra keys absent from `a`.
    for (idx, (k, _)) in b.iter().enumerate() {
        if b[idx + 1..].iter().any(|(later_k, _)| later_k == k) {
            continue;
        }
        if last_value(a, k).is_none() {
            return false;
        }
    }
    true
}

/// Read-only external data host supplied by an embedder (such as `notist-ssg`)
/// during document evaluation. `notist-core` itself performs zero filesystem IO.
pub trait DataHost: Sync {
    /// Read and parse a JSON document at the workspace-relative `path`.
    fn read_json(&self, path: &ResourcePath) -> Result<Data, String>;

    /// Read a UTF-8 plain-text file at the workspace-relative `path`.
    fn read_text(&self, path: &ResourcePath) -> Result<String, String> {
        Err(format!(
            "cannot read text `{path}`: data host does not support text reads"
        ))
    }

    /// Optional hook to intercept or override package-anchored file reads
    /// (`ResourceRoot::Package`) during `read_text` / `read_json`.
    ///
    /// Returning `None` (the default) delegates to
    /// [`crate::PackageImportContext::read_package_str`] and notifies
    /// [`Self::on_package_read`]. Returning `Some(result)` uses the host's
    /// tracked or live result directly.
    fn read_package_text(
        &self,
        _pkg: &crate::PackageId,
        _rel: &str,
        _ctx: Option<&crate::PackageImportContext>,
    ) -> Option<Result<String, String>> {
        None
    }

    /// Observer invoked whenever evaluation reads a package-anchored file
    /// (including `read_text` / `read_json` inside `struct` field defaults),
    /// enabling incremental dependency tracking and file-watch registration.
    fn on_package_read(&self, _pkg: &crate::PackageId, _rel: &str) {}
}

/// Default `DataHost` that rejects external data reads.
pub struct NoDataHost;

impl DataHost for NoDataHost {
    fn read_json(&self, path: &ResourcePath) -> Result<Data, String> {
        Err(format!(
            "cannot read JSON `{path}`: no data host configured"
        ))
    }

    fn read_text(&self, path: &ResourcePath) -> Result<String, String> {
        Err(format!(
            "cannot read text `{path}`: no data host configured"
        ))
    }
}

impl Data {
    pub fn unit() -> Self {
        Self::Unit
    }

    pub fn null() -> Self {
        Self::Unit
    }

    pub fn dict(entries: Vec<(Arc<str>, Data)>) -> Self {
        let mut dedup: Vec<(Arc<str>, Data)> = Vec::with_capacity(entries.len());
        for (k, v) in entries {
            if let Some(existing) = dedup.iter_mut().find(|(ek, _)| *ek == k) {
                existing.1 = v;
            } else {
                dedup.push((k, v));
            }
        }
        Self::Dict(Arc::from(dedup))
    }

    /// Parse an RFC 8259 JSON text into a `Data` value (`null` -> `Data::Unit`,
    /// arrays -> `Data::List`, objects -> `Data::Dict`).
    pub fn parse(input: &str) -> Result<Self, String> {
        let mut parser = JsonParser::new(input);
        let value = parser.parse_value(0)?;
        parser.skip_ws();
        if parser.pos < parser.bytes.len() {
            return Err(format!("trailing JSON characters at byte {}", parser.pos));
        }
        Ok(value)
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Self::Unit)
    }

    pub fn get(&self, key: &str) -> Data {
        match self {
            Self::Dict(entries) | Self::Struct(_, StructFields::Named(entries)) => {
                for (k, v) in entries.iter().rev() {
                    if k.as_ref() == key {
                        return v.clone();
                    }
                }
                Self::Unit
            }
            _ => Self::Unit,
        }
    }

    pub fn at(&self, index: i64) -> Data {
        if let Ok(idx) = usize::try_from(index) {
            match self {
                Self::List(items) | Self::Struct(_, StructFields::Tuple(items)) => {
                    if let Some(item) = items.get(idx) {
                        return item.clone();
                    }
                }
                _ => {}
            }
        }
        Self::Unit
    }

    pub fn as_string(&self, default: &str) -> Arc<str> {
        match self {
            Self::String(s) => Arc::clone(s),
            _ => Arc::from(default),
        }
    }

    pub fn as_int(&self, default: i64) -> i64 {
        match self {
            Self::Int(n) => *n,
            _ => default,
        }
    }

    pub fn as_bool(&self, default: bool) -> bool {
        match self {
            Self::Bool(b) => *b,
            _ => default,
        }
    }

    pub fn as_list(&self) -> Arc<[Data]> {
        match self {
            Self::List(items) => Arc::clone(items),
            _ => Arc::from([]),
        }
    }

    pub fn len(&self) -> i64 {
        match self {
            Self::List(items) | Self::Struct(_, StructFields::Tuple(items)) => items.len() as i64,
            Self::Dict(entries) | Self::Struct(_, StructFields::Named(entries)) => {
                entries.len() as i64
            }
            Self::String(s) => s.len() as i64,
            _ => 0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Serialize this `Data` value to RFC 8259 JSON.
    ///
    /// - `Data::Path`: workspace-anchored paths serialize directly as their canonical
    ///   workspace-relative path string (without a `$path` wrapper); package-anchored paths
    ///   serialize unambiguously as `{"package":"<pkg-id>","path":"<rel>"}`.
    ///   `Data::parse` / `read_json` never produces `Data::Path`.
    /// - `Data::Dict` serializes as a plain JSON object.
    /// - `Data::Struct` preserves nominal type identity as:
    ///   `{"$type":"<module>::<name>","kind":"unit|tuple|named","fields":...}`.
    pub fn to_json_string(&self) -> String {
        let mut out = String::new();
        self.write_json(&mut out);
        out
    }

    fn write_json(&self, out: &mut String) {
        use std::fmt::Write as _;
        match self {
            Self::Unit => out.push_str("null"),
            Self::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Self::Int(n) => {
                let _ = write!(out, "{n}");
            }
            Self::Float(f) => {
                if f.is_finite() {
                    let _ = write!(out, "{f}");
                } else {
                    out.push_str("null");
                }
            }
            Self::String(s) => write_json_string(s, out),
            Self::Path(p) => match p.root() {
                ResourceRoot::Workspace => write_json_string(p.rel(), out),
                ResourceRoot::Package(pkg) => {
                    out.push_str("{\"package\":");
                    write_json_string(pkg.as_str(), out);
                    out.push_str(",\"path\":");
                    write_json_string(p.rel(), out);
                    out.push('}');
                }
            },
            Self::List(items) => {
                out.push('[');
                for (idx, item) in items.iter().enumerate() {
                    if idx > 0 {
                        out.push(',');
                    }
                    item.write_json(out);
                }
                out.push(']');
            }
            Self::Dict(entries) => {
                out.push('{');
                for (idx, (k, v)) in entries.iter().enumerate() {
                    if idx > 0 {
                        out.push(',');
                    }
                    write_json_string(k, out);
                    out.push(':');
                    v.write_json(out);
                }
                out.push('}');
            }
            Self::Struct(type_id, fields) => {
                out.push_str("{\"$type\":");
                write_json_string(&type_id.canonical(), out);
                out.push_str(",\"kind\":");
                match fields {
                    StructFields::Unit => {
                        out.push_str("\"unit\",\"fields\":null");
                    }
                    StructFields::Tuple(items) => {
                        out.push_str("\"tuple\",\"fields\":[");
                        for (idx, item) in items.iter().enumerate() {
                            if idx > 0 {
                                out.push(',');
                            }
                            item.write_json(out);
                        }
                        out.push(']');
                    }
                    StructFields::Named(entries) => {
                        out.push_str("\"named\",\"fields\":{");
                        for (idx, (k, v)) in entries.iter().enumerate() {
                            if idx > 0 {
                                out.push(',');
                            }
                            write_json_string(k, out);
                            out.push(':');
                            v.write_json(out);
                        }
                        out.push('}');
                    }
                }
                out.push('}');
            }
        }
    }
}

fn write_json_string(s: &str, out: &mut String) {
    use std::fmt::Write as _;
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

impl fmt::Display for Data {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unit => write!(f, "()"),
            Self::Bool(b) => write!(f, "{b}"),
            Self::Int(n) => write!(f, "{n}"),
            Self::Float(v) => write!(f, "{v}"),
            Self::String(s) => write!(f, "{s:?}"),
            Self::Path(p) => match p.root() {
                ResourceRoot::Workspace => write!(f, "p{:?}", p.rel()),
                ResourceRoot::Package(_) => write!(f, "p{:?}", p.to_string()),
            },
            Self::List(items) => {
                write!(f, "(")?;
                for (idx, item) in items.iter().enumerate() {
                    if idx > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{item}")?;
                }
                if items.len() == 1 {
                    write!(f, ",")?;
                }
                write!(f, ")")
            }
            Self::Dict(entries) => {
                write!(f, "{{")?;
                for (idx, (k, v)) in entries.iter().enumerate() {
                    if idx > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{k}: {v}")?;
                }
                write!(f, "}}")
            }
            Self::Struct(type_id, fields) => {
                let sv = StructValue {
                    type_id: type_id.clone(),
                    fields: fields.clone(),
                };
                write!(f, "{sv}")
            }
        }
    }
}

#[cfg(feature = "serde")]
mod serde_impl {
    use super::*;
    use serde::de::{self, MapAccess, SeqAccess, Visitor};
    use serde::ser::{SerializeMap, SerializeSeq};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    impl Serialize for Data {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            match self {
                Data::Unit => serializer.serialize_none(),
                Data::Bool(b) => serializer.serialize_bool(*b),
                Data::Int(n) => serializer.serialize_i64(*n),
                Data::Float(f) => {
                    if f.is_finite() {
                        serializer.serialize_f64(*f)
                    } else {
                        serializer.serialize_none()
                    }
                }
                Data::String(s) => serializer.serialize_str(s),
                Data::Path(p) => p.serialize(serializer),
                Data::List(items) => {
                    let mut seq = serializer.serialize_seq(Some(items.len()))?;
                    for item in items.iter() {
                        seq.serialize_element(item)?;
                    }
                    seq.end()
                }
                Data::Dict(entries) => {
                    let mut map = serializer.serialize_map(Some(entries.len()))?;
                    for (k, v) in entries.iter() {
                        map.serialize_entry(k.as_ref(), v)?;
                    }
                    map.end()
                }
                Data::Struct(type_id, fields) => {
                    let mut map = serializer.serialize_map(Some(3))?;
                    map.serialize_entry("$type", &type_id.canonical())?;
                    match fields {
                        StructFields::Unit => {
                            map.serialize_entry("kind", "unit")?;
                            map.serialize_entry("fields", &Option::<()>::None)?;
                        }
                        StructFields::Tuple(items) => {
                            map.serialize_entry("kind", "tuple")?;
                            struct TupleSlice<'a>(&'a [Data]);
                            impl Serialize for TupleSlice<'_> {
                                fn serialize<S: Serializer>(
                                    &self,
                                    s: S,
                                ) -> Result<S::Ok, S::Error> {
                                    let mut seq = s.serialize_seq(Some(self.0.len()))?;
                                    for item in self.0 {
                                        seq.serialize_element(item)?;
                                    }
                                    seq.end()
                                }
                            }
                            map.serialize_entry("fields", &TupleSlice(items))?;
                        }
                        StructFields::Named(entries) => {
                            map.serialize_entry("kind", "named")?;
                            struct NamedSlice<'a>(&'a [(Arc<str>, Data)]);
                            impl Serialize for NamedSlice<'_> {
                                fn serialize<S: Serializer>(
                                    &self,
                                    s: S,
                                ) -> Result<S::Ok, S::Error> {
                                    let mut m = s.serialize_map(Some(self.0.len()))?;
                                    for (k, v) in self.0 {
                                        m.serialize_entry(k.as_ref(), v)?;
                                    }
                                    m.end()
                                }
                            }
                            map.serialize_entry("fields", &NamedSlice(entries))?;
                        }
                    }
                    map.end()
                }
            }
        }
    }

    impl<'de> Deserialize<'de> for Data {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct DataVisitor;

            impl<'de> Visitor<'de> for DataVisitor {
                type Value = Data;

                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("any valid Notist Data value")
                }

                fn visit_unit<E: de::Error>(self) -> Result<Data, E> {
                    Ok(Data::Unit)
                }

                fn visit_none<E: de::Error>(self) -> Result<Data, E> {
                    Ok(Data::Unit)
                }

                fn visit_bool<E: de::Error>(self, v: bool) -> Result<Data, E> {
                    Ok(Data::Bool(v))
                }

                fn visit_i64<E: de::Error>(self, v: i64) -> Result<Data, E> {
                    Ok(Data::Int(v))
                }

                fn visit_u64<E: de::Error>(self, v: u64) -> Result<Data, E> {
                    if let Ok(n) = i64::try_from(v) {
                        Ok(Data::Int(n))
                    } else {
                        Ok(Data::Float(v as f64))
                    }
                }

                fn visit_f64<E: de::Error>(self, v: f64) -> Result<Data, E> {
                    Ok(Data::Float(v))
                }

                fn visit_str<E: de::Error>(self, v: &str) -> Result<Data, E> {
                    Ok(Data::String(Arc::from(v)))
                }

                fn visit_string<E: de::Error>(self, v: String) -> Result<Data, E> {
                    Ok(Data::String(Arc::from(v)))
                }

                fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Data, A::Error> {
                    let mut items = Vec::new();
                    while let Some(item) = seq.next_element()? {
                        items.push(item);
                    }
                    Ok(Data::List(Arc::from(items)))
                }

                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Data, A::Error> {
                    let mut entries: Vec<(Arc<str>, Data)> = Vec::new();
                    while let Some((k, v)) = map.next_entry::<String, Data>()? {
                        entries.push((Arc::from(k), v));
                    }
                    // JSON deserialization is a one-way projection: never infer
                    // nominal `Data::Struct` identity from plain JSON object keys.
                    Ok(Data::dict(entries))
                }
            }

            deserializer.deserialize_any(DataVisitor)
        }
    }
}

const MAX_JSON_DEPTH: usize = 256;

struct JsonParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n')
        {
            self.pos += 1;
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<Data, String> {
        if depth > MAX_JSON_DEPTH {
            return Err("JSON nesting depth limit exceeded".into());
        }
        self.skip_ws();
        let Some(&b) = self.bytes.get(self.pos) else {
            return Err("unexpected end of JSON input".into());
        };
        match b {
            b'n' => self.parse_literal(b"null", Data::Unit),
            b't' => self.parse_literal(b"true", Data::Bool(true)),
            b'f' => self.parse_literal(b"false", Data::Bool(false)),
            b'"' => self.parse_string().map(Data::String),
            b'[' => self.parse_array(depth + 1),
            b'{' => self.parse_object(depth + 1),
            b'-' | b'0'..=b'9' => self.parse_number(),
            other => Err(format!(
                "unexpected JSON byte {:?} at offset {}",
                other as char, self.pos
            )),
        }
    }

    fn parse_literal(&mut self, expected: &[u8], data: Data) -> Result<Data, String> {
        if self.bytes[self.pos..].starts_with(expected) {
            self.pos += expected.len();
            Ok(data)
        } else {
            Err(format!("invalid JSON literal at offset {}", self.pos))
        }
    }

    fn parse_string(&mut self) -> Result<Arc<str>, String> {
        if self.bytes.get(self.pos) != Some(&b'"') {
            return Err(format!("expected `\"` at offset {}", self.pos));
        }
        self.pos += 1;
        let start = self.pos;
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b'"' => {
                    let s = &self.src[start..self.pos];
                    self.pos += 1;
                    return Ok(Arc::from(s));
                }
                b'\\' => break,
                0x00..=0x1f => {
                    return Err(format!(
                        "unescaped control character in JSON string at offset {}",
                        self.pos
                    ));
                }
                _ => self.pos += 1,
            }
        }
        let mut out = String::from(&self.src[start..self.pos]);
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b'"' => {
                    self.pos += 1;
                    return Ok(Arc::from(out));
                }
                b'\\' => {
                    self.pos += 1;
                    let Some(&esc) = self.bytes.get(self.pos) else {
                        return Err("unterminated JSON escape".into());
                    };
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                    return Err("unpaired high surrogate in JSON string".into());
                                }
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err("invalid low surrogate in JSON string".into());
                                }
                                let combined = 0x10000
                                    + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                let ch = char::from_u32(combined)
                                    .ok_or_else(|| "invalid unicode scalar".to_owned())?;
                                out.push(ch);
                            } else if (0xDC00..=0xDFFF).contains(&code) {
                                return Err("unpaired low surrogate in JSON string".into());
                            } else {
                                let ch = char::from_u32(code as u32)
                                    .ok_or_else(|| "invalid unicode scalar".to_owned())?;
                                out.push(ch);
                            }
                        }
                        other => {
                            return Err(format!("invalid JSON escape `\\{}`", other as char));
                        }
                    }
                }
                0x00..=0x1f => {
                    return Err(format!(
                        "unescaped control character in JSON string at offset {}",
                        self.pos
                    ));
                }
                _ => {
                    let ch = self.src[self.pos..].chars().next().expect("valid utf-8");
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
        Err("unterminated JSON string".into())
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        let Some(slice) = self.src.get(self.pos..self.pos + 4) else {
            return Err("truncated \\uXXXX escape in JSON string".into());
        };
        let val = u16::from_str_radix(slice, 16)
            .map_err(|_| format!("invalid \\uXXXX hex escape `{slice}`"))?;
        self.pos += 4;
        Ok(val)
    }

    fn parse_number(&mut self) -> Result<Data, String> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        match self.bytes.get(self.pos) {
            Some(b'0') => {
                self.pos += 1;
            }
            Some(b'1'..=b'9') => {
                while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                    self.pos += 1;
                }
            }
            _ => return Err(format!("invalid JSON number at offset {start}")),
        }
        let mut is_float = false;
        if self.bytes.get(self.pos) == Some(&b'.') {
            is_float = true;
            self.pos += 1;
            let frac_start = self.pos;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
            if self.pos == frac_start {
                return Err(format!("invalid JSON fraction at offset {start}"));
            }
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let exp_start = self.pos;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
            if self.pos == exp_start {
                return Err(format!("invalid JSON exponent at offset {start}"));
            }
        }
        let raw = &self.src[start..self.pos];
        if !is_float && let Ok(n) = raw.parse::<i64>() {
            return Ok(Data::Int(n));
        }
        let f = raw
            .parse::<f64>()
            .map_err(|_| format!("invalid JSON number `{raw}`"))?;
        if !f.is_finite() {
            return Err(format!("non-finite JSON number `{raw}`"));
        }
        Ok(Data::Float(f))
    }

    fn parse_array(&mut self, depth: usize) -> Result<Data, String> {
        self.pos += 1;
        self.skip_ws();
        let mut items = Vec::new();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            return Ok(Data::List(Arc::from(items)));
        }
        loop {
            items.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Data::List(Arc::from(items)));
                }
                _ => return Err(format!("expected `,` or `]` at offset {}", self.pos)),
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<Data, String> {
        self.pos += 1;
        self.skip_ws();
        let mut entries = Vec::new();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            return Ok(Data::Dict(Arc::from(entries)));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b':') {
                return Err(format!("expected `:` at offset {}", self.pos));
            }
            self.pos += 1;
            let value = self.parse_value(depth)?;
            entries.push((key, value));
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Data::dict(entries));
                }
                _ => return Err(format!("expected `,` or `}}` at offset {}", self.pos)),
            }
        }
    }
}
