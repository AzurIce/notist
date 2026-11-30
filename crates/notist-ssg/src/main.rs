#[cfg(not(target_arch = "wasm32"))]
mod cli;

#[cfg(not(target_arch = "wasm32"))]
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::ExitCode,
};

#[cfg(not(target_arch = "wasm32"))]
use clap::{Args, Parser, Subcommand};
#[cfg(not(target_arch = "wasm32"))]
use codespan_reporting::diagnostic::{Diagnostic, Label, Severity};
#[cfg(not(target_arch = "wasm32"))]
use codespan_reporting::files::SimpleFile;
#[cfg(not(target_arch = "wasm32"))]
use codespan_reporting::term::termcolor::{ColorChoice, StandardStream};
#[cfg(not(target_arch = "wasm32"))]
use codespan_reporting::term::{self, Config};

#[cfg(not(target_arch = "wasm32"))]
#[derive(Parser)]
#[command(
    name = "notist-ssg",
    version,
    about = "static site generator for Notist",
    long_about = None
)]
struct Cli {
    /// Record stage timings (html by default; use --timings=html,json)
    #[arg(
        long,
        global = true,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "html",
        value_delimiter = ',',
        value_enum
    )]
    timings: Vec<cli::timings::Format>,
    /// Show detailed, tree-shaped build progress on stderr
    #[arg(short, long, global = true)]
    verbose: bool,
    /// Maximum build workers shared by all stages (default: available CPUs)
    #[arg(short = 'j', long, global = true, value_name = "N")]
    jobs: Option<std::num::NonZeroUsize>,
    /// Use this notist-ssg.toml instead of automatic configuration discovery
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// Define a site template parameter, exposed as site.params.KEY
    #[arg(short = 'D', long = "define", global = true, value_name = "KEY=VALUE")]
    defines: Vec<String>,
    #[command(subcommand)]
    command: Command,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Subcommand)]
enum Command {
    /// Build the static site
    Build {
        /// Override site output directory (relative to cwd)
        #[arg(long)]
        out_dir: Option<PathBuf>,
    },
    /// Preview the static site with live reload
    Serve {
        /// Serve an extra directory at a URL prefix (dev preview only, repeatable)
        #[arg(long = "mount", value_name = "URL=DIR")]
        mounts: Vec<String>,
        #[command(flatten)]
        listen: ListenOptions,
        #[arg(long)]
        no_clear_screen: bool,
    },
    /// Dry-run check the static site without writing output
    Check,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Args)]
