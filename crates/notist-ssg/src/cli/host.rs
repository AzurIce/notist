//! Site assembly for one `notist-ssg.toml` manifest.
use crate::cli::{publish::publish, site::Site};
use notist_ssg::{BuildOutput, Builder, Error, Vault};
use std::{collections::BTreeSet, num::NonZeroUsize, path::PathBuf, process::ExitCode, sync::Arc};

pub(crate) fn executor(jobs: Option<NonZeroUsize>) -> Result<Arc<notist::Executor>, String> {
    let result = match jobs {
        Some(jobs) => notist::Executor::new(jobs),
        None => notist::Executor::auto(),
    };
    result
        .map(Arc::new)
        .map_err(|error| format!("cannot create build executor: {error}"))
}

pub(crate) struct Build {
    pub artifact: BuildOutput,
    pub output: PathBuf,
    pub observed: BTreeSet<PathBuf>,
}

pub(crate) fn assemble(
    target: &Site,
    preview: bool,
    executor: &Arc<notist::Executor>,
) -> Result<Build, (Error, BTreeSet<PathBuf>)> {
    let prepared = notist::progress::run_stage(
        "host.configuration",
        || "Load configuration".into(),
        || target.prepare(),
    )
    .map_err(|e| (Error::Message(e), target.inputs()))?;
    let mut options = prepared.options;
    if preview {
        options.base_url = "/".into();
    }
    let mut vault = Vault::new(prepared.files);
    let builder = Builder::default()
        .with_executor(executor.clone())
        .with_replacements(prepared.replacements);
    let result = if preview {
        builder.serve(&mut vault, &options)
    } else {
        builder.build(&mut vault, &options)
    };
    let observed = vault.resources().observed();
    result
        .map(|artifact| Build {
            artifact,
            output: options.output,
            observed: observed.clone(),
        })
        .map_err(|e| (e, observed))
}

pub(crate) fn check_site(target: &Site, executor: &Arc<notist::Executor>) -> ExitCode {
    let result = notist::progress::run_stage(
        "host.check",
        || format!("Check {}", target.name),
        || assemble(target, false, executor).map_err(|(e, _)| e),
    );
    match result {
        Ok(result) => {
            crate::emit_source_diagnostics(
                &result.artifact.warnings,
                codespan_reporting::diagnostic::Severity::Warning,
            );
            println!("checked {} pages", result.artifact.pages.len());
            ExitCode::SUCCESS
        }
        Err(Error::Diagnostics(errors)) => {
            crate::emit_source_diagnostics(
                &errors,
                codespan_reporting::diagnostic::Severity::Error,
            );
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

pub(crate) fn build_site(target: &Site, executor: &Arc<notist::Executor>) -> ExitCode {
    let result = notist::progress::run_stage(
        "host.build",
        || format!("Build {}", target.name),
        || {
            let result = assemble(target, false, executor).map_err(|(e, _)| e)?;
            notist::progress::run_stage(
                "host.publish",
                || "Publish files".into(),
                || publish(&result.artifact.files, &result.output, &target.root),
            )?;
            Ok::<_, Error>(result)
        },
    );
    match result {
        Ok(result) => {
            crate::emit_source_diagnostics(
                &result.artifact.warnings,
                codespan_reporting::diagnostic::Severity::Warning,
            );
            println!(
                "{} pages → {}",
                result.artifact.pages.len(),
                result.output.display()
            );
            ExitCode::SUCCESS
        }
        Err(Error::Diagnostics(errors)) => {
            crate::emit_source_diagnostics(
                &errors,
                codespan_reporting::diagnostic::Severity::Error,
            );
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
