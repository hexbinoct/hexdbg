//! What a value read found it could not answer without running program code, and the
//! eval primitives that run it (`EVALUATOR.md` section 8 question 3, decided 2026-10-19).
//!
//! **Why a side channel.** Every static read in the engine goes through two functions in
//! `values.rs` (`static_field_value`, `static_of_class`), but it is reached from four
//! layers -- the Locals tree, the Phase 1 chain walk, the binder, and the interpreter
//! running a CoreLib body -- and the interpreter turns a failure into text on its way out
//! (`cil` has no ICorDebug types). The type whose initializer would answer is known only at
//! the bottom. So the two read sites *note* it here, and the session, which is the only
//! place a func-eval may run (it is a `Continue`, and only the controller thread outside a
//! callback may call that), collects the notes around a request with [`watch`] and decides
//! from the setting whether to run the initializers and ask again.
//!
//! Re-asking is safe because evaluation is side-effect free by construction (section 8
//! question 1: the interpreter never writes the debuggee). Running the initializer is the
//! one side effect, and it is the one the setting allows.
//!
//! Nothing is noted unless a watch is open, so a read outside a request (a breakpoint
//! condition, a logpoint, both inside a callback) costs nothing and can never lead to a
//! func-eval.

use std::cell::RefCell;

use icordebug::*;

use crate::settings::FuncEvalMode;

/// Why a static read wants its type initializer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// The read failed with one of the three HRESULTs that can mean "no storage until the
    /// type is initialised" (`values::static_read_error`).
    Missing,
    /// The read answered the type's default (null, all-zero bytes). With a `.cctor` that is
    /// the `may_be_uninitialised` doubt; only `always` resolves it by running the
    /// initializer.
    Default,
}

/// The type a static read was against, as the runtime handed it: the instantiated type
/// where the read went through `ICorDebugType`, the class where it went through
/// `ICorDebugClass` (a non-generic type found by name).
#[derive(Clone)]
pub enum Owner {
    Type(ComPtr<ICorDebugType>),
    Class(ComPtr<ICorDebugClass>),
}

/// One note: this type's initializer might answer this read.
#[derive(Clone)]
pub struct Pending {
    pub owner: Owner,
    pub why: Why,
}

