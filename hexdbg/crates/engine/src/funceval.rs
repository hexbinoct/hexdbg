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
//! Nothing is noted unless a watch is open, so a read outside a request costs nothing and
//! can never lead to a func-eval. A breakpoint condition and a logpoint's holes are a
//! request under `onRequest` and `always` (decided by the user 2026-10-20): the session
//! reads them as it reads a `repl` evaluate, after the callback has returned
//! (`Controller::gates_with_calls`); under `never` they are read with no watch, as before.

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
    /// A `Default` read whose default was a null reference: what an interpreted body then
    /// dereferences, so a `NullReferenceException` it throws may be this read's
    /// ([`threw_null_reference`]).
    pub null: bool,
}

/// Whether a refusal says the interpreted code threw a `NullReferenceException` -- the
/// binder's and the getter's one wording for it ("the call threw ...", "the getter threw
/// ..."). With a doubted static that read as null (`Pending::null`) it is offered as one
/// initializer away rather than refused (`Controller::evaluate_at`): measured 2026-10-24,
/// `small[1]` on a `Dictionary<int, string>` answered "the call threw
/// System.NullReferenceException" under `onRequest` -- `EqualityComparer<int>.Default` is a JIT
/// intrinsic the program never reads as a field, so its initializer never ran and its field
/// is null -- where `always`, which runs the initializer, answers `"one"`. A false sentence
/// about the program; the offer is a true one.
pub(crate) fn threw_null_reference(error: &crate::Error) -> bool {
    let text = error.to_string();
    text.contains(" threw System.NullReferenceException")
}

