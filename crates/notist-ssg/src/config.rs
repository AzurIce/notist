use crate::Error;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt, path::PathBuf};

/// How Web Component scripts are emitted into `_notist/components.js`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BundleMode {
    /// Copy raw component files and emit a native ES module registration entry.
    #[default]
    Raw,
    /// Bundle all used components into a self-contained ES module (`<script type="module">`).
    Esm,
    /// Bundle all used components into a classic IIFE script (`<script defer>`), compatible with `file://`.
    Iife,
}

impl BundleMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Esm => "esm",
            Self::Iife => "iife",
        }
    }
}

impl fmt::Display for BundleMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Paths are relative to the resource root. Content paths map directly to HTML.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SiteConfig {
    pub title: String,
    pub base_url: String,
    pub content: PathBuf,
    pub output: PathBuf,
    /// A presentation package containing templates/, static/ and optional sass/.
    pub theme: Option<PathBuf>,
    /// Site templates override theme templates by relative name.
    pub templates: PathBuf,
    /// Additional assets copied to the output root.
    pub static_dir: PathBuf,
    /// TOML and JSON files exposed by extensionless relative path in site.data.
    pub data: PathBuf,
    /// Top-level .scss/.sass files are compiled; partials remain inputs only.
    pub sass: PathBuf,
    pub template: String,
    /// Experimental site input extensions, in execution order.
    pub extensions: crate::extensions::ExtensionsConfig,
    /// Explicit permutation of configured extension names; defaults to name order.
    pub extension_order: Vec<String>,
    /// Content-relative source filters, applied before site extensions.
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    /// Directory URLs map README and index sources to their parent directory.
    pub directory_urls: bool,
    /// How Web Component scripts are emitted (`raw`, `esm`, or `iife`).
    pub bundle: BundleMode,
    pub mounts: Vec<Mount>,
    /// Copy every non-document content file. Disable for mixed/private source trees.
    pub copy_content_assets: bool,
    /// Include pages annotated with `@!Page { draft: true }` in the build.
    pub include_drafts: bool,
    pub styles: Vec<PathBuf>,
    pub scripts: Vec<PathBuf>,
    /// Build-time template parameters, exposed as `site.params`.
    pub params: BTreeMap<String, serde_json::Value>,
}
impl Default for SiteConfig {
    fn default() -> Self {
        Self {
            title: "Site".into(),
            base_url: "/".into(),
            content: "content".into(),
            output: "public".into(),
            theme: None,
            templates: "templates".into(),
            static_dir: "static".into(),
            data: "data".into(),
            sass: "sass".into(),
            template: "page".into(),
            extensions: Default::default(),
            extension_order: Vec::new(),
            include: vec!["**".into()],
            exclude: Vec::new(),
            directory_urls: false,
            bundle: BundleMode::Raw,
            mounts: Vec::new(),
            copy_content_assets: true,
            include_drafts: false,
            styles: Vec::new(),
            scripts: Vec::new(),
            params: BTreeMap::new(),
        }
    }
}

/// CLI-level site configuration overrides applied on top of `Notist.toml [site]`.
///
/// Precedence (highest to lowest):
/// `explicit overrides > portable preset > Notist.toml [site] > SiteConfig defaults`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SiteOverrides {
    pub portable: bool,
    pub base_url: Option<String>,
    pub directory_urls: Option<bool>,
    pub bundle: Option<BundleMode>,
    pub drafts: bool,
}

