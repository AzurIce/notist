use crate::{Error, Page, SiteConfig};
use notist::{Resources, resources::ResourceKind};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};
use tera::{Filter, Kwargs, State, Tera};

/// Convert a `serde_json::Value` directly into a `tera::Value`.
///
/// Going through `tera::Value::try_from_serializable` breaks when Cargo
/// feature unification enables `serde_json/arbitrary_precision`: `serde_json`
/// then serializes `Number` as an internal `$serde_json::private::Number`
/// struct, which Tera's serializer turns into a map instead of a number.
pub(crate) fn json_to_value(value: &serde_json::Value) -> Result<tera::Value, Error> {
    match value {
        serde_json::Value::Null => Ok(tera::Value::none()),
        serde_json::Value::Bool(b) => Ok(tera::Value::from(*b)),
        serde_json::Value::Number(n) => json_number_to_value(n),
        serde_json::Value::String(s) => Ok(tera::Value::from(s.as_str())),
        serde_json::Value::Array(items) => items
            .iter()
            .map(json_to_value)
            .collect::<Result<Vec<_>, _>>()
            .map(tera::Value::from),
        serde_json::Value::Object(entries) => {
            let mut map = tera::Map::with_capacity(entries.len());
            for (key, value) in entries {
                map.insert(
                    tera::value::Key::String(Arc::from(key.as_str())),
                    json_to_value(value)?,
                );
            }
            Ok(tera::Value::from(map))
        }
    }
}

fn json_number_to_value(number: &serde_json::Number) -> Result<tera::Value, Error> {
    if let Some(u) = number.as_u64() {
        Ok(tera::Value::from(u))
    } else if let Some(i) = number.as_i64().filter(|&i| i < 0) {
        Ok(tera::Value::from(i))
    } else if let Some(u) = number.as_u128() {
        Ok(tera::Value::from(u))
    } else if let Some(i) = number.as_i128().filter(|&i| i < 0) {
        Ok(tera::Value::from(i))
    } else if let Some(f) = number.as_f64() {
        Ok(tera::Value::from(f))
    } else {
        Err(Error::Message(format!(
            "JSON number `{number}` cannot be represented in templates"
        )))
    }
}

pub(crate) fn json_map_to_value(
    entries: &BTreeMap<String, serde_json::Value>,
) -> Result<tera::Value, Error> {
    let mut map = tera::Map::with_capacity(entries.len());
    for (key, value) in entries {
        map.insert(
            tera::value::Key::String(Arc::from(key.as_str())),
            json_to_value(value)?,
        );
    }
    Ok(tera::Value::from(map))
}

pub(crate) fn page_to_value(page: &Page) -> Result<tera::Value, Error> {
    let Page {
        route,
        title,
        description,
        template,
        draft,
        attrs,
        headings,
        html,
        root,
        directory,
        ancestors,
    } = page;
    let mut map = tera::Map::with_capacity(11);
    map.insert(
        tera::value::Key::from("route"),
        tera::Value::try_from_serializable(route).map_err(|e| Error::Message(e.to_string()))?,
    );
    map.insert(
        tera::value::Key::from("title"),
        tera::Value::from(title.as_str()),
    );
    map.insert(
        tera::value::Key::from("description"),
        tera::Value::from(description.as_str()),
    );
    if let Some(template) = template {
        map.insert(
            tera::value::Key::from("template"),
            tera::Value::from(template.as_str()),
        );
    }
    map.insert(tera::value::Key::from("draft"), tera::Value::from(*draft));
    map.insert(tera::value::Key::from("attrs"), json_map_to_value(attrs)?);
    map.insert(
        tera::value::Key::from("headings"),
        tera::Value::try_from_serializable(headings).map_err(|e| Error::Message(e.to_string()))?,
    );
    map.insert(
        tera::value::Key::from("html"),
        tera::Value::from(html.as_str()),
    );
    map.insert(
        tera::value::Key::from("root"),
        tera::Value::from(root.as_str()),
    );
    map.insert(
        tera::value::Key::from("directory"),
        tera::Value::from(directory.as_str()),
    );
    map.insert(
        tera::value::Key::from("ancestors"),
        tera::Value::from(
            ancestors
                .iter()
                .map(|s| tera::Value::from(s.as_str()))
                .collect::<Vec<_>>(),
        ),
    );
    Ok(tera::Value::from(map))
}

pub(crate) fn files(resources: &impl Resources, root: &Path) -> Result<Vec<PathBuf>, Error> {
    let mut found = vec![];
    match resources.kind(root)? {
        None => return Ok(found),
        Some(ResourceKind::File) => {
            return Err(Error::Message(format!(
                "expected directory `{}`",
                root.display()
            )));
        }
        _ => {}
    }
    for path in resources.entries(root)? {
        if path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        {
            continue;
        }
        match resources.kind(&path)? {
            Some(ResourceKind::Directory) => found.extend(files(resources, &path)?),
            Some(ResourceKind::File) => found.push(path),
            None => {}
        }
    }
    found.sort();
    Ok(found)
}

