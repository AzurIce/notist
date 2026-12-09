//! Stateful, `comemo`-backed incremental workspace session shared by both
//! `notist lsp` and live-preview editors (Native & WASM).
//!
//! `WorkspaceSession` tracks in-memory source & data files using globally
//! unique revision IDs (`VersionedStr`) and delegates transitive dependency
//! tracking to [`comemo`]:
//! - Editing a `.md` paragraph never recompiles `.not` modules or re-evaluates
//!   unchanged widget snippets (even when byte/line offsets shift!).
//! - Editing a `.not` module or `DataHost` file automatically invalidates only
//!   the queries and widgets that actually read that file.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use comemo::{Track, Tracked, memoize, track};
use notist_core::{
    CheckedProject, DataHost, Decl, DocumentError, EditorDocument, EvalLimits, Import, JsonValue,
    LineIndex, Span, Utf16OffsetMap, Utf16Range, WidgetSlotKind, WidgetValue, check_project,
    ide::WorkspaceAnalysis, normalize_path, parse_file, parse_markdown_editor_decor,
    resolve_import_path,
};

static NEXT_FILE_REV: AtomicU64 = AtomicU64::new(1);

fn next_global_rev() -> u64 {
    NEXT_FILE_REV.fetch_add(1, Ordering::Relaxed)
}

/// Immutable file snapshot whose `Hash`/`Eq` compare only its globally unique
/// revision ID so `comemo` constraint validation is O(1).
#[derive(Debug, Clone)]
struct VersionedStr {
    rev: u64,
    text: Arc<str>,
}

impl PartialEq for VersionedStr {
    fn eq(&self, other: &Self) -> bool {
        self.rev == other.rev
    }
}

impl Eq for VersionedStr {}

impl Hash for VersionedStr {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.rev.hash(state);
    }
}

#[derive(Default)]
struct WorkspaceWorld {
    files: BTreeMap<String, VersionedStr>,
    manifest_rev: u64,
}

#[track]
impl WorkspaceWorld {
    fn file(&self, path: &str) -> Option<VersionedStr> {
        self.files.get(path).cloned()
    }

    fn all_source_paths(&self) -> Arc<[String]> {
        let _ = self.manifest_rev;
        let paths: Vec<String> = self
            .files
            .keys()
            .filter(|p| is_source_path(p))
            .cloned()
            .collect();
        Arc::from(paths)
    }
}

fn is_source_path(path: &str) -> bool {
    path.ends_with(".not") || path.ends_with(".md") || path.ends_with(".markdown")
}

/// Result of evaluating a single live-preview widget slot in a document.
#[derive(Debug, Clone)]
pub struct EvaluatedWidget {
    pub slot_id: u32,
    pub kind: WidgetSlotKind,
    pub is_block: bool,
    pub byte_span: Span,
    pub range: Utf16Range,
    pub value: Result<WidgetValue, String>,
}

/// Complete warm-path widget evaluation result for a single document.
#[derive(Debug, Clone, Default)]
pub struct DocumentWidgets {
    pub widgets: Vec<EvaluatedWidget>,
    /// Normalized relative `.not` import paths referenced by the document (or
    /// its transitive imports) that are not yet present in the session.
    pub missing_imports: Vec<String>,
    /// Normalized relative data paths requested by `read_json`/`read_text`
    /// that are not yet present in the session.
    pub missing_data: Vec<String>,
}

/// Incremental, pure-memory workspace session backed by [`comemo`].
pub struct WorkspaceSession {
    world: WorkspaceWorld,
    widget_limits: EvalLimits,
    evict_age: usize,
}

impl Default for WorkspaceSession {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkspaceSession {
    pub fn new() -> Self {
        Self {
            world: WorkspaceWorld::default(),
            widget_limits: EvalLimits {
                max_call_depth: 64,
                max_steps: Some(100_000),
            },
            evict_age: 10,
        }
    }

    /// Override the sandbox execution limits used for live-preview widget evaluation.
    pub fn with_widget_limits(mut self, limits: EvalLimits) -> Self {
        self.widget_limits = limits;
        self
    }

    /// Insert or update a file (source or data) by relative POSIX path.
    /// Returns `true` if the content actually changed.
    pub fn set_file(&mut self, path: &str, content: impl Into<Arc<str>>) -> bool {
        let norm = normalize_virtual_path(path);
        let text: Arc<str> = content.into();
        if let Some(existing) = self.world.files.get(&norm) {
            if existing.text.as_ref() == text.as_ref() {
                return false;
            }
            self.world.files.insert(
                norm,
                VersionedStr {
                    rev: next_global_rev(),
                    text,
                },
            );
            true
        } else {
            self.world.files.insert(
                norm,
                VersionedStr {
                    rev: next_global_rev(),
                    text,
                },
            );
            self.world.manifest_rev = next_global_rev();
            true
        }
    }

