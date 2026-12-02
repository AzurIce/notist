//! Core Notist language engine, content IR, resource abstraction, and build
//! observation facade.
//!
//! External Rust and WASM consumers only need to depend on this crate:
//! - Default features (`fs`, `parallel`): full native engine with filesystem
//!   loading and parallel execution.
//! - `default-features = false`: pure in-memory / WASM-compatible engine.

pub use notist_observe as progress;
pub use notist_observe::timings;

pub mod engine;
pub mod execution;
pub mod inputs;
pub mod resources;

#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
pub use engine::FsDataHost;
pub use engine::{
    Analysis, CompileError, Compiled, CompiledDoc, Diagnostic, Engine, Error, EvalError,
    LoadedSource, PreparedFn, ReplacementRule, ResourcesDataHost,
};
pub use execution::Executor;
pub use inputs::{InputError, InputRead};
pub use notist_core::{
    AttrValue, Attrs, Block, BlockKind, BlockNode, CoreDiagnostic, CustomNode, CustomValue,
    DataHost, DiagnosticPhase, DocumentFrontend, EvalLimits, FromValue, Inline, InlineKind,
    InlineNode, IntoArgs, JsonValue, NoDataHost, ReplacementError, ReplacementSpec, Span, Value,
};
pub use resources::{FsResources, MemoryResources, OverlayResources, ResourceError, Resources};