impl SiteOverrides {
    /// Apply overrides to a `SiteConfig` following strict linear precedence:
    /// `explicit CLI overrides > --portable preset > Notist.toml [site] > defaults`.
    pub fn apply(&self, config: &mut SiteConfig) {
        if self.portable {
            config.base_url = SiteConfig::RELATIVE_BASE_URL.into();
            config.directory_urls = false;
            config.bundle = BundleMode::Iife;
        }
        if let Some(base_url) = &self.base_url {
            config.base_url = base_url.clone();
        }
        if let Some(directory_urls) = self.directory_urls {
            config.directory_urls = directory_urls;
        }
        if let Some(bundle) = self.bundle {
            config.bundle = bundle;
        }
        if self.drafts {
            config.include_drafts = true;
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mount {
    pub source: PathBuf,
    pub path: PathBuf,
}
impl SiteConfig {
    /// Validate typed target options; project manifests are parsed by the host.
    pub fn validate(&self) -> Result<(), Error> {
        let config = self;
        for (name, path) in [
            ("content", &config.content),
            ("output", &config.output),
            ("templates", &config.templates),
            ("static_dir", &config.static_dir),
            ("data", &config.data),
            ("sass", &config.sass),
        ] {
            if path.as_os_str().is_empty() {
                return Err(Error::Message(format!("site {name} must not be empty")));
            }
        }
        if config.template.is_empty() {
            return Err(Error::Message("site template must not be empty".into()));
        }
        for (name, extension) in &config.extensions.commands {
            if name.is_empty() || name.contains('.') || name == "builtins" {
                return Err(Error::Message(format!(
                    "invalid site extension name `{name}`"
                )));
            }
            let command = &extension.command;
            if command.first().is_none_or(|program| program.is_empty()) {
                return Err(Error::Message(
                    "site extension command requires a nonempty program".into(),
                ));
            }
        }
        if !config.extension_order.is_empty() {
            let names = config.extensions.names();
            let order: std::collections::BTreeSet<_> =
                config.extension_order.iter().cloned().collect();
            if names != order || order.len() != config.extension_order.len() {
                return Err(Error::Message(
                    "extension_order must list every configured extension exactly once".into(),
                ));
            }
        }
        if config.base_url == Self::RELATIVE_BASE_URL {
            // Every page resolves `url()` against its own output location.
        } else if !config.base_url.starts_with('/') || config.base_url.starts_with("//") {
            let url = url::Url::parse(&config.base_url)
                .map_err(|e| Error::Message(format!("invalid site base_url: {e}")))?;
            if !matches!(url.scheme(), "http" | "https")
                || url.host_str().is_none()
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return Err(Error::Message(
                    "site base_url must be `relative`, an HTTP(S) URL or a root-relative path"
                        .into(),
                ));
            }
        } else if config.base_url.contains(['?', '#', '\\']) {
            return Err(Error::Message("invalid site base_url path".into()));
        }
        Ok(())
    }
    pub(crate) fn url(&self, path: &str) -> String {
        if path.starts_with("//") || path.split('/').next().is_some_and(|s| s.contains(':')) {
            return path.into();
        }
        format!(
            "{}/{}",
            self.base_url.trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    }
}

impl SiteConfig {
    /// Emit page-relative template URLs instead of prefixing `base_url`.
    pub const RELATIVE_BASE_URL: &'static str = "relative";
    pub(crate) fn uses_relative_urls(&self) -> bool {
        self.base_url == Self::RELATIVE_BASE_URL
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_mode_parses_from_toml_and_defaults_to_raw() {
        let default: SiteConfig = toml::from_str("").unwrap();
        assert_eq!(default.bundle, BundleMode::Raw);
        assert_eq!(default.base_url, "/");
        assert!(!default.directory_urls);

        for (raw, expected) in [
            ("bundle = 'raw'", BundleMode::Raw),
            ("bundle = 'esm'", BundleMode::Esm),
            ("bundle = 'iife'", BundleMode::Iife),
        ] {
            let cfg: SiteConfig = toml::from_str(raw).unwrap();
            assert_eq!(cfg.bundle, expected, "{raw}");
            cfg.validate().unwrap();
        }
        assert!(toml::from_str::<SiteConfig>("bundle = 'umd'").is_err());
    }

    #[test]
    fn site_overrides_enforce_strict_linear_precedence() {
        let base_toml = r#"
base_url = "/docs/"
directory_urls = true
bundle = "raw"
"#;

        // 1. --portable overrides Notist.toml [site].
        let mut cfg: SiteConfig = toml::from_str(base_toml).unwrap();
        SiteOverrides {
            portable: true,
            ..Default::default()
        }
        .apply(&mut cfg);
        assert_eq!(cfg.base_url, "relative");
        assert!(!cfg.directory_urls);
        assert_eq!(cfg.bundle, BundleMode::Iife);

        // 2. Explicit CLI flags override --portable.
        let mut cfg: SiteConfig = toml::from_str(base_toml).unwrap();
        SiteOverrides {
            portable: true,
            base_url: Some("/custom/".into()),
            directory_urls: Some(true),
            bundle: Some(BundleMode::Esm),
            drafts: true,
        }
        .apply(&mut cfg);
        assert_eq!(cfg.base_url, "/custom/");
        assert!(cfg.directory_urls);
        assert_eq!(cfg.bundle, BundleMode::Esm);
        assert!(cfg.include_drafts);

        // 3. Explicit CLI flags without --portable override Notist.toml [site] selectively.
        let mut cfg: SiteConfig = toml::from_str(base_toml).unwrap();
        SiteOverrides {
            portable: false,
            base_url: None,
            directory_urls: Some(false),
            bundle: Some(BundleMode::Iife),
            drafts: false,
        }
        .apply(&mut cfg);
        assert_eq!(cfg.base_url, "/docs/");
        assert!(!cfg.directory_urls);
        assert_eq!(cfg.bundle, BundleMode::Iife);
    }
}