thread_local! {
    /// The session's func-eval mode, for the one place below the session that words a
    /// refusal by it (`values::static_read_error`). Set by the controller at launch, on the
    /// controller thread, which is the only thread that evaluates; `never` until then.
    static MODE: std::cell::Cell<FuncEvalMode> = const { std::cell::Cell::new(FuncEvalMode::Never) };
    /// A stack of open watches; a note goes to the innermost, and a closing watch hands
    /// its notes to the one outside it.
    static WATCHES: RefCell<Vec<Notes>> = const { RefCell::new(Vec::new()) };
    /// The request's replay (section 8 question 10), while the session has one open.
    static REPLAY: RefCell<Option<Replay>> = const { RefCell::new(None) };
    /// How many [`with_calls`] scopes are open: a call is recorded for a func-eval only
    /// inside one. Rendering opens one only for the code it runs on purpose (step 4: a
    /// `ToString()` override, a `DebuggerDisplay` member, a proxy), never around a plain
    /// read, so a field or a collection view still never becomes a call.
    static CALLS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    /// Whether a value is being rendered for a client (`values::variable`), where step 4
    /// may run code for its presentation. Every other `describe` -- a type name for a
    /// binder's message, a logpoint's text, a condition -- leaves it unset and renders
    /// exactly as before, so none of them can interpret a `ToString` or record a call in
    /// the middle of an evaluation.
    static RENDERING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether what this request's replay records will be made: the session's rounds run
    /// under `Allow::Run` (`always`, or `onRequest` on the user's request). Under an offer the
    /// rounds record and name calls but make none; the one reader that must tell the two apart
    /// is the engine's own allocation of an exception the interpretation threw
    /// ([`makes_calls`]), which is made only where a call into the program is allowed and is
    /// never offered in place of the throw it presents.
    static MAKES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the calls this request's replay records will be made ([`MAKES`]).
pub(crate) fn makes_calls() -> bool {
    MAKES.with(|m| m.get())
}

/// The rest of this request's rounds make nothing (its call budget is spent); the request's
/// [`MakesCalls`] puts the setting back when it ends.
pub(crate) fn stop_making_calls() {
    MAKES.with(|m| m.set(false));
}

/// Set [`MAKES`] for a request's rounds; dropping it puts back what was there.
pub(crate) struct MakesCalls(bool);

impl MakesCalls {
    pub(crate) fn set(on: bool) -> MakesCalls {
        MakesCalls(MAKES.with(|m| m.replace(on)))
    }
}

impl Drop for MakesCalls {
    fn drop(&mut self) {
        MAKES.with(|m| m.set(self.0));
    }
}

/// What one watch collected: the type initializers its reads wanted, and the calls its
/// interpretation could not make itself (their names, in order).
#[derive(Default)]
struct Notes {
    inits: Vec<Pending>,
    calls: Vec<String>,
}

pub(crate) fn set_mode(mode: FuncEvalMode) {
    MODE.with(|m| m.set(mode));
}

pub(crate) fn mode() -> FuncEvalMode {
    MODE.with(|m| m.get())
}

/// Run `f`, and return what it noted along with its result.
pub(crate) fn watch<T>(f: impl FnOnce() -> T) -> (T, Vec<Pending>) {
    let (out, noted, _) = watch_all(f);
    (out, noted)
}

/// [`watch`], and the calls `f` wanted made in the debuggee and could not have yet: the
/// names of the methods, in the order they were met.
pub(crate) fn watch_all<T>(f: impl FnOnce() -> T) -> (T, Vec<Pending>, Vec<String>) {
    WATCHES.with(|w| w.borrow_mut().push(Notes::default()));
    let out = f();
    let noted = WATCHES.with(|w| {
        let mut w = w.borrow_mut();
        let noted = w.pop().unwrap_or_default();
        if let Some(outer) = w.last_mut() {
            outer.inits.extend(noted.inits.iter().cloned());
            outer.calls.extend(noted.calls.iter().cloned());
        }
        noted
    });
    (out, noted.inits, noted.calls)
}

/// Run `f` over an operand C# does **not evaluate** -- the right of a `&&` or `||` that
/// short-circuits, the branch of a `?:` not taken, the right of a `??` whose left has a value
/// (2026-11-02) -- which the fold still reads, for its type alone. No call is made, recorded
/// or offered inside it ([`replaying`] answers false, so a call the interpretation cannot
/// make is refused as under `never`), and what it notes (an initializer, a call) is
/// dropped: it is nobody's request. Until then such an operand was evaluated like any other,
/// and a call it needed was made: `ledger.Reads > 100 && ledger.Best().Value > 0` ran `Best`
/// in the program, which C# never would.
pub(crate) fn not_evaluated<T>(f: impl FnOnce() -> T) -> T {
    let calls = CALLS.with(|c| c.replace(0));
    WATCHES.with(|w| w.borrow_mut().push(Notes::default()));
    let out = f();
    WATCHES.with(|w| {
        w.borrow_mut().pop();
    });
    CALLS.with(|c| c.set(calls));
    out
}

/// Whether anything is listening; a read that would have to do work to know whether it
/// has something to note asks first.
pub(crate) fn watching() -> bool {
    WATCHES.with(|w| !w.borrow().is_empty())
}

/// Run `f` with no watch open: what it reads is nobody's request. The session uses it for
/// the bookkeeping of an event that arrives *during* a func-eval (another thread's
/// breakpoint condition under `never`; in the other modes its gates are deferred until the
/// func-eval is over), whose reads must not become the request's initializers.
pub(crate) fn unwatched<T>(f: impl FnOnce() -> T) -> T {
    let saved = WATCHES.with(|w| std::mem::take(&mut *w.borrow_mut()));
    let calls = CALLS.with(|c| c.replace(0));
    let out = f();
    CALLS.with(|c| c.set(calls));
    WATCHES.with(|w| *w.borrow_mut() = saved);
    out
}

pub(crate) fn note(owner: Owner, why: Why) {
    note_read(owner, why, false);
}

/// [`note`], saying whether a `Default` read was a null reference.
pub(crate) fn note_read(owner: Owner, why: Why, null: bool) {
    WATCHES.with(|w| {
        if let Some(top) = w.borrow_mut().last_mut() {
            top.inits.push(Pending { owner, why, null });
        }
    });
}

fn note_call(name: &str) {
    WATCHES.with(|w| {
        if let Some(top) = w.borrow_mut().last_mut() {
            top.calls.push(name.to_string());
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
pub(crate) fn missing_owner_names(noted: &[Pending], modules: &crate::module::Modules) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    for p in noted.iter().filter(|p| p.why == Why::Missing) {
        if let Some((name, declared)) = owner_identity(&p.owner, modules) {
            if !out.iter().any(|(n, _)| *n == name) {
                out.push((name, declared));
            }
        }
    }
    out
}

/// What a static read the runtime could not answer is waiting on, for "this may need {} first":
/// a type's initializer to run -- or, for a type that declares none (`System.IntPtr`, whose
/// `Zero` the JIT folds so the program never touches it), the type to be initialised, which is
/// when the runtime allocates its statics. Measured 2026-10-25: `Delegate.Target`'s getter
/// reads `IntPtr.Zero`, and the row said "the type initializer of 'nint'", which does not exist.
pub(crate) fn missing_phrase(owners: &[(String, bool)]) -> String {
    let undeclared: Vec<&str> = owners.iter().filter(|(_, d)| !d).map(|(n, _)| n.as_str()).collect();
    if undeclared.is_empty() {
        return format!("{} to run", initializers_phrase(&owners.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>()));
    }
    let quoted = |names: &[&str]| names.iter().map(|n| format!("'{n}'")).collect::<Vec<_>>().join(", ");
    let declared: Vec<&str> = owners.iter().filter(|(_, d)| *d).map(|(n, _)| n.as_str()).collect();
    let none = if undeclared.len() == 1 {
        format!("{} to be initialised (it declares no type initializer; the runtime allocates its statics then)", quoted(&undeclared))
    } else {
        format!("{} to be initialised (they declare no type initializer; the runtime allocates their statics then)", quoted(&undeclared))
    };
    if declared.is_empty() {
        none
    } else {
        format!("{} to run and {none}", initializers_phrase(&declared.iter().map(|n| n.to_string()).collect::<Vec<_>>()))
    }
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

// =========================================================================================
// The second slice: calls the interpreter cannot make, made in the debuggee and replayed
// =========================================================================================
//
// `EVALUATOR.md` section 8 question 10. An initializer's result is a side effect, so the
// first slice runs it and asks again. A call's result is a value the interpreter needs in
// the middle of its loop, and the eval cannot run there: its `Continue` neuters every
// `ICorDebugValue` the interpreter holds, and the interpreter runs inside a closure that
// borrows the stop while the pump needs the controller. So: **replay, not re-entry.** The
// n-th call an evaluation cannot make is recorded here ([`Call`]) and refused; the session
// runs it as a func-eval, keeps the result in a per-request memo keyed by that ordinal
// ([`Answer`]), and runs the evaluation again from the top; this time the n-th call is
// answered from the memo. Interpretation is deterministic and side-effect free, so the
// replay's n-th call is the first run's -- and [`next_call`] checks the method and the
// argument count against the memo entry and refuses on a mismatch rather than trust it.
//
// One call is made per round, the first the memo cannot answer: an evaluation with n calls
// runs n+1 times. Making every recorded call of a run at once would be fewer runs, but a
// listing goes on past a refused row, so a run's second recorded call can be another row's
// -- and once the first is answered, its row may make a call of its own *before* that one,
// and every ordinal after it moves. One per round keeps the ordinals true by construction.

/// One argument of a recorded call, held so it survives the `Continue` its func-eval is: a
/// strong handle for an object, the bytes for a primitive (a non-handle `ICorDebugValue` is
/// neutered by any `Continue`, so none is kept).
#[derive(Clone)]
pub(crate) enum CallArg {
    Object(ComPtr<ICorDebugHandleValue>),
    Null,
    Primitive { et: u32, bytes: Vec<u8> },
    /// A struct the program holds in place -- a local, an argument, a field of an object,
    /// an element (step 5). No handle holds one, so the live value itself is passed: the
    /// runtime reads it at its home when the call is set up (`CordbEval::GatherArgInfo`),
    /// and a value class's `this` is passed *by reference* to that home (`funceval.cpp`:
    /// "the 'this' parameter is always passed by reference"), so a method that mutates its
    /// receiver mutates the program's struct, as the same call in the program would. The
    /// value is valid only until the next `Continue` -- the call's own -- so it is passed in
    /// the round that recorded it and never kept: an escalated frame is recognised later by
    /// `address` (the home; 0 in a register) and the struct's `bytes`.
    InPlace { value: ComPtr<ICorDebugValue>, address: u64, bytes: Vec<u8> },
    /// A string the request made in the program (`ICorDebugEval2::NewStringWithLength`) for
    /// a string the interpretation built: held by the request's string pool, which disposes
    /// it, never by the call.
    Made { text: String, handle: ComPtr<ICorDebugHandleValue> },
    /// A copy of a struct the interpretation holds, boxed in the program for the call
    /// (step 5): a box the request made and holds in its pool (`key` is what a replay knows
    /// the copy by). The runtime unboxes it for a struct parameter or a value class's `this`
    /// (`funceval.cpp`, `BoxFuncEvalArguments`), so the callee sees a copy, as a by-value
    /// struct is in the program.
    Boxed { key: String, handle: ComPtr<ICorDebugHandleValue> },
}

/// A copy of a struct the interpretation holds, to be boxed in the program before a call that
/// takes it (step 5): `ICorDebugEval2::NewParameterizedObjectNoConstructor` on the struct's
/// class allocates a box of its default (measured on 10.0.13: a strong handle whose referent
/// is an `ICorDebugBoxValue`), and its fields are then written one by one through the box's
/// own object value -- no layout is needed, only the field tokens.
pub(crate) struct BoxSpec {
    /// The copy's identity: its type and every field's value, objects by address.
    pub key: String,
    pub class: ComPtr<ICorDebugClass>,
    pub type_args: Vec<ComPtr<ICorDebugType>>,
    pub fields: Vec<FieldWrite>,
}

/// One instance field of a struct copy to write into its box.
pub(crate) struct FieldWrite {
    pub class: ComPtr<ICorDebugClass>,
    pub token: u32,
    pub value: BoxField,
}

pub(crate) enum BoxField {
    /// A number as the evaluation stack holds it, written at the field's own width.
    Number(cil::Value),
    Null,
    /// An object the program holds, by a strong handle the spec owns.
    Object(ComPtr<ICorDebugHandleValue>),
    /// A string the request made, held by its pool.
    Pooled(ComPtr<ICorDebugHandleValue>),
    /// A struct field, written field by field in place inside the box.
    Struct(Vec<FieldWrite>),
}

impl BoxSpec {
    /// Let the handles the spec holds on the program's objects go.
    pub(crate) fn release(self) {
        fn release(fields: &[FieldWrite]) {
            for f in fields {
                match &f.value {
                    BoxField::Object(h) => {
                        let _ = com_call!(h, Dispose);
                    }
                    BoxField::Struct(inner) => release(inner),
                    _ => {}
                }
            }
        }
        release(&self.fields);
    }
}

/// A call the interpreter wanted made in the debuggee, recorded by the first run that
/// reached it and not yet made.
pub(crate) struct Call {
    /// `(module index, MethodDef token)`, what the memo matches a replay's call against.
    pub key: (usize, u32),
    pub name: String,
    pub function: ComPtr<ICorDebugFunction>,
    /// Class type arguments, then method type arguments: `CallParameterizedFunction`'s order.
    pub type_args: Vec<ComPtr<ICorDebugType>>,
    /// `this` first, for an instance method.
    pub args: Vec<CallArg>,
    /// Objects an argument points *into* (an interpreted `fixed` over a string, a field's
    /// or an element's address): pinned for the evaluation, because the interpreter's pin
    /// is only its own and a GC during the call would move them.
    pub pins: Vec<ComPtr<ICorDebugHandleValue>>,
    /// Set when the call is a whole interpreted frame made in the interpretation's place
    /// (step 3, escalation) rather than a call the interpreter met at a leaf.
    pub escalation: Option<Escalation>,
    /// A constructor made with its allocation (`NewParameterizedObject`) though no
    /// interpreted `newobj` was escalated: a `[DebuggerTypeProxy]` the renderer constructs
    /// (step 4). Its answer is the new object, which the program does not hold.
    pub new_object: bool,
}

/// What a replay needs to know a frame it is about to enter is the one an earlier run
/// escalated: where in the call order it was entered, how, and under which instantiation.
#[derive(Clone)]
pub(crate) struct Escalation {
    /// The ordinal the run had reached when it entered the frame. Every call the run made
    /// after that was made *inside* the frame, so the frame's answer replaces them in the
    /// memo (see [`remember_frame`]).
    pub mark: usize,
    pub shape: cil::Shape,
    /// The class and method type arguments, by name: a generic type's methods share one
    /// token across instantiations, and the interpreter's type ids are per run.
    pub inst_names: Vec<String>,
    /// How many of the run's reads of the program had been made when it entered the frame:
    /// the reads after this were made inside it, and a replay that answers the frame whole
    /// does not make them again ([`remember_frame`], [`checked_read`]).
    pub reads_mark: usize,
}

impl Call {
    /// Let every handle the call held go: after its evaluation, or when it is not made.
    pub(crate) fn release(self) {
        release_args(&self.args);
        for pin in &self.pins {
            let _ = com_call!(pin, Dispose);
        }
    }

    /// Let the pins go and keep the arguments: an escalated frame's arguments are what a
    /// replay recognises the frame by, so they live as long as its memo entry.
    pub(crate) fn keep_args(self) -> Vec<CallArg> {
        for pin in &self.pins {
            let _ = com_call!(pin, Dispose);
        }
        self.args
    }
}

fn release_args(args: &[CallArg]) {
    for arg in args {
        if let CallArg::Object(h) = arg {
            let _ = com_call!(h, Dispose);
        }
    }
}

/// What a made call came back with, kept for the rest of the request.
#[derive(Clone)]
pub(crate) enum Answer {
    Void,
    Null,
    /// A strong handle on the object it returned.
    Object(ComPtr<ICorDebugHandleValue>),
    Primitive { et: u32, bytes: Vec<u8> },
    /// It threw: a strong handle on the exception, and its type's name.
    Threw { exception: ComPtr<ICorDebugHandleValue>, type_name: String },
    /// It could not be made, or did not finish: the sentence the replay refuses with.
    Failed(String),
}

struct Entry {
    key: (usize, u32),
    argc: usize,
    name: String,
    answer: Answer,
    /// An escalated frame's identity: how it was entered, its instantiation and its
    /// arguments (handles kept), which a replay checks before answering the frame whole.
    frame: Option<(cil::Shape, Vec<String>, Vec<CallArg>)>,
    /// The answer is an object this request made (a proxy), which nothing in the program
    /// holds: a store into it is not a write to the program.
    made_new: bool,
}

impl Entry {
    fn dispose(&self) {
        dispose_answer(&self.answer);
        if let Some((_, _, args)) = &self.frame {
            release_args(args);
        }
    }
}

#[derive(Default)]
struct Replay {
    memo: Vec<Entry>,
    /// The ordinal the next call of this run takes.
    next: usize,
    /// The first call of this run the memo could not answer.
    pending: Option<Call>,
    /// The strings this request made in the program for strings the interpretation built
    /// (step 5), by their text: a call that takes one is passed the pool's object. Kept for
    /// the whole request -- a type initializer run between rounds does not touch them -- and
    /// equal texts share one object within a request, as `ldstr` literals (interned) do.
    strings: Vec<(String, ComPtr<ICorDebugHandleValue>)>,
    /// A string a call of this run needs and the pool does not have: made before the call,
    /// in a round of its own (it takes the round, as a call does).
    wanted_string: Option<String>,
    /// The boxes this request made for struct copies the interpretation holds (step 5), by
    /// the copy's identity.
    boxes: Vec<(String, ComPtr<ICorDebugHandleValue>)>,
    /// A struct copy a call of this run needs boxed, which the pool does not have.
    wanted_box: Option<BoxSpec>,
    /// The type initializers a read was waiting on have run (or had), and the read still
    /// fails: a `Missing` note no longer closes escalation ([`spend_inits`]).
    inits_spent: bool,
    /// Every read of the program the runs have made, in run order ([`checked_read`]); and
    /// the index the next read of this run takes.
    reads: Vec<ReadMemo>,
    read_next: usize,
}

/// The session ran every initializer this request's reads were waiting on, and a read
/// still fails the same way: what is missing is not an initializer's to supply. Measured
/// 2026-10-20: `CultureInfo.s_currentThreadCulture`, a `[ThreadStatic]`, answers
/// `CORDBG_E_STATIC_VAR_NOT_AVAILABLE` on a thread that has never set it, before and after
/// `CultureInfo`'s initializer runs -- the thread has no storage for it, so the program reads
/// `null` there -- and while the note stood, escalation stayed closed, the request ended on
/// the read's refusal, and every `DateTime.ToString()` (which reaches `CurrentCulture`) was
/// refused. From now on in this request the read's refusal is escalated like any other.
pub(crate) fn spend_inits() -> bool {
    REPLAY.with(|r| {
        r.borrow_mut().as_mut().is_some_and(|replay| {
            let first = !replay.inits_spent;
            replay.inits_spent = true;
            first
        })
    })
}

impl Replay {
    /// Whether this round already has something waiting to be made.
    fn busy(&self) -> bool {
        self.pending.is_some() || self.wanted_string.is_some() || self.wanted_box.is_some()
    }
}

/// The box this request made for a struct copy with this identity, if it has made one.
pub(crate) fn made_box(key: &str) -> Option<ComPtr<ICorDebugHandleValue>> {
    REPLAY.with(|r| r.borrow().as_ref().and_then(|replay| replay.boxes.iter().find(|(k, _)| k == key).map(|(_, h)| h.clone())))
}

/// Ask for a struct copy to be boxed in the program before a call that takes it: the
/// round's one thing to make, when nothing else of this round waits.
pub(crate) fn want_box(spec: BoxSpec) {
    let unkept = REPLAY.with(|r| match r.borrow_mut().as_mut() {
        Some(replay) if !replay.busy() => {
            replay.wanted_box = Some(spec);
            None
        }
        _ => Some(spec),
    });
    if let Some(spec) = unkept {
        spec.release();
    }
}

/// The struct copy the last run wanted boxed, for the session to make.
pub(crate) fn take_wanted_box() -> Option<BoxSpec> {
    REPLAY.with(|r| r.borrow_mut().as_mut().and_then(|replay| replay.wanted_box.take()))
}

/// Keep a box the session made, for the rest of the request.
pub(crate) fn remember_box(key: String, handle: ComPtr<ICorDebugHandleValue>) {
    let unkept = REPLAY.with(|r| match r.borrow_mut().as_mut() {
        Some(replay) => {
            replay.boxes.push((key, handle));
            None
        }
        None => Some(handle),
    });
    if let Some(handle) = unkept {
        let _ = com_call!(handle, Dispose);
    }
}

/// What [`next_call`] found for a call.
pub(crate) enum Next {
    /// Answered from the memo.
    Memo(Answer),
    /// The memo's entry at this ordinal is another call: refuse with this sentence.
    Mismatch(String),
    /// Not made yet. `first`: no earlier call of this run is waiting, so this is the one
    /// to record.
    Unmade { first: bool },
}

/// Whether a call reached here may be recorded for a func-eval: the session has a replay
/// open for this request, a watch is collecting, and the read is one a call may serve
/// ([`with_calls`]). Under `never` (a breakpoint condition or a logpoint included), and while
/// a value is only being rendered, one of the three does not hold and the call is refused
/// exactly as it was before the second slice.
pub(crate) fn replaying() -> bool {
    CALLS.with(|c| c.get() > 0) && watching() && REPLAY.with(|r| r.borrow().is_some())
}

/// Run `f` as a read a call may serve: an evaluation, a property row's getter, a node's
/// value read again. Rendering a value is not one.
pub(crate) fn with_calls<T>(f: impl FnOnce() -> T) -> T {
    CALLS.with(|c| c.set(c.get() + 1));
    let out = f();
    CALLS.with(|c| c.set(c.get().saturating_sub(1)));
    out
}

/// The next call of this run, which takes the next ordinal whatever the answer.
pub(crate) fn next_call(key: (usize, u32), argc: usize, name: &str) -> Next {
    let next = REPLAY.with(|r| {
        let mut r = r.borrow_mut();
        let Some(replay) = r.as_mut() else { return Next::Unmade { first: false } };
        let ordinal = replay.next;
        replay.next += 1;
        match replay.memo.get(ordinal) {
            Some(entry) if entry.key == key && entry.argc == argc => Next::Memo(entry.answer.clone()),
            Some(entry) => Next::Mismatch(format!(
                "the evaluation was run again after '{}' ran in the program, and its call number {} is now '{name}' with {argc} argument(s) where it was '{}' with {}: the run is not the one the answer belongs to, so the call is refused rather than answered with another call's result",
                entry.name,
                ordinal + 1,
                entry.name,
                entry.argc
            )),
            None => Next::Unmade { first: !replay.busy() },
        }
    });
    if matches!(next, Next::Unmade { .. }) {
        note_call(name);
    }
    next
}

/// Keep the call this run could not make, for the session to make.
pub(crate) fn record(call: Call) {
    let refused = REPLAY.with(|r| match r.borrow_mut().as_mut() {
        Some(replay) if !replay.busy() => {
            replay.pending = Some(call);
            None
        }
        _ => Some(call),
    });
    if let Some(call) = refused {
        call.release();
    }
}

/// The session's side of a request's replay: opened for the request, and closed -- every
/// handle the memo holds disposed -- when dropped, after the answer has been read.
pub(crate) struct ReplayGuard {
    opened: bool,
}

impl ReplayGuard {
    pub(crate) fn open() -> ReplayGuard {
        let opened = REPLAY.with(|r| {
            let mut r = r.borrow_mut();
            if r.is_some() {
                return false;
            }
            *r = Some(Replay::default());
            true
        });
        ReplayGuard { opened }
    }
}

impl Drop for ReplayGuard {
    fn drop(&mut self) {
        if !self.opened {
            return;
        }
        if let Some(replay) = REPLAY.with(|r| r.borrow_mut().take()) {
            for entry in &replay.memo {
                entry.dispose();
            }
            if let Some(call) = replay.pending {
                call.release();
            }
            for (_, handle) in replay.strings.iter().chain(replay.boxes.iter()) {
                let _ = com_call!(handle, Dispose);
            }
            if let Some(spec) = replay.wanted_box {
                spec.release();
            }
        }
    }
}

fn dispose_answer(answer: &Answer) {
    if let Answer::Object(h) | Answer::Threw { exception: h, .. } = answer {
        let _ = com_call!(h, Dispose);
    }
}

/// A new run of the evaluation starts: ordinals from 0, nothing pending.
pub(crate) fn replay_round() {
    let stale = REPLAY.with(|r| {
        let mut r = r.borrow_mut();
        let replay = r.as_mut()?;
        replay.next = 0;
        replay.read_next = 0;
        replay.wanted_string = None;
        Some((replay.pending.take(), replay.wanted_box.take()))
    });
    if let Some((call, spec)) = stale {
        if let Some(call) = call {
            call.release();
        }
        if let Some(spec) = spec {
            spec.release();
        }
    }
}

/// The call the last run recorded, for the session to make.
pub(crate) fn take_pending() -> Option<Call> {
    REPLAY.with(|r| r.borrow_mut().as_mut().and_then(|replay| replay.pending.take()))
}

// -----------------------------------------------------------------------------------------
// Step 5: strings made for a call. A string the interpretation built -- an `ldstr` literal,
// a concatenation -- exists nowhere in the program, so a call that takes one could not be
// made (step 3 refused it by name). Making one is `NewStringWithLength`: an allocation that
// writes nothing the program holds. So it is made exactly when, and only when, the call that
// needs it is to be made -- the call's mode decides, and the string never on its own. It
// takes a round of its own (one thing is made a round), and the next round finds it in the
// pool and records the call with it.
// -----------------------------------------------------------------------------------------

/// The object this request made for `text`, if it has made one.
pub(crate) fn made_string(text: &str) -> Option<ComPtr<ICorDebugHandleValue>> {
    REPLAY.with(|r| r.borrow().as_ref().and_then(|replay| replay.strings.iter().find(|(t, _)| t == text).map(|(_, h)| h.clone())))
}

/// Ask for `text` to be made in the program before a call that takes it: the round's one
/// thing to make, when nothing else of this round waits.
pub(crate) fn want_string(text: &str) {
    REPLAY.with(|r| {
        if let Some(replay) = r.borrow_mut().as_mut() {
            if !replay.busy() {
                replay.wanted_string = Some(text.to_string());
            }
        }
    });
}

/// The string the last run wanted made, for the session to make.
pub(crate) fn take_wanted_string() -> Option<String> {
    REPLAY.with(|r| r.borrow_mut().as_mut().and_then(|replay| replay.wanted_string.take()))
}

/// Keep a string the session made, for the rest of the request.
pub(crate) fn remember_string(text: String, handle: ComPtr<ICorDebugHandleValue>) {
    let unkept = REPLAY.with(|r| match r.borrow_mut().as_mut() {
        Some(replay) => {
            replay.strings.push((text, handle));
            None
        }
        None => Some(handle),
    });
    if let Some(handle) = unkept {
        let _ = com_call!(handle, Dispose);
    }
}

/// What a made call answered, at the next ordinal.
pub(crate) fn remember(key: (usize, u32), argc: usize, name: String, answer: Answer, made_new: bool) {
    let unkept = REPLAY.with(|r| match r.borrow_mut().as_mut() {
        Some(replay) => {
            replay.memo.push(Entry { key, argc, name, answer, frame: None, made_new });
            None
        }
        None => Some(answer),
    });
    if let Some(answer) = unkept {
        dispose_answer(&answer);
    }
}

/// Forget every answer: the program has run something else since (a type initializer),
/// and a replay must not be answered from a state that is gone.
pub(crate) fn forget() {
    let gone: Vec<Entry> = REPLAY.with(|r| r.borrow_mut().as_mut().map(|replay| replay.memo.drain(..).collect()).unwrap_or_default());
    for entry in &gone {
        entry.dispose();
    }
}

// -----------------------------------------------------------------------------------------
// Step 3: escalation. A run that refuses inside a frame it could hand to the program records
// that frame -- the nearest enclosing one whose receiver and arguments are all the program's
// own values -- and the session makes it whole; the replay answers the frame at its entry
// and never interprets its body again. The memo, the ordinal check and the handles are the
// leaf calls' own: a frame's entry sits at the ordinal the run had reached when it entered
// the frame, and every leaf answer inside the frame is dropped when the frame's arrives.
// -----------------------------------------------------------------------------------------

/// The ordinal the next call of this run will take, for a frame being entered: what an
/// escalation records as its mark.
pub(crate) fn mark() -> Option<usize> {
    REPLAY.with(|r| r.borrow().as_ref().map(|replay| replay.next))
}

/// Whether a refusal in this run may still be escalated: a call may be recorded for this
/// request (the replay is open, a watch is collecting, a call may serve this read), no
/// other call is waiting to be made this round (one per round, as at the leaf), and no
/// read is waiting on a type initializer, which the session runs first.
pub(crate) fn escalation_open() -> bool {
    let spent = REPLAY.with(|r| r.borrow().as_ref().is_some_and(|replay| replay.inits_spent));
    replaying()
        && REPLAY.with(|r| r.borrow().as_ref().is_some_and(|replay| !replay.busy()))
        && (spent || !WATCHES.with(|w| w.borrow().last().is_some_and(|n| n.inits.iter().any(|p| p.why == Why::Missing))))
}

/// Whether this round already has a call waiting to be made.
pub(crate) fn call_waiting() -> bool {
    replaying() && REPLAY.with(|r| r.borrow().as_ref().is_some_and(|replay| replay.busy()))
}

/// The memo entry at the next ordinal, when it is an escalated frame entered the way this
/// one is: its instantiation and arguments, for the caller to compare with its own.
pub(crate) fn peek_frame(key: (usize, u32), argc: usize, shape: cil::Shape) -> Option<(String, Vec<String>, Vec<CallArg>)> {
    REPLAY.with(|r| {
        let r = r.borrow();
        let replay = r.as_ref()?;
        let entry = replay.memo.get(replay.next)?;
        let (s, names, args) = entry.frame.as_ref()?;
        (entry.key == key && entry.argc == argc && *s == shape).then(|| (entry.name.clone(), names.clone(), args.clone()))
    })
}

/// Take the memo entry [`peek_frame`] showed: the frame is answered whole, at its ordinal.
pub(crate) fn take_frame() -> Option<Answer> {
    REPLAY.with(|r| {
        let mut r = r.borrow_mut();
        let replay = r.as_mut()?;
        let answer = replay.memo.get(replay.next)?.answer.clone();
        replay.next += 1;
        Some(answer)
    })
}

/// The ordinal of the call this run took last -- the one a memo answer just given was made
/// at ([`next_call`], [`take_frame`] advance it before the answer is handed over).
pub(crate) fn last_ordinal() -> Option<usize> {
    REPLAY.with(|r| r.borrow().as_ref().and_then(|replay| replay.next.checked_sub(1)))
}

/// The objects this request's escalated `newobj`s made in the program: fresh, so nothing the
/// program holds reaches them, and a store into one is not a write to the program.
pub(crate) fn made_objects() -> Vec<ComPtr<ICorDebugHandleValue>> {
    REPLAY.with(|r| {
        r.borrow()
            .as_ref()
            .map(|replay| {
                replay
                    .memo
                    .iter()
                    .filter(|e| e.made_new || matches!(e.frame, Some((cil::Shape::NewObject, _, _))))
                    .filter_map(|e| match &e.answer {
                        Answer::Object(h) => Some(h.clone()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    })
}

/// Name a call this run wants made (what an `onRequest` offer shows), for an escalated
/// frame, which does not pass through [`next_call`].
pub(crate) fn wanted(name: &str) {
    note_call(name);
}

/// What an escalated frame answered: every memo entry from its mark on was made inside it
/// and is dropped (a replay never reaches them again), and the frame's answer takes the mark.
pub(crate) fn remember_frame(escalation: Escalation, key: (usize, u32), argc: usize, name: String, args: Vec<CallArg>, answer: Answer) {
    let unkept = REPLAY.with(|r| match r.borrow_mut().as_mut() {
        Some(replay) => {
            let gone: Vec<Entry> = replay.memo.drain(escalation.mark.min(replay.memo.len())..).collect();
            replay.memo.push(Entry {
                key,
                argc,
                name,
                answer,
                frame: Some((escalation.shape, escalation.inst_names, args)),
                made_new: false,
            });
            replay.reads.truncate(escalation.reads_mark);
            Ok(gone)
        }
        None => Err((answer, args)),
    });
    match unkept {
        Ok(gone) => {
            for entry in &gone {
                entry.dispose();
            }
        }
        Err((answer, args)) => {
            dispose_answer(&answer);
            release_args(&args);
        }
    }
}

/// How many reads of the program this run has made: what a frame records on entry.
pub(crate) fn read_mark() -> usize {
    REPLAY.with(|r| r.borrow().as_ref().map_or(0, |replay| replay.read_next))
}

/// A read of the program as a replay remembers it ([`checked_read`]).
#[derive(Clone, Copy)]
struct ReadMemo {
    /// Which read it was: a field by token, an element, a static. Two rounds that disagree
    /// here have taken different paths, and nothing after is compared.
    key: u64,
    /// What it answered (`DebuggeeMemory::fingerprint`).
    print: u64,
    /// It answered the type's default -- a null, a zero, a struct of them.
    default: bool,
}

/// What a replay makes of a read of the program ([`checked_read`]).
pub(crate) enum ReadCheck {
    /// As the round that first made it saw it, or a read no earlier round made.
    Agrees,
    /// Changed from something other than its default: a call made since wrote it.
    Stale,
}

/// One read of the program, checked against the same read in the round that first made it.
///
/// **Why a replay checks its reads** (2026-11-01, found on Jellyfin). A replay runs the
/// evaluation again from the top against the program as it is *now*, after every call made
/// so far. A read the run makes before the point where a later call was made sees what that
/// call left, not what the code being interpreted read -- and the ordinal check does not
/// notice, because the calls still come in the same order. `Request.Headers.Last().Key` made
/// Kestrel's `MoveNext` once a round on the program's enumerator; every replay read `Current`
/// between the memoized calls from the enumerator's final state, and `Last()` answered a pair
/// with a null key. Interpretation is deterministic, so the n-th read of a round is the n-th
/// read of the round before, up to where that one stopped, and each is compared:
///
/// * the same read (`key`) answering the same (`print`): it agrees;
/// * the same read answering something else, where it first answered its **default**: a
///   lazily filled cache (`m_signature ??= ..`, an `AppContext` switch), which a call made
///   since filled. Harmless, and the code now takes another path: nothing after is compared,
///   and the reads from here on are remembered afresh;
/// * the same read answering something else, where it first answered a value: **stale** --
///   the caller refuses (`Ticker._current` 3, then 2; Kestrel's `Current`), and a frame
///   further out that took the collection may be made whole in its place
///   (`DebuggeeMemory::stale_bars`, decision 2a(ii-b), 2026-11-02);
/// * a different read: the round took another path (a static a call cached, a type
///   initializer run between rounds), and nothing after is compared either.
///
/// **Values are not answered from the memo**, only compared: tried first (2026-11-01), a
/// round whose path had drifted handed a remembered pointer-sized number from another read
/// to a call made in the program, and the program died. A static never refuses (`stale`
/// false): statics are where caches live, a call made in the program fills them as a matter
/// of course, and a static read is kept only to notice that the path changed.
pub(crate) fn checked_read(key: u64, print: u64, default: bool, stale_can_refuse: bool) -> ReadCheck {
    if !replaying() {
        return ReadCheck::Agrees;
    }
    REPLAY.with(|r| {
        let mut r = r.borrow_mut();
        let Some(replay) = r.as_mut() else { return ReadCheck::Agrees };
        let index = replay.read_next;
        replay.read_next += 1;
        let now = ReadMemo { key, print, default };
        match replay.reads.get(index).copied() {
            Some(then) if then.key == key && then.print == print => ReadCheck::Agrees,
            Some(then) if then.key == key && !then.default && stale_can_refuse => ReadCheck::Stale,
            Some(_) => {
                replay.reads.truncate(index);
                replay.reads.push(now);
                ReadCheck::Agrees
            }
            None => {
                replay.reads.push(now);
                ReadCheck::Agrees
            }
        }
    })
}

/// Drop every read this request remembers: a type initializer is about to run between rounds,
/// and the next round reads a program the earlier ones did not (`session` calls this). Reads
/// after it are remembered afresh.
pub(crate) fn forget_reads() {
    REPLAY.with(|r| {
        if let Some(replay) = r.borrow_mut().as_mut() {
            replay.reads.clear();
            replay.read_next = 0;
        }
    });
}

/// The name of the call this request made in the program most recently, for a sentence.
pub(crate) fn last_made() -> Option<String> {
    REPLAY.with(|r| r.borrow().as_ref().and_then(|replay| replay.memo.last().map(|e| e.name.clone())))
}

// -----------------------------------------------------------------------------------------
// Step 4: rendering. A listing renders values, and a value's presentation may need program
// code: a `ToString()` override, a `[DebuggerDisplay]` member with a body, a
// `[DebuggerTypeProxy]`. The code is interpreted first, exactly as a getter is, and a call
// is made only where the interpretation refuses (escalation, as for any evaluation). The
// listing is the request's replay: its rows' calls interleave in one ordinal sequence, one
// call a round, and the per-request budget covers them all.
// -----------------------------------------------------------------------------------------

/// Run `f` as a rendering for a client: [`rendering`] answers true inside it, and false
/// again inside any code `f` runs on purpose ([`rendering_code`]).
pub(crate) fn as_rendering<T>(f: impl FnOnce() -> T) -> T {
    let before = RENDERING.with(|r| r.replace(true));
    let out = f();
    RENDERING.with(|r| r.set(before));
    out
}

/// Whether step 4 may run code for this value's presentation: a value rendered for a
/// client, in a mode other than `never` (whose output is the engine's before step 4, byte
/// for byte).
pub(crate) fn rendering() -> bool {
    RENDERING.with(|r| r.get()) && mode() != FuncEvalMode::Never
}

/// Run the code a presentation needs (an interpreted `ToString`, a getter, a proxy's
/// construction): a read a call may serve, and not itself a rendering -- a `describe` the
/// interpreter makes on the way (a type name for a message) must not start another.
pub(crate) fn rendering_code<T>(f: impl FnOnce() -> T) -> T {
    let before = RENDERING.with(|r| r.replace(false));
    let out = with_calls(f);
    RENDERING.with(|r| r.set(before));
    out
}

/// What [`engine_call`] found for a call the engine itself makes (not one the interpreter
/// met): a proxy's construction.
pub(crate) enum EngineCall {
    /// No replay is open for this read, or a call may not serve it: not made.
    Closed,
    /// Made, and answered from the memo.
    Made(Answer),
    /// The memo's entry at this ordinal is another call (the sentence says which).
    Mismatch(String),
    /// Not made yet: recorded for the session to make (or named, when another call of this
    /// round is already waiting).
    Wanted,
}

/// A call the renderer makes itself, through the request's replay like any other: it takes
/// the next ordinal, is answered from the memo when an earlier round made it, and is
/// otherwise recorded (`build`, only when no other call of this round waits) and named.
pub(crate) fn engine_call(key: (usize, u32), argc: usize, name: &str, build: impl FnOnce() -> std::result::Result<Call, String>) -> EngineCall {
    if !replaying() {
        return EngineCall::Closed;
    }
    match next_call(key, argc, name) {
        Next::Memo(answer) => EngineCall::Made(answer),
        Next::Mismatch(why) => EngineCall::Mismatch(why),
        Next::Unmade { first } => {
            if first {
                match build() {
                    Ok(call) => record(call),
                    Err(why) => return EngineCall::Mismatch(why),
                }
            }
            EngineCall::Wanted
        }
    }
}

/// Between a wanted call's name and the store it was seen to make (step 3's writing call,
/// decided by the user 2026-10-20: made under `always`, offered under `onRequest`, never
/// under `never`). Only [`calls_phrase`] reads it.
const WRITES_MARK: char = '\u{1f}';

/// A wanted call's name, carrying the store into the program the interpretation reached
/// inside it (`a store to 'F'`): an offer of a call that writes says so.
pub(crate) fn writing_name(name: &str, store: &str) -> String {
    format!("{name}{WRITES_MARK}{store}")
}

/// One wanted call as an offer names it: `'X'`, or `'X' (which writes to the program: a
/// store to 'F')`.
fn call_phrase(call: &str) -> String {
    match call.split_once(WRITES_MARK) {
        Some((name, store)) => format!("'{name}' (which writes to the program: {store})"),
        None => format!("'{call}'"),
    }
}

/// The phrase a lazy node shows for the calls it would make.
pub(crate) fn calls_phrase(calls: &[String]) -> String {
    let mut names: Vec<&str> = Vec::new();
    for c in calls {
        if !names.contains(&c.as_str()) {
            names.push(c);
        }
    }
    match names.as_slice() {
        [] => "a call".to_string(),
        [one] => format!("a call to {}", call_phrase(one)),
        many => format!("calls to {}", many.iter().map(|n| call_phrase(n)).collect::<Vec<_>>().join(", ")),
    }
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

    /// The replay's bookkeeping, with no debuggee: a call is recordable only inside a
    /// request's replay, a watch and a `with_calls` scope; ordinals restart each round; a
    /// remembered answer is handed back at its ordinal and only to the same call; and a
    /// round reaches the memo's end exactly where the next call is to be made.
    #[test]
    fn the_memo_answers_by_ordinal_and_refuses_another_call() {
        assert!(!with_calls(replaying), "no replay open: nothing is recorded, ever");
        let guard = ReplayGuard::open();
        assert!(!replaying(), "a replay, but no watch and no call scope");
        let ((), _, calls) = watch_all(|| {
            assert!(!replaying(), "a watch, but outside `with_calls` (a value being rendered)");
            with_calls(|| {
                assert!(replaying());
                assert!(matches!(next_call((1, 7), 0, "A"), Next::Unmade { first: true }));
                assert!(matches!(next_call((1, 8), 1, "B"), Next::Unmade { first: true }), "nothing recorded yet, so still the first");
            })
        });
        assert_eq!(calls, vec!["A".to_string(), "B".to_string()]);

        remember((1, 7), 0, "A".into(), Answer::Void, false);
        replay_round();
        let ((), _, calls) = watch_all(|| {
            with_calls(|| {
                assert!(matches!(next_call((1, 7), 0, "A"), Next::Memo(Answer::Void)));
                assert!(matches!(next_call((1, 8), 1, "B"), Next::Unmade { first: true }));
            })
        });
        assert_eq!(calls, vec!["B".to_string()], "only the call the memo could not answer is wanted");

        // The same ordinal, another method -- or the same method with another argument
        // count -- is refused, naming both.
        replay_round();
        watch_all(|| {
            with_calls(|| match next_call((1, 9), 0, "C") {
                Next::Mismatch(why) => assert!(why.contains("call number 1 is now 'C' with 0 argument(s) where it was 'A' with 0"), "{why}"),
                _ => panic!("a different call was answered from the memo"),
            })
        });
        replay_round();
        watch_all(|| with_calls(|| assert!(matches!(next_call((1, 7), 2, "A"), Next::Mismatch(_)))));

        // A failure is an answer too: the replay refuses at that call with it.
        remember((1, 8), 1, "B".into(), Answer::Failed("B did not finish".into()), false);
        replay_round();
        watch_all(|| {
            with_calls(|| {
                assert!(matches!(next_call((1, 7), 0, "A"), Next::Memo(Answer::Void)));
                assert!(matches!(next_call((1, 8), 1, "B"), Next::Memo(Answer::Failed(ref why)) if why == "B did not finish"));
            })
        });
        // A type initializer ran: the program the answers were read from is gone.
        forget();
        replay_round();
        watch_all(|| with_calls(|| assert!(matches!(next_call((1, 7), 0, "A"), Next::Unmade { first: true }))));
        drop(guard);
        assert!(!with_calls(|| watch_all(replaying).0), "closed with the request");
    }

    /// Step 5's bookkeeping: a string wanted for a call is the round's one thing to make --
    /// no call is recorded beside it, nor a second string -- and a new round forgets it.
    #[test]
    fn a_wanted_string_takes_the_round() {
        let _guard = ReplayGuard::open();
        watch_all(|| {
            with_calls(|| {
                assert!(escalation_open());
                want_string("c");
                assert!(!escalation_open() && call_waiting(), "the round is taken");
                want_string("d");
                assert!(matches!(next_call((1, 7), 1, "A"), Next::Unmade { first: false }), "no call is recorded beside it");
            })
        });
        assert_eq!(take_wanted_string().as_deref(), Some("c"), "the first string asked for");
        assert!(made_string("c").is_none(), "not made until the session makes it");
        want_string("e");
        replay_round();
        assert!(take_wanted_string().is_none(), "a new round starts with nothing wanted");
    }

    /// Step 3's bookkeeping: an escalated frame's answer takes the ordinal the run had
    /// reached when it entered the frame, and every answer made inside the frame is dropped
    /// (a replay never reaches them again). A replay sees the frame at its entry, with its
    /// identity, and only a frame entered the same way; the call after it takes the next
    /// ordinal.
    #[test]
    fn an_escalated_frame_replaces_the_calls_made_inside_it() {
        let _guard = ReplayGuard::open();
        watch_all(|| {
            with_calls(|| {
                assert!(escalation_open());
                // Call 0 before the frame, call 1 inside it, both answered.
                assert!(matches!(next_call((1, 7), 0, "Before"), Next::Unmade { first: true }));
            })
        });
        remember((1, 7), 0, "Before".into(), Answer::Void, false);
        replay_round();
        let mark = watch_all(|| {
            with_calls(|| {
                assert!(matches!(next_call((1, 7), 0, "Before"), Next::Memo(Answer::Void)));
                let mark = super::mark().expect("a replay is open");
                assert!(matches!(next_call((1, 8), 0, "Inside"), Next::Unmade { first: true }));
                mark
            })
        })
        .0;
        assert_eq!(mark, 1);
        remember((1, 8), 0, "Inside".into(), Answer::Null, false);
        // The next run refuses inside the frame past `Inside`, and the frame is escalated.
        let frame = Escalation { mark, shape: cil::Shape::Call, inst_names: vec!["int".into()], reads_mark: 0 };
        let args = vec![CallArg::Primitive { et: 0x08, bytes: 3i32.to_le_bytes().to_vec() }];
        remember_frame(frame, (1, 9), 1, "Frame".into(), args, Answer::Primitive { et: 0x08, bytes: 4i32.to_le_bytes().to_vec() });
        replay_round();
        watch_all(|| {
            with_calls(|| {
                assert!(matches!(next_call((1, 7), 0, "Before"), Next::Memo(Answer::Void)));
                assert!(peek_frame((1, 9), 1, cil::Shape::NewObject).is_none(), "entered another way");
                assert!(peek_frame((1, 8), 0, cil::Shape::Call).is_none(), "the call inside the frame is gone");
                let (name, names, held) = peek_frame((1, 9), 1, cil::Shape::Call).expect("the frame, at its mark");
                assert_eq!((name.as_str(), names), ("Frame", vec!["int".to_string()]));
                assert!(matches!(held.as_slice(), [CallArg::Primitive { et: 0x08, .. }]));
                assert!(matches!(take_frame(), Some(Answer::Primitive { .. })));
                assert!(matches!(next_call((1, 10), 0, "After"), Next::Unmade { first: true }));
            })
        });
    }
}
