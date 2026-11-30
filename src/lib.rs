//! Core compiler orchestration and host runtime foundation for Notist:
//! read-only resource abstraction, bounded execution pool, and build
//! progress/timing observation.

pub use notist_observe as progress;
pub use notist_observe::timings;

pub mod compiler;
pub mod execution;
pub mod inputs;
pub mod resources;

pub use compiler::{Analyzed, Compiler, CompilerError, Evaluated, SourceSet};
pub use execution::Executor;
pub use inputs::{InputError, InputRead};
pub use resources::{FsResources, MemoryResources, OverlayResources, ResourceError, Resources};