thread_local! {
    /// The session's func-eval mode, for the one place below the session that words a
    /// refusal by it (`values::static_read_error`). Set by the controller at launch, on the
    /// controller thread, which is the only thread that evaluates; `never` until then.
    static MODE: std::cell::Cell<FuncEvalMode> = const { std::cell::Cell::new(FuncEvalMode::Never) };
    /// A stack of open watches; a note goes to the innermost, and a closing watch hands
    /// its notes to the one outside it.
    static WATCHES: RefCell<Vec<Vec<Pending>>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn set_mode(mode: FuncEvalMode) {
    MODE.with(|m| m.set(mode));
}

pub(crate) fn mode() -> FuncEvalMode {
    MODE.with(|m| m.get())
}

/// Run `f`, and return what it noted along with its result.
pub(crate) fn watch<T>(f: impl FnOnce() -> T) -> (T, Vec<Pending>) {
    WATCHES.with(|w| w.borrow_mut().push(Vec::new()));
    let out = f();
    let noted = WATCHES.with(|w| {
        let mut w = w.borrow_mut();
        let noted = w.pop().unwrap_or_default();
        if let Some(outer) = w.last_mut() {
            outer.extend(noted.iter().cloned());
        }
        noted
    });
    (out, noted)
}

/// Whether anything is listening; a read that would have to do work to know whether it
/// has something to note asks first.
pub(crate) fn watching() -> bool {
    WATCHES.with(|w| !w.borrow().is_empty())
}

/// Run `f` with no watch open: what it reads is nobody's request. The session uses it for
/// the bookkeeping of an event that arrives *during* a func-eval (another thread's
/// breakpoint condition), whose reads must not become the request's initializers.
pub(crate) fn unwatched<T>(f: impl FnOnce() -> T) -> T {
    let saved = WATCHES.with(|w| std::mem::take(&mut *w.borrow_mut()));
    let out = f();
    WATCHES.with(|w| *w.borrow_mut() = saved);
    out
}

pub(crate) fn note(owner: Owner, why: Why) {
    WATCHES.with(|w| {
        if let Some(top) = w.borrow_mut().last_mut() {
            top.push(Pending { owner, why });
        }
    });
}

/// A noted type's name, for messages and for the session's once-only set, and whether it
/// declares a `.cctor`.
pub(crate) fn owner_identity(owner: &Owner, modules: &crate::module::Modules) -> Option<(String, bool)> {
    let class = match owner {
        Owner::Type(t) => com_get!(t, GetClass => ICorDebugClass).ok()?,
        Owner::Class(c) => c.clone(),
    };
    let (module, token) = modules.for_class(&class).ok()?;
    let name = match owner {
        Owner::Type(t) => crate::types::type_name(t, modules).ok()?,
        Owner::Class(_) => module.metadata.type_def_full_name(token).ok()?,
    };
    Some((name, crate::values::declares_cctor(module, token)))
}

/// Whether the program has demonstrably run this type's initializer: some static the type
/// declares (not a constant, not one at an RVA, whose bytes come from the image) reads
/// other than its default.
///
/// **Why that proves it.** Static storage is written by the initializer or by program code,
/// and program code that touches a static runs the initializer first (beforefieldinit only
/// moves *when*, never past the first access). So one non-default static means the
/// initializer has run, and the default reading of another static of the same type is the
/// program's value, not the doubt. The converse is not claimed: a type whose statics all
/// read as defaults may have run an initializer that wrote nothing, and stays in doubt.
///
/// This is what lets a default read deep inside an interpreted body be doubted at all
/// (2026-10-19): a CoreLib body reads a dozen statics that are null *by design*
/// (`CultureInfo`'s per-thread overrides, a cache not yet filled), every one in a type the
/// program initialised long ago, and offering each would bury the one that matters --
/// `decimal.One` read as 0 by `d + 1`, where every static of `System.Decimal` is zero.
///
/// The reads go to the runtime directly, never through `values::static_field_value`, so
/// looking for evidence notes nothing.
pub(crate) fn initialised_by_evidence(owner: &Owner, modules: &crate::module::Modules) -> bool {
    let class = match owner {
        Owner::Type(t) => match com_get!(t, GetClass => ICorDebugClass) {
            Ok(c) => c,
            Err(_) => return false,
        },
        Owner::Class(c) => c.clone(),
    };
    let Ok((module, token)) = modules.for_class(&class) else { return false };
    let Ok(fields) = module.metadata.enum_fields(token) else { return false };
    fields.into_iter().any(|fd| {
        let Ok(f) = module.metadata.field_props(fd) else { return false };
        if f.attrs & fdStatic == 0 || f.attrs & fdLiteral != 0 || f.attrs & fdHasFieldRVA != 0 {
            return false;
        }
        let read = match owner {
            Owner::Type(t) => com_get!(t, GetStaticFieldValue => ICorDebugValue, fd, std::ptr::null_mut()),
            Owner::Class(c) => com_get!(c, GetStaticFieldValue => ICorDebugValue, fd, std::ptr::null_mut()),
        };
        matches!(read, Ok(v) if !crate::values::reads_as_default(&v))
    })
}

/// The `Default` notes still in doubt, each type once: the type declares a `.cctor`, the
/// session has not run it (`initialised`), and nothing proves the program has
/// ([`initialised_by_evidence`]). This is what `onRequest` offers and `always` runs.
pub(crate) fn doubts(noted: &[Pending], modules: &crate::module::Modules, initialised: &std::collections::HashSet<String>) -> Vec<Pending> {
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for p in noted.iter().filter(|p| p.why == Why::Default) {
        let Some((name, true)) = owner_identity(&p.owner, modules) else { continue };
        if initialised.contains(&name) || seen.contains(&name) {
            continue;
        }
        seen.push(name);
        if !initialised_by_evidence(&p.owner, modules) {
            out.push(p.clone());
        }
    }
    out
}

/// The types a refused read was waiting on, each once, in the order they were met.
pub(crate) fn missing_owner_names(noted: &[Pending], modules: &crate::module::Modules) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for p in noted.iter().filter(|p| p.why == Why::Missing) {
        if let Some((name, _)) = owner_identity(&p.owner, modules) {
            if !out.contains(&name) {
                out.push(name);
            }
        }
    }
    out
}