    /// Remove a file from the session. Returns `true` if it existed.
    pub fn remove_file(&mut self, path: &str) -> bool {
        let norm = normalize_virtual_path(path);
        if self.world.files.remove(&norm).is_some() {
            self.world.manifest_rev = next_global_rev();
            true
        } else {
            false
        }
    }

    /// Synchronize the session's file set with an exact snapshot of `(path, content)`
    /// entries, preserving revision IDs for unchanged files and removing stale paths.
    pub fn sync_files<P, S>(&mut self, entries: impl IntoIterator<Item = (P, S)>)
    where
        P: AsRef<str>,
        S: Into<Arc<str>>,
    {
        let mut live = BTreeSet::new();
        for (path, content) in entries {
            let norm = normalize_virtual_path(path.as_ref());
            live.insert(norm.clone());
            self.set_file(&norm, content);
        }
        let stale: Vec<String> = self
            .world
            .files
            .keys()
            .filter(|k| !live.contains(*k))
            .cloned()
            .collect();
        for path in stale {
            self.remove_file(&path);
        }
    }

    /// Synchronize only source files (`.not` / `.md` / `.markdown`), preserving
    /// non-source data files (e.g. `.json` / `.txt` loaded for `DataHost`) and
    /// revision IDs for unchanged source files.
    pub fn sync_source_files<P, S>(&mut self, entries: impl IntoIterator<Item = (P, S)>)
    where
        P: AsRef<str>,
        S: Into<Arc<str>>,
    {
        let mut live = BTreeSet::new();
        for (path, content) in entries {
            let norm = normalize_virtual_path(path.as_ref());
            live.insert(norm.clone());
            self.set_file(&norm, content);
        }
        let stale: Vec<String> = self
            .world
            .files
            .keys()
            .filter(|k| is_source_path(k) && !live.contains(*k))
            .cloned()
            .collect();
        for path in stale {
            self.remove_file(&path);
        }
    }

    /// Read the current in-memory source of a file.
    pub fn get_file(&self, path: &str) -> Option<Arc<str>> {
        let norm = normalize_virtual_path(path);
        self.world.files.get(&norm).map(|v| Arc::clone(&v.text))
    }

    /// Return normalized relative `.not` import paths reachable from `path`
    /// that have not yet been loaded into this session.
    pub fn list_missing_imports(&self, path: &str) -> Vec<String> {
        let norm = normalize_virtual_path(path);
        let tracked = self.world.track();
        let (_, missing) = collect_not_closure(tracked, &norm);
        missing
    }

    /// Return the cached [`LineIndex`] for `path`.
    pub fn line_index(&self, path: &str) -> Option<Arc<LineIndex>> {
        let norm = normalize_virtual_path(path);
        memo_line_index(self.world.track(), &norm)
    }

    /// Return the cached [`Utf16OffsetMap`] for `path`.
    pub fn utf16_map(&self, path: &str) -> Option<Arc<Utf16OffsetMap>> {
        let norm = normalize_virtual_path(path);
        memo_editor_decor(self.world.track(), &norm).map(|c| Arc::clone(&c.utf16_map))
    }

    /// Hot path: return UTF-16 source-mapped [`EditorDocument`] for `path`.
    pub fn editor_decors(&self, path: &str) -> Option<Arc<EditorDocument<Utf16Range>>> {
        let norm = normalize_virtual_path(path);
        memo_editor_decor(self.world.track(), &norm).map(|c| Arc::clone(&c.utf16_doc))
    }