pub(crate) struct ListenOptions {
    /// Host or IP address to listen on
    #[arg(long, default_value = "127.0.0.1")]
    pub(crate) host: String,
    /// Listen port; tries 8000, 8001, ... by default (0 selects any free port)
    #[arg(long)]
    pub(crate) port: Option<u16>,
    /// Legacy host:port syntax; cannot be combined with --host or --port
    #[arg(long, conflicts_with_all = ["host", "port"])]
    pub(crate) address: Option<String>,
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod cli_tests {
    use super::*;

    #[test]
    fn jobs_is_global_and_uses_one_positive_value() {
        for args in [
            vec!["notist-ssg", "-j", "3", "build"],
            vec!["notist-ssg", "build", "--jobs", "3"],
            vec!["notist-ssg", "serve", "-j3"],
            vec!["notist-ssg", "-j3", "check"],
        ] {
            assert_eq!(Cli::try_parse_from(args).unwrap().jobs.unwrap().get(), 3);
        }
        assert!(
            Cli::try_parse_from(["notist-ssg", "build"])
                .unwrap()
                .jobs
                .is_none()
        );
        for value in ["0", "-1", "invalid"] {
            assert!(Cli::try_parse_from(["notist-ssg", "build", "--jobs", value]).is_err());
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> ExitCode {
    let cli = Cli::parse();
    cli::progress::observe(cli.verbose, || {
        if cli.timings.is_empty() || matches!(&cli.command, Command::Serve { .. }) {
            return run(cli);
        }
        let formats = cli.timings.clone();
        let (result, mut report) = notist::progress::timings::capture(|| run(cli));
        report.attributes.insert(
            "status".into(),
            if result == ExitCode::SUCCESS {
                "success"
            } else {
                "failed"
            }
            .into(),
        );
        if let Err(error) = cli::timings::write(&report, &formats) {
            eprintln!("Failed to write timings: {error}");
            return ExitCode::FAILURE;
        }
        result
    })
}

#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(not(target_arch = "wasm32"))]
fn definitions(values: &[String]) -> Result<BTreeMap<String, String>, String> {
    let mut params = BTreeMap::new();
    for value in values {
        let Some((key, value)) = value.split_once('=') else {
            return Err(format!("invalid -D `{value}`: expected KEY=VALUE"));
        };
        if key.is_empty() || key.contains('\0') {
            return Err(format!("invalid -D key `{key}`"));
        }
        params.insert(key.to_owned(), value.to_owned());
    }
    Ok(params)
}

#[cfg(not(target_arch = "wasm32"))]
fn run(cli: Cli) -> ExitCode {
    let config = cli.config.as_deref();
    let params = match definitions(&cli.defines) {
        Ok(params) => params,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    match cli.command {
        Command::Build { out_dir } => {
            let site = match cli::site::Site::load(config, out_dir.as_deref(), &params) {
                Ok(site) => site,
                Err(error) => {
                    eprintln!("{error}");
                    return ExitCode::FAILURE;
                }
            };
            let executor = match cli::host::executor(cli.jobs) {
                Ok(executor) => executor,
                Err(error) => {
                    eprintln!("{error}");
                    return ExitCode::FAILURE;
                }
            };
            cli::host::build_site(&site, &executor)
        }
        Command::Serve {
            mounts,
            listen,
            no_clear_screen,
        } => match cli::site::Site::load(config, None, &params) {
            Ok(site) => cli::serve::serve_site(
                site,
                &listen,
                &mounts,
                no_clear_screen,
                cli.verbose,
                cli.jobs,
                !cli.timings.is_empty(),
            ),
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        },
        Command::Check => {
            let site = match cli::site::Site::load(config, None, &params) {
                Ok(site) => site,
                Err(error) => {
                    eprintln!("{error}");
                    return ExitCode::FAILURE;
                }
            };
            let executor = match cli::host::executor(cli.jobs) {
                Ok(executor) => executor,
                Err(error) => {
                    eprintln!("{error}");
                    return ExitCode::FAILURE;
                }
            };
            cli::host::check_site(&site, &executor)
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn emit_source_diagnostics(
    diagnostics: &[notist_ssg::SourceDiagnostic],
    severity: Severity,
) {
    for diagnostic in diagnostics {
        emit_source(
            &diagnostic.path,
            &diagnostic.source,
            std::slice::from_ref(&diagnostic.diagnostic),
            severity,
        );
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn emit_source(
    path: &Path,
    source: &str,
    diagnostics: &[notist_ssg::Diagnostic],
    severity: Severity,
) {
    let writer = StandardStream::stderr(stderr_color_choice());
    write_source(&mut writer.lock(), path, source, diagnostics, severity);
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn stderr_color_choice() -> ColorChoice {
    use std::io::IsTerminal;
    if std::io::stderr().is_terminal() {
        ColorChoice::Auto
    } else {
        ColorChoice::Never
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn write_source(
    writer: &mut impl codespan_reporting::term::termcolor::WriteColor,
    path: &Path,
    source: &str,
    diagnostics: &[notist_ssg::Diagnostic],
    severity: Severity,
) {
    let files = SimpleFile::new(path.display().to_string(), source);
    for error in diagnostics {
        let diagnostic = Diagnostic::new(severity)
            .with_code(error.phase.to_string())
            .with_message(&error.message)
            .with_labels(vec![Label::primary(
                (),
                usize::from(error.span.start())..usize::from(error.span.end()),
            )]);
        let _ = term::emit(writer, &Config::default(), &files, &diagnostic);
    }
}