/// "the type initializer of 'T'", for one or several types.
pub(crate) fn initializers_phrase(owners: &[String]) -> String {
    match owners {
        [] => "a type initializer".to_string(),
        [one] => format!("the type initializer of '{one}'"),
        many => format!("the type initializers of {}", many.iter().map(|o| format!("'{o}'")).collect::<Vec<_>>().join(", ")),
    }
}

/// The HRESULTs of a static read that a type initializer can turn into an answer.
pub(crate) fn wants_initializer(hr: Hresult) -> bool {
    matches!(hr, icordebug::com::CORDBG_E_CLASS_NOT_LOADED | icordebug::com::CORDBG_E_STATIC_VAR_NOT_AVAILABLE | icordebug::com::E_FAIL)
}

/// `CORDBG_S_FUNC_EVAL_ABORTED` (corerror.h): `GetResult` on an evaluation that was
/// aborted, which completes (`EvalComplete`, not `EvalException`) with no value. Read off
/// the trace of the timeout test (`tests/funceval.rs`), 2026-10-19.
pub(crate) const CORDBG_S_FUNC_EVAL_ABORTED: Hresult = 0x0013_1319;
/// `CORDBG_S_FUNC_EVAL_HAS_NO_RESULT`: a `void` call's `GetResult` -- `GC.SuppressFinalize`
/// answers it, measured 2026-10-19.
pub(crate) const CORDBG_S_FUNC_EVAL_HAS_NO_RESULT: Hresult = 0x0013_1316;

/// `GetResult`, keeping the success code `com_call!` folds into `Ok`: an aborted eval and
/// a `void` call both succeed with no value, and only the code says which.
pub(crate) fn eval_result(eval: &ComPtr<ICorDebugEval>) -> (Hresult, Option<ComPtr<ICorDebugValue>>) {
    let mut out: *mut std::ffi::c_void = std::ptr::null_mut();
    let hr = unsafe { (eval.vtbl().GetResult)(eval.as_raw(), &mut out) };
    if hr < 0 || out.is_null() {
        return (hr, None);
    }
    (hr, unsafe { ComPtr::<ICorDebugValue>::from_raw(out) }.ok())
}

/// `ICorDebugEval2::RudeAbort`, the fallback when `Abort` is refused. The generator left
/// its slot unmapped (the IDL spells the empty parameter list `void`), so it is called
/// through the slot's address with the signature the IDL gives: `HRESULT RudeAbort(void)`.
pub(crate) fn rude_abort(eval: &ComPtr<ICorDebugEval>) -> std::result::Result<(), ComError> {
    let eval2 = eval.cast::<ICorDebugEval2>()?;
    let slot = eval2.vtbl().RudeAbort;
    if slot == 0 {
        return Err(ComError { hr: icordebug::com::E_NOTIMPL, what: "RudeAbort" });
    }
    let f: unsafe extern "system" fn(*mut std::ffi::c_void) -> Hresult = unsafe { std::mem::transmute(slot) };
    icordebug::com::check(unsafe { f(eval2.as_raw()) }, "RudeAbort")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_reach_the_innermost_watch_and_flow_outward() {
        assert!(!watching());
        // No watch: a note is dropped, and nothing panics.
        let (_, outer) = watch(|| {
            assert!(watching());
            let ((), inner) = watch(|| {});
            assert!(inner.is_empty());
            7
        });
        assert!(outer.is_empty());
        assert!(!watching());
    }
}