    /// Warm path: evaluate every widget slot in `path` independently with
    /// `comemo` per-snippet memoization and automatic transitive `.not` &
    /// `DataHost` dependency tracking.
    pub fn eval_widgets(&self, path: &str) -> Option<DocumentWidgets> {
        let norm = normalize_virtual_path(path);
        let source = self.world.files.get(&norm)?.text.clone();
        let tracked = self.world.track();
        let decor = memo_editor_decor(tracked, &norm)?;
        let imports = memo_file_imports(tracked, &norm);
        let (_, missing_imports) = collect_not_closure(tracked, &norm);

        let mut widgets = Vec::with_capacity(decor.byte_doc.widget_slots.len());
        let mut missing_data_set = BTreeSet::new();

        for (byte_slot, utf16_slot) in decor
            .byte_doc
            .widget_slots
            .iter()
            .zip(decor.utf16_doc.widget_slots.iter())
        {
            let start = (byte_slot.span.start as usize).min(source.len());
            let end = (byte_slot.span.end as usize).min(source.len()).max(start);
            let snippet = &source[start..end];

            let outcome = memo_eval_single_widget(
                tracked,
                &norm,
                Arc::clone(&imports),
                snippet,
                byte_slot.kind,
                self.widget_limits,
            );
            for dep in outcome.missing_data.iter() {
                missing_data_set.insert(dep.clone());
            }
            widgets.push(EvaluatedWidget {
                slot_id: byte_slot.id,
                kind: byte_slot.kind,
                is_block: byte_slot.is_block,
                byte_span: byte_slot.span,
                range: utf16_slot.span,
                value: outcome.value.clone(),
            });
        }

        comemo::evict(self.evict_age);

        Some(DocumentWidgets {
            widgets,
            missing_imports,
            missing_data: missing_data_set.into_iter().collect(),
        })
    }

    /// Analyze a single document together with its transitive `.not` imports
    /// (ideal for single-tab editor IDE features).
    pub fn analyze_doc(&self, path: &str) -> Arc<WorkspaceAnalysis> {
        let norm = normalize_virtual_path(path);
        let tracked = self.world.track();
        let (mut closure, _) = collect_not_closure(tracked, &norm);
        if !closure.iter().any(|p| p == &norm) {
            closure.insert(0, norm);
        }
        let analysis = memo_workspace_analysis(tracked, Arc::from(closure));
        comemo::evict(self.evict_age);
        analysis
    }

    /// Analyze all `.not` / `.md` / `.markdown` files currently registered in
    /// the session (ideal for `notist lsp`).
    pub fn analyze_all(&self) -> Arc<WorkspaceAnalysis> {
        let tracked = self.world.track();
        let paths = tracked.all_source_paths();
        let analysis = memo_workspace_analysis(tracked, paths);
        comemo::evict(self.evict_age);
        analysis
    }

    /// Manually trigger `comemo` cache eviction.
    pub fn evict(&self, max_age: usize) {
        comemo::evict(max_age);
    }
}

fn normalize_virtual_path(path: &str) -> String {
    normalize_path(path).unwrap_or_else(|| path.replace('\\', "/"))
}

#[derive(Clone)]
struct CachedEditorDecor {
    byte_doc: Arc<EditorDocument<Span>>,
    utf16_doc: Arc<EditorDocument<Utf16Range>>,
    utf16_map: Arc<Utf16OffsetMap>,
}

#[memoize]
fn memo_line_index(world: Tracked<WorkspaceWorld>, path: &str) -> Option<Arc<LineIndex>> {
    let file = world.file(path)?;
    Some(Arc::new(LineIndex::new(&file.text)))
}

#[memoize]
fn memo_editor_decor(world: Tracked<WorkspaceWorld>, path: &str) -> Option<Arc<CachedEditorDecor>> {
    let file = world.file(path)?;
    let byte_doc = if path.ends_with(".not") {
        EditorDocument::default()
    } else {
        parse_markdown_editor_decor(&file.text)
    };
    let utf16_map = Utf16OffsetMap::new(&file.text);
    let utf16_doc = byte_doc.to_utf16(&utf16_map);
    Some(Arc::new(CachedEditorDecor {
        byte_doc: Arc::new(byte_doc),
        utf16_doc: Arc::new(utf16_doc),
        utf16_map: Arc::new(utf16_map),
    }))
}

#[memoize]
fn memo_file_imports(world: Tracked<WorkspaceWorld>, path: &str) -> Arc<[Import]> {
    let Some(file) = world.file(path) else {
        return Arc::from([]);
    };
    let parsed = parse_file(path, &file.text);
    let imports: Vec<Import> = parsed
        .program
        .root
        .declarations
        .into_iter()
        .filter_map(|decl| match decl {
            Decl::Import(imp) => Some(imp),
            _ => None,
        })
        .collect();
    Arc::from(imports)
}

/// BFS over `.not` imports reachable from `entry_path`.
/// Returns `(present_not_paths, missing_not_paths)` in deterministic sorted order.
fn collect_not_closure(
    world: Tracked<WorkspaceWorld>,
    entry_path: &str,
) -> (Vec<String>, Vec<String>) {
    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut present: BTreeSet<String> = BTreeSet::new();
    let mut missing: BTreeSet<String> = BTreeSet::new();
    let mut queue: VecDeque<String> = VecDeque::new();

    visited.insert(entry_path.to_owned());
    queue.push_back(entry_path.to_owned());

    while let Some(cur) = queue.pop_front() {
        let imports = memo_file_imports(world, &cur);
        for imp in imports.iter() {
            let Ok(target) = resolve_import_path(&cur, &imp.path) else {
                continue;
            };
            if !visited.insert(target.clone()) {
                continue;
            }
            if world.file(&target).is_some() {
                present.insert(target.clone());
                queue.push_back(target);
            } else {
                missing.insert(target);
            }
        }
    }

    (present.into_iter().collect(), missing.into_iter().collect())
}

#[derive(Clone)]
struct SharedProjectCache {
    project: Arc<CheckedProject>,
}

#[memoize]
fn memo_shared_project(
    world: Tracked<WorkspaceWorld>,
    not_paths: Arc<[String]>,
) -> Arc<SharedProjectCache> {
    let mut sources: Vec<(String, Arc<str>)> = Vec::with_capacity(not_paths.len());
    for path in not_paths.iter() {
        if let Some(file) = world.file(path) {
            sources.push((path.clone(), file.text));
        }
    }

    let pairs: Vec<(&str, &str)> = sources
        .iter()
        .map(|(p, s)| (p.as_str(), s.as_ref()))
        .collect();

    if let Ok(project) = check_project(&pairs) {
        return Arc::new(SharedProjectCache {
            project: Arc::new(project),
        });
    }

    // Fallback: if one `.not` module in the closure is broken, still compile
    // every individually valid `.not` module so unrelated widgets keep working.
    let mut valid_sources: Vec<(String, Arc<str>)> = Vec::new();
    for (p, s) in &sources {
        if check_project(&[(p.as_str(), s.as_ref())]).is_ok() {
            valid_sources.push((p.clone(), Arc::clone(s)));
        }
    }
    let valid_pairs: Vec<(&str, &str)> = valid_sources
        .iter()
        .map(|(p, s)| (p.as_str(), s.as_ref()))
        .collect();
    let project = check_project(&valid_pairs)
        .unwrap_or_else(|_| check_project(&[]).expect("empty project always checks"));
    Arc::new(SharedProjectCache {
        project: Arc::new(project),
    })
}

struct TrackedDataHost<'a> {
    world: Tracked<'a, WorkspaceWorld>,
    missing: Mutex<BTreeSet<String>>,
}

