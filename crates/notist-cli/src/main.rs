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

#[derive(Parser)]
#[command(name = "notist", version, about = "the Notist document toolchain", long_about = None)]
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
        #[arg(long)]
        out_dir: Option<PathBuf>,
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
    /// Check a document/directory, or dry-run check the current Notist.toml site
    Check {
        /// File or directory to check (omit to dry-run check the current package/workspace site)
        file: Option<PathBuf>,
        /// Check every workspace package that declares a site
        #[cfg(all(not(target_arch = "wasm32"), feature = "ssg"))]
        #[arg(long, conflicts_with = "file")]
        workspace: bool,
        /// Select workspace packages by name (repeatable)
        #[cfg(all(not(target_arch = "wasm32"), feature = "ssg"))]
        #[arg(short = 'p', long = "package", conflicts_with = "file")]
        packages: Vec<String>,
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
        } => notist_ssg::host::build(
            config,
            out_dir.as_deref(),
            workspace,
            &packages,
            cli.jobs,
            &params,
        ),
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
            };
            notist_ssg::host::serve(
                config,
                package.as_deref(),
                &options,
                &params,
                |verbose, f| progress::observe(verbose, f),
            )
        }
        #[cfg(feature = "ssg")]
        Command::Check {
            file,
            workspace,
            packages,
        } => match file {
            Some(file) => check(&file, config),
            None => notist_ssg::host::check(config, workspace, &packages, cli.jobs, &params),
        },
        #[cfg(not(feature = "ssg"))]
        Command::Check { file } => match file {
            Some(file) => check(&file, config),
            None => {
                eprintln!("site check requires `notist-cli` built with the `ssg` feature");
                ExitCode::FAILURE
            }
        },
        Command::Cst { file } => cmd_cst(&file),
        Command::Core { file } => cmd_core(&file, config, evaluate),
        Command::Json { file } => cmd_json(&file, config, evaluate),
        Command::Query { file, selector } => cmd_query(&file, config, &selector),
        Command::Html { file, out_dir } => render_html_notc(&file, config, &out_dir),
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
fn engine_for_file(file: &Path, config: Option<&Path>) -> Result<notist::Engine, ExitCode> {
    let replacements = config::load_document_replacements(file, config).map_err(|err| {
        eprintln!("{err}");
        ExitCode::FAILURE
    })?;
    Ok(notist::Engine::fs().with_path_replacements(replacements))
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
fn cmd_core(file: &Path, config: Option<&Path>, evaluate: bool) -> ExitCode {
    let Ok(engine) = engine_for_file(file, config) else {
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
fn cmd_json(file: &Path, config: Option<&Path>, evaluate: bool) -> ExitCode {
    let Ok(engine) = engine_for_file(file, config) else {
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
fn cmd_query(file: &Path, config: Option<&Path>, selector: &str) -> ExitCode {
    let Ok(engine) = engine_for_file(file, config) else {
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
fn check(file: &Path, config: Option<&Path>) -> ExitCode {
    let Ok(engine) = engine_for_file(file, config) else {
        return ExitCode::FAILURE;
    };
    if let Err(err) = engine.compile_file(file) {
        let count = emit_compile_error(&err);
        eprintln!(
            "check: {count} issue{} in {}",
            if count == 1 { "" } else { "s" },
            file.display()
        );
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
            | notist_core::InlineKind::Link { label: inner, .. } => walk_inline(inner, out),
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
        notist_core::BlockKind::Callout { body, .. }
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
fn sanitize_tag_part(raw: &str) -> String {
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
fn render_html_notc(file: &Path, config: Option<&Path>, out_dir: &Path) -> ExitCode {
    let Ok(engine) = engine_for_file(file, config) else {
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
    let mut web_components = std::collections::BTreeMap::new();
    let mut component_files_to_copy: Vec<(PathBuf, PathBuf, bool)> = Vec::new();
    let mut page_registrations = String::new();
    let page_script_path = PathBuf::from("_notist/page.js");
    for (module_rel, name) in &custom_nodes {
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
        let mod_rel_dir = Path::new(module_rel).parent().unwrap_or(Path::new(""));
        let tag = format!(
            "notist-{}-{}",
            sanitize_tag_part(&mod_rel_dir.to_string_lossy()),
            sanitize_tag_part(name)
        );
        let import_rel = notist::engine::to_virtual_path(Path::new("_notist"), &entry_out);
        let _ = std::fmt::Write::write_fmt(
            &mut page_registrations,
            format_args!(
                "import * as _c_{idx} from \"./{import_rel}\";\nif (!customElements.get(\"{tag}\")) {{ const C = _c_{idx}.default ?? Object.values(_c_{idx}).find(v => typeof v === 'function'); if (C) customElements.define(\"{tag}\", C); }}\n",
                idx = web_components.len(),
            ),
        );
        let dst_rel = if is_dir {
            entry_out.parent().unwrap_or(Path::new("")).to_path_buf()
        } else {
            entry_out
        };
        component_files_to_copy.push((src_path, dst_rel, is_dir));
        web_components.insert((module_rel.clone(), name.clone()), tag);
    }

    let body = notist_html::render_document_with_components(&block, &web_components);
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
