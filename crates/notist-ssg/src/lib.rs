//! Directory-preserving document publication with replaceable site templates.
mod assets;
mod build;
pub mod builtins;
#[cfg(not(target_arch = "wasm32"))]
pub mod command;
mod config;
pub mod diag;
mod document;
pub mod extensions;
#[cfg(all(feature = "host", not(target_arch = "wasm32")))]
pub mod host;
mod mounts;
mod prepared;
pub mod publication;
mod routes;
mod templates;
mod themes;
pub mod vault;

pub use build::BuildOutput;
pub use builtins::{
    SSG_BOOK_REL_PATH, SSG_BOOK_SOURCE, SSG_LIB_REL_PATH, SSG_LIB_SOURCE, book_collapsed_type_id,
    mount_virtual_modules, ssg_page_type_id, virtual_modules,
};
pub use config::{Mount, SiteConfig};
pub use diag::{Diagnostic, DiagnosticCode, Phase, SourceDiagnostic, TextRange, TextSize};
pub use document::{Heading, Page, PageMetadata, extract_page_metadata};
pub use notist::{Executor, ReplacementEndpoint, ReplacementRule, ResolvedReplacement};
pub use routes::Route;
pub use vault::{Vault, VaultError};
use std::sync::Arc;

/// Site build driver, with native extensions followed by configured commands.
#[derive(Debug, Default)]
pub struct Builder {
    extensions: Vec<Box<dyn extensions::ExtensionFactory>>,
    replacements: Vec<ReplacementRule>,
    replacement_specs: Vec<notist::ReplacementSpec>,
    resolved_replacements: Vec<ResolvedReplacement>,
    #[cfg(not(target_arch = "wasm32"))]
    package_env: Option<Arc<notist::packages::ResolvedPackageEnv>>,
    executor: Option<Arc<Executor>>,
}
impl Builder {
    /// Share one concurrency budget across stages, package builds and rebuilds.
    /// Without an explicit executor, each build uses the available CPU count.
    ///
    /// ```
    /// use notist_ssg::{Builder, Executor};
    /// use std::{num::NonZeroUsize, sync::Arc};
    /// let executor = Arc::new(Executor::new(NonZeroUsize::new(4).unwrap())?);
    /// let builder = Builder::default().with_executor(executor);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn with_executor(mut self, executor: Arc<Executor>) -> Self {
        self.executor = Some(executor);
        self
    }

    /// Register `notist-core` declaration replacement rules (e.g. `notist.math` -> `katex.math`).
    pub fn with_replacements(mut self, rules: Vec<ReplacementRule>) -> Self {
        self.replacements.extend(rules);
        self
    }

    /// Register canonical virtual-path `notist-core` replacement specs (for package dependencies).
    pub fn with_replacement_specs(mut self, specs: Vec<notist::ReplacementSpec>) -> Self {
        self.replacement_specs.extend(specs);
        self
    }

    /// Register structured [`ResolvedReplacement`] rules spanning any combination
    /// of local `.not` files, package modules, and the built-in `notist` module.
    pub fn with_resolved_replacements(mut self, rules: Vec<ResolvedReplacement>) -> Self {
        self.resolved_replacements.extend(rules);
        self
    }

    /// Attach resolved workspace/package environment (dependencies + `components/` + `[[component]]`).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_packages(mut self, env: Arc<notist::packages::ResolvedPackageEnv>) -> Self {
        self.package_env = Some(env);
        self
    }

    fn executor(&self) -> Result<Arc<Executor>, Error> {
        match &self.executor {
            Some(executor) => Ok(executor.clone()),
            None => Executor::auto()
                .map(Arc::new)
                .map_err(|error| Error::Message(format!("cannot create build executor: {error}"))),
        }
    }

    /// Register a prototype; each build receives a fresh clone, not the previous
    /// build's mutated instance. Clone should isolate build-local mutable state.
    pub fn with_extension(
        mut self,
        extension: impl extensions::SiteExtension + Clone + 'static,
    ) -> Self {
        self.extensions.push(Box::new(extension));
        self
    }
    pub fn build<R: notist::Resources + Send>(
        &self,
        vault: &mut Vault<R>,
        config: &SiteConfig,
    ) -> Result<BuildOutput, Error> {
        let executor = self.executor()?;
        build::build(
            vault,
            config,
            &self.extensions,
            &self.replacements,
            &self.replacement_specs,
            &self.resolved_replacements,
            #[cfg(not(target_arch = "wasm32"))]
            self.package_env.as_deref(),
            false,
            &executor,
        )
    }

    /// Preview retains recoverable content errors, but never publishes fatal failures.
    pub fn serve<R: notist::Resources + Send>(
        &self,
        vault: &mut Vault<R>,
        config: &SiteConfig,
    ) -> Result<BuildOutput, Error> {
        let executor = self.executor()?;
        build::build(
            vault,
            config,
            &self.extensions,
            &self.replacements,
            &self.replacement_specs,
            &self.resolved_replacements,
            #[cfg(not(target_arch = "wasm32"))]
            self.package_env.as_deref(),
            true,
            &executor,
        )
    }
}

#[derive(Debug)]
pub enum Error {
    Diagnostics(Vec<SourceDiagnostic>),
    Message(String),
    Resource(notist::resources::ResourceError),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Diagnostics(errors) => {
                for error in errors {
                    writeln!(f, "{}: {}", error.path.display(), error.diagnostic.message)?;
                }
                Ok(())
            }
            Self::Message(message) => f.write_str(message),
            Self::Resource(error) => error.fmt(f),
        }
    }
}
impl std::error::Error for Error {}
impl From<notist::resources::ResourceError> for Error {
    fn from(error: notist::resources::ResourceError) -> Self {
        Self::Resource(error)
    }
}
impl From<VaultError> for Error {
    fn from(error: VaultError) -> Self {
        match error {
            VaultError::Resource(error) => Self::Resource(error),
            VaultError::Message(message) => Self::Message(message),
        }
    }
}
impl From<publication::Error> for Error {
    fn from(error: publication::Error) -> Self {
        match error {
            publication::Error::Resource(error) => Self::Resource(error),
            error => Self::Message(error.to_string()),
        }
    }
}
