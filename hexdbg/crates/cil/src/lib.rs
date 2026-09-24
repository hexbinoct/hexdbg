//! A CIL interpreter that owns no memory.
//!
//! Everything it touches — fields, elements, statics, strings, method bodies, and the
//! calls it will not make itself — goes through [`Memory`], which the engine implements
//! over `ICorDebug` and the tests implement over an arena. That is the whole design
//! (`hexdbg/EVALUATOR.md` §3): the interpreter runs **IL that already exists in the
//! debuggee** — a property getter, `ToString()`, a `[DebuggerTypeProxy]` constructor,
//! `Enumerable.Where` — and never IL we compiled, because we never compile the user's
//! expression at all.
//!
//! The rules it will not break, because a debugger that breaks them changes the program it
//! is inspecting (netcoredbg#238 is that bug, filed):
//!
//! * it allocates nothing in the debuggee on its own — an allocation is a [`Memory::call_out`];
//! * it runs no static constructor;
//! * it calls no native method;
//! * it writes nothing it did not create;
//! * it runs under a budget, and says so when it hits one.
//!
//! M0 is the core: values, frames, the evaluation stack, a first set of opcodes, and the
//! budget. **M2a added the second body**: `call` and `callvirt` run a real nested frame,
//! [`Memory::virtual_target`] chooses the override, and an empty [`Body::il`] is the
//! implementation saying "no IL here", which is the only route to [`Memory::call_out`].
//!
//! Still open, and named rather than silently missing: exception regions are parsed and
//! carried but not unwound; `ldstr` decodes and has no arm, because [`Value`] has nowhere
//! to put a string that must not be materialised in the debuggee; and a generic callee is
//! run under its caller's instantiation, which is why the engine refuses a generic type's
//! getter outright instead of reaching this crate with the wrong one.

#![forbid(unsafe_code)]

pub mod arena;
pub mod interp;
pub mod memory;
pub mod opcode;
pub mod value;

pub use arena::Arena;
pub use interp::{Budget, ExecError, Frame, Interpreter};
pub use memory::{Body, Delegate, ExceptionRegion, FieldId, JitIntrinsic, Memory, MethodId, Resolved, Token, TypeId};
pub use value::{Instantiation, Ref, Value, ValueKind};
