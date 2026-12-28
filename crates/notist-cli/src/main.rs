#[cfg(not(target_arch = "wasm32"))]
mod bundler;
#[cfg(not(target_arch = "wasm32"))]
mod components;
#[cfg(not(target_arch = "wasm32"))]
mod config;
#[cfg(not(target_arch = "wasm32"))]
mod eval;
#[cfg(all(not(target_arch = "wasm32"), feature = "lsp"))]
mod lsp;
#[cfg(not(target_arch = "wasm32"))]
mod progress;
#[cfg(not(target_arch = "wasm32"))]
mod slide;
mod timings;

#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;
use std::path::PathBuf;
use std::process::ExitCode;

#[cfg(all(not(target_arch = "wasm32"), feature = "ssg"))]
use clap::Args;
use clap::{Parser, Subcommand};
use codespan_reporting::diagnostic::{Diagnostic, Label};
use codespan_reporting::files::SimpleFile;
use codespan_reporting::term::termcolor::{ColorChoice, StandardStream};
use codespan_reporting::term::{self, Config};

fn format_version(pkg_version: &str, build_sha: Option<&str>) -> String {
    match build_sha.map(str::trim).filter(|sha| !sha.is_empty()) {
        Some(sha) => format!("{pkg_version} ({sha})"),
        None => pkg_version.to_string(),
    }
}

fn cli_version() -> &'static str {
    static VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VERSION
        .get_or_init(|| format_version(env!("CARGO_PKG_VERSION"), option_env!("NOTIST_BUILD_SHA")))
        .as_str()
}

#[derive(Parser)]
#[command(name = "notist", version = cli_version(), about = "the Notist document toolchain", long_about = None)]
struct Cli {
    /// Record stage timings (html by default; use --timings=html,json)
    #[arg(long, global = true, num_args = 0..=1, require_equals = true,
        default_missing_value = "html", value_delimiter = ',', value_enum)]
    timings: Vec<timings::Format>,
    /// Show detailed, tree-shaped build progress on stderr
    #[arg(short, long, global = true)]
    verbose: bool,
    #[command(subcommand)]
    command: Command,
    /// Use this Notist.toml instead of automatic configuration discovery
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// Inspect the representation tree after Code evaluation and extensions
    #[arg(long, global = true)]
    eval: bool,
    /// Use cached packages and Notist.lock only, without invoking network git commands
    #[arg(long, global = true)]
    offline: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Build and preview static sites
    #[cfg(all(not(target_arch = "wasm32"), feature = "ssg"))]
    Ssg(SsgArgs),
    /// Check a document or directory using the same static analyzer as `notist lsp`
    Check {
        /// File or directory to check (defaults to the current directory)
        file: Option<PathBuf>,
    },
    /// Print the lossless CST
    Cst { file: PathBuf },
    /// Print the desugared core tree
    Core { file: PathBuf },
    /// Print the JSON analysis (tree + ast + core + diagnostics)
    Json {
        file: PathBuf,
        /// Evaluated content IR format (`query` for compact projection, `wire` for lossless wire IR)
        #[arg(long, value_enum, default_value_t = JsonIrFormat::Query)]
        format: JsonIrFormat,
    },
    /// Evaluate a document into lossless wire IR, render manifest, and disk path map (JSON)
    #[cfg(not(target_arch = "wasm32"))]
    Eval { file: PathBuf },
    /// Select elements by id, tag, ctor, function or level, JSON out
    Query { file: PathBuf, selector: String },
    /// Present a document or export a standalone slide deck
    #[cfg(not(target_arch = "wasm32"))]
    #[command(subcommand, alias = "slides")]
    Slide(slide::Command),
    /// Build HTML and the used component resources
    Html {
        file: PathBuf,
        #[arg(long, default_value = "target/notist-html")]
        out_dir: PathBuf,
        /// Bundle components as a classic IIFE script compatible with file:// (shorthand for --bundle iife)
        #[arg(long)]
        portable: bool,
        /// Component bundle format (default: esm)
        #[arg(long, value_enum)]
        bundle: Option<HtmlBundleMode>,
    },
    /// Fetch git dependencies declared in Notist.toml and write/update Notist.lock
    Fetch,
    /// Update git dependencies in Notist.lock (optionally restricted to selected aliases)
    Update {
        /// Optional dependency aliases or package names to update (defaults to all)
        packages: Vec<String>,
    },
    /// Run the language server over stdio
    #[cfg(all(not(target_arch = "wasm32"), feature = "lsp"))]
    Lsp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
enum JsonIrFormat {
    Query,
    Wire,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
enum HtmlBundleMode {
    Esm,
    Iife,
}

#[cfg(all(not(target_arch = "wasm32"), feature = "ssg"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
enum CliBundleMode {
    Raw,
    Esm,
    Iife,
}

#[cfg(all(not(target_arch = "wasm32"), feature = "ssg"))]
impl From<CliBundleMode> for notist_ssg::BundleMode {
    fn from(mode: CliBundleMode) -> Self {
        match mode {
            CliBundleMode::Raw => Self::Raw,
            CliBundleMode::Esm => Self::Esm,
            CliBundleMode::Iife => Self::Iife,
        }
    }
}

#[cfg(all(not(target_arch = "wasm32"), feature = "ssg"))]
#[derive(Args)]
struct SsgArgs {
    /// Maximum build workers shared by all stages (default: available CPUs)
    #[arg(short = 'j', long, global = true, value_name = "N")]
    jobs: Option<std::num::NonZeroUsize>,
    /// Define a site template parameter, exposed as site.params.KEY
    #[arg(short = 'D', long = "define", global = true, value_name = "KEY=VALUE")]
    defines: Vec<String>,
    #[command(subcommand)]
    command: SsgCommand,
}

#[cfg(all(not(target_arch = "wasm32"), feature = "ssg"))]
#[derive(Subcommand)]
enum SsgCommand {
    /// Build the current package's site
    Build {
        /// Build every workspace package that declares a site
        #[arg(long)]
        workspace: bool,
        /// Select workspace packages by name (repeatable)
        #[arg(short = 'p', long = "package", conflicts_with = "workspace")]
        packages: Vec<String>,
        /// Override site output (relative to cwd)
        #[arg(long, conflicts_with = "dry_run")]
        out_dir: Option<PathBuf>,
        /// Assemble and validate the site without writing output files
        #[arg(long)]
        dry_run: bool,
        /// Include pages annotated with `@!Page { draft: true }`
        #[arg(long)]
        drafts: bool,
        /// Build a file://-ready offline site (base_url=relative, directory_urls=false, bundle=iife)
        #[arg(long)]
        portable: bool,
        /// Override [site].base_url (HTTP(S) URL, root-relative path, or "relative")
        #[arg(long, value_name = "URL|relative")]
        base_url: Option<String>,
        /// Override [site].directory_urls (true or false)
        #[arg(long, value_name = "BOOL")]
        directory_urls: Option<bool>,
        /// Override [site].bundle (raw, esm, or iife)
        #[arg(long, value_enum)]
        bundle: Option<CliBundleMode>,
    },
    /// Preview the current package's site
    Serve {
        /// Select a workspace package by name
        #[arg(short = 'p', long = "package")]
        package: Option<String>,
        /// Serve an extra directory at a URL prefix (dev preview only, repeatable)
        #[arg(long = "mount", value_name = "URL=DIR")]
        mounts: Vec<String>,
        #[command(flatten)]
        listen: ListenOptions,
        #[arg(long)]
        no_clear_screen: bool,
        /// Include pages annotated with `@!Page { draft: true }`
        #[arg(long)]
        drafts: bool,
    },
}

#[cfg(all(not(target_arch = "wasm32"), feature = "ssg"))]
#[derive(Args)]
struct ListenOptions {
    /// Host or IP address to listen on
    #[arg(long, default_value = "127.0.0.1")]
    host: String,
    /// Listen port; tries 8000, 8001, ... by default (0 selects any free port)
    #[arg(long)]
    port: Option<u16>,
    /// Legacy host:port syntax; cannot be combined with --host or --port
    #[arg(long, conflicts_with_all = ["host", "port"])]
    address: Option<String>,
}

#[cfg(all(test, not(target_arch = "wasm32"), feature = "ssg"))]
mod jobs_tests {
    use super::*;

    fn ssg_args(args: &[&str]) -> SsgArgs {
        match Cli::try_parse_from(args).unwrap().command {
            Command::Ssg(ssg) => ssg,
            _ => panic!("expected `notist ssg` command"),
        }
    }

