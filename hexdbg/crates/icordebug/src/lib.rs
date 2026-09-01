//! The raw ICorDebug surface: COM plumbing, generated bindings, dbgshim, the managed
//! callback object, and the few host facts a debugger needs (where is coreclr in that
//! process, how to hand a child our pipes).
//!
//! Everything `unsafe` about talking to mscordbi lives in this crate. The `engine` crate
//! above it owns the *protocol*: what to call when, and which handles are still valid.
//! Keeping those apart is the point (`../../DESIGN.md` §2, §4).
//!
//! Vtable layouts are generated from the IDL (`bindings.rs`, `tools/gen_cordebug.py`) and
//! never typed by hand — a wrong slot is an indirect call to the wrong function.

pub mod bindings;
pub mod callback;
pub mod com;
pub mod proc;
pub mod shim;
pub mod wide;

pub use bindings::*;
pub use com::{check, ComError, ComPtr, Guid, Hresult, Interface, Result};
