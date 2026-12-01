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
    /// Show detailed, tree-shaped progress on stderr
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
}

#[derive(Subcommand)]
enum Command {
    /// Statically check a document, module, or directory
    Check {
        /// File or directory to check
        file: PathBuf,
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

#[cfg(not(target_arch = "wasm32"))]
fn main() -> ExitCode {
    let cli = Cli::parse();
    progress::observe(cli.verbose, || {
        if cli.timings.is_empty() {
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

#[cfg(not(target_arch = "wasm32"))]
fn run(cli: Cli) -> ExitCode {
    let config = cli.config.as_deref();
    let evaluate = cli.eval;
    match cli.command {
        Command::Check { file } => check(&file, config),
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
fn canonical_or_norm(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| notist::resources::normalize(path))
}

#[cfg(not(target_arch = "wasm32"))]
fn load_replacements_for_file(
    file: &Path,
    config: Option<&Path>,
) -> Result<Vec<config::ReplacementRule>, ExitCode> {
    config::load_document_replacements(file, config).map_err(|err| {
        eprintln!("{err}");
        ExitCode::FAILURE
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn load_source_graph(
    entry: &Path,
    replacements: &[config::ReplacementRule],
) -> Result<notist::SourceGraph, ExitCode> {
    let extra_seeds: Vec<PathBuf> = replacements
        .iter()
        .flat_map(|rule| [&rule.from_module, &rule.to_module].into_iter().flatten())
        .cloned()
        .collect();
    notist::SourceGraph::load_from_path(entry, &extra_seeds).map_err(|err| {
        eprintln!("{err}");
        ExitCode::FAILURE
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn apply_notc_replacements(
    project: notist_core::CheckedProject,
    vroot: &Path,
    replacements: &[config::ReplacementRule],
) -> Result<notist_core::CheckedProject, ExitCode> {
    if replacements.is_empty() {
        return Ok(project);
    }
    let specs: Vec<notist_core::ReplacementSpec> = replacements
        .iter()
        .map(|rule| notist_core::ReplacementSpec {
            from_module: match &rule.from_module {
                Some(path) => notist::compiler::to_virtual_path(vroot, &canonical_or_norm(path)),
                None => "notist".to_owned(),
            },
            from_name: rule.from_name.clone(),
            to_module: match &rule.to_module {
                Some(path) => notist::compiler::to_virtual_path(vroot, &canonical_or_norm(path)),
                None => "notist".to_owned(),
            },
            to_name: rule.to_name.clone(),
        })
        .collect();
    project.with_replacements(&specs).map_err(|errs| {
        for err in &errs {
            eprintln!("{}", notist_core::format_replacement_error(err));
        }
        ExitCode::FAILURE
    })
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
    let Ok(replacements) = load_replacements_for_file(file, config) else {
        return ExitCode::FAILURE;
    };
    let Ok(graph) = load_source_graph(file, &replacements) else {
        return ExitCode::FAILURE;
    };
    let entry_rel = graph.entry().unwrap_or("");
    let analysis = graph.analyze_ide();
    let mut out = String::new();
    for d in analysis.diagnostics() {
        let phase = match d.phase {
            notist_core::ide::DiagnosticPhase::Parse => "syntax",
            notist_core::ide::DiagnosticPhase::Type => "type",
        };
        out.push_str(&format!(
            "error[{phase}] {}@{}..{}: {}\n",
            d.module, d.span.start, d.span.end, d.message
        ));
    }

    if is_module(file) {
        for sym in analysis.document_symbols(entry_rel) {
            out.push_str(&format!(
                "{:?} {} : {} ({}..{})\n",
                sym.kind,
                sym.name,
                sym.detail.as_deref().unwrap_or(""),
                sym.span.start,
                sym.span.end
            ));
        }
        if evaluate
            && analysis.diagnostics().is_empty()
            && let Ok(project) = graph.check()
        {
            let Ok(project) = apply_notc_replacements(project, graph.vroot(), &replacements) else {
                return ExitCode::FAILURE;
            };
            let host = graph.data_host();
            match project.run_with_host(entry_rel, "main", &host) {
                Ok(value) => out.push_str(&format!("main => {value:#?}\n")),
                Err(notist_core::ExecutionError::UnknownEntry(_)) => {}
                Err(err) => out.push_str(&format!("error[eval]: {err:?}\n")),
            }
        }
        print!("{out}");
        return ExitCode::SUCCESS;
    }

    if evaluate {
        match graph.check() {
            Ok(project) => {
                let Ok(project) = apply_notc_replacements(project, graph.vroot(), &replacements)
                else {
                    return ExitCode::FAILURE;
                };
                let host = graph.data_host();
                match project.eval_document_with_host(entry_rel, &host) {
                    Ok(block) => out.push_str(&format!("{block}\n")),
                    Err(err) => out.push_str(&format!("error[eval]: {err:?}\n")),
                }
            }
            Err(_) => {
                // Static diagnostics were already printed above.
            }
        }
    } else if let Some(entry_file) = graph.files().first() {
        let parsed = notist_core::parse_file(entry_rel, &entry_file.source);
        out.push_str(&format!("{:#?}\n", parsed.program.root));
    }
    print!("{out}");
    ExitCode::SUCCESS
}

#[cfg(not(target_arch = "wasm32"))]
fn cmd_json(file: &Path, config: Option<&Path>, evaluate: bool) -> ExitCode {
    let Ok(replacements) = load_replacements_for_file(file, config) else {
        return ExitCode::FAILURE;
    };
    let Ok(graph) = load_source_graph(file, &replacements) else {
        return ExitCode::FAILURE;
    };
    let entry_rel = graph.entry().unwrap_or("");
    let analysis = graph.analyze_ide();
    let diagnostics: Vec<serde_json::Value> = analysis
        .diagnostics()
        .iter()
        .map(|d| {
            serde_json::json!({
                "module": d.module,
                "phase": match d.phase {
                    notist_core::ide::DiagnosticPhase::Parse => "syntax",
                    notist_core::ide::DiagnosticPhase::Type => "type",
                },
                "start": d.span.start,
                "end": d.span.end,
                "message": d.message,
            })
        })
        .collect();
    let symbols: Vec<serde_json::Value> = analysis
        .document_symbols(entry_rel)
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

    let entry_src = graph
        .files()
        .first()
        .map(|f| f.source.as_ref())
        .unwrap_or("");
    if !is_module(file) && analysis.diagnostics().is_empty() {
        if let Ok(project) = graph.check() {
            let Ok(project) = apply_notc_replacements(project, graph.vroot(), &replacements) else {
                return ExitCode::FAILURE;
            };
            let host = graph.data_host();
            match project.eval_document_with_host(entry_rel, &host) {
                Ok(block) => {
                    data["core"] = query::serialize_block(&block, entry_src);
                }
                Err(err) => {
                    data["evaluation_error"] = serde_json::json!(format!("{err:?}"));
                }
            }
        }
    } else if is_module(file)
        && evaluate
        && analysis.diagnostics().is_empty()
        && let Ok(project) = graph.check()
    {
        let Ok(project) = apply_notc_replacements(project, graph.vroot(), &replacements) else {
            return ExitCode::FAILURE;
        };
        let host = graph.data_host();
        if let Ok(val) = project.run_with_host(entry_rel, "main", &host) {
            data["main"] = serde_json::json!(format!("{val:?}"));
        }
    }

    println!("{data}");
    ExitCode::SUCCESS
}

#[cfg(not(target_arch = "wasm32"))]
fn cmd_query(file: &Path, config: Option<&Path>, selector: &str) -> ExitCode {
    let Ok(replacements) = load_replacements_for_file(file, config) else {
        return ExitCode::FAILURE;
    };
    let Ok(graph) = load_source_graph(file, &replacements) else {
        return ExitCode::FAILURE;
    };
    let entry_rel = graph.entry().unwrap_or("");
    let project = match graph.check() {
        Ok(project) => project,
        Err(err) => {
            emit_compiler_error(&err);
            return ExitCode::FAILURE;
        }
    };
    let Ok(project) = apply_notc_replacements(project, graph.vroot(), &replacements) else {
        return ExitCode::FAILURE;
    };
    let host = graph.data_host();
    let block = match project.eval_document_with_host(entry_rel, &host) {
        Ok(block) => block,
        Err(err) => {
            eprintln!("error evaluating `{}`: {err:?}", file.display());
            return ExitCode::FAILURE;
        }
    };
    let entry_src = graph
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
fn emit_compiled_diagnostics(diagnostics: &[notist::CompiledDiagnostic]) {
    let writer = StandardStream::stderr(stderr_color_choice());
    let mut lock = writer.lock();
    let cfg = Config::default();
    for d in diagnostics {
        let display_path = d
            .path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| d.module.clone());
        let src = d.source.as_ref();
        let simple = SimpleFile::new(display_path, src);
        let phase = if d.is_parse { "syntax" } else { "type" };
        let start = (d.span.start as usize).min(src.len());
        let end = (d.span.end as usize).min(src.len()).max(start);
        let diag = Diagnostic::error()
            .with_code(phase)
            .with_message(&d.message)
            .with_labels(vec![Label::primary((), start..end)]);
        let _ = term::emit(&mut lock, &cfg, &simple, &diag);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn emit_compiler_error(err: &notist::CompilerError) -> usize {
    match err {
        notist::CompilerError::Diagnostics(diags) => {
            emit_compiled_diagnostics(diags);
            diags.len()
        }
        notist::CompilerError::Message(msg) => {
            eprintln!("{msg}");
            1
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn check(file: &Path, config: Option<&Path>) -> ExitCode {
    let Ok(replacements) = load_replacements_for_file(file, config) else {
        return ExitCode::FAILURE;
    };
    let Ok(graph) = load_source_graph(file, &replacements) else {
        return ExitCode::FAILURE;
    };
    let project = match graph.check() {
        Ok(project) => project,
        Err(err) => {
            let count = emit_compiler_error(&err);
            eprintln!(
                "check: {count} issue{} in {}",
                if count == 1 { "" } else { "s" },
                file.display()
            );
            return ExitCode::FAILURE;
        }
    };
    if apply_notc_replacements(project, graph.vroot(), &replacements).is_err() {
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
    let Ok(replacements) = load_replacements_for_file(file, config) else {
        return ExitCode::FAILURE;
    };
    let Ok(graph) = load_source_graph(file, &replacements) else {
        return ExitCode::FAILURE;
    };
    let entry_rel = graph.entry().unwrap_or("");
    let project = match graph.check() {
        Ok(project) => project,
        Err(err) => {
            emit_compiler_error(&err);
            return ExitCode::FAILURE;
        }
    };
    let Ok(project) = apply_notc_replacements(project, graph.vroot(), &replacements) else {
        return ExitCode::FAILURE;
    };
    let host = graph.data_host();
    let block = match project.eval_document_with_host(entry_rel, &host) {
        Ok(block) => block,
        Err(err) => {
            eprintln!("error evaluating `{}`: {err:?}", file.display());
            return ExitCode::FAILURE;
        }
    };

    let doc_dir = graph
        .files()
        .first()
        .and_then(|f| f.path.parent())
        .unwrap_or(Path::new("."));
    let vroot = graph.vroot();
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
        let import_rel = notist::compiler::to_virtual_path(Path::new("_notist"), &entry_out);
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