    #[test]
    fn jobs_and_define_are_ssg_scoped_and_validated() {
        for args in [
            vec!["notist", "ssg", "-j", "3", "build"],
            vec!["notist", "ssg", "build", "--jobs", "3"],
            vec!["notist", "ssg", "serve", "-j3"],
            vec!["notist", "ssg", "-j3", "build", "--workspace"],
        ] {
            assert_eq!(ssg_args(&args).jobs.unwrap().get(), 3);
        }
        assert!(ssg_args(&["notist", "ssg", "build"]).jobs.is_none());
        for value in ["0", "-1", "invalid"] {
            assert!(Cli::try_parse_from(["notist", "ssg", "build", "--jobs", value]).is_err());
        }
        assert_eq!(
            ssg_args(&["notist", "ssg", "-D", "a=1", "--define", "b=2", "build"]).defines,
            vec!["a=1".to_string(), "b=2".to_string()]
        );
        assert_eq!(
            ssg_args(&["notist", "ssg", "build", "-D", "a=1", "--define", "b=2"]).defines,
            vec!["a=1".to_string(), "b=2".to_string()]
        );
        assert_eq!(
            ssg_args(&["notist", "ssg", "serve", "-D", "target=pages"]).defines,
            vec!["target=pages".to_string()]
        );
        assert!(Cli::try_parse_from(["notist", "build"]).is_err());
        assert!(Cli::try_parse_from(["notist", "serve"]).is_err());
        assert!(Cli::try_parse_from(["notist", "-D", "a=1", "check"]).is_err());
        assert!(Cli::try_parse_from(["notist", "slide", "build", "talk.md"]).is_ok());
        assert!(Cli::try_parse_from(["notist", "slides", "build", "talk.md"]).is_ok());
        assert!(Cli::try_parse_from(["notist", "eval", "doc.md"]).is_ok());
        assert!(Cli::try_parse_from(["notist", "eval", "--config", "Notist.toml", "--offline", "doc.md"]).is_ok());
    }

    #[test]
    fn format_version_includes_optional_build_sha() {
        assert_eq!(format_version("0.1.0", None), "0.1.0");
        assert_eq!(format_version("0.1.0", Some("")), "0.1.0");
        assert_eq!(format_version("0.1.0", Some("   ")), "0.1.0");
        assert_eq!(format_version("0.1.0", Some("02bcb89")), "0.1.0 (02bcb89)");
    }

