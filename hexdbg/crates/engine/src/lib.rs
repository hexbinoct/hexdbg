//! The hexdbg engine: sessions, launch, breakpoints, stepping, frames, scopes, values.
//!
//! No protocol types live here. The `hexdbg` binary is a thin DAP front door over
//! [`Engine`], and `hexdbg mcp` a second one, for agents: `ROADMAP.md` §5's snapshot and
//! trace, experimental (`agent.rs`, `DESIGN.md` §1, §2, §11).

pub mod agent;
mod breakpoints;
mod browsable;
mod children;
mod collections;
mod completions;
mod condition;
mod disasm;
mod display;
mod error;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod exitcode;
mod format;
pub mod eval;
mod frames;
mod funceval;
mod goto;
mod hitcount;
mod launch;
pub mod lifeline;
mod logpoint;
mod locations;
mod memory;
mod metadata;
mod module;
mod pe;
mod procs;
mod registers;
mod render;
mod returns;
mod session;
pub mod settings;
pub mod symbols;
mod types;
mod values;
mod walked;

pub use breakpoints::{BreakpointLocation, BreakpointStatus, FunctionBreakpoint, InstructionBreakpoint, LineBreakpoint};
pub use agent::{Cell, TraceEnd, TraceRow, TraceSpec, TraceTable};
pub use children::{alive as process_alive, ChildProcess, HOLD as CHILD_HOLD};
pub use completions::CompletionItem;
pub use hitcount::HitCondition;
pub use error::{msg, Error, Result, Thrown};
pub use launch::{paused_at_startup, program_argv, HeldLaunch, LaunchConfig, OutputChunk};
#[doc(hidden)]
pub use launch::{fail_next_start, StartFailure};
pub use procs::find_process_by_name;
pub use locations::SourceLocation;
pub use memory::MemoryRead;
pub use disasm::Instruction;
pub use module::{ModuleSummary, SourceSummary};
pub use session::{DebugEvent, CANCELLED, Engine, EvalContext, ExceptionDetails, ExceptionFilter, ExceptionInfo, GotoTarget, Reply, Request, Scope, StackFrame, StepInTarget, StepKind, StopReason, ThreadSummary};
pub use symbols::SymbolSettings;
pub use settings::{FuncEvalMode, FuncEvalOverrides, FuncEvalSettings, Preferences, SettingSource, ThrowTypeFormat};
pub use values::Variable;
