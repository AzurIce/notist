//! Site assembly and diagnostic emission for one `Notist.toml` package.
use super::{package::Package, publish::publish};
use crate::{
    BuildOutput, Builder, BundleMode, ComponentBundler, Diagnostic, Error, SourceDiagnostic, Vault,
};
use codespan_reporting::diagnostic::{Diagnostic as ReportDiagnostic, Label, Severity};
use codespan_reporting::files::SimpleFile;
use codespan_reporting::term::termcolor::{ColorChoice, StandardStream, WriteColor};
use codespan_reporting::term::{self, Config};
use std::{
    collections::BTreeSet,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};

pub(super) fn executor(jobs: Option<NonZeroUsize>) -> Result<Arc<notist::Executor>, String> {
    let result = match jobs {
        Some(jobs) => notist::Executor::new(jobs),
        None => notist::Executor::auto(),
    };
    result
        .map(Arc::new)
        .map_err(|error| format!("cannot create build executor: {error}"))
}

pub(super) struct Build {
    pub artifact: BuildOutput,
    pub output: PathBuf,
    pub observed: BTreeSet<PathBuf>,
}

pub(super) fn assemble(
    target: &Package,
    preview: bool,
    executor: &Arc<notist::Executor>,
    bundler: Option<&Arc<dyn ComponentBundler>>,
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
        options.bundle = BundleMode::Raw;
    }
    let mut vault = Vault::new(prepared.files);
    let mut builder = Builder::default()
        .with_executor(executor.clone())
        .with_resolved_replacements(prepared.resolved_replacements);
    if let Some(pkg_env) = prepared.packages {
        builder = builder.with_packages(pkg_env);
    }
    if !preview
        && let Some(bundler) = bundler
    {
        builder = builder.with_component_bundler(bundler.clone());
    }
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

fn emit_bundle_warnings(warnings: &[String]) {
    for warning in warnings {
        eprintln!("warning: {warning}");
    }
}

pub(super) fn check_package(
    target: &Package,
    executor: &Arc<notist::Executor>,
    bundler: Option<&Arc<dyn ComponentBundler>>,
) -> ExitCode {
    let result = notist::progress::run_stage(
        "host.check",
        || format!("Check {}", target.name),
        || assemble(target, false, executor, bundler).map_err(|(e, _)| e),
    );
    match result {
        Ok(result) => {
            emit_source_diagnostics(&result.artifact.warnings, Severity::Warning);
            emit_bundle_warnings(&result.artifact.bundle_warnings);
            println!(
                "checked {} pages ({})",
                result.artifact.pages.len(),
                target.name
            );
            ExitCode::SUCCESS
        }
        Err(Error::Diagnostics(errors)) => {
            emit_source_diagnostics(&errors, Severity::Error);
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

pub(super) fn build_package(
    target: &Package,
    executor: &Arc<notist::Executor>,
    bundler: Option<&Arc<dyn ComponentBundler>>,
) -> ExitCode {
    let result = notist::progress::run_stage(
        "host.build",
        || format!("Build {}", target.name),
        || {
            let result = assemble(target, false, executor, bundler).map_err(|(e, _)| e)?;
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
            emit_source_diagnostics(&result.artifact.warnings, Severity::Warning);
            emit_bundle_warnings(&result.artifact.bundle_warnings);
            println!(
                "{} pages → {}",
                result.artifact.pages.len(),
                result.output.display()
            );
            ExitCode::SUCCESS
        }
        Err(Error::Diagnostics(errors)) => {
            emit_source_diagnostics(&errors, Severity::Error);
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

pub(super) fn emit_source_diagnostics(diagnostics: &[SourceDiagnostic], severity: Severity) {
    for diagnostic in diagnostics {
        emit_source(
            &diagnostic.path,
            &diagnostic.source,
            std::slice::from_ref(&diagnostic.diagnostic),
            severity,
        );
    }
}

fn emit_source(path: &Path, source: &str, diagnostics: &[Diagnostic], severity: Severity) {
    let writer = StandardStream::stderr(stderr_color_choice());
    write_source(&mut writer.lock(), path, source, diagnostics, severity);
}

pub(super) fn stderr_color_choice() -> ColorChoice {
    use std::io::IsTerminal;
    if std::io::stderr().is_terminal() {
        ColorChoice::Auto
    } else {
        ColorChoice::Never
    }
}

pub(super) fn write_source(
    writer: &mut impl WriteColor,
    path: &Path,
    source: &str,
    diagnostics: &[Diagnostic],
    severity: Severity,
) {
    let files = SimpleFile::new(path.display().to_string(), source);
    for error in diagnostics {
        let diagnostic = ReportDiagnostic::new(severity)
            .with_code(error.phase.to_string())
            .with_message(&error.message)
            .with_labels(vec![Label::primary(
                (),
                usize::from(error.span.start())..usize::from(error.span.end()),
            )]);
        let _ = term::emit(writer, &Config::default(), &files, &diagnostic);
    }
}