impl<'a> TrackedDataHost<'a> {
    fn new(world: Tracked<'a, WorkspaceWorld>) -> Self {
        Self {
            world,
            missing: Mutex::new(BTreeSet::new()),
        }
    }

    fn resolve(&self, from_doc: &str, rel_path: &str) -> Result<String, String> {
        resolve_import_path(from_doc, rel_path)
            .map_err(|err| notist_core::format_type_error(&err))
    }
}

impl DataHost for TrackedDataHost<'_> {
    fn read_json(&self, from_doc: &str, rel_path: &str) -> Result<JsonValue, String> {
        let text = self.read_text(from_doc, rel_path)?;
        JsonValue::parse(&text)
    }

    fn read_text(&self, from_doc: &str, rel_path: &str) -> Result<String, String> {
        let target = self.resolve(from_doc, rel_path)?;
        match self.world.file(&target) {
            Some(file) => Ok(file.text.to_string()),
            None => {
                if let Ok(mut guard) = self.missing.lock() {
                    guard.insert(target.clone());
                }
                Err(format!("data resource `{target}` is not loaded"))
            }
        }
    }
}

#[derive(Clone)]
struct SingleWidgetOutcome {
    value: Result<WidgetValue, String>,
    missing_data: Arc<[String]>,
}

#[memoize]
fn memo_eval_single_widget(
    world: Tracked<WorkspaceWorld>,
    doc_path: &str,
    doc_imports: Arc<[Import]>,
    snippet: &str,
    kind: WidgetSlotKind,
    limits: EvalLimits,
) -> Arc<SingleWidgetOutcome> {
    // Collect transitive `.not` closure from `doc_imports` (not from `doc_path`
    // itself!) so editing unrelated text in `doc_path` never invalidates this
    // memoized widget evaluation.
    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut present: BTreeSet<String> = BTreeSet::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    for imp in doc_imports.iter() {
        if let Ok(target) = resolve_import_path(doc_path, &imp.path)
            && visited.insert(target.clone())
            && world.file(&target).is_some()
        {
            present.insert(target.clone());
            queue.push_back(target);
        }
    }
    while let Some(cur) = queue.pop_front() {
        let nested = memo_file_imports(world, &cur);
        for imp in nested.iter() {
            if let Ok(target) = resolve_import_path(&cur, &imp.path)
                && visited.insert(target.clone())
                && world.file(&target).is_some()
            {
                present.insert(target.clone());
                queue.push_back(target);
            }
        }
    }

    let not_paths: Arc<[String]> = Arc::from(present.into_iter().collect::<Vec<_>>());
    let shared = memo_shared_project(world, not_paths);
    let host = TrackedDataHost::new(world);

    let value = shared
        .project
        .eval_widget_snippet(doc_path, &doc_imports, snippet, kind, &host, limits)
        .map_err(format_doc_error);
    let missing_data: Arc<[String]> = Arc::from(
        host.missing
            .into_inner()
            .unwrap_or_default()
            .into_iter()
            .collect::<Vec<_>>(),
    );

    Arc::new(SingleWidgetOutcome {
        value,
        missing_data,
    })
}