/// Relative prefix from a page's output file to the output root.
pub(crate) fn page_root(output: &Path) -> String {
    crate::publication::url::relative_url(output, Path::new(""), true)
}

fn external(path: &str) -> bool {
    path.starts_with("//")
        || path
            .split(['/', '?', '#'])
            .next()
            .unwrap_or("")
            .contains(':')
}

fn state_page_root(state: &State) -> Option<String> {
    let page = state.get::<tera::Value>("page").ok().flatten()?;
    page.as_map()?
        .get(&tera::value::Key::from("root".to_owned()))?
        .as_str()
        .map(str::to_owned)
}

/// JSON-encode a template value for embedding in an HTML document. Escaping
/// `</` keeps the result inert inside `<script type="application/json">`.
struct JsonEncode;

impl Filter<tera::Value, Result<tera::Value, tera::Error>> for JsonEncode {
    fn call(&self, value: tera::Value, _: Kwargs, _: &State) -> Result<tera::Value, tera::Error> {
        let encoded = serde_json::to_string(&value).map_err(tera::Error::message)?;
        Ok(tera::Value::from(encoded.replace("</", "<\\/")))
    }

    fn is_safe(&self) -> bool {
        true
    }
}

/// Highlight code text for a language tag at build time, returning escaped
/// HTML `<span>` markup matching document code blocks. Falls back to escaped
/// plain text when `lang` is omitted, unknown, or plain text.
struct Highlight;

impl Filter<&str, Result<String, tera::Error>> for Highlight {
    fn call(&self, value: &str, kwargs: Kwargs, _: &State) -> Result<String, tera::Error> {
        let lang = kwargs.get::<&str>("lang")?.unwrap_or("");
        Ok(notist_html::highlight::highlight_str(lang, value)
            .unwrap_or_else(|| notist_html::escape_text(value)))
    }

    fn is_safe(&self) -> bool {
        true
    }
}

