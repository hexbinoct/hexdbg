//! DAP's `valueLocationReference` and `locations` request: a value that names code carries a
//! reference to that code's source, and VS Code renders the value as a link that opens it.
//! A delegate is the value that does: its target method, read with
//! `ICorDebugDelegateObjectValue::GetFunction`, at its first visible sequence point, so a
//! `Func<int, int>` holding a lambda opens the lambda's body. Nothing runs in the program.
//!
//! A delegate with no single target (a multicast with several, where the runtime answers
//! `GetFunction` with an error), a target with no symbols (a framework method group), or a
//! method with no visible sequence point carries no link. The locations live in the stop's
//! [`ValueTable`], with its references' generation, so a link from an earlier stop answers
//! nothing rather than another stop's place.

use icordebug::{com_get, ComPtr, ICorDebugDelegateObjectValue, ICorDebugFunction, ICorDebugValue};

use crate::module::Modules;

/// Where a value's code is, as a `locations` response says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceLocation {
    pub path: String,
    /// The `sourceReference` of `path` when the debugger serves its text (embedded or
    /// SourceLink sources).
    pub source_reference: Option<u32>,
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
    pub end_column: u32,
}

/// The source of the method a delegate value calls, when it has one.
pub(crate) fn delegate_target(v: &ComPtr<ICorDebugValue>, modules: &Modules) -> Option<SourceLocation> {
    let peeled = crate::values::peel(v).ok()?;
    if peeled.is_null {
        return None;
    }
    let delegate = peeled.value.cast::<ICorDebugDelegateObjectValue>().ok()?;
    let function = com_get!(delegate, GetFunction => ICorDebugFunction).ok()?;
    let (module_idx, module, token) = modules.for_function(&function).ok()?;
    let pdb = module.pdb.as_ref()?;
    let sp = pdb.sequence_points(token).iter().find(|p| !p.hidden)?;
    let path = pdb.documents().get(sp.document)?.name.clone();
    Some(SourceLocation {
        path,
        source_reference: modules.source_reference(module_idx, sp.document),
        line: sp.start_line,
        column: u32::from(sp.start_column),
        end_line: sp.end_line,
        end_column: u32::from(sp.end_column),
    })
}