    #[test]
    fn ssg_build_portable_and_orthogonal_flags_parse() {
        let parsed = ssg_args(&[
            "notist",
            "ssg",
            "build",
            "--portable",
            "--base-url",
            "/sub/",
            "--directory-urls",
            "true",
            "--bundle",
            "esm",
        ]);
        match parsed.command {
            SsgCommand::Build {
                portable,
                base_url,
                directory_urls,
                bundle,
                ..
            } => {
                assert!(portable);
                assert_eq!(base_url.as_deref(), Some("/sub/"));
                assert_eq!(directory_urls, Some(true));
                assert_eq!(bundle, Some(CliBundleMode::Esm));
            }
            _ => panic!("expected build"),
        }

        let parsed = ssg_args(&["notist", "ssg", "build", "--directory-urls=false", "--bundle=iife"]);
        match parsed.command {
            SsgCommand::Build {
                portable,
                base_url,
                directory_urls,
                bundle,
                ..
            } => {
                assert!(!portable);
                assert!(base_url.is_none());
                assert_eq!(directory_urls, Some(false));
                assert_eq!(bundle, Some(CliBundleMode::Iife));
            }
            _ => panic!("expected build"),
        }

        assert!(Cli::try_parse_from(["notist", "ssg", "build", "--bundle", "invalid"]).is_err());

        match Cli::try_parse_from(["notist", "html", "doc.md", "--portable"]).unwrap().command {
            Command::Html {
                portable, bundle, ..
            } => {
                assert!(portable);
                assert!(bundle.is_none());
            }
            _ => panic!("expected html"),
        }
        match Cli::try_parse_from(["notist", "html", "doc.md", "--bundle", "iife"])
            .unwrap()
            .command
        {
            Command::Html {
                portable, bundle, ..
            } => {
                assert!(!portable);
                assert_eq!(bundle, Some(HtmlBundleMode::Iife));
            }
            _ => panic!("expected html"),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> ExitCode {
    let cli = Cli::parse();
    progress::observe(cli.verbose, || {
        #[cfg(feature = "ssg")]
        let is_serve = matches!(
            &cli.command,
            Command::Ssg(SsgArgs {
                command: SsgCommand::Serve { .. },
                ..
            })
        );
        #[cfg(not(feature = "ssg"))]
        let is_serve = false;
        if cli.timings.is_empty() || is_serve {
            return run(cli);
        }
        #[cfg(feature = "lsp")]
        if matches!(&cli.command, Command::Lsp) {
            eprintln!("--timings is not supported for the long-running language server");
            return ExitCode::FAILURE;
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
        if let Err(error) = timings::write(&report, &formats) {
            eprintln!("Failed to write timings: {error}");
            return ExitCode::FAILURE;
        }
        result
    })
}

#[cfg(all(not(target_arch = "wasm32"), feature = "ssg"))]
fn definitions(values: &[String]) -> Result<std::collections::BTreeMap<String, String>, String> {
    let mut params = std::collections::BTreeMap::new();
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
    let evaluate = cli.eval;
    match cli.command {
        #[cfg(feature = "ssg")]
        Command::Ssg(ssg) => {
            let params = match definitions(&ssg.defines) {
                Ok(params) => params,
                Err(error) => {
                    eprintln!("{error}");
                    return ExitCode::FAILURE;
                }
            };
            match ssg.command {
                SsgCommand::Build {
                    out_dir,
                    workspace,
                    packages,
                    dry_run,
                    drafts,
                    portable,
                    base_url,
                    directory_urls,
                    bundle,
                } => {
                    let options = notist_ssg::host::BuildOptions {
                        output: out_dir,
                        all: workspace,
                        names: packages,
                        jobs: ssg.jobs,
                        params,
                        dry_run,
                        offline: cli.offline,
                        overrides: notist_ssg::SiteOverrides {
                            portable,
                            base_url,
                            directory_urls,
                            bundle: bundle.map(Into::into),
                            drafts,
                        },
                        bundler: Some(std::sync::Arc::new(components::SsgComponentBundler)),
                    };
                    notist_ssg::host::run_build(config, &options)
                }
                SsgCommand::Serve {
                    package,
                    listen,
                    mounts,
                    no_clear_screen,
                    drafts,
                } => {
                    let options = notist_ssg::host::ServeOptions {
                        listen: notist_ssg::host::ListenOptions {
                            host: listen.host,
                            port: listen.port,
                            address: listen.address,
                        },
                        mounts,
                        no_clear_screen,
                        verbose: cli.verbose,
                        jobs: ssg.jobs,
                        timings: !cli.timings.is_empty(),
                        offline: cli.offline,
                        drafts,
                    };
                    notist_ssg::host::serve(
                        config,
                        package.as_deref(),
                        &options,
                        &params,
                        |verbose, f| progress::observe(verbose, f),
                    )
                }
            }
        }
        Command::Check { file } => {
            let target = file.as_deref().unwrap_or_else(|| Path::new("."));
            check(target, config, cli.offline)
        }
        Command::Cst { file } => cmd_cst(&file),
        Command::Core { file } => cmd_core(&file, config, evaluate, cli.offline),
        Command::Json { file, format } => cmd_json(&file, config, evaluate, format, cli.offline),
        Command::Eval { file } => cmd_eval(&file, config, cli.offline),
        Command::Query { file, selector } => cmd_query(&file, config, &selector, cli.offline),
        Command::Slide(command) => match slide::run(command, config) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("{err:#}");
                ExitCode::FAILURE
            }
        },
        Command::Html {
            file,
            out_dir,
            portable,
            bundle,
        } => {
            let mode = bundle.unwrap_or(if portable {
                HtmlBundleMode::Iife
            } else {
                HtmlBundleMode::Esm
            });
            render_html_notc(&file, config, &out_dir, cli.offline, mode)
        }
        Command::Fetch => cmd_fetch(config, cli.offline),
        Command::Update { packages } => cmd_update(config, &packages, cli.offline),
        #[cfg(all(not(target_arch = "wasm32"), feature = "lsp"))]
        Command::Lsp => {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("tokio runtime");
            runtime.block_on(lsp::serve(cli.config));
            ExitCode::SUCCESS
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn read(file: &Path) -> Result<String, ExitCode> {
    std::fs::read_to_string(file).map_err(|err| {
        eprintln!("{}: {err}", file.display());
        ExitCode::FAILURE
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn resolve_mode(offline: bool) -> notist::packages::ResolveMode {
    if offline {
        notist::packages::ResolveMode::Offline
    } else {
        notist::packages::ResolveMode::OnlineFetch
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn engine_for_file(
    file: &Path,
    config: Option<&Path>,
    offline: bool,
) -> Result<(notist::Engine, config::LoadedConfig), ExitCode> {
    let loaded = config::load_config_for(file, config, resolve_mode(offline)).map_err(|err| {
        eprintln!("{err}");
        ExitCode::FAILURE
    })?;
    #[cfg_attr(not(feature = "ssg"), allow(unused_mut))]
    let mut engine = loaded.context.configure_engine(notist::Engine::fs());
    #[cfg(feature = "ssg")]
    {
        engine = engine.with_notist_modules(notist_ssg::virtual_modules());
    }
    Ok((engine, loaded))
}

#[cfg(not(target_arch = "wasm32"))]
fn cmd_fetch(config: Option<&Path>, offline: bool) -> ExitCode {
    let Ok(cwd) = std::env::current_dir() else {
        eprintln!("cannot determine current directory");
        return ExitCode::FAILURE;
    };
    match notist::packages::sync_workspace_dependencies(
        &cwd,
        config,
        resolve_mode(offline),
        None,
        None,
    ) {
        Ok(envs) => {
            println!("fetched dependencies for {} package(s)", envs.len());
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn cmd_update(config: Option<&Path>, packages: &[String], offline: bool) -> ExitCode {
    if offline {
        eprintln!("cannot run `notist update` with `--offline`");
        return ExitCode::FAILURE;
    }
    let Ok(cwd) = std::env::current_dir() else {
        eprintln!("cannot determine current directory");
        return ExitCode::FAILURE;
    };
    match notist::packages::sync_workspace_dependencies(
        &cwd,
        config,
        notist::packages::ResolveMode::OnlineUpdate,
        None,
        Some(packages),
    ) {
        Ok(envs) => {
            println!("updated dependencies for {} package(s)", envs.len());
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn cmd_cst(file: &Path) -> ExitCode {
    let Ok(src) = read(file) else {
        return ExitCode::FAILURE;
    };
    let name = file
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let parsed = notist_core::parse_file(&name, &src);
    println!("{:#?}", parsed.program.root);
    if !parsed.diagnostics.is_empty() {
        for d in &parsed.diagnostics {
            eprintln!("error[syntax] @{}..{}: {}", d.span.start, d.span.end, d.message);
        }
    }
    ExitCode::SUCCESS
}

#[cfg(not(target_arch = "wasm32"))]
fn cmd_core(file: &Path, config: Option<&Path>, evaluate: bool, offline: bool) -> ExitCode {
    let Ok((engine, _)) = engine_for_file(file, config, offline) else {
        return ExitCode::FAILURE;
    };
    let analysis = match engine.analyze_file(file) {
        Ok(a) => a,
        Err(err) => {
            emit_compile_error(&err);
            return ExitCode::FAILURE;
        }
    };
    let entry_rel = analysis.entry().unwrap_or("");
    let mut out = String::new();
    for d in analysis.diagnostics() {
        let phase = match d.phase() {
            notist::DiagnosticPhase::Parse => "syntax",
            notist::DiagnosticPhase::Type => "type",
        };
        let span = d.span();
        out.push_str(&format!(
            "error[{phase}] {}@{}..{}: {}\n",
            d.module(),
            span.start,
            span.end,
            d.message()
        ));
    }

    if is_module(file) {
        for sym in analysis.symbols(entry_rel) {
            out.push_str(&format!(
                "{:?} {} : {} ({}..{})\n",
                sym.kind,
                sym.name,
                sym.detail.as_deref().unwrap_or(""),
                sym.span.start,
                sym.span.end
            ));
        }
        if evaluate && analysis.diagnostics().is_empty() {
            match engine.compile_file(file) {
                Ok(compiled) => match compiled.call::<notist::Value>(entry_rel, "main", ()) {
                    Ok(value) => out.push_str(&format!("main => {value:#?}\n")),
                    Err(notist::EvalError::UnknownEntry(_)) => {}
                    Err(err) => out.push_str(&format!("error[eval]: {err:?}\n")),
                },
                Err(notist::CompileError::Replacement(errs)) => {
                    for err in &errs {
                        eprintln!("{}", notist_core::format_replacement_error(err));
                    }
                    return ExitCode::FAILURE;
                }
                Err(_) => {}
            }
        }
        print!("{out}");
        return ExitCode::SUCCESS;
    }

    if evaluate {
        match engine.compile_file(file) {
            Ok(compiled) => match compiled.eval_entry_doc() {
                Ok(block) => out.push_str(&format!("{block}\n")),
                Err(err) => out.push_str(&format!("error[eval]: {err:?}\n")),
            },
            Err(notist::CompileError::Replacement(errs)) => {
                for err in &errs {
                    eprintln!("{}", notist_core::format_replacement_error(err));
                }
                return ExitCode::FAILURE;
            }
            Err(_) => {
                // Static diagnostics were already printed above.
            }
        }
    } else if let Some(entry_file) = analysis.files().first() {
        let parsed = notist_core::parse_file(entry_rel, &entry_file.source);
        out.push_str(&format!("{:#?}\n", parsed.program.root));
    }
    print!("{out}");
    ExitCode::SUCCESS
}

#[cfg(not(target_arch = "wasm32"))]
fn cmd_json(
    file: &Path,
    config: Option<&Path>,
    evaluate: bool,
    format: JsonIrFormat,
    offline: bool,
) -> ExitCode {
    let Ok((engine, _)) = engine_for_file(file, config, offline) else {
        return ExitCode::FAILURE;
    };
    let analysis = match engine.analyze_file(file) {
        Ok(a) => a,
        Err(err) => {
            emit_compile_error(&err);
            return ExitCode::FAILURE;
        }
    };
    let entry_rel = analysis.entry().unwrap_or("");
    let diagnostics: Vec<serde_json::Value> = analysis
        .diagnostics()
        .iter()
        .map(|d| {
            let span = d.span();
            serde_json::json!({
                "module": d.module(),
                "phase": match d.phase() {
                    notist::DiagnosticPhase::Parse => "syntax",
                    notist::DiagnosticPhase::Type => "type",
                },
                "start": span.start,
                "end": span.end,
                "message": d.message(),
            })
        })
        .collect();
    let symbols: Vec<serde_json::Value> = analysis
        .symbols(entry_rel)
        .iter()
        .map(|s| {
            serde_json::json!({
                "name": s.name,
                "kind": format!("{:?}", s.kind).to_lowercase(),
                "detail": s.detail,
                "start": s.span.start,
                "end": s.span.end,
            })
        })
        .collect();

    let mut data = serde_json::json!({
        "module": entry_rel,
        "diagnostics": diagnostics,
        "symbols": symbols,
    });

    let entry_src = analysis
        .files()
        .first()
        .map(|f| f.source.as_ref())
        .unwrap_or("");
    if !is_module(file) && analysis.diagnostics().is_empty() {
        match engine.compile_file(file) {
            Ok(compiled) => match compiled.eval_entry_doc() {
                Ok(block) => match format {
                    JsonIrFormat::Query => {
                        data["core"] = notist::query::serialize_block(&block, entry_src);
                    }
                    JsonIrFormat::Wire => {
                        data["irVersion"] = serde_json::json!(notist::wire::WIRE_IR_VERSION);
                        data["core"] = serde_json::to_value(notist::wire::BlockWire::from(&block))
                            .expect("serialize BlockWire");
                    }
                },
                Err(err) => {
                    data["evaluation_error"] = serde_json::json!(format!("{err:?}"));
                }
            },
            Err(notist::CompileError::Replacement(errs)) => {
                for err in &errs {
                    eprintln!("{}", notist_core::format_replacement_error(err));
                }
                return ExitCode::FAILURE;
            }
            Err(_) => {}
        }
    } else if is_module(file) && evaluate && analysis.diagnostics().is_empty() {
        match engine.compile_file(file) {
            Ok(compiled) => {
                if let Ok(val) = compiled.call::<notist::Value>(entry_rel, "main", ()) {
                    data["main"] = serde_json::json!(format!("{val:?}"));
                }
            }
            Err(notist::CompileError::Replacement(errs)) => {
                for err in &errs {
                    eprintln!("{}", notist_core::format_replacement_error(err));
                }
                return ExitCode::FAILURE;
            }
            Err(_) => {}
        }
    }

    println!("{data}");
    ExitCode::SUCCESS
}

#[cfg(not(target_arch = "wasm32"))]
fn cmd_eval(file: &Path, config: Option<&Path>, offline: bool) -> ExitCode {
    let response = eval::evaluate_file(file, config, resolve_mode(offline));
    let is_ok = response.error.is_none();
    match serde_json::to_string(&response) {
        Ok(json) => println!("{json}"),
        Err(err) => {
            eprintln!("failed to serialize eval output: {err}");
            return ExitCode::FAILURE;
        }
    }
    if is_ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn cmd_query(file: &Path, config: Option<&Path>, selector: &str, offline: bool) -> ExitCode {
    let Ok((engine, _)) = engine_for_file(file, config, offline) else {
        return ExitCode::FAILURE;
    };
    let compiled = match engine.compile_file(file) {
        Ok(compiled) => compiled,
        Err(err) => {
            emit_compile_error(&err);
            return ExitCode::FAILURE;
        }
    };
    let block = match compiled.eval_entry_doc() {
        Ok(block) => block,
        Err(err) => {
            eprintln!("error evaluating `{}`: {err:?}", file.display());
            return ExitCode::FAILURE;
        }
    };
    let entry_src = compiled
        .files()
        .first()
        .map(|f| f.source.as_ref())
        .unwrap_or("");
    match notist::query::select_json(&block, selector, entry_src) {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn emit_diagnostics(diagnostics: &[notist::Diagnostic]) {
    let writer = StandardStream::stderr(stderr_color_choice());
    let mut lock = writer.lock();
    let cfg = Config::default();
    for d in diagnostics {
        let display_path = d
            .path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| d.module().to_owned());
        let src = d.source.as_ref();
        let simple = SimpleFile::new(display_path, src);
        let phase = if d.is_parse() { "syntax" } else { "type" };
        let span = d.span();
        let start = (span.start as usize).min(src.len());
        let end = (span.end as usize).min(src.len()).max(start);
        let diag = Diagnostic::error()
            .with_code(phase)
            .with_message(d.message())
            .with_labels(vec![Label::primary((), start..end)]);
        let _ = term::emit(&mut lock, &cfg, &simple, &diag);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn emit_compile_error(err: &notist::CompileError) -> usize {
    match err {
        notist::CompileError::Diagnostics(diags) => {
            emit_diagnostics(diags);
            diags.len()
        }
        notist::CompileError::Replacement(errs) => {
            for err in errs {
                eprintln!("{}", notist_core::format_replacement_error(err));
            }
            errs.len()
        }
        notist::CompileError::Io(msg) => {
            eprintln!("{msg}");
            1
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn canonical_or_norm(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_absolute() {
            notist::resources::normalize(path)
        } else {
            std::env::current_dir()
                .map(|cwd| notist::resources::normalize(&cwd.join(path)))
                .unwrap_or_else(|_| notist::resources::normalize(path))
        }
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn local_relative_ref_path(target: &str) -> Option<&str> {
    if target.starts_with("//")
        || target
            .split(['/', '?', '#'])
            .next()
            .unwrap_or("")
            .contains(':')
    {
        return None;
    }
    let bare = target.split(['?', '#']).next().unwrap_or("");
    if bare.is_empty() || bare.starts_with('/') || bare.contains(['\\', '\0']) {
        return None;
    }
    Some(bare)
}

#[cfg(not(target_arch = "wasm32"))]
fn emit_workspace_diagnostics(
    diagnostics: &[notist::WorkspaceDiagnostic],
    session: &notist::WorkspaceSession,
    rel_to_fs: &std::collections::HashMap<String, PathBuf>,
    manifest_path: Option<&Path>,
) {
    let writer = StandardStream::stderr(stderr_color_choice());
    let mut lock = writer.lock();
    let cfg = Config::default();
    let manifest_src: Option<String> = manifest_path.and_then(|p| std::fs::read_to_string(p).ok());

    for d in diagnostics {
        let (display_path, src_owned): (String, String) =
            if let Some(fs_path) = rel_to_fs.get(&d.module) {
                let src = session
                    .get_file(&d.module)
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                (fs_path.display().to_string(), src)
            } else if d.module == "Notist.toml"
                && let Some(mp) = manifest_path
            {
                (
                    mp.display().to_string(),
                    manifest_src.clone().unwrap_or_default(),
                )
            } else {
                let src = session
                    .get_file(&d.module)
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                (d.module.clone(), src)
            };

        let simple = SimpleFile::new(display_path, src_owned.as_str());
        let start = (d.span.start as usize).min(src_owned.len());
        let end = (d.span.end as usize).min(src_owned.len()).max(start);
        let base = match d.severity {
            notist::DiagnosticSeverity::Error => Diagnostic::error(),
            notist::DiagnosticSeverity::Warning => Diagnostic::warning(),
        };
        let diag = base
            .with_code(d.kind.cli_code())
            .with_message(&d.message)
            .with_labels(vec![Label::primary((), start..end)]);
        let _ = term::emit(&mut lock, &cfg, &simple, &diag);
    }
}

#[cfg(not(target_arch = "wasm32"))]
type CheckDiagKey = (
    String,
    u32,
    u32,
    notist::DiagnosticSeverity,
    notist::WorkspaceDiagnosticKind,
    String,
);

#[cfg(not(target_arch = "wasm32"))]
fn check_project_group(
    ctx: &notist::ProjectContext,
    group_files: &[PathBuf],
    global_seen: &mut std::collections::BTreeSet<CheckDiagKey>,
) -> Result<(usize, usize), ExitCode> {
    use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
    use std::sync::Arc;

    let vroot = ctx.logical_root.clone();
    let strict_packages = ctx
        .packages
        .as_ref()
        .is_some_and(|env| env.import_context.strict_packages);
    let dep_fs_map = ctx.dep_fs_to_module_key();

    let mut loaded: BTreeMap<PathBuf, Arc<str>> = BTreeMap::new();
    let mut check_fs_paths: BTreeSet<PathBuf> = BTreeSet::new();
    let mut queue: VecDeque<(PathBuf, bool)> = VecDeque::new();

    for fs_path in group_files {
        let norm = canonical_or_norm(fs_path);
        // Never register an embedded dependency package file as a plain workspace
        // file when it is already owned by a resolved dependency package (`L1`).
        if dep_fs_map.contains_key(&norm) {
            continue;
        }
        let Ok(src) = read(&norm) else {
            return Err(ExitCode::FAILURE);
        };
        loaded.insert(norm.clone(), Arc::from(src));
        check_fs_paths.insert(norm.clone());
        queue.push_back((norm, true));
    }

    // Seed EVERY local `.not` file referenced by ANY replacement direction (`R5`).
    for norm in ctx.local_replacement_seeds() {
        if !dep_fs_map.contains_key(&norm)
            && !loaded.contains_key(&norm)
            && norm.is_file()
            && let Ok(src) = std::fs::read_to_string(&norm)
        {
            loaded.insert(norm.clone(), Arc::from(src));
            check_fs_paths.insert(norm.clone());
            queue.push_back((norm, true));
        }
    }

    let mut ext_import_edges: Vec<(PathBuf, String, PathBuf)> = Vec::new();
    let mut discovered_ws_docs: Option<Vec<(String, PathBuf)>> = None;
    while let Some((cur, is_code_dep)) = queue.pop_front() {
        let Some(src) = loaded.get(&cur).cloned() else {
            continue;
        };
        let hint = cur
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let parsed = notist_core::parse_file(&hint, &src);
        let parent = cur.parent().unwrap_or(Path::new("."));

        for decl in &parsed.program.root.declarations {
            if let notist_core::Decl::Import(import) = decl
                && (!strict_packages
                    || import.path.starts_with("./")
                    || import.path.starts_with("../"))
            {
                let target_fs = canonical_or_norm(&parent.join(&import.path));
                if !dep_fs_map.contains_key(&target_fs)
                    && !loaded.contains_key(&target_fs)
                    && target_fs.is_file()
                    && let Ok(target_src) = std::fs::read_to_string(&target_fs)
                {
                    loaded.insert(target_fs.clone(), Arc::from(target_src));
                    check_fs_paths.insert(target_fs.clone());
                    queue.push_back((target_fs.clone(), true));
                }
                if (!target_fs.starts_with(&vroot) || !cur.starts_with(&vroot))
                    && target_fs.is_file()
                {
                    ext_import_edges.push((cur.clone(), import.path.clone(), target_fs));
                }
            }
        }

        if is_code_dep && !cur.extension().is_some_and(|e| e == "not") {
            let summary = notist::extract_document_summary(&hint, &parsed.program.root);
            let cur_rel = if cur.starts_with(&vroot) {
                notist::engine::to_virtual_path(&vroot, &cur)
            } else {
                hint.clone()
            };
            for link in &summary.links {
                if link.kind == notist::LinkKind::WikiLink {
                    let ws_docs = discovered_ws_docs.get_or_insert_with(|| {
                        notist::discover_workspace_sources(
                            &vroot,
                            &notist::DiscoverOptions::default(),
                        )
                        .into_iter()
                        .filter_map(|p| {
                            let canon = canonical_or_norm(&p);
                            if !canon.starts_with(&vroot)
                                || canon.extension().is_some_and(|e| e == "not")
                            {
                                return None;
                            }
                            let rel = notist::engine::to_virtual_path(&vroot, &canon);
                            (!rel.is_empty()).then_some((rel, canon))
                        })
                        .collect()
                    });
                    let ws_rels: Vec<String> = ws_docs.iter().map(|(r, _)| r.clone()).collect();
                    let matched_rels: Vec<String> = match notist::resolve_wikilink_target(
                        &cur_rel,
                        &link.target,
                        &ws_rels,
                    ) {
                        notist::WikiLinkResolution::Resolved { target, .. } => vec![target],
                        notist::WikiLinkResolution::Ambiguous { candidates, .. } => candidates,
                        _ => Vec::new(),
                    };
                    for target_rel in matched_rels {
                        if let Some((_, target_fs)) =
                            ws_docs.iter().find(|(r, _)| r == &target_rel)
                            && !dep_fs_map.contains_key(target_fs)
                            && !loaded.contains_key(target_fs)
                            && let Ok(target_src) = std::fs::read_to_string(target_fs)
                        {
                            loaded.insert(target_fs.clone(), Arc::from(target_src));
                            queue.push_back((target_fs.clone(), false));
                        }
                    }
                    continue;
                }
                let Some(rel_part) = local_relative_ref_path(&link.target) else {
                    continue;
                };
                let target_fs = canonical_or_norm(&parent.join(rel_part));
                if target_fs.is_file()
                    && target_fs.starts_with(&vroot)
                    && !dep_fs_map.contains_key(&target_fs)
                    && notist::is_workspace_source_path(&target_fs)
                    && !target_fs.extension().is_some_and(|e| e == "not")
                    && !loaded.contains_key(&target_fs)
                    && let Ok(target_src) = std::fs::read_to_string(&target_fs)
                {
                    loaded.insert(target_fs.clone(), Arc::from(target_src));
                    queue.push_back((target_fs, false));
                }
            }
        }
    }

    let mut session = notist::WorkspaceSession::new();
    #[cfg(feature = "ssg")]
    session.mount_notist_modules(notist_ssg::virtual_modules());

    let mut pkg_ctx = if let Some(pkg_env) = &ctx.packages {
        let mut cloned_env = (**pkg_env).clone();
        cloned_env.bind_vroot(&vroot);
        cloned_env.import_context
    } else {
        notist::PackageImportContext::default()
    };

    let mut fs_to_vkey: HashMap<PathBuf, String> = HashMap::with_capacity(loaded.len());
    let mut rel_to_fs: HashMap<String, PathBuf> = HashMap::with_capacity(loaded.len());
    for (fs_path, src) in &loaded {
        let vkey = if fs_path.starts_with(&vroot) {
            let rel = notist::engine::to_virtual_path(&vroot, fs_path);
            if rel.is_empty() {
                continue;
            }
            let _ = pkg_ctx.register_workspace_module(&rel);
            rel
        } else {
            let parent_dir = fs_path.parent().unwrap_or(Path::new("/"));
            let file_name = fs_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "mod.not".to_owned());
            let ext_pkg =
                notist::PackageId::path(&parent_dir.to_string_lossy().replace('\\', "/"));
            pkg_ctx
                .package_prefixes
                .entry(ext_pkg.clone())
                .or_insert_with(|| Some(ext_pkg.as_str().to_owned()));
            pkg_ctx
                .package_trees
                .entry(ext_pkg.clone())
                .or_insert_with(|| {
                    Arc::new(notist::packages::DiskFileTree::new(
                        parent_dir.to_path_buf(),
                    ))
                });
            pkg_ctx
                .register_package_module(&ext_pkg, &file_name)
                .unwrap_or_else(|_| ext_pkg.module_path(&file_name))
        };
        session.set_file(&vkey, Arc::clone(src));
        fs_to_vkey.insert(fs_path.clone(), vkey.clone());
        rel_to_fs.insert(vkey, fs_path.clone());
    }
    for (from_fs, raw_spec, target_fs) in ext_import_edges {
        if let (Some(from_key), Some(target_key)) = (
            fs_to_vkey.get(&from_fs),
            fs_to_vkey
                .get(&target_fs)
                .or_else(|| dep_fs_map.get(&target_fs)),
        ) {
            pkg_ctx
                .relative_import_overrides
                .insert((from_key.clone(), raw_spec), target_key.clone());
        }
    }
    if let Some(pkg_env) = &ctx.packages {
        for dep_mod in &pkg_env.dep_modules {
            session.set_file(&dep_mod.module_key, Arc::clone(&dep_mod.source));
            rel_to_fs.insert(dep_mod.module_key.clone(), dep_mod.fs_path.clone());
        }
    }
    session.set_package_context(pkg_ctx);
    session.set_replacements(ctx.replacement_specs(&fs_to_vkey));

    let extra_exists = |target_rel: &str| {
        notist::RootedDir::open(&vroot).is_ok_and(|dir| dir.exists_regular_file(target_rel))
    };

    let mut diagnostics: Vec<notist::WorkspaceDiagnostic> = Vec::new();
    let dedup_key = |d: &notist::WorkspaceDiagnostic, rel_to_fs: &HashMap<String, PathBuf>| {
        let loc_key = rel_to_fs
            .get(&d.module)
            .map(|p| canonical_or_norm(p).display().to_string())
            .unwrap_or_else(|| d.module.clone());
        (
            loc_key,
            d.span.start,
            d.span.end,
            d.severity,
            d.kind,
            d.message.clone(),
        )
    };

    for fs_path in &check_fs_paths {
        let Some(rel) = fs_to_vkey.get(fs_path) else {
            continue;
        };
        for d in session.check_file(rel, &extra_exists) {
            if global_seen.insert(dedup_key(&d, &rel_to_fs)) {
                diagnostics.push(d);
            }
        }
    }
    for d in session.replacement_diagnostics() {
        if global_seen.insert(dedup_key(&d, &rel_to_fs)) {
            diagnostics.push(d);
        }
    }

    if !diagnostics.is_empty() {
        emit_workspace_diagnostics(
            &diagnostics,
            &session,
            &rel_to_fs,
            ctx.manifest_path.as_deref(),
        );
    }

    let error_count = diagnostics
        .iter()
        .filter(|d| d.severity == notist::DiagnosticSeverity::Error)
        .count();
    let warning_count = diagnostics.len() - error_count;
    Ok((error_count, warning_count))
}

#[cfg(not(target_arch = "wasm32"))]
fn check(file: &Path, config: Option<&Path>, offline: bool) -> ExitCode {
    use std::collections::{BTreeMap, BTreeSet};

    let abs = canonical_or_norm(file);
    if !abs.exists() {
        eprintln!("{}: No such file or directory", file.display());
        return ExitCode::FAILURE;
    }

    let mode = resolve_mode(offline);
    let mut manifest_cache = notist::manifest::ManifestCache::new();
    let mut groups: BTreeMap<notist::ProjectKey, Vec<PathBuf>> = BTreeMap::new();

    if abs.is_dir() {
        let discovered =
            notist::discover_workspace_sources(&abs, &notist::DiscoverOptions::default());
        if let Some(cfg) = config {
            let key = match notist::ProjectContext::resolve_key_for_path(
                &abs,
                Some(cfg),
                &mut manifest_cache,
            ) {
                Ok(key) => key,
                Err(err) => {
                    eprintln!("{err}");
                    return ExitCode::FAILURE;
                }
            };
            let files: Vec<PathBuf> = discovered.into_iter().map(|p| canonical_or_norm(&p)).collect();
            groups.insert(key, files);
        } else {
            for fs_path in discovered {
                let norm = canonical_or_norm(&fs_path);
                let key = match notist::ProjectContext::resolve_key_for_path(
                    &norm,
                    None,
                    &mut manifest_cache,
                ) {
                    Ok(notist::ProjectKey::Manifest(m)) => notist::ProjectKey::Manifest(m),
                    Ok(notist::ProjectKey::Standalone(_)) => {
                        // Standalone files inside an unpackaged `check <dir>` share
                        // the checked directory as their logical root.
                        notist::ProjectKey::Standalone(abs.clone())
                    }
                    Err(err) => {
                        eprintln!("{err}");
                        return ExitCode::FAILURE;
                    }
                };
                groups.entry(key).or_default().push(norm);
            }
            // If directory has no discovered source files but owns a manifest,
            // still validate its manifest & replacement rules.
            if groups.is_empty()
                && let Ok(key) =
                    notist::ProjectContext::resolve_key_for_path(&abs, None, &mut manifest_cache)
            {
                groups.insert(key, Vec::new());
            }
        }
    } else {
        let key = match notist::ProjectContext::resolve_key_for_path(
            &abs,
            config,
            &mut manifest_cache,
        ) {
            Ok(key) => key,
            Err(err) => {
                eprintln!("{err}");
                return ExitCode::FAILURE;
            }
        };
        groups.insert(key, vec![abs.clone()]);
    }

    let mut global_seen: BTreeSet<CheckDiagKey> = BTreeSet::new();
    let mut total_errors = 0usize;
    let mut total_warnings = 0usize;

    for (key, group_files) in groups {
        let ctx = match notist::ProjectContext::resolve_key(&key, mode, None, &mut manifest_cache) {
            Ok(ctx) => ctx,
            Err(err) => {
                eprintln!("{err}");
                return ExitCode::FAILURE;
            }
        };
        match check_project_group(&ctx, &group_files, &mut global_seen) {
            Ok((errs, warns)) => {
                total_errors += errs;
                total_warnings += warns;
            }
            Err(code) => return code,
        }
    }

    if total_errors > 0 {
        if total_warnings > 0 {
            eprintln!(
                "check: {total_errors} error{}, {total_warnings} warning{} in {}",
                if total_errors == 1 { "" } else { "s" },
                if total_warnings == 1 { "" } else { "s" },
                file.display()
            );
        } else {
            eprintln!(
                "check: {total_errors} error{} in {}",
                if total_errors == 1 { "" } else { "s" },
                file.display()
            );
        }
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

#[cfg(not(target_arch = "wasm32"))]
fn collect_local_images_with_spans(
    block: &notist_core::Block,
    out: &mut Vec<(String, notist_core::Span)>,
) {
    fn walk_inline(inline: &notist_core::Inline, out: &mut Vec<(String, notist_core::Span)>) {
        let span = inline.node().span;
        match &inline.node().kind {
            notist_core::InlineKind::Image { target, .. } => {
                out.push((target.to_string(), span));
            }
            notist_core::InlineKind::Fragment(items) => {
                for item in items.iter() {
                    walk_inline(item, out);
                }
            }
            notist_core::InlineKind::Strong(inner)
            | notist_core::InlineKind::Emph(inner)
            | notist_core::InlineKind::Strike(inner)
            | notist_core::InlineKind::Underline(inner)
            | notist_core::InlineKind::Link { label: inner, .. }
            | notist_core::InlineKind::WikiLink { label: inner, .. }
            | notist_core::InlineKind::LinkPath { label: inner, .. } => walk_inline(inner, out),
            notist_core::InlineKind::Custom(custom) => {
                fn walk_cv(
                    v: &notist_core::CustomValue,
                    out: &mut Vec<(String, notist_core::Span)>,
                ) {
                    match v {
                        notist_core::CustomValue::Inline(inl) => walk_inline(inl, out),
                        notist_core::CustomValue::Block(blk) => {
                            collect_local_images_with_spans(blk, out)
                        }
                        notist_core::CustomValue::DataList(items)
                        | notist_core::CustomValue::ContentList(items) => {
                            for item in items.iter() {
                                walk_cv(item, out);
                            }
                        }
                        _ => {}
                    }
                }
                for (_, v) in custom.props.iter() {
                    walk_cv(v, out);
                }
                if let Some(slot) = &custom.default_slot {
                    walk_cv(slot, out);
                }
            }
            _ => {}
        }
    }
    match &block.node().kind {
        notist_core::BlockKind::Fragment(items) | notist_core::BlockKind::List { items, .. } => {
            for item in items.iter() {
                collect_local_images_with_spans(item, out);
            }
        }
        notist_core::BlockKind::Paragraph(inl) | notist_core::BlockKind::Heading { title: inl, .. } => {
            walk_inline(inl, out);
        }
        notist_core::BlockKind::Document(body)
        | notist_core::BlockKind::Callout { body, .. }
        | notist_core::BlockKind::ListItem(body)
        | notist_core::BlockKind::Quote(body)
        | notist_core::BlockKind::Div(body)
        | notist_core::BlockKind::SectionBox(body) => collect_local_images_with_spans(body, out),
        notist_core::BlockKind::Section { heading, body } => {
            collect_local_images_with_spans(heading, out);
            collect_local_images_with_spans(body, out);
        }
        notist_core::BlockKind::Table { headers, rows, .. } => {
            for cell in headers.iter() {
                walk_inline(cell, out);
            }
            for row in rows.iter() {
                for cell in row.iter() {
                    walk_inline(cell, out);
                }
            }
        }
        notist_core::BlockKind::Custom(custom) => {
            fn walk_cv(
                v: &notist_core::CustomValue,
                out: &mut Vec<(String, notist_core::Span)>,
            ) {
                match v {
                    notist_core::CustomValue::Inline(inl) => walk_inline(inl, out),
                    notist_core::CustomValue::Block(blk) => {
                        collect_local_images_with_spans(blk, out)
                    }
                    notist_core::CustomValue::DataList(items)
                    | notist_core::CustomValue::ContentList(items) => {
                        for item in items.iter() {
                            walk_cv(item, out);
                        }
                    }
                    _ => {}
                }
            }
            for (_, v) in custom.props.iter() {
                walk_cv(v, out);
            }
            if let Some(slot) = &custom.default_slot {
                walk_cv(slot, out);
            }
        }
        _ => {}
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn emit_html_source_error(path: &Path, source: &str, span: notist_core::Span, message: &str) {
    let mut writer = StandardStream::stderr(stderr_color_choice());
    let file = SimpleFile::new(path.display().to_string(), source);
    let len = source.len();
    let start = (span.start as usize).min(len);
    let end = (span.end as usize).clamp(start, len);
    let diag = Diagnostic::error()
        .with_message(message)
        .with_labels(vec![Label::primary((), start..end)]);
    let _ = term::emit(&mut writer, &Config::default(), &file, &diag);
}

#[cfg(not(target_arch = "wasm32"))]
fn ensure_no_symlink_in_path(root: &Path, rel: &Path) -> Result<(), String> {
    let mut cur = root.to_path_buf();
    for comp in rel.components() {
        if let std::path::Component::Normal(seg) = comp {
            cur.push(seg);
            match std::fs::symlink_metadata(&cur) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Err(format!(
                        "refusing to traverse or write through symlink `{}`",
                        cur.display()
                    ));
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Err(e) => return Err(format!("{}: {e}", cur.display())),
            }
        }
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn write_file_atomic(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = dest
        .parent()
        .ok_or_else(|| format!("invalid destination path `{}`", dest.display()))?;
    std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let file_name = dest
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("out");
    let tmp = parent.join(format!(".{file_name}.notist-tmp-{}-{nanos}", std::process::id()));
    if let Err(e) = std::fs::write(&tmp, bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("{}: {e}", dest.display()));
    }
    if let Err(e) = std::fs::rename(&tmp, dest) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("{}: {e}", dest.display()));
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(serde::Serialize, serde::Deserialize)]
struct HtmlOutputManifest {
    format: String,
    version: u32,
    files: Vec<String>,
}

#[cfg(not(target_arch = "wasm32"))]
struct HtmlCliHooks<'a> {
    annotations: notist_html::Annotations,
    headings: Vec<String>,
    heading_cursor: usize,
    web_components: &'a std::collections::BTreeMap<(String, String), String>,
    resolved_paths: &'a std::collections::BTreeMap<notist_core::ResourcePath, String>,
}

#[cfg(not(target_arch = "wasm32"))]
impl notist_html::RenderHooks for HtmlCliHooks<'_> {
    fn annotations(&self) -> Option<&notist_html::Annotations> {
        Some(&self.annotations)
    }
    fn next_heading_id(&mut self) -> Option<&str> {
        let id = self.headings.get(self.heading_cursor).map(String::as_str);
        self.heading_cursor += 1;
        id
    }

    fn web_component_tag(&self, custom: &notist_core::CustomNode) -> Option<&str> {
        self.web_components
            .get(&(custom.module.to_string(), custom.name.to_string()))
            .map(String::as_str)
    }

    fn resolve_path(&mut self, path: &notist_core::ResourcePath) -> Option<String> {
        self.resolved_paths.get(path).cloned()
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn render_html_notc(
    file: &Path,
    config: Option<&Path>,
    out_dir: &Path,
    offline: bool,
    bundle_mode: HtmlBundleMode,
) -> ExitCode {
    let Ok((engine, mut loaded_cfg)) = engine_for_file(file, config, offline) else {
        return ExitCode::FAILURE;
    };
    let compiled = match engine.compile_file(file) {
        Ok(compiled) => compiled,
        Err(err) => {
            emit_compile_error(&err);
            return ExitCode::FAILURE;
        }
    };
    let block = match compiled.eval_entry_doc() {
        Ok(block) => block,
        Err(err) => {
            eprintln!("error evaluating `{}`: {err:?}", file.display());
            return ExitCode::FAILURE;
        }
    };

    let entry_file = compiled.files().first();
    let entry_path = entry_file
        .map(|f| f.path.as_path())
        .unwrap_or(file);
    let entry_source = entry_file
        .map(|f| f.source.as_ref())
        .unwrap_or("");
    let doc_dir = entry_path.parent().unwrap_or(Path::new("."));
    let vroot = compiled.vroot();

    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };
    let out_dir_abs = notist::resources::normalize(&cwd.join(out_dir));
    for ancestor in out_dir_abs.ancestors() {
        if std::fs::symlink_metadata(ancestor)
            .is_ok_and(|meta| meta.file_type().is_symlink())
        {
            eprintln!(
                "refusing to write HTML output through symlink `{}`",
                ancestor.display()
            );
            return ExitCode::FAILURE;
        }
    }
    if let Ok(meta) = std::fs::symlink_metadata(&out_dir_abs)
        && !meta.is_dir()
    {
        eprintln!(
            "HTML output path `{}` must be a directory",
            out_dir_abs.display()
        );
        return ExitCode::FAILURE;
    }

    let mut input_paths: std::collections::BTreeSet<PathBuf> = compiled
        .files()
        .iter()
        .map(|f| canonical_or_norm(&f.path))
        .collect();

    let mut publish_plan = notist::PublishPlan::new();
    let mut planned_bytes: std::collections::BTreeMap<PathBuf, Vec<u8>> =
        std::collections::BTreeMap::new();

    if let Err(err) = publish_plan.claim(
        "index.html",
        notist::PublishOwner::Generated {
            kind: "html-page".into(),
        },
        "generated:index.html",
    ) {
        eprintln!("{err}");
        return ExitCode::FAILURE;
    }
    let manifest_rel = PathBuf::from("_notist/html-manifest.json");
    if let Err(err) = publish_plan.claim(
        &manifest_rel,
        notist::PublishOwner::Generated {
            kind: "html-manifest".into(),
        },
        "generated:_notist/html-manifest.json",
    ) {
        eprintln!("{err}");
        return ExitCode::FAILURE;
    }

    let doc_rooted = match notist::RootedDir::open(doc_dir) {
        Ok(dir) => dir,
        Err(err) => {
            eprintln!("{}: {err}", doc_dir.display());
            return ExitCode::FAILURE;
        }
    };
    let vroot_rooted = match notist::RootedDir::open(vroot) {
        Ok(dir) => dir,
        Err(err) => {
            eprintln!("{}: {err}", vroot.display());
            return ExitCode::FAILURE;
        }
    };

    let mut had_source_errors = false;

    // 1. Local string images (`![alt](img.png)`) — rooted no-follow read + fail on missing.
    let mut images = Vec::new();
    collect_local_images_with_spans(&block, &mut images);
    for (target, span) in images {
        let bare = target.split(['?', '#']).next().unwrap_or(&target);
        if bare.is_empty()
            || bare.starts_with('/')
            || bare.starts_with("//")
            || bare.split('/').next().unwrap_or("").contains(':')
        {
            continue;
        }
        let decoded = match notist::percent_decode_path(bare) {
            Ok(d) => d,
            Err(_) => {
                emit_html_source_error(
                    entry_path,
                    entry_source,
                    span,
                    &format!("invalid percent-encoded image path `{target}`"),
                );
                had_source_errors = true;
                continue;
            }
        };
        let rel = notist::resources::normalize(Path::new(&decoded));
        if rel.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        }) {
            emit_html_source_error(
                entry_path,
                entry_source,
                span,
                &format!("image path `{target}` escapes the document directory"),
            );
            had_source_errors = true;
            continue;
        }
        if rel.starts_with("_notist") {
            emit_html_source_error(
                entry_path,
                entry_source,
                span,
                "_notist is reserved for generated resources",
            );
            had_source_errors = true;
            continue;
        }
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        match doc_rooted.read_bounded(&rel_str, notist::MAX_READ_BYTES) {
            Ok(bytes) => {
                let src = doc_dir.join(&rel);
                match publish_plan.claim(
                    &rel,
                    notist::PublishOwner::WorkspaceAsset {
                        source: src.display().to_string(),
                    },
                    format!("ws:{}", canonical_or_norm(&src).display()),
                ) {
                    Ok(true) => {
                        planned_bytes.insert(rel, bytes);
                    }
                    Ok(false) => {}
                    Err(err) => {
                        emit_html_source_error(entry_path, entry_source, span, &err);
                        had_source_errors = true;
                    }
                }
                input_paths.insert(canonical_or_norm(&src));
            }
            Err(err) => {
                emit_html_source_error(
                    entry_path,
                    entry_source,
                    span,
                    &format!("missing or unreadable image `{target}`: {err}"),
                );
                had_source_errors = true;
            }
        }
    }

    // 2. Discover Web Component JS modules (packages + local conventions) via PublishPlan.
    let custom_nodes = notist_html::collect_custom_nodes(&block);
    if let Some(pkg_env) = &mut loaded_cfg.packages {
        pkg_env.bind_vroot(vroot);
    }
    let mut web_components = std::collections::BTreeMap::new();
    let mut js_bundler = if bundle_mode == HtmlBundleMode::Esm && !custom_nodes.is_empty() {
        match bundler::ModuleBundler::new() {
            Ok(b) => Some(b),
            Err(err) => {
                eprintln!("{err:#}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        None
    };
    let mut iife_entries: Vec<components::BundleEntry> = Vec::new();
    for (module_rel, name) in &custom_nodes {
        match bundle_mode {
            HtmlBundleMode::Esm => {
                let component = match components::build_with(
                    js_bundler.as_mut().expect("bundler initialized"),
                    &compiled,
                    loaded_cfg.packages.as_ref(),
                    module_rel,
                    name,
                ) {
                    Ok(Some(component)) => component,
                    Ok(None) => continue,
                    Err(err) => {
                        eprintln!("{err:#}");
                        return ExitCode::FAILURE;
                    }
                };
                let components::Component {
                    tag,
                    entry,
                    output: entry_out,
                    hash: _,
                    inputs,
                    code,
                } = component;
                input_paths.extend(inputs);
                match publish_plan.claim(
                    &entry_out,
                    notist::PublishOwner::ComponentAsset {
                        component: name.clone(),
                        source: entry.display().to_string(),
                    },
                    format!("component:{}", entry.display()),
                ) {
                    Ok(true) => {
                        planned_bytes.insert(entry_out.clone(), code.into_bytes());
                    }
                    Ok(false) => {}
                    Err(err) => {
                        eprintln!("{err}");
                        return ExitCode::FAILURE;
                    }
                }
                if let Err(err) = publish_plan.register_component(
                    module_rel.clone(),
                    name.clone(),
                    tag.clone(),
                    entry_out,
                ) {
                    eprintln!("{err}");
                    return ExitCode::FAILURE;
                }
                web_components.insert((module_rel.clone(), name.clone()), tag);
            }
            HtmlBundleMode::Iife => {
                let (entry, entry_out) = match components::resolve_entry(
                    &compiled,
                    loaded_cfg.packages.as_ref(),
                    module_rel,
                    name,
                ) {
                    Ok(Some(found)) => found,
                    Ok(None) => continue,
                    Err(err) => {
                        eprintln!("{err:#}");
                        return ExitCode::FAILURE;
                    }
                };
                let tag = entry.tag.clone();
                if let Err(err) = publish_plan.register_component(
                    module_rel.clone(),
                    name.clone(),
                    tag.clone(),
                    entry_out,
                ) {
                    eprintln!("{err}");
                    return ExitCode::FAILURE;
                }
                iife_entries.push(entry);
                web_components.insert((module_rel.clone(), name.clone()), tag);
            }
        }
    }

    // 3. Typed `ResourcePath` assets (`p"..."`) — fail with source-located error when missing/invalid!
    let mut resolved_paths: std::collections::BTreeMap<notist_core::ResourcePath, String> =
        std::collections::BTreeMap::new();
    for (res_path, span) in notist_html::collect_resource_paths_with_spans(&block) {
        if resolved_paths.contains_key(&res_path) {
            continue;
        }
        if res_path.is_root() {
            emit_html_source_error(
                entry_path,
                entry_source,
                span,
                &format!("cannot publish root directory `{res_path}` as a public URL"),
            );
            had_source_errors = true;
            continue;
        }
        match res_path.root() {
            notist_core::ResourceRoot::Package(pkg_id) => {
                if let Some(pkg_env) = loaded_cfg.packages.as_ref()
                    && let Some(mount_rel) = pkg_env.package_mount_path(pkg_id, res_path.rel())
                    && let Some(bytes) = pkg_env.read_package_resource(pkg_id, res_path.rel())
                {
                    let out_path = PathBuf::from(&mount_rel);
                    match publish_plan.claim(
                        &out_path,
                        notist::PublishOwner::PackageAsset {
                            package_id: pkg_id.as_str().to_owned(),
                            rel: res_path.rel().to_owned(),
                        },
                        format!("pkg:{}/{}", pkg_id.as_str(), res_path.rel()),
                    ) {
                        Ok(true) => {
                            planned_bytes.insert(out_path, bytes.to_vec());
                        }
                        Ok(false) => {}
                        Err(err) => {
                            emit_html_source_error(entry_path, entry_source, span, &err);
                            had_source_errors = true;
                            continue;
                        }
                    }
                    resolved_paths.insert(res_path, notist::encode_url_path(&mount_rel));
                } else {
                    emit_html_source_error(
                        entry_path,
                        entry_source,
                        span,
                        &format!(
                            "missing or unreadable package resource `{res_path}` in package `{pkg_id}`"
                        ),
                    );
                    had_source_errors = true;
                }
            }
            notist_core::ResourceRoot::Workspace => {
                let rel = res_path.rel();
                if rel.starts_with("_notist/") || rel == "_notist" {
                    emit_html_source_error(
                        entry_path,
                        entry_source,
                        span,
                        "_notist is reserved for generated resources",
                    );
                    had_source_errors = true;
                    continue;
                }
                let rel_path = PathBuf::from(rel);
                match vroot_rooted.read_bounded(rel, notist::MAX_READ_BYTES) {
                    Ok(bytes) => {
                        let src = vroot.join(&rel_path);
                        match publish_plan.claim(
                            &rel_path,
                            notist::PublishOwner::WorkspaceAsset {
                                source: src.display().to_string(),
                            },
                            format!("ws:{}", canonical_or_norm(&src).display()),
                        ) {
                            Ok(true) => {
                                planned_bytes.insert(rel_path, bytes);
                            }
                            Ok(false) => {}
                            Err(err) => {
                                emit_html_source_error(entry_path, entry_source, span, &err);
                                had_source_errors = true;
                                continue;
                            }
                        }
                        input_paths.insert(canonical_or_norm(&src));
                        let url = notist::encode_url_path(rel);
                        resolved_paths.insert(res_path, url);
                    }
                    Err(err) => {
                        emit_html_source_error(
                            entry_path,
                            entry_source,
                            span,
                            &format!("missing or unreadable resource `{res_path}`: {err}"),
                        );
                        had_source_errors = true;
                    }
                }
            }
        }
    }

    if had_source_errors {
        return ExitCode::FAILURE;
    }

    // 4. Generate & verify component registration script via PublishPlan.
    let page_script_path = PathBuf::from("_notist/page.js");
    let has_components = !publish_plan.is_components_empty();
    if has_components {
        let page_registrations = match bundle_mode {
            HtmlBundleMode::Esm => match publish_plan.generate_component_script(&page_script_path) {
                Ok(js) => js,
                Err(err) => {
                    eprintln!("{err}");
                    return ExitCode::FAILURE;
                }
            },
            HtmlBundleMode::Iife => {
                match components::bundle_components(components::BundleFormat::Iife, &iife_entries) {
                    Ok(bundled) => {
                        for warning in &bundled.warnings {
                            eprintln!("warning: {warning}");
                        }
                        input_paths.extend(bundled.inputs);
                        bundled.code
                    }
                    Err(err) => {
                        eprintln!("{err:#}");
                        return ExitCode::FAILURE;
                    }
                }
            }
        };
        if let Err(err) = publish_plan.claim(
            &page_script_path,
            notist::PublishOwner::Generated {
                kind: "component-registrations".into(),
            },
            "generated:_notist/page.js",
        ) {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
        planned_bytes.insert(page_script_path, page_registrations.into_bytes());
    }

    // 5. Render HTML document.
    let sectioned = block.sectionize();
    let headings: Vec<String> = notist_html::collect_document_headings(&sectioned)
        .into_iter()
        .map(|h| h.id)
        .collect();
    let mut hooks = HtmlCliHooks {
        annotations: notist_html::Annotations::layout(
            loaded_cfg
                .packages
                .as_ref()
                .and_then(|e| e.dependency_entry("layout")),
        ),
        headings,
        heading_cursor: 0,
        web_components: &web_components,
        resolved_paths: &resolved_paths,
    };
    let mut body = String::new();
    notist_html::render_block_to(&sectioned, &mut hooks, &mut body);
    let script_tag = if !has_components {
        ""
    } else if bundle_mode == HtmlBundleMode::Iife {
        "\n<script defer src=\"./_notist/page.js\"></script>"
    } else {
        "\n<script type=\"module\" src=\"./_notist/page.js\"></script>"
    };
    let html_doc = format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<style>{}</style>{script_tag}\n</head>\n<body>\n<main>{body}</main>\n</body>\n</html>\n",
        notist_html::highlight::CSS
    );
    planned_bytes.insert(PathBuf::from("index.html"), html_doc.into_bytes());

    // Build tool-owned manifest so subsequent runs prune stale outputs safely
    // without touching unrelated user files in `out_dir`.
    let owned_file_list: Vec<String> = publish_plan
        .claimed_paths()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .collect();
    let manifest_bytes = match serde_json::to_vec_pretty(&HtmlOutputManifest {
        format: "notist-html".into(),
        version: 1,
        files: owned_file_list,
    }) {
        Ok(bytes) => bytes,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };
    planned_bytes.insert(manifest_rel.clone(), manifest_bytes);

    // 6. Detect input/output overlap BEFORE writing a single byte!
    for rel in planned_bytes.keys() {
        let dest_abs = notist::resources::normalize(&out_dir_abs.join(rel));
        let dest_canon = canonical_or_norm(&dest_abs);
        if input_paths.contains(&dest_abs) || input_paths.contains(&dest_canon) {
            eprintln!(
                "HTML output `{}` overlaps input file; refusing to overwrite source",
                dest_abs.display()
            );
            return ExitCode::FAILURE;
        }
    }

    // 7. Read prior manifest (if any) before writing new files.
    let prior_manifest_path = out_dir_abs.join(&manifest_rel);
    let previous_owned: std::collections::BTreeSet<PathBuf> = std::fs::symlink_metadata(&prior_manifest_path)
        .ok()
        .filter(|m| m.is_file() && !m.file_type().is_symlink())
        .and_then(|_| std::fs::read(&prior_manifest_path).ok())
        .and_then(|bytes| serde_json::from_slice::<HtmlOutputManifest>(&bytes).ok())
        .filter(|m| m.format == "notist-html" && m.version == 1)
        .map(|m| {
            m.files
                .into_iter()
                .filter_map(|rel| notist::PublishPlan::normalize_rel(Path::new(&rel)).ok())
                .collect()
        })
        .unwrap_or_default();

    // 8. Safely create output dir, verify no symlinks, and write atomically.
    if let Err(err) = std::fs::create_dir_all(&out_dir_abs) {
        eprintln!("{err}");
        return ExitCode::FAILURE;
    }
    for (rel, bytes) in &planned_bytes {
        if let Err(err) = ensure_no_symlink_in_path(&out_dir_abs, rel) {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
        let dest = out_dir_abs.join(rel);
        if let Err(err) = write_file_atomic(&dest, bytes) {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    }

    // 9. Prune stale tool-owned outputs from the previous run (preserving all unrelated files).
    for old_rel in previous_owned {
        if planned_bytes.contains_key(&old_rel) {
            continue;
        }
        if ensure_no_symlink_in_path(&out_dir_abs, &old_rel).is_err() {
            continue;
        }
        let stale = out_dir_abs.join(&old_rel);
        if let Ok(meta) = std::fs::symlink_metadata(&stale)
            && meta.is_file()
            && !meta.file_type().is_symlink()
        {
            let _ = std::fs::remove_file(&stale);
            // Clean up now-empty parent directories strictly inside `out_dir_abs`.
            let mut parent = stale.parent();
            while let Some(dir) = parent {
                if dir == out_dir_abs || !dir.starts_with(&out_dir_abs) {
                    break;
                }
                if std::fs::remove_dir(dir).is_err() {
                    break;
                }
                parent = dir.parent();
            }
        }
    }

    let out_file = out_dir.join("index.html");
    println!("{}", out_file.display());
    ExitCode::SUCCESS
}

#[cfg(not(target_arch = "wasm32"))]
fn is_module(file: &Path) -> bool {
    file.extension().is_some_and(|ext| ext == "not")
}

#[cfg(not(target_arch = "wasm32"))]
fn stderr_color_choice() -> ColorChoice {
    use std::io::IsTerminal;
    if std::io::stderr().is_terminal() {
        ColorChoice::Auto
    } else {
        ColorChoice::Never
    }
}