pub(crate) fn load(resources: &impl Resources, config: &SiteConfig) -> Result<Tera, Error> {
    let mut templates: BTreeMap<String, String> = BTreeMap::from([("page".into(), "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">{% if page.description %}<meta name=\"description\" content=\"{{page.description}}\">{% endif %}<title>{{page.title}} · {{site.title}}</title><link rel=\"stylesheet\" href=\"{{assets.highlight}}\"></head><body><main>{{page.html | safe}}</main>{% if assets.components %}{% if assets.components_module %}<script type=\"module\" src=\"{{assets.components}}\"></script>{% else %}<script defer src=\"{{assets.components}}\"></script>{% endif %}{% endif %}</body></html>".into())]);
    let mut directories = vec![];
    if let Some(theme) = &config.theme {
        if crate::themes::is_builtin(theme) {
            templates.extend(crate::themes::templates(theme.to_str().unwrap()).ok_or_else(|| Error::Message(format!("unknown builtin theme `{}`", theme.display())))?);
        } else {
        let theme = resources.resolve(theme);
        if resources.kind(&theme)? != Some(ResourceKind::Directory) {
            return Err(Error::Message(format!(
                "theme directory `{}` does not exist",
                theme.display()
            )));
        }
        directories.push(theme.join("templates"));
        }
    }
    directories.push(resources.resolve(&config.templates));
    for directory in directories {
        for path in files(resources, &directory)? {
            if path.extension().is_some_and(|s| s == "tera") {
                let name = path
                    .strip_prefix(&directory)
                    .unwrap()
                    .with_extension("")
                    .to_string_lossy()
                    .replace('\\', "/");
                templates.insert(name, resources.source(&path)?);
            }
        }
    }
    let mut engine = Tera::default();
    engine.autoescape_on([""]);
    engine.register_filter("to_json", JsonEncode);
    engine.register_filter("json_encode", JsonEncode);
    engine.register_filter("highlight", Highlight);
    let config = config.clone();
    engine.register_function(
        "url",
        move |args: Kwargs, state: &State| -> Result<String, tera::Error> {
            let path = args.must_get::<&str>("path")?;
            if !notist_html::is_safe_url(path) {
                return Err(tera::Error::message("unsafe site URL"));
            }
            if let Some(from) = args.get::<&str>("relative_to")? {
                if !external(path) {
                    let target = percent_encoding::percent_decode_str(path.trim_start_matches('/'))
                        .decode_utf8()
                        .map_err(|_| tera::Error::message("invalid UTF-8 in site URL"))?;
                    return Ok(crate::publication::url::relative_url(
                        Path::new(from),
                        Path::new(target.as_ref()),
                        path.ends_with('/'),
                    ));
                }
                return Ok(path.into());
            }
            if config.uses_relative_urls() && !external(path) {
                let root = state_page_root(state).ok_or_else(|| {
                    tera::Error::message("relative url() requires a page context")
                })?;
                let mut url = root;
                url.push_str(path.trim_start_matches('/'));
                return Ok(url);
            }
            Ok(config.url(path))
        },
    );
    engine
        .add_raw_templates(templates)
        .map_err(|e| Error::Message(format!("templates: {e}")))?;
    Ok(engine)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Heading, Route};

    #[test]
    fn json_to_value_preserves_native_numbers_for_tera_and_json_encode() {
        let parsed: serde_json::Value = serde_json::from_str(
            r#"{
                "zero": 0,
                "width": 1920,
                "height": 1080,
                "neg": -7,
                "i64_min": -9223372036854775808,
                "u64_max": 18446744073709551615,
                "ratio": 1.5,
                "neg_float": -3.25,
                "whole_float": 1.0,
                "neg_zero": -0.0,
                "flag": true,
                "empty": null,
                "text": "</script><&>",
                "nested": { "items": [0, 42, -9, 2.5] }
            }"#,
        )
        .unwrap();

        let tera_val = json_to_value(&parsed).unwrap();

        let mut engine = Tera::default();
        engine.autoescape_on([""]);
        engine.register_filter("to_json", JsonEncode);
        engine.register_filter("json_encode", JsonEncode);
        engine
            .add_raw_template(
                "check",
                "{{data.zero}}|{{data.width}}|{{data.height}}|{{data.neg}}|{{data.i64_min}}|{{data.u64_max}}|{{data.ratio}}|{{data.neg_float}}|{{data.width + data.height}}|{% if data.width == 1920 and data.neg < 0 %}ok{% endif %}|{{data.nested | to_json}}|{{data.text | json_encode}}",
            )
            .unwrap();
        let mut ctx = tera::Context::new();
        ctx.insert_value("data", tera_val.clone());

        let rendered = engine.render("check", &ctx).unwrap();
        assert!(
            !rendered.contains("$serde_json::private::Number"),
            "leaked serde_json internal number representation: {rendered}"
        );
        assert_eq!(
            rendered,
            r#"0|1920|1080|-7|-9223372036854775808|18446744073709551615|1.5|-3.25|3000|ok|{"items":[0,42,-9,2.5]}|"<\/script><&>""#
        );

        let encoded = serde_json::to_string(&tera_val).unwrap();
        assert!(!encoded.contains("$serde_json::private::Number"), "{encoded}");
        let roundtripped: serde_json::Value = serde_json::from_str(&encoded).unwrap();
        assert_eq!(roundtripped["width"], serde_json::json!(1920));
        assert_eq!(roundtripped["neg"], serde_json::json!(-7));
        assert_eq!(roundtripped["i64_min"], serde_json::json!(i64::MIN));
        assert_eq!(roundtripped["u64_max"], serde_json::json!(u64::MAX));
        assert_eq!(roundtripped["ratio"], serde_json::json!(1.5));
        assert_eq!(roundtripped["whole_float"], serde_json::json!(1.0));
        assert_eq!(
            roundtripped["neg_zero"].as_f64().map(f64::is_sign_negative),
            Some(true)
        );
    }

    #[test]
    fn page_to_value_matches_page_serialization_and_keeps_numeric_attrs() {
        let content = Path::new("/site/content");
        for template in [None, Some("custom".to_owned())] {
            let page = Page {
                route: Route::new(content.join("gallery/index.md"), content).unwrap(),
                title: "Gallery".into(),
                description: "Photos".into(),
                template: template.clone(),
                draft: false,
                attrs: BTreeMap::from([
                    ("width".into(), serde_json::json!(1920)),
                    ("offset".into(), serde_json::json!(-12)),
                    ("scale".into(), serde_json::json!(1.25)),
                    ("meta".into(), serde_json::json!({"count": 306, "nested": [1, -2, 3.5]})),
                ]),
                headings: vec![Heading {
                    title: "Top".into(),
                    id: "top".into(),
                    anchor: "top".into(),
                    level: 1,
                }],
                html: "<p>body</p>".into(),
                root: "../".into(),
                directory: "gallery".into(),
                ancestors: vec!["".into(), "gallery".into()],
            };
            let value = page_to_value(&page).unwrap();
            let map = value.as_map().unwrap();
            assert_eq!(
                map.contains_key(&tera::value::Key::from("template")),
                template.is_some()
            );
            assert_eq!(
                serde_json::to_value(&page).unwrap(),
                serde_json::to_value(&value).unwrap()
            );
            let serialized = serde_json::to_string(&value).unwrap();
            assert!(
                !serialized.contains("$serde_json::private::Number"),
                "{serialized}"
            );
        }
    }
}
