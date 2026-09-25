//! The hexdbg engine: sessions, launch, breakpoints, stepping, frames, scopes, values.
//!
//! No protocol types live here. The `hexdbg` binary is a thin DAP front door over
//! [`Engine`], and `ROADMAP.md` §5's in-process agent host will be a second one
//! (`DESIGN.md` §1, §2).

mod breakpoints;
mod browsable;
mod collections;
mod condition;
mod display;
mod error;
pub mod eval;
mod frames;
mod launch;
mod metadata;
mod module;
mod pe;
mod session;
mod types;
mod values;

pub use breakpoints::{BreakpointStatus, FunctionBreakpoint, LineBreakpoint};
pub use error::{msg, Error, Result};
pub use launch::{LaunchConfig, OutputChunk};
pub use session::{DebugEvent, Engine, ExceptionDetails, ExceptionFilter, ExceptionInfo, Reply, Request, Scope, StackFrame, StepKind, StopReason, ThreadSummary};
pub use values::Variable;
