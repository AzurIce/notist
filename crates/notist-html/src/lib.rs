//! Shared `notist_core::Block`/`Inline` HTML renderer, HTML escaping, URL safety
//! checks, status stylesheet, and optional build-time syntax highlighting for Notist
//! HTML backends.

mod annotations;
pub use annotations::{Annotations, RenderNode};
mod escape;
#[cfg(feature = "highlight")]
pub mod highlight;
pub mod render;
mod url;
#[cfg(feature = "wasm")]
pub mod wasm;

pub use escape::{escape_attribute, escape_text};
pub use render::{
    CodeBlockInfo, DefaultRenderHooks, DocumentHeading, HtmlAttrBuilder, HtmlAttrPatch,
    RenderHooks, VisibleAnchors, collect_code_blocks, collect_custom_nodes,
    collect_document_headings, collect_resource_paths, collect_resource_paths_with_spans,
    collect_visible_anchors, collect_visible_explicit_ids, is_allowed_html_attr_name,
    is_safe_css_declaration, render_block, render_block_to, render_document,
    render_document_with_components, render_inline, render_inline_to, write_audio_tag,
    write_video_tag,
};
pub use url::{audio_mime_type, is_audio_url, is_safe_url, is_video_url, video_mime_type};

/// Optional CSS for draft, staged and outdate status annotations.
pub const STATUS_CSS: &str = include_str!("status.css");

/// Extract the leading language token from a fenced code block info string.
/// Fence info strings can carry comma- or whitespace-separated attributes such
/// as `rust,ignore,no_run`. Only the leading language controls presentation.
pub fn code_language(info: &str) -> Option<&str> {
    info.trim_start()
        .split(|ch: char| ch == ',' || ch.is_whitespace())
        .next()
        .filter(|language| !language.is_empty())
}

/// Sanitize a path/identifier fragment for use inside a custom HTML element tag.
pub fn sanitize_tag_part(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars().flat_map(char::to_lowercase) {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "mod".into()
    } else {
        trimmed.to_owned()
    }
}

/// Compute the deterministic `<pkg-slug>` (`<sanitized-name>-<8-hex>`) from
/// a canonical [`notist_core::PackageId`] and package name.
pub fn package_slug(pkg_id: &notist_core::PackageId, pkg_name: &str) -> String {
    notist_core::package_slug(pkg_id, pkg_name)
}

/// Compute the deterministic Custom Element tag (`notist-<pkg-slug>-<kebab-name>`)
/// for a package Web Component.
pub fn package_component_tag(pkg_slug: &str, name: &str) -> String {
    format!("notist-{pkg_slug}-{}", sanitize_tag_part(name))
}

/// Compute the canonical custom element tag (`notist-<module-dir>-<name>`) for
/// an external Web Component declared in `module_rel`.
pub fn web_component_tag(module_rel: &str, name: &str) -> String {
    let norm = module_rel.replace('\\', "/");
    let mod_rel_dir = norm.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    format!(
        "notist-{}-{}",
        sanitize_tag_part(mod_rel_dir),
        sanitize_tag_part(name)
    )
}

/// Convention script candidate paths (`<dir>/<name>.js`, `<dir>/<name>/index.js`)
/// relative to the workspace root for a Web Component declared in `module_rel`.
pub fn web_component_script_candidates(module_rel: &str, name: &str) -> Vec<String> {
    let norm = module_rel.replace('\\', "/");
    let dir = norm.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    if dir.is_empty() {
        vec![format!("{name}.js"), format!("{name}/index.js")]
    } else {
        vec![
            format!("{dir}/{name}.js"),
            format!("{dir}/{name}/index.js"),
        ]
    }
}