fn format_doc_error(err: DocumentError) -> String {
    match err {
        DocumentError::Diagnostics(diags) => diags
            .into_iter()
            .map(|d| d.message())
            .collect::<Vec<_>>()
            .join("\n"),
        DocumentError::Execution(exec) => exec.to_string(),
    }
}

#[memoize]
fn memo_workspace_analysis(
    world: Tracked<WorkspaceWorld>,
    paths: Arc<[String]>,
) -> Arc<WorkspaceAnalysis> {
    let mut loaded: Vec<(String, Arc<str>)> = Vec::with_capacity(paths.len());
    for path in paths.iter() {
        if let Some(file) = world.file(path) {
            loaded.push((path.clone(), file.text));
        }
    }
    let pairs: Vec<(&str, &str)> = loaded
        .iter()
        .map(|(p, s)| (p.as_str(), s.as_ref()))
        .collect();
    Arc::new(WorkspaceAnalysis::analyze(&pairs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use notist_core::{BlockKind, InlineKind};

    #[test]
    fn incremental_session_evaluates_widgets_tracks_data_deps_and_discovers_missing_imports() {
        let mut session = WorkspaceSession::new();
        session.set_file(
            "notes/doc.md",
            r#"#import "../lib/ui.not" as ui

# 标题

状态：#ui.show_ver()

#ui.banner()
"#,
        );

        assert_eq!(
            session.list_missing_imports("notes/doc.md"),
            vec!["lib/ui.not".to_owned()]
        );

        session.set_file(
            "lib/ui.not",
            r#"
fn show_ver() -> Inline {
    let v = read_text("../data/version.txt");
    strong(text(v))
}

fn banner() -> Block {
    callout("tip")[
        Hello from Notist!
    ]
}
"#,
        );
        assert!(session.list_missing_imports("notes/doc.md").is_empty());

        // Before data file is loaded, `banner` succeeds while `show_ver` reports missing data.
        let first = session.eval_widgets("notes/doc.md").expect("widgets");
        assert_eq!(first.widgets.len(), 2);
        assert!(first.widgets[0].value.is_err());
        assert_eq!(first.missing_data, vec!["data/version.txt".to_owned()]);
        assert!(matches!(
            &first.widgets[1].value,
            Ok(WidgetValue::Block(b)) if matches!(b.node().kind, BlockKind::Callout { .. })
        ));

        // Load data file -> `show_ver` automatically invalidates and succeeds.
        session.set_file("data/version.txt", "v2.1");
        let second = session.eval_widgets("notes/doc.md").expect("widgets");
        assert!(second.missing_data.is_empty());
        assert!(matches!(
            &second.widgets[0].value,
            Ok(WidgetValue::Inline(i))
                if matches!(i.node().kind, InlineKind::Strong(_)) && i.plain_text() == "v2.1"
        ));

        // Update unrelated data file & add lines above widgets -> both widgets stay valid
        // with updated UTF-16 ranges.
        session.set_file("data/other.txt", "ignored");
        session.set_file(
            "notes/doc.md",
            r#"#import "../lib/ui.not" as ui

# 标题

新增一行😀

状态：#ui.show_ver()

#ui.banner()
"#,
        );
        let third = session.eval_widgets("notes/doc.md").expect("widgets");
        assert!(third.widgets[0].value.is_ok());
        assert!(third.widgets[1].value.is_ok());
        assert!(third.widgets[0].range.from > second.widgets[0].range.from);

        // Mutate tracked data file -> `show_ver` immediately reflects v3.0.
        session.set_file("data/version.txt", "v3.0");
        let fourth = session.eval_widgets("notes/doc.md").expect("widgets");
        assert!(matches!(
            &fourth.widgets[0].value,
            Ok(WidgetValue::Inline(i)) if i.plain_text() == "v3.0"
        ));
    }
}
