#[cfg(not(target_arch = "wasm32"))]
mod config;
#[cfg(all(not(target_arch = "wasm32"), feature = "lsp"))]
mod lsp;
#[cfg(not(target_arch = "wasm32"))]
mod progress;
mod query;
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
    /// Maximum build workers shared by all stages (default: available CPUs)
    #[cfg(all(not(target_arch = "wasm32"), feature = "ssg"))]
    #[arg(short = 'j', long, global = true, value_name = "N")]
    jobs: Option<std::num::NonZeroUsize>,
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
    /// Define a site template parameter, exposed as site.params.KEY
    #[cfg(all(not(target_arch = "wasm32"), feature = "ssg"))]
    #[arg(short = 'D', long = "define", global = true, value_name = "KEY=VALUE")]
    defines: Vec<String>,
}

#[derive(Subcommand)]
enum Command {
    /// Build the current package's site
    #[cfg(all(not(target_arch = "wasm32"), feature = "ssg"))]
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
    },
    /// Preview the current package's site
    #[cfg(all(not(target_arch = "wasm32"), feature = "ssg"))]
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
    },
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
    Json { file: PathBuf },
    /// Select elements by id, tag, ctor, function or level, JSON out
    Query { file: PathBuf, selector: String },
    /// Build HTML and the used component resources
    Html {
        file: PathBuf,
        #[arg(long, default_value = "target/notist-html")]
        out_dir: PathBuf,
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

    #[test]
    fn jobs_is_global_and_uses_one_positive_value() {
        for args in [
            vec!["notist", "-j", "3", "build"],
            vec!["notist", "build", "--jobs", "3"],
            vec!["notist", "serve", "-j3"],
            vec!["notist", "-j3", "build", "--workspace"],
        ] {
            assert_eq!(Cli::try_parse_from(args).unwrap().jobs.unwrap().get(), 3);
        }
        assert!(
            Cli::try_parse_from(["notist", "build"])
                .unwrap()
                .jobs
                .is_none()
        );
        for value in ["0", "-1", "invalid"] {
            assert!(Cli::try_parse_from(["notist", "build", "--jobs", value]).is_err());
        }
    }

    #[test]
    fn format_version_includes_optional_build_sha() {
        assert_eq!(format_version("0.1.0", None), "0.1.0");
        assert_eq!(format_version("0.1.0", Some("")), "0.1.0");
        assert_eq!(format_version("0.1.0", Some("   ")), "0.1.0");
        assert_eq!(format_version("0.1.0", Some("02bcb89")), "0.1.0 (02bcb89)");
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> ExitCode {
    let cli = Cli::parse();
    progress::observe(cli.verbose, || {
        #[cfg(feature = "ssg")]
        let is_serve = matches!(&cli.command, Command::Serve { .. });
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
    #[cfg(feature = "ssg")]
    let params = match definitions(&cli.defines) {
        Ok(params) => params,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    match cli.command {
        #[cfg(feature = "ssg")]
        Command::Build {
            out_dir,
            workspace,
            packages,
            dry_run,
        } => {
            if dry_run {
                notist_ssg::host::check_with_options(
                    config,
                    workspace,
                    &packages,
                    cli.jobs,
                    &params,
                    cli.offline,
                )
            } else {
                notist_ssg::host::build_with_options(
                    config,
                    out_dir.as_deref(),
                    workspace,
                    &packages,
                    cli.jobs,
                    &params,
                    cli.offline,
                )
            }
        }
        #[cfg(feature = "ssg")]
        Command::Serve {
            package,
            listen,
            mounts,
            no_clear_screen,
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
                jobs: cli.jobs,
                timings: !cli.timings.is_empty(),
                offline: cli.offline,
            };
            notist_ssg::host::serve(
                config,
                package.as_deref(),
                &options,
                &params,
                |verbose, f| progress::observe(verbose, f),
            )
        }
        Command::Check { file } => {
            let target = file.as_deref().unwrap_or_else(|| Path::new("."));
            check(target, config, cli.offline)
        }
        Command::Cst { file } => cmd_cst(&file),
        Command::Core { file } => cmd_core(&file, config, evaluate, cli.offline),
        Command::Json { file } => cmd_json(&file, config, evaluate, cli.offline),
        Command::Query { file, selector } => cmd_query(&file, config, &selector, cli.offline),
        Command::Html { file, out_dir } => render_html_notc(&file, config, &out_dir, cli.offline),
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
    let loaded = config::load_config_for(file, config, resolve_mode(offline), None).map_err(|err| {
        eprintln!("{err}");
        ExitCode::FAILURE
    })?;
    let mut engine = notist::Engine::fs()
        .with_path_replacements(loaded.rules.clone())
        .with_replacements(loaded.specs.clone());
    #[cfg(feature = "ssg")]
    {
        engine = engine.with_notist_modules(notist_ssg::virtual_modules());
    }
    if let Some(env) = &loaded.packages {
        engine = engine.with_resolved_packages(env);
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
fn cmd_json(file: &Path, config: Option<&Path>, evaluate: bool, offline: bool) -> ExitCode {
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
                Ok(block) => {
                    data["core"] = query::serialize_block(&block, entry_src);
                }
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
    match query::select_json(&block, selector, entry_src) {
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
fn is_safe_rel_path(rel: &str) -> bool {
    let path = Path::new(rel);
    !rel.is_empty()
        && !path.is_absolute()
        && !path.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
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
fn check(file: &Path, config: Option<&Path>, offline: bool) -> ExitCode {
    use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
    use std::sync::Arc;

    let abs = canonical_or_norm(file);
    if !abs.exists() {
        eprintln!("{}: No such file or directory", file.display());
        return ExitCode::FAILURE;
    }

    let mut loaded_cfg = match config::load_config_for(&abs, config, resolve_mode(offline), None) {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };
    let manifest_path = loaded_cfg.manifest_path.take();
    let rules = std::mem::take(&mut loaded_cfg.rules);
    let strict_packages = loaded_cfg
        .packages
        .as_ref()
        .is_some_and(|env| env.import_context.strict_packages);

    let mut loaded: BTreeMap<PathBuf, Arc<str>> = BTreeMap::new();
    let mut check_fs_paths: BTreeSet<PathBuf> = BTreeSet::new();
    let mut queue: VecDeque<(PathBuf, bool)> = VecDeque::new();
    let mut extra_root_paths: Vec<PathBuf> = Vec::new();

    if let Some(mp) = &manifest_path
        && let Some(parent) = mp.parent()
    {
        extra_root_paths.push(canonical_or_norm(parent));
    }

    if abs.is_dir() {
        extra_root_paths.push(abs.clone());
        let discovered =
            notist::discover_workspace_sources(&abs, &notist::DiscoverOptions::default());
        for fs_path in discovered {
            let norm = canonical_or_norm(&fs_path);
            if let Ok(src) = std::fs::read_to_string(&norm) {
                loaded.insert(norm.clone(), Arc::from(src));
                check_fs_paths.insert(norm.clone());
                queue.push_back((norm, true));
            }
        }
    } else {
        let Ok(src) = read(&abs) else {
            return ExitCode::FAILURE;
        };
        loaded.insert(abs.clone(), Arc::from(src));
        check_fs_paths.insert(abs.clone());
        queue.push_back((abs.clone(), true));
    }

    for rule in &rules {
        for mod_path in [&rule.from_module, &rule.to_module].into_iter().flatten() {
            let norm = canonical_or_norm(mod_path);
            if let Some(parent) = norm.parent() {
                extra_root_paths.push(parent.to_path_buf());
            }
            if !loaded.contains_key(&norm)
                && norm.is_file()
                && let Ok(src) = std::fs::read_to_string(&norm)
            {
                loaded.insert(norm.clone(), Arc::from(src));
                check_fs_paths.insert(norm.clone());
                queue.push_back((norm, true));
            }
        }
    }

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
                if !loaded.contains_key(&target_fs)
                    && target_fs.is_file()
                    && let Ok(target_src) = std::fs::read_to_string(&target_fs)
                {
                    loaded.insert(target_fs.clone(), Arc::from(target_src));
                    check_fs_paths.insert(target_fs.clone());
                    queue.push_back((target_fs, true));
                }
            }
        }

        if is_code_dep && !cur.extension().is_some_and(|e| e == "not") {
            let summary = notist::extract_document_summary(&hint, &parsed.program.root);
            for link in &summary.links {
                let Some(rel_part) = local_relative_ref_path(&link.target) else {
                    continue;
                };
                let target_fs = canonical_or_norm(&parent.join(rel_part));
                if target_fs.exists() {
                    extra_root_paths.push(target_fs.clone());
                    if target_fs.is_file()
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
            for image in &summary.images {
                let Some(rel_part) = local_relative_ref_path(&image.target) else {
                    continue;
                };
                let target_fs = canonical_or_norm(&parent.join(rel_part));
                if target_fs.exists() {
                    extra_root_paths.push(target_fs);
                }
            }
        }
    }

    let mut root_candidates: Vec<PathBuf> = loaded.keys().cloned().collect();
    root_candidates.extend(extra_root_paths);
    let vroot = notist::engine::common_root_dir(&root_candidates);

    let mut session = notist::WorkspaceSession::new();
    #[cfg(feature = "ssg")]
    session.mount_notist_modules(notist_ssg::virtual_modules());
    let mut rel_to_fs: HashMap<String, PathBuf> = HashMap::with_capacity(loaded.len());
    for (fs_path, src) in &loaded {
        let rel = notist::engine::to_virtual_path(&vroot, fs_path);
        if !rel.is_empty() {
            session.set_file(&rel, Arc::clone(src));
            rel_to_fs.insert(rel, fs_path.clone());
        }
    }
    if let Some(pkg_env) = &mut loaded_cfg.packages {
        pkg_env.bind_vroot(&vroot);
        for dep_mod in &pkg_env.dep_modules {
            session.set_file(&dep_mod.module_key, Arc::clone(&dep_mod.source));
            rel_to_fs.insert(dep_mod.module_key.clone(), dep_mod.fs_path.clone());
        }
        session.set_package_context(pkg_env.import_context.clone());
    }

    let mut specs: Vec<notist::ReplacementSpec> = rules
        .into_iter()
        .map(|rule| notist::ReplacementSpec {
            from_module: match &rule.from_module {
                Some(p) => notist::engine::to_virtual_path(&vroot, &canonical_or_norm(p)),
                None => "notist".into(),
            },
            from_name: rule.from_name,
            to_module: match &rule.to_module {
                Some(p) => notist::engine::to_virtual_path(&vroot, &canonical_or_norm(p)),
                None => "notist".into(),
            },
            to_name: rule.to_name,
        })
        .collect();
    specs.extend(loaded_cfg.specs);
    session.set_replacements(specs);

    let extra_exists =
        |target_rel: &str| is_safe_rel_path(target_rel) && vroot.join(target_rel).exists();

    let mut diagnostics: Vec<notist::WorkspaceDiagnostic> = Vec::new();
    let mut seen: BTreeSet<(
        String,
        u32,
        u32,
        notist::DiagnosticSeverity,
        notist::WorkspaceDiagnosticKind,
        String,
    )> = BTreeSet::new();

    for fs_path in &check_fs_paths {
        let rel = notist::engine::to_virtual_path(&vroot, fs_path);
        if rel.is_empty() {
            continue;
        }
        for d in session.check_file(&rel, &extra_exists) {
            if seen.insert((
                d.module.clone(),
                d.span.start,
                d.span.end,
                d.severity,
                d.kind,
                d.message.clone(),
            )) {
                diagnostics.push(d);
            }
        }
    }
    for d in session.replacement_diagnostics() {
        if seen.insert((
            d.module.clone(),
            d.span.start,
            d.span.end,
            d.severity,
            d.kind,
            d.message.clone(),
        )) {
            diagnostics.push(d);
        }
    }

    if !diagnostics.is_empty() {
        emit_workspace_diagnostics(&diagnostics, &session, &rel_to_fs, manifest_path.as_deref());
    }

    let error_count = diagnostics
        .iter()
        .filter(|d| d.severity == notist::DiagnosticSeverity::Error)
        .count();
    let warning_count = diagnostics.len() - error_count;

    if error_count > 0 {
        if warning_count > 0 {
            eprintln!(
                "check: {error_count} error{}, {warning_count} warning{} in {}",
                if error_count == 1 { "" } else { "s" },
                if warning_count == 1 { "" } else { "s" },
                file.display()
            );
        } else {
            eprintln!(
                "check: {error_count} error{} in {}",
                if error_count == 1 { "" } else { "s" },
                file.display()
            );
        }
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

#[cfg(not(target_arch = "wasm32"))]
fn collect_local_images(block: &notist_core::Block, out: &mut std::collections::BTreeSet<String>) {
    fn walk_inline(inline: &notist_core::Inline, out: &mut std::collections::BTreeSet<String>) {
        match &inline.node().kind {
            notist_core::InlineKind::Image { target, .. } => {
                out.insert(target.to_string());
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
            | notist_core::InlineKind::LinkPath { label: inner, .. } => walk_inline(inner, out),
            notist_core::InlineKind::Custom(custom) => {
                fn walk_cv(
                    v: &notist_core::CustomValue,
                    out: &mut std::collections::BTreeSet<String>,
                ) {
                    match v {
                        notist_core::CustomValue::Inline(inl) => walk_inline(inl, out),
                        notist_core::CustomValue::Block(blk) => collect_local_images(blk, out),
                        notist_core::CustomValue::List(items) => {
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
                collect_local_images(item, out);
            }
        }
        notist_core::BlockKind::Paragraph(inl) | notist_core::BlockKind::Heading { title: inl, .. } => {
            walk_inline(inl, out);
        }
        notist_core::BlockKind::Document(body)
        | notist_core::BlockKind::Callout { body, .. }
        | notist_core::BlockKind::Quote(body)
        | notist_core::BlockKind::Div(body)
        | notist_core::BlockKind::SectionBox(body) => collect_local_images(body, out),
        notist_core::BlockKind::Section { heading, body } => {
            collect_local_images(heading, out);
            collect_local_images(body, out);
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
                out: &mut std::collections::BTreeSet<String>,
            ) {
                match v {
                    notist_core::CustomValue::Inline(inl) => walk_inline(inl, out),
                    notist_core::CustomValue::Block(blk) => collect_local_images(blk, out),
                    notist_core::CustomValue::List(items) => {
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
fn copy_dir_recursive(src_dir: &Path, dst_dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst_dir)?;
    for entry in std::fs::read_dir(src_dir)? {
        let entry = entry?;
        let src_path = entry.path();
        let meta = std::fs::symlink_metadata(&src_path)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let dst_path = dst_dir.join(entry.file_name());
        if meta.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if meta.is_file() {
            std::fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn encode_html_url_path(rel_path: &str) -> String {
    let mut out = String::with_capacity(rel_path.len());
    for (idx, seg) in rel_path.split('/').enumerate() {
        if idx > 0 {
            out.push('/');
        }
        for b in seg.as_bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                out.push(*b as char);
            } else {
                use std::fmt::Write as _;
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

#[cfg(not(target_arch = "wasm32"))]
struct HtmlCliHooks<'a> {
    headings: Vec<String>,
    heading_cursor: usize,
    web_components: &'a std::collections::BTreeMap<(String, String), String>,
    resolved_paths: &'a std::collections::BTreeMap<notist_core::ResourcePath, String>,
}

#[cfg(not(target_arch = "wasm32"))]
impl notist_html::RenderHooks for HtmlCliHooks<'_> {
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
fn render_html_notc(file: &Path, config: Option<&Path>, out_dir: &Path, offline: bool) -> ExitCode {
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

    let doc_dir = compiled
        .files()
        .first()
        .and_then(|f| f.path.parent())
        .unwrap_or(Path::new("."));
    let vroot = compiled.vroot();
    let mut images = std::collections::BTreeSet::new();
    collect_local_images(&block, &mut images);

    let mut assets_to_copy: Vec<(PathBuf, PathBuf)> = Vec::new();
    for target in images {
        let bare = target.split(['?', '#']).next().unwrap_or(&target);
        if bare.is_empty()
            || bare.starts_with('/')
            || bare.contains("://")
            || bare.starts_with("data:")
            || bare.starts_with("mailto:")
        {
            continue;
        }
        let rel = notist::resources::normalize(Path::new(bare));
        if rel
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::RootDir))
        {
            continue;
        }
        let src = doc_dir.join(&rel);
        let Ok(meta) = std::fs::symlink_metadata(&src) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        assets_to_copy.push((src, rel));
    }

    // Discover Web Component JS modules by convention (`<dir>/<name>.js` or `<dir>/<name>/index.js`).
    let custom_nodes = notist_html::collect_custom_nodes(&block);
    if let Some(pkg_env) = &mut loaded_cfg.packages {
        pkg_env.bind_vroot(vroot);
    }
    let mut web_components = std::collections::BTreeMap::new();
    let mut component_files_to_copy: Vec<(PathBuf, PathBuf, bool)> = Vec::new();
    let mut pkg_component_bytes: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    let mut published_pkg_mounts: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    let mut page_registrations = String::new();
    let page_script_path = PathBuf::from("_notist/page.js");
    for (module_rel, name) in &custom_nodes {
        let (tag, entry_out) = if let Some((comps, comp)) = loaded_cfg
            .packages
            .as_ref()
            .and_then(|env| env.resolve_component(module_rel, name))
        {
            match comps.collect_assets_for(&[comp.name.as_str()]) {
                Ok(pkg_assets) => {
                    if let Some(files) = &comps.files {
                        for (pkg_rel, mount_rel) in pkg_assets {
                            if published_pkg_mounts.insert(mount_rel.clone()) {
                                match files.read(&pkg_rel) {
                                    Ok(bytes) => pkg_component_bytes
                                        .push((PathBuf::from(mount_rel), bytes.to_vec())),
                                    Err(err) => {
                                        eprintln!("{err}");
                                        return ExitCode::FAILURE;
                                    }
                                }
                            }
                        }
                    }
                }
                Err(err) => {
                    eprintln!("{err}");
                    return ExitCode::FAILURE;
                }
            }
            (comp.tag.clone(), PathBuf::from(&comp.mount_entry_rel))
        } else {
            let module_fs = vroot.join(module_rel);
            let Some(module_dir) = module_fs.parent() else {
                continue;
            };
            let single_file = module_dir.join(format!("{name}.js"));
            let dir_entry = module_dir.join(name).join("index.js");
            let (entry_out, src_path, is_dir) = if single_file.is_file() {
                let mod_rel_dir = Path::new(module_rel).parent().unwrap_or(Path::new(""));
                let out_rel = PathBuf::from("_notist/components")
                    .join(mod_rel_dir)
                    .join(format!("{name}.js"));
                (out_rel, single_file, false)
            } else if dir_entry.is_file() {
                let mod_rel_dir = Path::new(module_rel).parent().unwrap_or(Path::new(""));
                let dir_out = PathBuf::from("_notist/components")
                    .join(mod_rel_dir)
                    .join(name);
                (dir_out.join("index.js"), module_dir.join(name), true)
            } else {
                continue;
            };
            let dst_rel = if is_dir {
                entry_out.parent().unwrap_or(Path::new("")).to_path_buf()
            } else {
                entry_out.clone()
            };
            component_files_to_copy.push((src_path, dst_rel, is_dir));
            (notist_html::web_component_tag(module_rel, name), entry_out)
        };
        let import_rel = notist::engine::to_virtual_path(Path::new("_notist"), &entry_out);
        let _ = std::fmt::Write::write_fmt(
            &mut page_registrations,
            format_args!(
                "import * as _c_{idx} from \"./{import_rel}\";\nif (!customElements.get(\"{tag}\")) {{ const C = _c_{idx}.default ?? Object.values(_c_{idx}).find(v => typeof v === 'function'); if (C) customElements.define(\"{tag}\", C); }}\n",
                idx = web_components.len(),
            ),
        );
        web_components.insert((module_rel.clone(), name.clone()), tag);
    }

    let mut resolved_paths: std::collections::BTreeMap<notist_core::ResourcePath, String> =
        std::collections::BTreeMap::new();
    for res_path in notist_html::collect_resource_paths(&block) {
        if res_path.is_root() {
            continue;
        }
        match res_path.root() {
            notist_core::ResourceRoot::Package(pkg_id) => {
                if let Some(pkg_env) = loaded_cfg.packages.as_ref()
                    && let Some(mount_rel) = pkg_env.package_mount_path(pkg_id, res_path.rel())
                    && let Some(bytes) = pkg_env.read_package_resource(pkg_id, res_path.rel())
                {
                    if published_pkg_mounts.insert(mount_rel.clone()) {
                        pkg_component_bytes.push((PathBuf::from(&mount_rel), bytes.to_vec()));
                    }
                    resolved_paths.insert(res_path, encode_html_url_path(&mount_rel));
                }
            }
            notist_core::ResourceRoot::Workspace => {
                let rel = res_path.rel();
                if rel.starts_with("_notist/") || rel == "_notist" {
                    continue;
                }
                let src = vroot.join(rel);
                let Ok(meta) = std::fs::symlink_metadata(&src) else {
                    continue;
                };
                if meta.file_type().is_symlink() || !meta.is_file() {
                    continue;
                }
                let url = encode_html_url_path(rel);
                assets_to_copy.push((src, PathBuf::from(rel)));
                resolved_paths.insert(res_path, url);
            }
        }
    }

    let sectioned = block.sectionize();
    let headings: Vec<String> = notist_html::collect_document_headings(&sectioned)
        .into_iter()
        .map(|h| h.id)
        .collect();
    let mut hooks = HtmlCliHooks {
        headings,
        heading_cursor: 0,
        web_components: &web_components,
        resolved_paths: &resolved_paths,
    };
    let mut body = String::new();
    notist_html::render_block_to(&sectioned, &mut hooks, &mut body);
    let script_tag = if page_registrations.is_empty() {
        ""
    } else {
        "\n<script type=\"module\" src=\"./_notist/page.js\"></script>"
    };
    let html_doc = format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<style>{}</style>{script_tag}\n</head>\n<body>\n<main>{body}</main>\n</body>\n</html>\n",
        notist_html::highlight::CSS
    );
    if let Err(err) = std::fs::create_dir_all(out_dir) {
        eprintln!("{err}");
        return ExitCode::FAILURE;
    }
    for (src, rel) in assets_to_copy {
        let dest = out_dir.join(&rel);
        if let Some(parent) = dest.parent()
            && let Err(err) = std::fs::create_dir_all(parent)
        {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
        if let Err(err) = std::fs::copy(&src, &dest) {
            eprintln!("{}: {err}", src.display());
            return ExitCode::FAILURE;
        }
    }
    for (src, rel, is_dir) in component_files_to_copy {
        let dest = out_dir.join(&rel);
        if is_dir {
            if let Err(err) = copy_dir_recursive(&src, &dest) {
                eprintln!("{}: {err}", src.display());
                return ExitCode::FAILURE;
            }
        } else {
            if let Some(parent) = dest.parent()
                && let Err(err) = std::fs::create_dir_all(parent)
            {
                eprintln!("{err}");
                return ExitCode::FAILURE;
            }
            if let Err(err) = std::fs::copy(&src, &dest) {
                eprintln!("{}: {err}", src.display());
                return ExitCode::FAILURE;
            }
        }
    }
    for (rel, bytes) in pkg_component_bytes {
        let dest = out_dir.join(&rel);
        if let Some(parent) = dest.parent()
            && let Err(err) = std::fs::create_dir_all(parent)
        {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
        if let Err(err) = std::fs::write(&dest, bytes) {
            eprintln!("{}: {err}", dest.display());
            return ExitCode::FAILURE;
        }
    }
    if !page_registrations.is_empty() {
        let script_out = out_dir.join(&page_script_path);
        if let Some(parent) = script_out.parent()
            && let Err(err) = std::fs::create_dir_all(parent)
        {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
        if let Err(err) = std::fs::write(&script_out, page_registrations) {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    }
    let out_file = out_dir.join("index.html");
    if let Err(err) = std::fs::write(&out_file, html_doc) {
        eprintln!("{err}");
        return ExitCode::FAILURE;
    }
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
