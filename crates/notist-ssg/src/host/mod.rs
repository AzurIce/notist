//! Host runtime for building, checking, publishing, and serving static sites
//! configured via `Notist.toml` manifests.
mod package;
mod publish;
mod runner;
mod serve;

use std::{collections::BTreeMap, num::NonZeroUsize, path::Path, process::ExitCode};

pub use package::{
    BuildOptions, build, build_with_options, build_with_site_options, check, check_with_options,
    check_with_site_options, run_build,
};

/// Network listen options for the live-reload preview server.
#[derive(Debug, Clone)]
pub struct ListenOptions {
    pub host: String,
    pub port: Option<u16>,
    pub address: Option<String>,
}

/// Runtime options for [`serve`].
#[derive(Debug, Clone)]
pub struct ServeOptions {
    pub listen: ListenOptions,
    pub mounts: Vec<String>,
    pub no_clear_screen: bool,
    pub verbose: bool,
    pub jobs: Option<NonZeroUsize>,
    pub timings: bool,
    pub offline: bool,
    pub drafts: bool,
}

/// Serve a package site from `Notist.toml` with live reload.
///
/// `observe` wraps each rebuild pass so the host CLI can attach terminal progress
/// rendering without coupling `notist-ssg` to a specific progress UI crate.
pub fn serve(
    config: Option<&Path>,
    package: Option<&str>,
    options: &ServeOptions,
    params: &BTreeMap<String, String>,
    observe: impl Fn(bool, &mut dyn FnMut()) + Send + Sync + 'static,
) -> ExitCode {
    match package::Package::load(
        config,
        None,
        package,
        params,
        options.offline,
        options.drafts,
    ) {
        Ok(target) => serve::serve_package(target, options, observe),
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
