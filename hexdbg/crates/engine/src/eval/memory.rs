//! [`cil::Memory`] over `ICorDebug`: the half of Phase 3 that touches a running program.
//!
//! The interpreter in `crates/cil` owns no memory and knows nothing about COM. Everything
//! it reads arrives through this file, and everything it *will not* do — allocate, run a
//! `.cctor`, call native code, write — is refused here with a sentence rather than
//! answered with a guess. That asymmetry is the milestone: a getter that this can feed
//! runs with no side effect on the debuggee at all, and one it cannot feed says which rule
//! stopped it.
//!
//! **Three identifier spaces, and they are not interchangeable.**
//!
//! * [`cil::MethodId`] is `(module index, MethodDef token)` packed into a `u64`. A method
//!   is findable from those two alone (`ICorDebugModule::GetFunctionFromToken`), and
//!   packing rather than interning matters because [`Memory::virtual_target`] has to
//!   *construct* ids for overrides it finds by walking a hierarchy, where an intern table
//!   would have nothing to look up.
//! * [`cil::FieldId`] and [`cil::TypeId`] are indices into tables below, because a field
//!   read needs an `ICorDebugClass` and a static read needs an `ICorDebugType` — live COM
//!   objects that no integer can stand in for.
//! * [`cil::Ref`] is an index into [`Frames::handles`] + 1, so `Ref::NULL` stays null.
//!
//! **The handle table is the rooting, not a cache.** Hard-won fact 2 of this project is
//! that COM references must be rooted or the RCW is collected under us; an
//! `ICorDebugValue` is also not an address that can be turned back into a value, so the
//! interpreter's opaque `Ref` has to be backed by something that holds the reference for
//! as long as the evaluation lasts. It is dropped with the evaluation, which is also what
//! keeps these stop-scoped like every other value handle in the engine.

use std::fmt;

use cil::memory::{ArrayOp, Body, Delegate, Entered, FieldId, JitIntrinsic, Made, Memory, MethodId, Resolved, Shape, Token, TypeId};
use cil::value::{Instantiation, Ref, Value};
use icordebug::*;

use csharp_expr::ast::Expr;

use super::primitive::{CsType, CsValue};
use crate::frames::FrameInfo;
use crate::module::{Module, Modules};
use crate::types;
use crate::values;

/// What this implementation refuses or cannot do. Separate from [`crate::Error`] because
/// the interpreter wraps it in `ExecError::Memory` and the wrapping would otherwise hide
/// which of the two layers said no.
#[derive(Debug)]
pub struct MemoryError(pub String);

impl fmt::Display for MemoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<ComError> for MemoryError {
    fn from(e: ComError) -> Self {
        MemoryError(e.to_string())
    }
}

impl From<crate::Error> for MemoryError {
    fn from(e: crate::Error) -> Self {
        MemoryError(e.to_string())
    }
}

type R<T> = std::result::Result<T, MemoryError>;

fn err<T>(message: impl Into<String>) -> R<T> {
    Err(MemoryError(message.into()))
}

/// `(module index, token)` packed into a `MethodId`, and back.
pub(crate) fn method_id(module: usize, token: u32) -> MethodId {
    MethodId(((module as u64) << 32) | u64::from(token))
}

fn unpack(id: MethodId) -> (usize, u32) {
    ((id.0 >> 32) as usize, id.0 as u32)
}

/// A field as a read needs it: which class declares it, and in which module.
struct FieldSlot {
    class: ComPtr<ICorDebugClass>,
    /// The declaring type, for a *static* read. `ICorDebugType::GetStaticFieldValue` is
    /// the generic-aware call and `ICorDebugClass::GetStaticFieldValue` is not, which is
    /// why the type is kept even though the class is what an instance read wants.
    ty: Option<ComPtr<ICorDebugType>>,
    token: u32,
}

const ELEMENT_TYPE_VAR_LOCAL: u32 = ELEMENT_TYPE_VAR;

pub struct DebuggeeMemory<'a> {
    modules: &'a Modules,
    /// Resolves thread- and context-relative statics, exactly as `values.rs` uses it.
    /// Optional because an object expansion has a frame to hand and a detached read may
    /// not; a thread-relative static without one fails in `values.rs` and says so.
    frame: Option<&'a ComPtr<ICorDebugFrame>>,
    handles: Vec<ComPtr<ICorDebugValue>>,
    /// Object address → the handle already given out for it; see `intern`.
    by_address: std::collections::HashMap<u64, Ref>,
    fields: Vec<FieldSlot>,
    /// `(module index, FieldDef token)` -> the one id an *instance* field has, whatever
    /// token named it. A struct copy is a field map (`cil::Value::Struct`), and a `ldfld`
    /// into it has to find the field under whatever token the getter's body used, which is
    /// only stable if the same field is one id. Statics are not deduped: their id carries a
    /// per-instantiation `ICorDebugType`, and two instantiations must not share it.
    field_ids: std::collections::HashMap<(usize, u32), FieldId>,
    types: Vec<ComPtr<ICorDebugType>>,
    /// The debuggee process, for `ReadMemory`; fetched from a module on first use.
    process: Option<ComPtr<ICorDebugProcess>>,
    /// How deep the recursive value walks (`to_stack` -> `read_struct` -> `to_stack`, and
    /// `zero_of`) have gone, so a pathological type -- or a CoreLib body this engine
    /// mishandles -- refuses rather than overflowing the controller thread's stack.
    depth: std::cell::Cell<u32>,
    /// Every func-eval the interpreter asked for and was refused. Kept so the refusal can
    /// name the *first* one — the method that would have had to run — rather than saying
    /// only that something did.
    pub refused: Vec<String>,
    /// M5: the lambdas this evaluation wrote, indexed by what `cil::Value::Lambda` carries.
    /// Owned rather than borrowed because the table outlives the argument list it was built
    /// from and a lambda's AST is a handful of nodes; the alternative is a lifetime on
    /// `Arg`, which every overload-resolution type would have to carry for this one case.
    lambdas: Vec<LambdaBinding>,
    /// The frame a lambda body resolves its *other* names against — the one the user is
    /// stopped at. Separate from `frame` above, which is the raw pointer the value layer
    /// wants: evaluating an AST needs the whole [`FrameInfo`]. Absent for a caller that has
    /// none (a `DebuggerDisplay` getter), and a lambda cannot reach one of those anyway,
    /// because a getter takes no arguments.
    frame_info: Option<&'a FrameInfo>,
    /// Every debuggee address this evaluation handed the interpreter (`address_of`), with
    /// the object it points into. A call made in the debuggee with a pointer among its
    /// arguments pins these for its duration (section 8 question 10).
    addressed: Vec<(u64, Ref)>,
    /// No outer frame is offered any more (section 8 question 10, step 3): one has been taken
    /// or named, or the refusal this evaluation is ending in is final -- a call made in the
    /// program failed or did not finish, a replay's call was not the memo's, the evaluation
    /// needs other threads, or a frame was found to write to the program. A frame enclosing
    /// a call that failed would fail the same way, and one enclosing a store is the store.
    settled: bool,
    /// The exception type a lambda's body threw, from the last `invoke_delegate` that failed
    /// that way, for [`cil::Memory::delegate_threw`] to hand the interpreter (2026-10-26).
    lambda_threw: Option<String>,
    /// The innermost frame offered that could be made only with a string or a box the
    /// request has still to make in the program (step 5), and that prerequisite: passed over
    /// while a frame further out can be made without one, taken when none can (`escalate`).
    deferred: Option<(String, Prerequisite)>,
    /// The objects a call made in the program first handed this run, by the ordinal of that
    /// call: an object the run had not met before a memo answer gave it. What a stale read
    /// asks ([`Self::stale_bars`]): an object a call made *inside* a frame produced is made
    /// afresh when the frame is made whole, where one the run read out of the program is not.
    from_call: std::collections::HashMap<Ref, usize>,
    /// Set by a stale read ([`Self::verified`]): the object whose read went stale, and the
    /// ordinal of the call that first handed it to the run, if one did. While set, a frame is
    /// offered for escalation only if [`Self::stale_bars`] lets it (decision 2a(ii-b),
    /// 2026-11-01): the frame that took the collection, made whole, never the advanced
    /// enumerator.
    stale: Option<(Ref, Option<usize>)>,
    /// Set by the read a `*_unchecked` just made, where what it read is a reference to a
    /// boxed number ([`Self::boxed_number`]): the reference, which the `Memory` method hands
    /// the interpreter once the number itself has been through the replay check.
    boxed: Option<Value>,
    /// Outermost escalation (built 2026-11-02, taken 2026-12-10): an eligible frame
    /// passed over because a frame further out may be made instead -- its name as an offer
    /// shows it, and the call recorded for it when this round may make one. Taken at the
    /// last frame offered if no frame further out was eligible.
    held: Option<(String, Option<crate::funceval::Call>)>,
}

/// A lambda from the expression being evaluated, kept until the interpreted body calls it.
pub(super) struct LambdaBinding {
    /// The parameter names, in order. Their declared types are deliberately absent: the
    /// value the debuggee passes carries its own, and a lambda whose parameter is only used
    /// as a whole value needs no more than that.
    pub parameters: Vec<String>,
    pub body: Expr,
    /// The text the body's spans index into -- the whole expression the user typed, because
    /// that is what the spans were cut from.
    pub source: String,
    /// What the delegate it was passed as returns, as C# spells it once inference has fixed
    /// it (`int?` for `Select(m => m + 1)` over an `int?[]`), read off the delegate's `Invoke`;
    /// `None` where that could not be read. A `U?` is what makes a `T?` answer -- or a `T` one --
    /// go back as the `Nullable<U>` the program's code reads (2026-10-31).
    pub returns: Option<String>,
}

impl<'a> DebuggeeMemory<'a> {
    /// The modules this memory reads through.
    pub(super) fn modules(&self) -> &'a Modules {
        self.modules
    }

    pub fn new(modules: &'a Modules, frame: Option<&'a ComPtr<ICorDebugFrame>>) -> Self {
        DebuggeeMemory {
            modules,
            frame,
            handles: Vec::new(),
            by_address: std::collections::HashMap::new(),
            fields: Vec::new(),
            field_ids: std::collections::HashMap::new(),
            types: Vec::new(),
            process: None,
            depth: std::cell::Cell::new(0),
            refused: Vec::new(),
            lambdas: Vec::new(),
            frame_info: None,
            addressed: Vec::new(),
            settled: false,
            lambda_threw: None,
            deferred: None,
            from_call: std::collections::HashMap::new(),
            stale: None,
            boxed: None,
            held: None,
        }
    }

    /// The reference itself, where a slot of the program's -- a field, an element, a static
    /// -- holds a **box of a number**, read as `value` (2026-11-13).
    ///
    /// Reading unboxes (`peel`), and for a struct that is what the interpreter wants: a copy
    /// it holds by value, boxed again in its own heap where a call dispatches on it. A
    /// number cannot go the same way, because on the evaluation stack a number is not a
    /// reference: `brtrue` on a boxed `0` or `false` took it for null, so
    /// `xs[0]?.ToString()` over the program's `object[] { 0 }` answered as though the
    /// element were null (measured: `Gather.FirstText(pzeros)` "null", the program "0"), and
    /// `x == null` on any boxed number was refused as "comparing a 32-bit integer with an
    /// object reference" (`Gather.Kind(pobjects)`). As a reference it is never null, is
    /// compared by identity, is tested by `isinst` and opened by `unbox.any` against the
    /// type of what it holds (`type_of` reads through the box), and dispatches a `callvirt`
    /// to that type's override.
    fn boxed_number(&mut self, read: &ComPtr<ICorDebugValue>, value: &Value) -> Option<Value> {
        (matches!(value, Value::I32(_) | Value::I64(_) | Value::F(_) | Value::NativeInt(_)) && reference_to_box(read)).then(|| Value::Obj(self.intern(read)))
    }

    /// Ready this memory for the next top-level call of one chain on the same interpreter
    /// heap ([`cil::Interpreter::next_call`]): what one call's escalation decided -- a frame
    /// passed over, a refusal settled, the calls it was refused -- is that call's and not the
    /// next one's. The handles, field and type ids and lambdas stay: the heap's objects name
    /// them.
    pub(super) fn next_call(&mut self) {
        self.refused.clear();
        self.settled = false;
        self.deferred = None;
        self.stale = None;
        self.release_held();
    }

    /// Whether escalation takes the outermost eligible frame for this refusal rather than
    /// the innermost: always (built 2026-11-02 as `wip/outermost-escalation-2026-11-02/`'s
    /// variant "all", taken by the user 2026-12-10; the other variant answered `true` only
    /// for a refusal that is a store, which is what the parameter is for). Made innermost, a frame is made in one round and a frame
    /// enclosing it may be made whole in a later one, so the inner call's effects run twice
    /// or are left half-done: `_appHost.HttpPort` made `ReferenceCountedProviderManager.
    /// GetReference` (in place of `Monitor`'s lock) and then `AppHost.get_HttpPort` whole,
    /// and the first `GetReference`'s count was never released (bench_web, 1 -> 4 after three
    /// evaluations). A writing frame made innermost is the stale read (`countdown.Last()`).
    /// Made outermost, the first escalation makes the frame nearest what was asked, once.
    fn prefers_outermost(_wrote: Option<&str>) -> bool {
        true
    }

    fn release_held(&mut self) {
        if let Some((_, Some(call))) = self.held.take() {
            call.release();
        }
    }

    /// The frame held for a frame further out, taken at the last frame offered because
    /// none further out could be made.
    fn take_held(&mut self) -> bool {
        let Some((named, call)) = self.held.take() else { return false };
        crate::session::trace(|| format!("FuncEval escalation (outermost): no frame further out can be made, so '{named}' is"));
        crate::funceval::wanted(&named);
        if let Some(call) = call {
            crate::funceval::record(call);
        }
        self.settled = true;
        true
    }

    /// [`Memory::read_field`] before its replay check.
    fn read_field_unchecked(&mut self, obj: Ref, field: FieldId) -> R<Value> {
        let value = self.handle(obj)?;
        let slot = self.field_at(field)?;
        let (class, token) = (slot.class.clone(), slot.token);
        let peeled = values::peel(&value)?;
        if peeled.is_null {
            return err(values::NULL_REFERENCE);
        }
        // A string's two fields are not fields ICorDebug will read. A string is an
        // `ICorDebugStringValue`, and `GetFieldValue` answers E_INVALIDARG for its
        // internals, so a body that reads `this.Length` on a real debuggee string stops
        // dead. Both are pure functions of the text already in hand -- the rule
        // `eval::intrinsic` is admitted under. The length is the first thing
        // `String.CompareTo` reads, which is every `SortedList<string, V>` lookup; the first
        // character is what `StartsWith(char)` compares (EVALUATOR.md §8 question 9).
        if let Some(field) = self.string_internal(&class, token) {
            // The length from the runtime, not from the text: a string may hold U+0000,
            // where the text read through `GetString` stops (found 2026-10-19 on a string
            // `FastAllocateString` had just made, all zeros, whose length read as 0).
            if field == StringField::Length {
                if let Ok(s) = peeled.value.cast::<ICorDebugStringValue>() {
                    let mut len = 0u32;
                    if com_call!(s, GetLength, &mut len).is_ok() {
                        return Ok(Value::I32(len as i32));
                    }
                }
            }
            if let Some(text) = values::string_text(&peeled.value)? {
                return Ok(field.of(&text));
            }
        }
        // Not an object with fields at all: an array (or a string) read through a class it is
        // not an instance of -- `Unsafe.As<RawArrayData>(array).Length`, which
        // `Array.LongLength`, `NativeLength` and `ArrayEnumerator.MoveNext` read. The code
        // reinterprets the object as the runtime's own layout; ICorDebug reads an array's
        // elements and length, not fields of a type it is not. Said in words (2026-10-26):
        // it was the cast's bare "QueryInterface failed: E_NOINTERFACE".
        let Ok(object) = peeled.value.cast::<ICorDebugObjectValue>() else {
            // A box of a number, read through its one field: `m_value` of a boxed `int` is
            // the number (`Int32.GetHashCode` is `ldarg.0; ldfld m_value` with the box as
            // `this`), as it is for a number on the stack.
            if reference_to_box(&value) {
                if let number @ (Value::I32(_) | Value::I64(_) | Value::F(_) | Value::NativeInt(_)) = self.to_stack(&value)? {
                    return Ok(number);
                }
            }
            return Err(MemoryError(format!(
                "{}: the code reads the {} as an instance of a type it is not (an 'Unsafe.As' reinterpretation of its memory), and ICorDebug reads no fields of one",
                self.describe_field_read(&class, token, &peeled.ty),
                if values::array_length(&value).ok().flatten().is_some() { "array" } else { "object" }
            )));
        };
        // A failure here is nearly always a field read against a class that does not
        // declare it -- E_INVALIDARG is what `GetFieldValue` answers when the object is not
        // an instance of `class` -- and the bare HRESULT says none of that. Naming the
        // field, the type that declares it and the receiver's runtime type turns an opaque
        // refusal into a diagnosis, which is the whole of ROADMAP section 5's complaint
        // about `error: 0xADDR`.
        let read = match com_get!(object, GetFieldValue => ICorDebugValue, class.as_raw(), token) {
            Ok(read) => read,
            Err(e) => return Err(MemoryError(format!("{}: {e}", self.describe_field_read(&class, token, &peeled.ty)))),
        };
        let value = self.to_stack(&read)?;
        self.boxed = self.boxed_number(&read, &value);
        Ok(value)
    }

    /// [`Memory::read_static`] before its replay check.
    fn read_static_unchecked(&mut self, _ty: TypeId, field: FieldId) -> R<Value> {
        let slot = self.field_at(field)?;
        let token = slot.token;
        let class = slot.class.clone();
        let Some(ty) = slot.ty.clone() else {
            return err("the type declaring this static could not be instantiated, so its storage cannot be found");
        };
        let read = match values::static_field_value(&ty, token, self.frame) {
            Ok(read) => read,
            Err(e) => return Err(MemoryError(format!("{}: {e}", self.describe_static_read(&class, token, &ty)))),
        };
        let value = self.to_stack(&read)?;
        self.boxed = self.boxed_number(&read, &value);
        Ok(value)
    }

    /// [`Memory::unbox`] before its replay check.
    fn unbox_unchecked(&mut self, obj: Ref) -> R<Value> {
        let value = self.handle(obj)?;
        let peeled = values::peel(&value)?;
        if peeled.is_null {
            return err(values::NULL_REFERENCE);
        }
        self.to_stack(&value)
    }

    /// A value just read from the program, checked against the same read in an earlier round
    /// of this request's replay ([`crate::funceval::checked_read`]). Where it changed from a
    /// value (not from its default), a call made since wrote it, and the code being
    /// interpreted would go on from the wrong moment: refused. `key` says which read it is,
    /// `owner` the object read (`None` for a static, which never refuses).
    ///
    /// The refusal is not settled outright (decision 2a(ii-b), 2026-11-01): a frame further
    /// out may be made whole in its place, but only one [`Self::stale_bars`] lets through --
    /// one that does not take the object read, and inside which a call made in the program
    /// produced that object, so that made whole it makes a fresh one rather than running
    /// against the one this evaluation's calls advanced. Where no frame is let through, the
    /// sentence below is the answer, word for word as before.
    fn verified(&mut self, value: Value, key: u64, owner: Option<Ref>, what: impl FnOnce(&mut Self) -> String) -> R<Value> {
        if !crate::funceval::replaying() {
            return Ok(value);
        }
        let (print, default) = self.fingerprint(&value);
        match crate::funceval::checked_read(key, print, default, owner.is_some()) {
            crate::funceval::ReadCheck::Agrees => Ok(value),
            crate::funceval::ReadCheck::Stale => {
                let owner = owner.unwrap_or(Ref::NULL);
                self.stale = Some((owner, self.from_call.get(&owner).copied()));
                let what = what(self);
                let call = crate::funceval::last_made().map(|name| format!(" ('{name}' is the last one made)")).unwrap_or_default();
                err(format!(
                    "{what} was changed by a call this evaluation made in the program after the code read it{call}: run again, the read no longer answers what it did, so the evaluation is refused rather than answered from the wrong moment"
                ))
            }
        }
    }

    /// What a read answered, as a number two rounds can compare, and whether it was the
    /// type's default (a null, a zero, a struct of them). An object counts by what a garbage
    /// collection cannot change -- that it is there, a string's text, an array's length --
    /// and **not by its address**: a call made in the program may collect, and a collection
    /// moves objects. The cost is what this cannot see: a field a call points at another
    /// object (of any type; the type name is not read, for speed).
    fn fingerprint(&mut self, value: &Value) -> (u64, bool) {
        use std::hash::{Hash, Hasher};
        fn feed(memory: &mut DebuggeeMemory<'_>, value: &Value, h: &mut std::collections::hash_map::DefaultHasher) -> bool {
            match value {
                Value::I32(v) => {
                    (0u8, *v).hash(h);
                    *v == 0
                }
                Value::I64(v) => {
                    (1u8, *v).hash(h);
                    *v == 0
                }
                Value::NativeInt(v) => {
                    (2u8, *v).hash(h);
                    *v == 0
                }
                Value::F(v) => {
                    (3u8, v.to_bits()).hash(h);
                    *v == 0.0
                }
                Value::Obj(r) if r.is_null() => {
                    4u8.hash(h);
                    true
                }
                Value::Obj(r) => {
                    5u8.hash(h);
                    if let Ok(value) = memory.handle(*r) {
                        if let Ok(peeled) = values::peel(&value) {
                            if let Ok(Some(text)) = values::string_text(&peeled.value) {
                                text.hash(h);
                            } else if let Ok(Some(length)) = values::array_length(&value) {
                                length.hash(h);
                            }
                        }
                    }
                    false
                }
                Value::Str(text) => {
                    (6u8, text).hash(h);
                    false
                }
                Value::Struct { fields, .. } => {
                    7u8.hash(h);
                    let mut all = true;
                    for (_, field) in fields {
                        all &= feed(memory, field, h);
                    }
                    all
                }
                _ => {
                    8u8.hash(h);
                    false
                }
            }
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let default = feed(self, value, &mut h);
        (h.finish(), default)
    }

    /// The live type behind an id this memory gave out: the type of an object the
    /// interpreter built (`Interpreter::built_type`), which the next link of a chain binds on.
    pub(super) fn live_type(&self, id: TypeId) -> R<ComPtr<ICorDebugType>> {
        self.type_at(id)
    }

    /// The frame a lambda body resolves its free names against. Set only by the call
    /// binder, which is the one caller that can have a lambda among its arguments.
    pub(super) fn with_frame_info(mut self, frame: &'a FrameInfo) -> Self {
        self.frame_info = Some(frame);
        self
    }

    /// Keep a lambda until the body it was passed to calls it, and hand back the index
    /// `cil::Value::Lambda` carries.
    pub(super) fn register_lambda(&mut self, binding: LambdaBinding) -> u32 {
        self.lambdas.push(binding);
        (self.lambdas.len() - 1) as u32
    }

    /// Hand a live value to the interpreter as an opaque `Ref`, rooting it for the
    /// evaluation. A null reference is `Ref::NULL` and takes no slot: the interpreter's own
    /// null checks (`brfalse`, `callvirt`) are written against that, and giving null a
    /// handle would make every one of them read as a live object.
    pub fn intern(&mut self, value: &ComPtr<ICorDebugValue>) -> Ref {
        if values::is_null_reference(value) {
            return Ref::NULL;
        }
        // **One object, one handle.** `ceq` on two `Obj` values compares handles, and a
        // body compares references constantly: `LinkedListNode<T>.Previous` is
        // `prev == null || this == list.head ? null : prev`, and `this` arrived as one
        // handle while `list.head` was read out of a field as another, so the two never
        // compared equal and a node at the head of its list answered with an object
        // where the program has null. The address is the identity the runtime uses, and
        // it is stable for as long as the debuggee is stopped, which is as long as this
        // table lives.
        if let Some(address) = reference_address(value) {
            if let Some(existing) = self.by_address.get(&address) {
                return *existing;
            }
            self.handles.push(value.clone());
            let r = Ref(self.handles.len() as u64);
            self.by_address.insert(address, r);
            return r;
        }
        self.handles.push(value.clone());
        Ref(self.handles.len() as u64)
    }

    pub fn value_of(&self, r: Ref) -> Option<&ComPtr<ICorDebugValue>> {
        if r.is_null() {
            return None;
        }
        self.handles.get(r.0 as usize - 1)
    }

    fn handle(&self, r: Ref) -> R<ComPtr<ICorDebugValue>> {
        match self.value_of(r) {
            Some(v) => Ok(v.clone()),
            None if r.is_null() => err(values::NULL_REFERENCE),
            None => err(format!("the evaluation used a value handle ({}) it was never given", r.0)),
        }
    }

    fn intern_type(&mut self, ty: ComPtr<ICorDebugType>) -> TypeId {
        self.types.push(ty);
        TypeId(self.types.len() as u64 - 1)
    }

    /// An instantiation the interpreter can carry, from the live types it stands for.
    /// The binder builds one from a receiver's type arguments or the ones the user wrote;
    /// the getter from the receiver's alone.
    pub fn instantiation(&mut self, class: &[ComPtr<ICorDebugType>], method: &[ComPtr<ICorDebugType>]) -> Instantiation {
        Instantiation {
            class: class.iter().map(|t| self.intern_type(t.clone())).collect(),
            method: method.iter().map(|t| self.intern_type(t.clone())).collect(),
        }
    }

    /// The live types behind an instantiation, for decoding a signature against it.
    fn instantiation_types(&self, inst: &Instantiation) -> R<(Vec<ComPtr<ICorDebugType>>, Vec<ComPtr<ICorDebugType>>)> {
        let class: R<Vec<_>> = inst.class.iter().map(|id| self.type_at(*id)).collect();
        let method: R<Vec<_>> = inst.method.iter().map(|id| self.type_at(*id)).collect();
        Ok((class?, method?))
    }

    fn type_at(&self, id: TypeId) -> R<ComPtr<ICorDebugType>> {
        self.types
            .get(id.0 as usize)
            .cloned()
            .ok_or_else(|| MemoryError(format!("the evaluation used a type handle ({}) it was never given", id.0)))
    }

    /// A live value as the CLR's evaluation stack would hold it (III.1.1).
    ///
    /// **Everything narrower than 4 bytes widens to `I32`, and that is not a shortcut** —
    /// it is what the stack does, and it is why `byte + byte` is an `int` in IL whatever
    /// C# later says about the result. A reference becomes a handle; a struct is refused
    /// for now rather than copied, because a copy needs the byte layout and §8 question 1
    /// is specific about what those bytes mean.
    pub fn to_stack(&mut self, v: &ComPtr<ICorDebugValue>) -> R<Value> {
        self.depth.set(self.depth.get() + 1);
        if self.depth.get() > 200 {
            self.depth.set(self.depth.get() - 1);
            return err("the value nests deeper than the interpreter follows");
        }
        let out = self.to_stack_inner(v);
        self.depth.set(self.depth.get().saturating_sub(1));
        out
    }

    fn to_stack_inner(&mut self, v: &ComPtr<ICorDebugValue>) -> R<Value> {
        let peeled = values::peel(v)?;
        let et = values::stack_element_type(&peeled, self.modules)?;
        Ok(match et {
            ELEMENT_TYPE_BOOLEAN | ELEMENT_TYPE_I1 | ELEMENT_TYPE_I2 | ELEMENT_TYPE_I4 => {
                Value::I32(values::le_i64(&values::read_generic(&peeled.value)?) as i32)
            }
            ELEMENT_TYPE_CHAR | ELEMENT_TYPE_U1 | ELEMENT_TYPE_U2 | ELEMENT_TYPE_U4 => {
                Value::I32(values::le_u64(&values::read_generic(&peeled.value)?) as u32 as i32)
            }
            ELEMENT_TYPE_I8 | ELEMENT_TYPE_U8 => {
                Value::I64(values::le_i64(&values::read_generic(&peeled.value)?))
            }
            ELEMENT_TYPE_I | ELEMENT_TYPE_U | ELEMENT_TYPE_PTR | ELEMENT_TYPE_FNPTR => {
                Value::NativeInt(values::le_i64(&values::read_generic(&peeled.value)?))
            }
            ELEMENT_TYPE_R4 => {
                let b = values::read_generic(&peeled.value)?;
                Value::F(f32::from_le_bytes(b[..4].try_into().unwrap_or_default()) as f64)
            }
            ELEMENT_TYPE_R8 => {
                let b = values::read_generic(&peeled.value)?;
                Value::F(f64::from_le_bytes(b[..8].try_into().unwrap_or_default()))
            }
            ELEMENT_TYPE_CLASS | ELEMENT_TYPE_OBJECT | ELEMENT_TYPE_STRING | ELEMENT_TYPE_SZARRAY
            | ELEMENT_TYPE_ARRAY => {
                // `peel` dereferenced it; the *original* is the reference, and interning
                // the dereferenced object would lose the null-ness the caller may rely on.
                Value::Obj(self.intern(v))
            }
            ELEMENT_TYPE_VALUETYPE => {
                // A struct on the stack is a *copy we hold* (`EVALUATOR.md` §8 question 1):
                // a field map, in metadata order, read once here and never written back.
                // A getter that mutates it mutates our bytes and the debuggee never sees
                // it, which is netcoredbg#238 made impossible for value receivers by
                // construction. `peel` has already unboxed, so a boxed struct arrives here
                // as its value, which is what a `ldfld` on the box wants.
                self.read_struct(&peeled.value, &peeled.ty)?
            }
            other => return err(format!("a value of element type 0x{other:x} is not read by the interpreter")),
        })
    }

    /// The module a method belongs to, and its metadata token.
    fn method_module(&self, id: MethodId) -> R<(&crate::module::Module, u32)> {
        let (idx, token) = unpack(id);
        let module = self
            .modules
            .get(idx)
            .ok_or_else(|| MemoryError(format!("module {idx} is not loaded")))?;
        Ok((module, token))
    }

    /// `Environment.CurrentManagedThreadId`, an FCall, answered by **reading** the stopped
    /// thread's `Thread._managedThreadId` -- frame, chain, `ICorDebugThread::GetObject`, the
    /// field -- which is what the FCall returns for the thread it runs on, and the thread an
    /// evaluation at this stop would run on.
    ///
    /// **Not an intrinsic, and deliberately not in that list.** The answer is program state,
    /// not a pure function of a value in hand, so `eval::intrinsic`'s rule excludes it;
    /// `EVALUATOR.md` §8 admitted it (2026-09-24) as a named *read* of the debuggee, the
    /// same read the thread list makes for a thread's name. Nothing runs and nothing is
    /// written. It is what every LINQ iterator's base constructor stores (`Iterator<T>()`
    /// records `_threadId`), so `Where`, `Take`, `Select` and `OrderBy` all stopped on it.
    /// `None` for every other method; an error where the stop has no frame or the thread
    /// has no managed `Thread` object yet, which refuses rather than guessing an id.
    /// Whether `method` is declared to return `object` (`Array.InternalGetValue`).
    fn returns_object(&self, method: MethodId) -> bool {
        let Ok((module, token)) = self.method_module(method) else { return false };
        module
            .metadata
            .method_props(token)
            .is_ok_and(|props| types::method_return_type_name(&module.metadata, &props.signature, &[], &[]) == "object")
    }

    fn current_managed_thread_id(&mut self, method: MethodId) -> R<Option<Value>> {
        let (module, token) = self.method_module(method)?;
        let props = module.metadata.method_props(token)?;
        if props.name != "get_CurrentManagedThreadId"
            || module.metadata.type_def_full_name(props.class).ok().as_deref() != Some("System.Environment")
        {
            return Ok(None);
        }
        let Some(frame) = self.frame else {
            return err("Environment.CurrentManagedThreadId is the stopped thread's id, and this evaluation has no stopped frame to take a thread from");
        };
        const WHAT: &str = "Environment.CurrentManagedThreadId is read from the stopped thread's System.Threading.Thread";
        let chain = com_get!(frame, GetChain => ICorDebugChain).map_err(|e| MemoryError(format!("{WHAT}, and the frame's chain could not be read: {e}")))?;
        let thread = com_get!(chain, GetThread => ICorDebugThread).map_err(|e| MemoryError(format!("{WHAT}, and the chain's thread could not be read: {e}")))?;
        let object = com_get!(thread, GetObject => ICorDebugValue)
            .map_err(|e| MemoryError(format!("{WHAT}, and this thread has none the debugger can see: {e}")))?;
        // **The object is often not there.** The runtime makes a thread's
        // `System.Threading.Thread` lazily, the first time something asks for
        // `Thread.CurrentThread`, and the FCall reads the id from the runtime's *native*
        // thread, which ICorDebug does not expose (`ICorDebugThread::GetID` is the OS id).
        // Measured 2026-09-24 on the `linq` corpus: its main thread has none, `GetObject`
        // answers a null reference, and there is no id to read. Refused, rather than
        // guessing one -- "the main thread is 1" is usually true and is not a read.
        let is_null = object.cast::<ICorDebugReferenceValue>().ok().is_some_and(|r| {
            let mut null = 0i32;
            com_call!(r, IsNull, &mut null).is_ok() && null != 0
        });
        if is_null {
            return err(format!(
                "{WHAT}, and this thread has none yet: the runtime makes it only when the program first asks for Thread.CurrentThread, and the id itself lives in the runtime's native thread, which the debugger cannot read"
            ));
        }
        let id = values::member(&object, "_managedThreadId", self.modules, self.frame)
            .map_err(|e| MemoryError(format!("{WHAT}, and its _managedThreadId could not be read: {e}")))?;
        self.to_stack(&id).map(Some)
    }

    fn method_name(&self, id: MethodId) -> String {
        let Ok((module, token)) = self.method_module(id) else { return format!("method 0x{:08x}", id.0 as u32) };
        let Ok(props) = module.metadata.method_props(token) else { return format!("method 0x{token:08x}") };
        match module.metadata.type_def_full_name(props.class) {
            Ok(ty) => format!("{ty}.{}", props.name),
            Err(_) => props.name,
        }
    }

    /// Intern a field found in `module`, with the declaring type where one is known.
    fn intern_field(&mut self, module_idx: usize, class: ComPtr<ICorDebugClass>, ty: Option<ComPtr<ICorDebugType>>, token: u32) -> FieldId {
        // Only an instance field is deduped -- a static's id carries the instantiation its
        // storage belongs to, so two instantiations of one generic type keep two ids.
        //
        // **Which one this is has to be read off the field, not off `ty`.** It was read off
        // `ty` until 2026-09-17, and `ty` is also attached to an *instance* field of a
        // generic type (the FieldDef arm of `resolve` builds it from the running
        // instantiation), so those fields were never deduped: `ldfld hasValue` inside
        // `Nullable<int>.get_HasValue` asked for a different id than the one
        // `zero_of`/`default_of` put in the struct it was reading, and the lookup failed
        // with "reading a field the value type does not have" for valid IL. Statics are
        // unaffected -- they are the case the split exists for.
        let is_static = self
            .modules
            .get(module_idx)
            .and_then(|m| m.metadata.field_props(token).ok())
            .map(|p| p.attrs & fdStatic != 0)
            .unwrap_or(ty.is_some());
        let dedup = !is_static;
        if dedup {
            if let Some(id) = self.field_ids.get(&(module_idx, token)) {
                return *id;
            }
        }
        self.fields.push(FieldSlot { class, ty, token });
        let id = FieldId(self.fields.len() as u64 - 1);
        if dedup {
            self.field_ids.insert((module_idx, token), id);
        }
        id
    }

    /// A `MemberRef` — a method or field of a type declared in *another* module.
    ///
    /// Every CoreLib method a getter calls arrives this way, so M2 could avoid it only
    /// because the getters it ran happened to stay inside their own assembly.
    ///
    /// **The match is by name and by rendered signature, not by signature bytes.** A
    /// signature blob's tokens are scoped to the module that holds it, so the referring
    /// module's bytes for `(string, string)` and the declaring module's bytes for the same
    /// parameters are different sequences naming the same types. Rendering both sides
    /// through `SigReader` puts them in one vocabulary — C#'s type names — which is the
    /// only vocabulary the two modules share.
    fn member_ref(
        &mut self,
        module_idx: usize,
        token: u32,
        class_inst: &[ComPtr<ICorDebugType>],
        method_inst: &[ComPtr<ICorDebugType>],
    ) -> R<Resolved> {
        let module = self
            .modules
            .get(module_idx)
            .ok_or_else(|| MemoryError(format!("module {module_idx} is not loaded")))?;
        let props = module.metadata.member_ref_props(token)?;
        let name = props.name.clone();

        // The parent says which type declares it. A TypeSpec parent is a generic
        // instantiation -- `TestGeneric`2<!0, !1>::test1` from inside that type, or
        // `List<int>::Add` from anywhere -- and C# spells *every* member of a generic type
        // this way, its own included. The type is built under the caller's instantiation
        // and its arguments become the callee's class instantiation, which is §8 question
        // 2's first source: the receiver's own type, with the substitution already done.
        let (owner_idx, owner_module, td, owner_ty, owner_class) = match props.parent >> 24 {
            0x01 | 0x02 => {
                let owner = match props.parent >> 24 {
                    0x01 => module.metadata.type_ref_full_name(props.parent)?,
                    _ => module.metadata.type_def_full_name(props.parent)?,
                };
                let Some((owner_idx, owner_module, td)) = self.modules.find_type(&owner) else {
                    // Measured, not assumed: at `nc-evaluate`'s first stop the debuggee has
                    // three modules loaded and `System.Console.dll` is not among them, so
                    // this sentence is a true statement about the running program.
                    // netcoredbg answers the same call by func-eval, which **loads that
                    // assembly** and writes to the debuggee's stdout to do it --
                    // netcoredbg#238's family, one level further out.
                    return err(format!("the type '{owner}' declaring '{name}' is not loaded in the debuggee"));
                };
                let class = com_get!(owner_module.raw, GetClassFromToken => ICorDebugClass, td)?;
                let ty = parameterized_type(&class, self.modules);
                (owner_idx, owner_module, td, ty, class)
            }
            0x1b => {
                let ty = super::instantiate::type_from_typespec(module, props.parent, class_inst, method_inst, self.modules)?;
                // `int[,]::Get(int, int)` is a method of an *array type*, which has no
                // class and no IL: the runtime implements it. C# emits it for every
                // element read of a multi-dimensional array, and a message that said
                // `GetClass failed: CORDBG_E_CLASS_NOT_LOADED` would be a bare HRESULT
                // about the wrong question.
                let mut et = 0u32;
                com_call!(ty, GetType, &mut et)?;
                if matches!(et, ELEMENT_TYPE_ARRAY | ELEMENT_TYPE_SZARRAY) {
                    // II.14.2: an array type carries `Get`, `Set` and `Address` as
                    // pseudo-methods the runtime provides rather than as IL. `ints2dim[i, j]`
                    // inside a rank-2 indexer is a call to `Get`, which is how every
                    // `twoDimInt[i, j]` in the corpus arrives here.
                    let mut rank = 1u32;
                    if et == ELEMENT_TYPE_ARRAY {
                        com_call!(ty, GetRank, &mut rank)?;
                    }
                    let op = match name.as_str() {
                        "Get" => ArrayOp::Get,
                        "Set" => ArrayOp::Set,
                        "Address" => ArrayOp::Address,
                        _ => {
                            let spelt = types::type_name(&ty, self.modules).unwrap_or_else(|_| "an array".into());
                            return err(format!(
                                "'{name}' is a method of the array type '{spelt}', which the runtime implements without IL"
                            ));
                        }
                    };
                    return Ok(Resolved::ArrayAccessor { op, rank: rank as usize });
                }
                let class = com_get!(ty, GetClass => ICorDebugClass)?;
                let (owner_module, td) = self.modules.for_class(&class)?;
                let owner_idx = self
                    .modules
                    .iter()
                    .find(|(_, m)| std::ptr::eq(*m, owner_module))
                    .map(|(i, _)| i)
                    .ok_or_else(|| MemoryError("the declaring module is not registered".into()))?;
                (owner_idx, owner_module, td, Some(ty), class)
            }
            other => {
                return err(format!(
                    "'{name}' is declared by a token in table 0x{other:02x}, which is not resolved"
                ))
            }
        };
        let owner = owner_module.metadata.type_def_full_name(td)?;

        // A field member ref: its signature starts 0x06 (II.23.2.4).
        if props.signature.first() == Some(&0x06) {
            for fd in owner_module.metadata.enum_fields(td).unwrap_or_default() {
                let Ok(field) = owner_module.metadata.field_props(fd) else { continue };
                if field.name != name {
                    continue;
                }
                return Ok(Resolved::Field(self.intern_field(owner_idx, owner_class, owner_ty, fd)));
            }
            return err(format!("'{owner}' does not declare a field '{name}'"));
        }

        // `Invoke` on a delegate is the runtime's, not a body: answer the operation before
        // scanning for an overload there is no IL behind. Every `match(_items[i])` in
        // `List<T>.Find` arrives here, as a MemberRef parented by `Predicate<!T>`.
        if let Some(resolved) = self.delegate_invoke(owner_module, td, &name, &props.signature) {
            return Ok(resolved);
        }

        // The callee's class instantiation is the owner type's own arguments, which is
        // empty for a non-generic owner and exactly the substituted list for a TypeSpec.
        let owner_args = match &owner_ty {
            Some(ty) => types::type_parameters(ty)?,
            None => Vec::new(),
        };
        let resolved = |this: &mut Self, md: u32| -> Resolved {
            let id = method_id(owner_idx, md);
            if owner_args.is_empty() {
                Resolved::Method(id)
            } else {
                let inst = this.instantiation(&owner_args, &[]);
                Resolved::Instantiated(id, inst)
            }
        };

        let wanted = rendered_params(&module.metadata, &props.signature);
        let mut only_name = None;
        let mut matched = None;
        for md in owner_module.metadata.enum_methods(td).unwrap_or_default() {
            let Ok(candidate) = owner_module.metadata.method_props(md) else { continue };
            if candidate.name != name {
                continue;
            }
            only_name.get_or_insert(md);
            if rendered_params(&owner_module.metadata, &candidate.signature) == wanted {
                matched = Some(md);
                break;
            }
        }
        if let Some(md) = matched {
            return Ok(resolved(self, md));
        }
        // A single same-named method and no signature match is a rendering difference, not
        // an absent method -- a generic parameter spelt `T` on one side and `M0` on the
        // other, most often. Taking it is better than refusing a call that has exactly one
        // possible target, and it cannot silently pick the wrong overload because there is
        // only one.
        match only_name {
            Some(md) => Ok(resolved(self, md)),
            None => err(format!("'{owner}' does not declare a method '{name}' this call could reach")),
        }
    }

    /// A `MethodSpec`: a generic method instantiated over written arguments, `retu<int>`
    /// in the user's expression or `Unsafe.As<RawArrayData>` inside CoreLib. The parent is
    /// a MethodDef or MemberRef and is resolved as one; the blob's arguments are decoded
    /// under the *caller's* instantiation, because `retu<!0>` from inside a generic type
    /// names the caller's own argument.
    fn method_spec(&mut self, module_idx: usize, token: u32, scope: MethodId, inst: &Instantiation) -> R<Resolved> {
        let module = self
            .modules
            .get(module_idx)
            .ok_or_else(|| MemoryError(format!("module {module_idx} is not loaded")))?;
        let (parent, blob) = module.metadata.method_spec_props(token)?;
        let (class_inst, method_inst) = self.instantiation_types(inst)?;
        // II.23.2.15: GENRICINST (0x0A), then the count, then the types.
        let mut pos = 1usize;
        let count = types::compressed_at(&blob, &mut pos)
            .ok_or_else(|| MemoryError("a MethodSpec has no argument count".into()))?;
        let mut args = Vec::with_capacity(count as usize);
        for _ in 0..count {
            args.push(super::instantiate::type_from_sig(module, &blob, &mut pos, &class_inst, &method_inst, self.modules)?);
        }
        let (method, class) = match self.resolve(Token(parent), scope, inst)? {
            Resolved::Method(m) => (m, Vec::new()),
            Resolved::Instantiated(m, i) => (m, i.class),
            other => return err(format!("a MethodSpec's parent resolved to {other:?}, not a method")),
        };
        let method_ids: Vec<TypeId> = args.into_iter().map(|t| self.intern_type(t)).collect();
        Ok(Resolved::Instantiated(method, Instantiation { class, method: method_ids }))
    }

    /// The characters of a string value, whether it is one we built or one the debuggee
    /// holds. `None` when the value is not a string at all, which is how an intrinsic
    /// declines a call it cannot answer rather than answering it wrongly.
    fn text_of(&mut self, value: &Value) -> R<Option<String>> {
        match value {
            Value::Str(s) => Ok(Some(s.clone())),
            Value::Obj(r) if r.is_null() => Ok(None),
            Value::Obj(r) => {
                let live = self.handle(*r)?;
                Ok(values::string_text(&live)?)
            }
            _ => Ok(None),
        }
    }

    /// Which of `System.String`'s two instance fields this is, or `None` when it is some
    /// other field of some other type.
    fn string_internal(&self, class: &ComPtr<ICorDebugClass>, token: u32) -> Option<StringField> {
        let (module, td) = self.modules.for_class(class).ok()?;
        if module.metadata.type_def_full_name(td).ok().as_deref() != Some("System.String") {
            return None;
        }
        StringField::named(&module.metadata.field_props(token).ok()?.name)
    }

    /// "reading 'Ns.Type.field' (declared by 'Ns.Type') on a 'Ns.Other'" -- what a failed
    /// field read was actually asking for. Every part is best-effort: this runs on a path
    /// that has already failed, and a refusal that cannot name something must still be a
    /// refusal rather than a second error.
    fn describe_field_read(&self, class: &ComPtr<ICorDebugClass>, token: u32, receiver: &ComPtr<ICorDebugType>) -> String {
        let declared = match self.modules.for_class(class) {
            Ok((module, td)) => {
                let owner = module.metadata.type_def_full_name(td).unwrap_or_else(|_| "an unnamed type".into());
                let name = module.metadata.field_props(token).map(|f| f.name).unwrap_or_else(|_| format!("field 0x{token:08x}"));
                format!("'{}.{name}' declared by '{owner}'", types::strip_arity(&owner))
            }
            Err(_) => format!("field 0x{token:08x} of a class this engine cannot name"),
        };
        let on = types::type_name(receiver, self.modules).unwrap_or_else(|_| "a value of an unnamed type".into());
        format!("reading {declared} on a '{on}' failed")
    }

    /// The same, for a static: "reading the static 'Ns.Type.field' declared by 'Ns.Type' on
    /// 'Ns.Type<int>'". The instantiation is the half the declaring type cannot give and the
    /// half that decides the answer -- `EqualityComparer<int>` and `EqualityComparer<MyInt>`
    /// are separate storage and fail separately -- which is exactly what turned the
    /// `dictis[...]` divergence from a mystery into a diagnosis, under a throwaway patch that
    /// should not have been thrown away.
    fn describe_static_read(&self, class: &ComPtr<ICorDebugClass>, token: u32, ty: &ComPtr<ICorDebugType>) -> String {
        let declared = match self.modules.for_class(class) {
            Ok((module, td)) => {
                let owner = module.metadata.type_def_full_name(td).unwrap_or_else(|_| "an unnamed type".into());
                let name = module.metadata.field_props(token).map(|f| f.name).unwrap_or_else(|_| format!("field 0x{token:08x}"));
                format!("'{}.{name}' declared by '{owner}'", types::strip_arity(&owner))
            }
            Err(_) => format!("field 0x{token:08x} of a class this engine cannot name"),
        };
        let on = types::type_name(ty, self.modules).unwrap_or_else(|_| "a type this engine cannot name".into());
        format!("reading the static {declared} on '{on}' failed")
    }

    /// `Invoke` on a delegate type, if that is what this method is.
    ///
    /// C# compiles `match(x)` inside `List<T>.Find` to a `callvirt` on
    /// `Predicate<T>::Invoke`, which the **runtime** provides: there is no IL body, so
    /// without this the call lands in [`Memory::call_out`] and is refused as a func-eval.
    /// Recognising it belongs on this side because this is the side that can see the base
    /// chain; `cil` is told only that the token is an operation, the way
    /// [`Resolved::ArrayAccessor`] already is.
    ///
    /// **The test is the base chain, not the name.** A method called `Invoke` on an
    /// ordinary class is an ordinary method with a body to enter, and answering
    /// `DelegateInvoke` for it would hand the interpreter's own stack to the wrong
    /// mechanism.
    ///
    /// The signature is the *call site's*, which is what is on the stack: `arguments`
    /// counts `this` because [`types::method_arg_count`] reads `HASTHIS`, and that is the
    /// same count [`Body::arguments`] carries for a real body.
    fn delegate_invoke(&self, module: &Module, td: u32, name: &str, signature: &[u8]) -> Option<Resolved> {
        if name != "Invoke" || !derives_from_delegate(module, td) {
            return None;
        }
        Some(Resolved::DelegateInvoke {
            arguments: types::method_arg_count(signature)?,
            returns_value: !types::returns_void(signature),
        })
    }

    /// A value the debuggee passed to a lambda, bound the two ways the body can use it: as
    /// the C# primitive the fold computes with, and as the live value a chain like `p.Age`
    /// walks from ([`super::LambdaArg`]).
    ///
    /// **The stack type is all that arrives for a primitive, and III.1.1 is why that is a
    /// limit worth stating.** The CLR widens `bool`, `char`, `byte` and `short` all to int32
    /// before a call, so an element of a `List<bool>` reaches here as `I32(1)` and is read as
    /// the `int` 1. Only the delegate's own `Invoke` signature could say otherwise, and
    /// carrying it through is the increment this wants when a corpus row asks: `b => b`
    /// then **refuses** in the fold, because an `int` is not a condition, rather than
    /// answering something wrong. A live object is read through the value layer instead and
    /// has its real type, which is why `List<string>` and `List<Person>` need none of this.
    ///
    /// Nothing is refused here: a parameter the body never reads through must not stop the
    /// call, so a value with neither reading is bound as such and the *use* is refused.
    fn lambda_arg(&mut self, name: &str, value: &Value) -> R<super::LambdaArg> {
        let computed = |read: CsValue| super::LambdaArg {
            name: name.to_string(),
            type_name: read.ty().name().to_string(),
            value: Some(read),
            live: None,
            copy: None,
        };
        // A `decimal` arrives as what the interpreter holds every decimal as: a struct copy
        // of `System.Decimal`'s three fields. It is a C# primitive for the fold, as a decimal
        // local is (`primitive_of`), so `p => p > 2` binds C#'s decimal comparison over the
        // converted literal. Until 2026-10-26 it fell to the last arm below and was read
        // only through members, which a decimal has none of to ask.
        if let Some(d) = self.decimal_of(value) {
            return Ok(computed(CsValue::Decimal(d)));
        }
        Ok(match value {
            Value::I32(v) => computed(CsValue::Int(*v)),
            Value::I64(v) => computed(CsValue::Long(*v)),
            Value::F(v) => computed(CsValue::Double(*v)),
            Value::Str(s) => computed(CsValue::String(s.clone())),
            Value::Obj(r) if r.is_null() => super::LambdaArg {
                name: name.to_string(),
                type_name: "null".to_string(),
                value: Some(CsValue::Null),
                live: None,
                copy: None,
            },
            Value::Obj(_) => {
                let live = self.handle_of(value)?;
                let Some(frame) = self.frame_info else {
                    return err("a lambda cannot be called from an evaluation that has no frame");
                };
                let type_name = values::describe(&live, self.modules, Some(&frame.frame))
                    .map(|d| d.type_name)
                    .unwrap_or_else(|_| "an unnamed type".into());
                super::LambdaArg {
                    name: name.to_string(),
                    value: super::primitive_of(&live, self.modules, frame),
                    live: Some(live),
                    type_name,
                    copy: None,
                }
            }
            // Any other struct -- `DateTime`, a user's struct, an `int?` -- is a copy only the
            // interpretation holds, with neither reading; the refusal names its type, which
            // read "holds a 'a value type held by value'" until 2026-10-26.
            other => {
                let named = match other {
                    Value::Struct { ty, .. } => self.type_at(*ty).ok().and_then(|t| types::type_name(&t, self.modules).ok()),
                    _ => None,
                };
                // A `T?` (2026-10-26): its value, or `Null`, under `T?` -- the lifted operand
                // the fold's lifted rules take (`eval::lifted_parameter`); `m` over an `int?[]`.
                let value = match (named.as_deref().and_then(|n| n.strip_suffix('?')), self.nullable_is_null(other), other) {
                    (Some(_), Some(true), _) => Some(CsValue::Null),
                    (Some(inner), Some(false), Value::Struct { fields, .. }) => self
                        .struct_field_named(fields, "value")
                        .and_then(|v| super::getter::narrow(v, inner).or_else(|| self.decimal_of(v).map(CsValue::Decimal))),
                    _ => None,
                };
                // Any other struct (2026-10-26) -- `DateTime`, a user's struct -- is the copy
                // it is (`values::StructCopy`), read as a computed struct's members already are:
                // a field from the copy, a property's getter interpreted against it
                // (`getter::copy_member`), and passed on to a call or an operator as a copy. It
                // is read-only, as every copy is; nothing is made in the program for it.
                // A `T?` keeps its copy beside the lifted reading (2026-10-31): the operators take
                // the value, and any member but `HasValue`/`Value`/`GetValueOrDefault` --
                // `m.ToString()`, `m.Equals(4)`, `m.Value.CompareTo(5)` -- is `Nullable<T>`'s
                // own, interpreted against the copy as any struct copy's is.
                let copy = match (&value, other) {
                    (None, Value::Struct { .. }) if !named.as_deref().is_some_and(|n| n.ends_with('?')) => self.struct_copy(other).ok().flatten(),
                    (Some(_), Value::Struct { .. }) => self.struct_copy(other).ok().flatten().filter(|c| c.nullable),
                    _ => None,
                };
                super::LambdaArg {
                    name: name.to_string(),
                    type_name: named.unwrap_or_else(|| other.kind().describe().to_string()),
                    value,
                    live: None,
                    copy,
                }
            }
        })
    }

    /// The live value behind an `Obj`, for a caller holding the stack value rather than the
    /// `Ref`.
    fn handle_of(&mut self, value: &Value) -> R<ComPtr<ICorDebugValue>> {
        match value {
            Value::Obj(r) => self.handle(*r),
            other => err(format!("{} is not an object reference", other.kind().describe())),
        }
    }

    fn field_at(&self, id: FieldId) -> R<&FieldSlot> {
        self.fields
            .get(id.0 as usize)
            .ok_or_else(|| MemoryError(format!("the evaluation used a field handle ({}) it was never given", id.0)))
    }
}

/// `System.String`'s instance fields, each answered from the text in hand rather than read,
/// because ICorDebug refuses to read either out of a string (EVALUATOR.md §8 question 9).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StringField {
    /// `_stringLength`: **in UTF-16 code units**, because that is what the CLR's `Length`
    /// counts and it is not what a Rust `String`'s `len()` returns. A corpus that asks about
    /// non-English strings (`nc-evalnotenglish`) is exactly where the difference shows.
    Length,
    /// `_firstChar`: the first UTF-16 code unit, and `'\0'` for the empty string, whose
    /// first character is the terminator every CLR string carries.
    FirstChar,
}

impl StringField {
    fn named(name: &str) -> Option<Self> {
        match name {
            "_stringLength" => Some(Self::Length),
            "_firstChar" => Some(Self::FirstChar),
            _ => None,
        }
    }

    /// The field's value as the evaluation stack holds it: a `char` widens to `int32`.
    fn of(self, text: &str) -> Value {
        match self {
            Self::Length => Value::I32(text.encode_utf16().count() as i32),
            Self::FirstChar => Value::I32(i32::from(text.encode_utf16().next().unwrap_or(0))),
        }
    }
}

impl Memory for DebuggeeMemory<'_> {
    type Error = MemoryError;

    fn read_field(&mut self, obj: Ref, field: FieldId) -> R<Value> {
        self.boxed = None;
        let value = self.read_field_unchecked(obj, field)?;
        let boxed = self.boxed.take();
        let key = u64::from(self.field_at(field)?.token);
        let checked = self.verified(value, key, Some(obj), |m| format!("'{}'", m.describe_field(field)))?;
        Ok(boxed.unwrap_or(checked))
    }

    /// §8 question 1: an evaluation never writes back, ever. A `stfld` reached here is a
    /// getter mutating the object it was asked about, which is netcoredbg#238 exactly.
    fn write_field(&mut self, _obj: Ref, _field: FieldId, _value: Value) -> R<()> {
        err("an evaluation does not write to the debuggee; the interpreter reached a field store")
    }

    fn read_element(&mut self, array: Ref, index: &[u32]) -> R<Value> {
        let value = self.handle(array)?;
        let element = values::array_element_at(&value, index, self.modules)?;
        let read = self.to_stack(&element)?;
        let boxed = self.boxed_number(&element, &read);
        let key = (0xe1 << 56) | u64::from(index.first().copied().unwrap_or(0));
        let checked = self.verified(read, key, Some(array), |_| "an element of an array the program holds".to_string())?;
        Ok(boxed.unwrap_or(checked))
    }

    fn write_element(&mut self, _array: Ref, _index: &[u32], _value: Value) -> R<()> {
        err("an evaluation does not write to the debuggee; the interpreter reached an element store")
    }

    fn array_length(&mut self, array: Ref) -> R<u32> {
        let value = self.handle(array)?;
        values::array_length(&value)?
            .ok_or_else(|| MemoryError("the value being indexed is not an array".into()))
    }

    /// §8 question 3: read the storage, never run the initializer.
    ///
    /// `GetStaticFieldValue` reads what is there. Where the type has not been loaded it
    /// fails, and `values.rs` already turns that HRESULT into the sentence that says so —
    /// which is a true statement about the program as it is, where forcing the `.cctor` to
    /// get the "expected" answer would be a true statement about a program the debugger
    /// modified.
    ///
    /// A failure here is named the way `read_field`'s is, and for a stronger reason: the
    /// static being read is one the *interpreter* reached inside a CoreLib body, so unlike
    /// the chain walk's statics there is nothing in the user's expression that says which
    /// field this was.
    fn read_static(&mut self, ty: TypeId, field: FieldId) -> R<Value> {
        self.boxed = None;
        let value = self.read_static_unchecked(ty, field)?;
        let boxed = self.boxed.take();
        let key = (0x5 << 56) | u64::from(self.field_at(field)?.token);
        let checked = self.verified(value, key, None, |m| format!("the static '{}'", m.describe_field(field)))?;
        Ok(boxed.unwrap_or(checked))
    }

    /// The IL of a method, and enough of its shape to run it.
    ///
    /// An empty `il` is this implementation telling the interpreter "no IL here" — a native
    /// method, an internal call — which routes the call to [`Memory::call_out`]. The
    /// argument count is filled in either way, because it is what says how many values the
    /// call takes off the stack.
    fn method_body(&mut self, method: MethodId, _inst: &Instantiation) -> R<Body> {
        let (module, token) = self.method_module(method)?;
        let props = module.metadata.method_props(token)?;
        let arguments = types::method_arg_count(&props.signature)
            .ok_or_else(|| MemoryError(format!("the signature of {} could not be read", props.name)))?;
        let arguments = vec![TypeId(0); arguments];

        let function = module.function(token)?;
        let Ok(code) = com_get!(function, GetILCode => ICorDebugCode) else {
            return Ok(Body { arguments, ..Body::default() });
        };
        let mut size = 0u32;
        com_call!(code, GetSize, &mut size)?;
        if size == 0 {
            return Ok(Body { arguments, ..Body::default() });
        }
        let mut il = vec![0u8; size as usize];
        let mut read = 0u32;
        com_call!(code, GetCode, 0, size, size, il.as_mut_ptr(), &mut read)?;
        il.truncate(read as usize);

        // **A JIT placeholder, refused before it can run.** Most of `Unsafe`'s methods are
        // `[Intrinsic]` with the IL body `throw new PlatformNotSupportedException();` and a
        // comment giving the real IL (and `RuntimeHelpers.IsBitwiseEquatable<T>`, which every
        // `List<int>.Contains` reaches, throws `InvalidOperationException` the same way):
        // the runtime replaces the body when it compiles the
        // method, so the IL ICorDebug hands back is not what runs. Before §8 question 8 the
        // `newobj` in it was refused as an allocation, which happened to stop the right place
        // for the wrong reason; with a local heap the exception is *built*, and the
        // evaluation would go on to answer "threw PlatformNotSupportedException" for
        // `dict[key]` -- `Dictionary`'s indexer ends in `Unsafe.IsNullRef`, which calls
        // `AsPointer`. Measured 2026-09-23: only an unrelated `System.SR` read stood between
        // that wrong answer and a reader. `CLAUDE.md`'s rule: refuse and say so, do not
        // reimplement what the JIT would have done.
        //
        // The refusal rides on the body and the interpreter makes it after asking
        // `intrinsic`, which answers the two §8 admitted (2026-09-24): `Unsafe.IsNullRef` and
        // `Unsafe.As<T>(object)`. Every other placeholder, and those two whenever the
        // intrinsic declines, is refused exactly as before.
        let placeholder = jit_placeholder(module, token, &il).map(|thrown| {
            let name = self.method_name(method);
            format!(
                "the IL body of '{name}' is a placeholder the runtime replaces when it compiles the \
                 method (it only throws {thrown}), so there is nothing here to interpret"
            )
        });

        // The exception clauses, which `GetCode` does not return: they follow the code in the
        // same body, so they are read from the image at the method's RVA. A placeholder never
        // runs and is not read. **Unreadable clauses are an error, never an empty table**:
        // a body run without them would skip every `finally` and report as thrown an
        // exception the program catches.
        let exception_regions = match placeholder {
            Some(_) => Vec::new(),
            None => module.exception_regions(token, props.rva, il.len()).map(|r| r.as_ref().clone()).map_err(|e| {
                let name = self.method_name(method);
                MemoryError(format!("the exception clauses of '{name}' could not be read: {e}"))
            })?,
        };

        // The locals: `GetLocalVarSigToken` names the blob, the blob says how many there
        // are, and the count is all the interpreter wants -- a slot is `None` until a store
        // gives it a stack type, so nothing here has to decode a local's declared type.
        let mut sig_token = 0u32;
        let locals = match com_call!(function, GetLocalVarSigToken, &mut sig_token) {
            Ok(()) if sig_token & 0x00ff_ffff != 0 => {
                let blob = module.metadata.sig_from_token(sig_token)?;
                types::local_count(&blob).unwrap_or(0)
            }
            _ => 0,
        };

        Ok(Body {
            il,
            max_stack: 0,
            locals: vec![TypeId(0); locals],
            // ICorDebug does not surface the method body header's flags, so `.locals init`
            // cannot be read back here. C# emits it for every method without
            // `[SkipLocalsInit]`, and the only behaviour that turns on it is what a read of
            // an *unwritten* local does -- which valid C# never emits, because definite
            // assignment is a compile-time rule. Recorded rather than hidden: if this is
            // ever wrong, it is wrong for a body no C# compiler produced.
            init_locals: true,
            exception_regions,
            arguments,
            placeholder,
            // The header's own flag, read from the image with the clauses above: what a
            // `stackalloc` buffer holds before anything is written to it (zeros, or whatever
            // the stack held -- CoreLib skips the zeroing).
            zeroes_localloc: module.zeroes_localloc(token),
        })
    }

    /// A metadata token, resolved in the module that owns the body being run.
    ///
    /// **Tokens are module-scoped**, which is why `scope` is a method rather than a module:
    /// the same `0x0A000001` means different things in two assemblies, and a getter called
    /// from another getter may be in a different one.
    fn resolve(&mut self, token: Token, scope: MethodId, inst: &Instantiation) -> R<Resolved> {
        let (module_idx, scope_token) = unpack(scope);
        let (module, _) = self.method_module(scope)?;
        let table = token.0 >> 24;
        match table {
            // FieldDef: the field is in this module, and its declaring type is a TypeDef.
            0x04 => {
                let props = module.metadata.field_props(token.0)?;
                let class = com_get!(module.raw, GetClassFromToken => ICorDebugClass, props.class)?;
                // A non-generic type's `ICorDebugType` comes from its class with no
                // arguments. A generic one is normally reached through a TypeSpec-parented
                // MemberRef instead, which carries the arguments; the one case a bare
                // FieldDef names a generic type's field is the body's own type, whose
                // arguments are the running instantiation's. Anything else is left absent,
                // and a *static* read of it refuses by name rather than defaulting (§8
                // question 2). An instance read does not need it.
                let ty = match parameterized_type(&class, self.modules) {
                    Some(ty) => Some(ty),
                    None => {
                        let own = module.metadata.method_props(scope_token).map(|p| p.class == props.class).unwrap_or(false);
                        let (class_inst, _) = self.instantiation_types(inst)?;
                        if own && !class_inst.is_empty() {
                            super::instantiate::instantiate(&class, &class_inst, self.modules).ok()
                        } else {
                            None
                        }
                    }
                };
                Ok(Resolved::Field(self.intern_field(module_idx, class, ty, token.0)))
            }
            // MethodDef: a method of this module -- unless it is a delegate's `Invoke`,
            // which is how a delegate the debuggee itself declares is called from the
            // module that declares it (`nc-asynclambdaevaluate`'s `Lambda1` is one).
            0x06 => {
                let props = module.metadata.method_props(token.0)?;
                match self.delegate_invoke(module, props.class, &props.name, &props.signature) {
                    Some(resolved) => Ok(resolved),
                    None => Ok(Resolved::Method(method_id(module_idx, token.0))),
                }
            }
            // TypeDef / TypeRef.
            0x02 | 0x01 => {
                let (_, class) = super::instantiate::class_of_token(module, token.0, self.modules)?;
                let ty = parameterized_type(&class, self.modules)
                    .ok_or_else(|| MemoryError("that type is generic, and its instantiation is not known here".into()))?;
                Ok(Resolved::Type(self.intern_type(ty)))
            }
            // A TypeSpec: a type written with arguments, decoded under the running
            // instantiation so `!0` means what the caller's caller said it meant.
            0x1b => {
                let (class_inst, method_inst) = self.instantiation_types(inst)?;
                let ty = super::instantiate::type_from_typespec(module, token.0, &class_inst, &method_inst, self.modules)?;
                Ok(Resolved::Type(self.intern_type(ty)))
            }
            // A user string: handed over already read, because materialising a
            // `System.String` in the debuggee is an allocation and we do not allocate.
            0x70 => {
                let text = module.metadata.user_string(token.0)?;
                Ok(Resolved::String(text))
            }
            // A MemberRef names a member of another module, or of a generic instantiation
            // of a type in any module: resolved by name across the modules the runtime has
            // loaded (`member_ref` above).
            0x0a => {
                let (class_inst, method_inst) = self.instantiation_types(inst)?;
                self.member_ref(module_idx, token.0, &class_inst, &method_inst)
            }
            0x2b => self.method_spec(module_idx, token.0, scope, inst),
            other => err(format!("a token in table 0x{other:02x} is not resolved")),
        }
    }

    fn type_of(&mut self, obj: Ref) -> R<TypeId> {
        let value = self.handle(obj)?;
        let peeled = values::peel(&value)?;
        Ok(self.intern_type(peeled.ty))
    }

    fn is_assignable(&mut self, from: TypeId, to: TypeId) -> R<bool> {
        let (from, to) = (self.type_at(from)?, self.type_at(to)?);
        // **A type with no class of its own is not a type with no bases** (2026-11-13). The
        // walk below starts at a class, and a `string`, a primitive or an array has none
        // (`values::hierarchy` gives an empty chain), so an interpreted `x is string` on a
        // string the program holds answered **false**, as did `x is int[]` on its array and
        // `x is object` on anything -- a wrong answer, not a missing one: the body took the
        // other branch and went on. Found by a `params object[]` method that names what it
        // was handed (`corpus/Extensions` `Gather.KindOf`; the binder's own `is` asked through
        // `is_instance_of`, which mapped these first, so `pwords[0] is string` was right).
        // Now: a type is itself; everything is an `object`; an array is an array of what its
        // (reference) element is (covariance, I.8.7.1) and its vector interfaces; and a
        // `string` or a primitive is walked as its framework class.
        let (from, to) = (if is_array(&from) { from } else { self.class_type_of(&from)? }, if is_array(&to) { to } else { self.class_type_of(&to)? });
        let target = crate::types::type_name(&to, self.modules).unwrap_or_default();
        if !target.is_empty() && (target == "object" || crate::types::type_name(&from, self.modules).is_ok_and(|own| own == target)) {
            return Ok(true);
        }
        if let Some(element) = sz_array_element(&from) {
            if let Some(to_element) = sz_array_element(&to) {
                let reference = |ty: &ComPtr<ICorDebugType>| {
                    let mut et = 0u32;
                    com_call!(ty, GetType, &mut et).is_ok() && et != ELEMENT_TYPE_VALUETYPE && (!types::is_primitive(et) || et == ELEMENT_TYPE_STRING)
                };
                if !reference(&element) || !reference(&to_element) {
                    return Ok(false);
                }
                let (element, to_element) = (self.intern_type(element), self.intern_type(to_element));
                return cil::Memory::is_assignable(self, element, to_element);
            }
            let element = crate::types::type_name(&element, self.modules).unwrap_or_default();
            if sz_array_interface_names(&element).contains(&target) {
                return Ok(true);
            }
        }
        let from = self.class_type_of(&from)?;
        for (t, _, _, _) in values::hierarchy(&from, self.modules)? {
            if crate::types::type_name(&t, self.modules).unwrap_or_default() == target {
                return Ok(true);
            }
        }
        // Interfaces are not on the `extends` chain `hierarchy` walks, so a false here is
        // "not through a base class" and nothing more. **Answering false anyway is a wrong
        // answer, not a missing one**: a getter with `x is IFoo` takes the other branch and
        // the evaluation goes on to succeed, confidently, down the path the program would
        // not have taken. So where the target is an interface, refuse and say what is
        // missing -- the interface table, which M4 builds for dispatch and which this will
        // use when it exists (`NEXT.md` item 9).
        if self.is_interface(&to)? {
            // M4 reads the interface table, so the question is answerable -- but only when
            // the walk that answers it was *complete*. A `false` from an incomplete walk is
            // the wrong answer item 8a refused to give: `x is IFoo` takes the other branch
            // and the evaluation goes on down a path the program would not have taken.
            let (matched, complete) = self.implements(&from, &target)?;
            if matched {
                return Ok(true);
            }
            if !complete {
                return err(format!(
                    "a type test against the interface {target} needs more of the interface table than this evaluator could read"
                ));
            }
        }
        Ok(false)
    }


    fn describe(&mut self, method: MethodId) -> String {
        self.method_name(method)
    }

    /// An answer computed here rather than by running the method: `eval::intrinsic`.
    ///
    /// Asked before the body, and **after** virtual dispatch has chosen the target — which
    /// is what makes `varClass.ToString()` run the user's `override` and `test_this_t`'s
    /// bare `ToString()` reach `System.Object`'s. Getting that order wrong would answer
    /// every `ToString()` with a type name and never notice.
    fn intrinsic(&mut self, method: MethodId, args: &[Value]) -> R<Option<Value>> {
        let (module, token) = self.method_module(method)?;
        let props = module.metadata.method_props(token)?;
        let Ok(owner) = module.metadata.type_def_full_name(props.class) else { return Ok(None) };

        match (owner.as_str(), props.name.as_str()) {
            // CoreLib calls this right before it waits on another thread (`Task.Result` on a
            // task that has not finished, `Lock`, `ThreadLocal`, a `ValueTask` source): the
            // program cannot go on until some other thread runs, and while it is evaluated
            // every other thread is stopped. Interpreted, the wait would spin against a
            // program that never moves; made in the program, it would block until the
            // timeout. So it is refused here, finally, in Visual Studio's words. Only where a
            // call could otherwise have been made: under `never` the wall is what it was.
            ("System.Diagnostics.Debugger", "NotifyOfCrossThreadDependency") if crate::funceval::replaying() => {
                self.settled = true;
                err(CROSS_THREAD)
            }
            // `Object.ToString()` is documented as the runtime type's name -- as
            // `Type.ToString()` spells it -- and only the receiver's `ICorDebugType` can say
            // what that is. M3a handed a generic type back rather than choose between
            // `List`1[System.Int32]` and this engine's `List<int>`; M3b answers with the
            // former, because it is the BCL's documented spelling and not a third one,
            // which is what puts it inside `eval::intrinsic`'s rule. `runtime_type_string`
            // is that format and nothing of the debugger's own.
            ("System.Object" | "System.ValueType", "ToString") if args.len() == 1 => {
                let Some(Value::Obj(r)) = args.first() else { return Ok(None) };
                if r.is_null() {
                    return err(values::NULL_REFERENCE);
                }
                let value = self.handle(*r)?;
                let peeled = values::peel(&value)?;
                let name = super::instantiate::runtime_type_string(&peeled.ty, self.modules)?;
                Ok(Some(Value::Str(name)))
            }
            // `Array.Length` is `[Intrinsic]` in CoreLib and its managed body reaches
            // `Unsafe.As<RawArrayData>`, a MethodSpec whose target has no IL to interpret.
            // The length is a pure function of a value already in hand, which
            // `Memory::array_length` computes, so it is answered here under the same rule
            // that admits `Concat`. `LongLength` and `GetLength(int)` are deliberately not:
            // nothing in the corpus asks, and each is a separate contract to get right.
            // `typeof(T)` is `ldtoken` then `Type.GetTypeFromHandle`, whose body reads the
            // one field of the `RuntimeTypeHandle` struct the token pushed. The interpreter
            // holds the type itself -- `Value::TypeHandle` -- so the call is the identity on
            // it, and stepping into the body only reaches a field of a handle we made.
            // `Dictionary.FindValue` opens with `typeof(TKey).IsValueType`, so every
            // dictionary lookup in the corpus stops here without these two.
            ("System.Type", "GetTypeFromHandle") if args.len() == 1 => {
                let Some(Value::TypeHandle(ty)) = args.first() else { return Ok(None) };
                Ok(Some(Value::TypeHandle(*ty)))
            }
            // A pure function of a type already in hand, which is this module's rule for
            // admitting an intrinsic: `Memory::is_value_type` answers it from the same
            // `ICorDebugType` the handle names. A bool is an I32 on the stack (III.1.1).
            ("System.Type" | "System.RuntimeType", "get_IsValueType") if args.len() == 1 => {
                let Some(Value::TypeHandle(ty)) = args.first() else { return Ok(None) };
                let is_value = self.is_value_type(*ty)?;
                Ok(Some(Value::I32(i32::from(is_value))))
            }
            ("System.Array", "get_Length") if args.len() == 1 => {
                let Some(Value::Obj(r)) = args.first() else { return Ok(None) };
                if r.is_null() {
                    return err(values::NULL_REFERENCE);
                }
                let length = self.array_length(*r)?;
                Ok(Some(Value::I32(length as i32)))
            }
            ("System.String", "ToString") if args.len() == 1 => {
                match self.text_of(&args[0])? {
                    Some(text) => Ok(Some(Value::Str(text))),
                    None => Ok(None),
                }
            }
            // Every `Concat` overload whose parameters are all strings. `Concat(object,
            // object)` is *not* here: it calls each argument's `ToString`, which is a
            // dispatch the interpreter should make for itself rather than a pure function
            // of the values.
            ("System.String", "Concat") => {
                if types::method_param_types(&module.metadata, &props.signature, &[], &[])
                    .iter()
                    .any(|p| p != "string")
                {
                    return Ok(None);
                }
                let mut out = String::new();
                for arg in args {
                    match self.text_of(arg)? {
                        // A null string concatenates as empty (§12.12.4), which is also
                        // what `fold` already does for `s + null`.
                        Some(text) => out.push_str(&text),
                        None if matches!(arg, Value::Obj(r) if r.is_null()) => {}
                        None => return Ok(None),
                    }
                }
                Ok(Some(Value::Str(out)))
            }
            (owner, "ToString") if args.len() == 1 => {
                let Some(ty) = super::intrinsic::primitive_named(owner) else { return Ok(None) };
                // The receiver as the number it is: on the stack, or in a box the program
                // holds, which a `callvirt` dispatched here on (`boxed_number`).
                let receiver = match &args[0] {
                    Value::Obj(r) if !r.is_null() => self.unbox(*r)?,
                    other => other.clone(),
                };
                let Some(value) = super::intrinsic::as_primitive(ty, &receiver) else { return Ok(None) };
                match super::intrinsic::primitive_to_string(&value) {
                    Some(text) => Ok(Some(Value::Str(text))),
                    None => Ok(None),
                }
            }
            // `System.Decimal`'s arithmetic operators. `DecCalc` is unsafe pointer code with
            // no IL to interpret, so the fold's own `decimal.rs` -- which the value column
            // already trusts for `1.0m + 2` -- answers them, under `eval::intrinsic`'s rule:
            // a pure function of two values in hand, fixed by the language. `d + 1` lowers
            // to `d + decimal.One`, so `op_Addition` is the whole of what the corpus needs.
            ("System.Decimal", op @ ("op_Addition" | "op_Subtraction" | "op_Multiply" | "op_Division" | "op_Modulus" | "Add" | "Subtract" | "Multiply" | "Divide" | "Remainder")) if args.len() == 2 => {
                let (Some(a), Some(b)) = (self.decimal_of(&args[0]), self.decimal_of(&args[1])) else { return Ok(None) };
                let out = match op {
                    "op_Addition" | "Add" => a.add(b),
                    "op_Subtraction" | "Subtract" => a.subtract(b),
                    "op_Multiply" | "Multiply" => a.multiply(b),
                    "op_Division" | "Divide" => a.divide(b),
                    _ => a.remainder(b),
                };
                match out {
                    Ok(d) => Ok(Some(self.decimal_value(&d)?)),
                    // The debuggee would have thrown; a refusal and a throw are different
                    // answers, but the interpreter has no exception object to carry here, so
                    // it declines and the row keeps its own reason rather than a wrong value.
                    Err(_) => Ok(None),
                }
            }
            ("System.Decimal", "op_UnaryNegation" | "Negate") if args.len() == 1 => {
                match self.decimal_of(&args[0]) {
                    Some(d) => Ok(Some(self.decimal_value(&d.negate())?)),
                    None => Ok(None),
                }
            }
            _ => Ok(None),
        }
    }

    /// The fallback, and M2 does not take it.
    ///
    /// A func-eval runs debuggee code with the process resumed under it: it allocates, it
    /// runs constructors, it can deadlock, and its side effects are invisible in the value
    /// it returns. That is the failure this whole phase exists to avoid, so an
    /// interpretation that reaches here stops and says which method it would have had to
    /// run. Letting it through silently would make the engine's answers indistinguishable
    /// from netcoredbg's — including netcoredbg#238's.
    /// **Two JIT placeholders, admitted by `EVALUATOR.md` §8 (2026-09-24)**, named here and
    /// answered by the interpreter ([`JitIntrinsic`] says what each answer is). Both are
    /// `[Intrinsic]` with a body that only throws, and `method_body` marks them so; whatever
    /// the interpreter cannot answer from the arguments is refused with that sentence.
    ///
    /// `IsNullRef` is what `Dictionary`'s indexer asks of the entry `FindValue` found (the
    /// 19 `dictis[...]` spellings) and what the `Exception` and `Delegate` getters ask on the
    /// way; `As<T>(object)` is `SZArrayHelper`'s first line and `Delegate.Method`'s wall. The
    /// generic arity is what tells `As<T>(object)` from `As<TFrom, TTo>(ref TFrom)`, which
    /// reinterprets storage and stays refused. `AsPointer` is not here and never asked for:
    /// our heap has no addresses to give.
    ///
    /// **And two more, built 2026-10-24 and admitted by the user 2026-10-31, under the same line**: `MemoryMarshal.
    /// GetArrayDataReference<T>(T[])` is `ldelema` at 0 (an element pointer the interpreter
    /// already makes), and `Unsafe.Add<T>(ref T, ...)` moves an element pointer by whole
    /// elements to another element pointer. Both are what `Span<T>` and LINQ's span fast path
    /// are made of (`new Span<T>(array, start, length)`, `span[i]`), and both are answered
    /// only where the result is a pointer the interpreter represents exactly; the arity
    /// tells the generic `GetArrayDataReference` from the `(Array)` overload, which has a
    /// body. `Add<T>(void*, int)` shares `Add`'s arity, and reaches the interpreter with a
    /// native int, not a managed pointer, so it is never answered.
    ///
    /// **And `Unsafe.IsAddressLessThan<T>(ref T, ref T)`, admitted by the user 2026-10-31 (the
    /// second round), only for two element pointers into the same array**: an index
    /// comparison, inside the 2026-09-24 line as `Add` is. Every sort after `OrderBy(..)` asks
    /// it first, in `Enumerable.FillIncrementing`. Anything else the interpreter refuses with
    /// the placeholder's sentence.
    fn jit_intrinsic(&mut self, method: MethodId) -> R<Option<JitIntrinsic>> {
        let (module, token) = self.method_module(method)?;
        let props = module.metadata.method_props(token)?;
        let owner = module.metadata.type_def_full_name(props.class).ok();
        // `Object.GetType()` on an object the interpretation built (decided by the user
        // 2026-10-25, `EVALUATOR.md` section 8, the LINQ intermediates entry): named here,
        // answered by the interpreter from the type it built the object as, and only then --
        // a program object's `GetType()` is the program's answer, made as before.
        if owner.as_deref() == Some("System.Object") && props.name == "GetType" && types::method_param_types(&module.metadata, &props.signature, &[], &[]).is_empty() {
            return Ok(Some(JitIntrinsic::BuiltType));
        }
        let arity = types::method_generic_arity(&props.signature);
        Ok(match (owner.as_deref(), props.name.as_str(), arity, types::method_arg_count(&props.signature)) {
            (Some("System.Runtime.CompilerServices.Unsafe"), "IsNullRef", 1, _) => Some(JitIntrinsic::IsNullRef),
            (Some("System.Runtime.CompilerServices.Unsafe"), "As", 1, _) => Some(JitIntrinsic::AsObject),
            (Some("System.Runtime.CompilerServices.Unsafe"), "Add", 1, Some(2)) => Some(JitIntrinsic::AddElements),
            (Some("System.Runtime.CompilerServices.Unsafe"), "IsAddressLessThan", 1, Some(2)) => Some(JitIntrinsic::AddressLessThan),
            (Some("System.Runtime.InteropServices.MemoryMarshal"), "GetArrayDataReference", 1, Some(1)) => Some(JitIntrinsic::ArrayDataReference),
            (
                Some(
                    "System.Numerics.Vector"
                    | "System.Runtime.Intrinsics.Vector64"
                    | "System.Runtime.Intrinsics.Vector128"
                    | "System.Runtime.Intrinsics.Vector256"
                    | "System.Runtime.Intrinsics.Vector512",
                ),
                "get_IsHardwareAccelerated",
                0,
                Some(0),
            ) => Some(JitIntrinsic::NotHardwareAccelerated),
            // The `Isa.IsSupported` family (`Sse2`, `Popcnt.X64`, `AdvSimd.Arm64`, ...): the same
            // self-calling getter the JIT answers, `false` under `DOTNET_EnableHWIntrinsic=0`
            // as `IsHardwareAccelerated` is -- and, like it, answered `false` only when the
            // runtime's own code asks (`interp.rs`), so CoreLib takes the branch it takes on a
            // machine without the instructions.
            (Some(owner), "get_IsSupported", 0, Some(0)) if is_isa_class(owner) => Some(JitIntrinsic::NotHardwareAccelerated),
            _ => None,
        })
    }

    /// The runtime's own code, for `IsHardwareAccelerated` (`cil::JitIntrinsic::
    /// NotHardwareAccelerated`): a module loaded from the directory `System.Private.CoreLib`
    /// was, that is not the user's code. The shared framework's directory for a framework-
    /// dependent app; for a self-contained one the app's own directory, where the second test
    /// keeps the app's assemblies (symbols beside them) out. A package's assembly is neither.
    fn runtime_code(&mut self, method: MethodId) -> R<bool> {
        let (module, _) = self.method_module(method)?;
        if module.is_user_code() {
            return Ok(false);
        }
        let directory = |path: &str| std::path::Path::new(path).parent().map(std::path::Path::to_path_buf);
        let corelib = self.modules.iter().find(|(_, m)| m.name.eq_ignore_ascii_case("System.Private.CoreLib.dll")).and_then(|(_, m)| directory(&m.path));
        Ok(corelib.is_some() && corelib == directory(&module.path))
    }

    /// A method with no IL body: an internal call, an FCall, a P/Invoke. Refused, as it
    /// always was -- unless the request has a replay open (`EVALUATOR.md` section 8
    /// question 10, step 2), where it is made in the debuggee ([`Self::made_in_debuggee`]).
    fn call_out(&mut self, method: MethodId, inst: &Instantiation, args: &[Value]) -> R<Made> {
        match self.current_managed_thread_id(method) {
            Ok(Some(id)) => return Ok(Made::Returned(Some(id))),
            Ok(None) => {}
            // The id is not readable without a `Thread` object; the FCall knows it.
            Err(e) => {
                return match self.made_in_debuggee(method, inst, args, &e.0)? {
                    Some(made) => Ok(made),
                    None => Err(e),
                }
            }
        }
        let name = self.method_name(method);
        let refusal = format!("'{name}' has no IL body to interpret, and running it would be a func-eval");
        if let Some(made) = self.made_in_debuggee(method, inst, args, &refusal)? {
            return Ok(made);
        }
        self.refused.push(name);
        Err(MemoryError(refusal))
    }

    /// A JIT placeholder, run *itself* in the debuggee (section 8 question 10, step 1): the
    /// runtime compiles it with the body the IL only stands in for, so its answer is the
    /// JIT's by definition, and nothing here reimplements it.
    fn placeholder_call(&mut self, method: MethodId, inst: &Instantiation, args: &[Value], refusal: &str) -> R<Option<Made>> {
        self.made_in_debuggee(method, inst, args, refusal)
    }

    /// Step 3 of section 8 question 10: a frame about to be interpreted is answered whole
    /// when an earlier run of this request escalated *this* call (the memo's entry at the
    /// next ordinal is a frame with this method, instantiation and arguments -- the same
    /// objects, by address, read again now since a call may have moved them); otherwise it
    /// is interpreted, with a mark: every frame is offered when a refusal passes through it,
    /// so the one that cannot be made can say why.
    fn enter_frame(&mut self, shape: Shape, method: MethodId, inst: &Instantiation, args: &[Value]) -> R<Entered> {
        if !crate::funceval::replaying() {
            return Ok(Entered::Interpret(None));
        }
        let key = unpack(method);
        // A string the request has made for this frame stands for the interpretation's own,
        // and a box for a struct copy (step 5), so a frame that took one is recognised too.
        let mut candidate = true;
        for a in args {
            candidate &= match a {
                Value::Str(text) => crate::funceval::made_string(text).is_some(),
                Value::Struct { .. } => matches!(self.struct_key(a, &mut None)?, Ok(key) if crate::funceval::made_box(&key).is_some()),
                other => program_value(other),
            };
        }
        if let Some((name, names, held)) = crate::funceval::peek_frame(key, args.len(), shape).filter(|_| candidate) {
            if self.same_call(inst, args, &names, &held)? {
                if let Some(answer) = crate::funceval::take_frame() {
                    let refusal = format!("'{name}' was run in the program in the evaluation's place");
                    return self.answered(answer, &refusal, method).map(Entered::Made);
                }
            }
        }
        // The call ordinal in the low half, the run's read count in the high: `escalate` gets
        // the mark back and records both (`Escalation::reads_mark`).
        Ok(Entered::Interpret(crate::funceval::mark().map(|m| m as u64 | ((crate::funceval::read_mark() as u64) << 32))))
    }

    /// An object an escalated `newobj` of this request made in the program, by address.
    fn made_by_this_evaluation(&mut self, obj: Ref) -> bool {
        if obj.is_null() || !crate::funceval::replaying() {
            return false;
        }
        let Ok(value) = self.handle(obj) else { return false };
        let Some(address) = reference_address(&value) else { return false };
        crate::funceval::made_objects().iter().any(|h| h.cast::<ICorDebugValue>().ok().and_then(|v| reference_address(&v)) == Some(address))
    }

    /// Step 3: the refusal is offered frame by frame, innermost first, and the first frame
    /// that can be handed to the program is recorded for the session to make whole. What
    /// makes a frame eligible is [`Self::plan_escalation`]; a frame that is not is passed
    /// over and the next one out is asked.
    ///
    /// **A frame that has been seen to store into the program is taken like any other**
    /// (decided by the user 2026-10-20, `EVALUATOR.md` section 8 question 10): a call that
    /// writes is made under `always`, offered under `onRequest` and made by the request that
    /// expands it, and never made under `never` -- where no replay is open, this is not
    /// reached, and the interpreter's own store refusal stands word for word. The store is
    /// named with the call (`funceval::writing_name`), so an offer says the call writes.
    #[allow(clippy::too_many_arguments)]
    fn escalate(&mut self, shape: Shape, method: MethodId, inst: &Instantiation, args: &[Value], mark: u64, refusal: &str, wrote: Option<&str>, outermost: bool) -> R<()> {
        if self.settled || !crate::funceval::replaying() {
            if outermost {
                self.release_held();
            }
            return Ok(());
        }
        let outer_first = Self::prefers_outermost(wrote);
        let name = self.method_name(method);
        // What an offer shows for this frame: the call, and the store it was seen to make.
        let named = match wrote {
            Some(store) => crate::funceval::writing_name(&name, store),
            None => name.clone(),
        };
        // A frame that cannot even be planned (a signature that does not read) is passed
        // over like an ineligible one: the refusal in hand is the better sentence. After a
        // stale read, a frame the stale read bars is passed over the same way.
        let plan = match self.stale_bars(args, mark) {
            Some(why) => Err(why),
            None => self.plan_escalation(shape, method, inst, args, &name).unwrap_or_else(|e| Err(e.0)),
        };
        let planned = match plan {
            Ok(planned) => planned,
            Err(why) => {
                crate::session::trace(|| format!("FuncEval escalation passes over '{name}': {why}"));
                if outermost && self.take_held() {
                    return Ok(());
                }
                if outermost && crate::funceval::escalation_open() {
                    // Step 5: no frame could be made without a string or a box the request has
                    // to make first, so the innermost that can be made with one is.
                    if let Some((frame, needs)) = self.deferred.take() {
                        return self.take_with(frame, needs);
                    }
                    // The last frame offered, and none was taken: the refusal says why this
                    // one could not be made either, since it is the call nearest what was asked.
                    // Not after a stale read, whose sentence already says what went wrong and
                    // is the answer as it was before a frame could be made in its place.
                    if !refusal.contains(NOT_IN_ITS_PLACE) && self.stale.is_none() {
                        self.settled = true;
                        return err(format!("{refusal}; and '{name}', the call it was reached from, {NOT_IN_ITS_PLACE}: {why}"));
                    }
                } else if outermost && crate::funceval::call_waiting() {
                    // Another call of this round waits: the frame that needs a string or a box
                    // is named all the same, as an eligible frame is, and taken in its own round.
                    if let Some((frame, _)) = self.deferred.take() {
                        self.settled = true;
                        crate::funceval::wanted(&frame);
                    }
                }
                return Ok(());
            }
        };
        // Step 5: a frame that takes a string the interpretation built, or a copy of a struct
        // it holds, can be made once the request has made that string (or box) in the
        // program -- but one is made only when it must be: while a frame further out can be
        // made without, that frame is taken (as before step 5), and the innermost frame that
        // needs one is taken only at the last frame offered. Nearest-first alone made
        // `StringBuilder.Append("   at ")` inside `StackTrace.ToString`, and then refused the
        // caller's next interpreted store into that builder as a write, where making
        // `StackTrace.ToString` whole answers (measured on `$exception.StackTrace`).
        if let Some(needs) = planned.iter().find_map(Planned::prerequisite) {
            if outermost && self.take_held() {
                return Ok(());
            }
            if self.deferred.is_none() {
                self.deferred = Some((named.clone(), needs));
            }
            if outermost {
                if crate::funceval::escalation_open() {
                    let (frame, needs) = self.deferred.take().expect("set just above");
                    return self.take_with(frame, needs);
                }
                if crate::funceval::call_waiting() {
                    self.settled = true;
                    let (frame, _) = self.deferred.take().expect("set just above");
                    crate::funceval::wanted(&frame);
                }
            }
            return Ok(());
        }
        if !crate::funceval::escalation_open() {
            // Another call of this round is already waiting (one a round): this frame is
            // named all the same, so an `onRequest` listing offers every row that needs a
            // call -- as it does a leaf call -- and is recorded in a round of its own. No
            // outer frame is offered after it.
            if crate::funceval::call_waiting() {
                if outer_first && !outermost {
                    // Named at the last frame offered, the outermost that can be.
                    self.release_held();
                    self.held = Some((named, None));
                    return Ok(());
                }
                self.release_held();
                self.settled = true;
                crate::funceval::wanted(&named);
            }
            return Ok(());
        }
        let recorded = self.instantiation_names(inst).and_then(|names| Ok((names, self.recorded(method, inst, planned, name.clone())?)));
        let (inst_names, mut call) = match recorded {
            Ok((names, Recorded::Call(call))) => (names, call),
            // Planned above, so not reached: a frame that needs a string or a box first is
            // deferred before it is recorded. Kept whole all the same.
            Ok((_, Recorded::String(text))) => return self.take_with(named, Prerequisite::String(text)),
            Ok((_, Recorded::Box(spec))) => {
                crate::funceval::want_box(spec);
                crate::funceval::wanted(&named);
                self.settled = true;
                return Ok(());
            }
            Err(e) => {
                crate::session::trace(|| format!("FuncEval escalation could not record '{name}': {e}"));
                if outermost {
                    self.take_held();
                }
                return Ok(());
            }
        };
        let (mark, reads_mark) = ((mark & 0xffff_ffff) as usize, (mark >> 32) as usize);
        call.escalation = Some(crate::funceval::Escalation { mark, shape, inst_names, reads_mark });
        if outer_first && !outermost {
            // An eligible frame, held while a frame further out may be made in its place;
            // the outermost eligible one is taken.
            crate::session::trace(|| format!("FuncEval escalation (outermost): '{name}' could be made in place of: {refusal}; a frame further out is asked first"));
            self.release_held();
            self.held = Some((named, Some(call)));
            return Ok(());
        }
        self.release_held();
        crate::session::trace(|| format!("FuncEval escalation: '{name}' is to be made in place of: {refusal}{}", wrote.map(|w| format!(" (it writes to the program: {w})")).unwrap_or_default()));
        crate::funceval::wanted(&named);
        crate::funceval::record(call);
        // The nearest frame is taken: no outer one is offered after it.
        self.settled = true;
        Ok(())
    }

    /// M5: the debuggee's own code calling back into the expression the user typed.
    ///
    /// `List<T>.Find`'s body reaches `match(_items[i])`, the interpreter resolves that to
    /// [`Resolved::DelegateInvoke`], and this is where the AST is evaluated with the
    /// element bound to the lambda's parameter. Nothing runs in the debuggee: the two
    /// oracles answer the same expression by compiling an assembly and loading it into the
    /// program under inspection, and this is the whole of what it costs not to.
    fn invoke_delegate(&mut self, d: &Delegate, args: &[Value]) -> R<Value> {
        let index = match d {
            Delegate::Expression(index) => *index,
            // A delegate the *program* made. `ICorDebugDelegateObjectValue::GetFunction`
            // reads its target without a func-eval -- the binding is already committed --
            // so this is unfinished work rather than a thing that cannot be done, and the
            // refusal says which.
            Delegate::Object(_) => {
                return err(
                    "this delegate was made by the program rather than written in the expression, \
                     and calling one of those is not built yet",
                )
            }
        };
        // Taken out of the table up front: reading each argument needs `&mut self`, and a
        // lambda's AST is a handful of nodes, so cloning is cheaper than the alternative of
        // splitting the table out of `DebuggeeMemory`.
        let (names, body, source, returns) = {
            let binding = self.lambdas.get(index as usize).ok_or_else(|| {
                MemoryError("the evaluation used a lambda handle it was never given".into())
            })?;
            (binding.parameters.clone(), binding.body.clone(), binding.source.clone(), binding.returns.clone())
        };
        // Arity is checked here rather than during overload resolution, because here is
        // where both numbers are known: the delegate's own signature said how many values
        // to pop, and the lambda says how many names it has.
        if names.len() != args.len() {
            return Err(MemoryError(format!(
                "this lambda writes {} parameter(s) and the delegate it was passed as takes {}",
                names.len(),
                args.len()
            )));
        }
        let mut bindings = Vec::with_capacity(args.len());
        for (name, value) in names.iter().zip(args) {
            bindings.push(self.lambda_arg(name, value)?);
        }
        let Some(frame) = self.frame_info else {
            return err("a lambda cannot be called from an evaluation that has no frame");
        };
        // A body that comes to an object the program holds -- `p => p.Home`, `p => p` --
        // answers that object itself (2026-10-24): `people.Select(p => p.Home).First()` hands
        // the program's own `Address` on, as a field read hands it on. Only a chain of members
        // and literal indexes from a parameter: anything that computes is the fold's, below.
        // A null of a class type goes back as the null it is, and a struct the program holds
        // through a live parameter (`t => t.Start`) as a copy of it, read once and never
        // written back (2026-10-26). A read through a null on the way is the program's
        // `NullReferenceException`, raised where the delegate was invoked, as a throw in a
        // body the fold evaluates is.
        let reached = super::lambda_body_object(&body, &source, &bindings, frame, self.modules).map_err(|e| {
            if let crate::Error::Thrown(t) = &e {
                self.lambda_threw = Some(t.type_name.clone());
            }
            MemoryError(e.to_string())
        })?;
        match reached {
            Some(super::LambdaLive::Object(live)) => return Ok(Value::Obj(self.intern(&live))),
            Some(super::LambdaLive::Null) => return Ok(Value::Obj(Ref::NULL)),
            Some(super::LambdaLive::Struct(live)) => return self.to_stack(&live),
            Some(super::LambdaLive::Copy(copy)) => {
                let held = copy.held.as_ref().map_err(|why| MemoryError(format!("this lambda answers a '{}' that cannot be read back: {why}", copy.type_name)))?;
                return self.import(&held.clone());
            }
            None => {}
        }
        // A body that answers a struct held as a copy -- the parameter itself (`s => s`), or
        // a struct a chain from one comes to (`d => d.Date`) -- goes back as that struct, the
        // value the delegate returns (2026-10-26; refused by name until then).
        match super::lambda_body_struct(&body, &source, &bindings, frame, self.modules) {
            Some(super::LambdaStruct::Parameter(i)) => return Ok(args[i].clone()),
            Some(super::LambdaStruct::Copy(copy)) => {
                let held = copy.held.as_ref().map_err(|why| MemoryError(format!("this lambda answers a '{}' that cannot be read back: {why}", copy.type_name)))?;
                return self.import(&held.clone());
            }
            None => {}
        }
        let answer = super::evaluate_lambda_body(&body, &source, &bindings, frame, self.modules).map_err(|e| {
            // A throw in the body (`m.Value` with no value, `n / 0`) is the program's
            // exception, raised by the interpreter where the delegate was invoked.
            if let crate::Error::Thrown(t) = &e {
                self.lambda_threw = Some(t.type_name.clone());
            }
            MemoryError(e.to_string())
        })?;
        // A delegate that returns `U?` of a C# primitive `U` (`Func<int?, int?>`, 2026-10-31):
        // what goes back is the `Nullable<U>` its caller's IL reads -- the answer converted to
        // `U` as C# converts a lambda's return (§10.6.1: a `T` or a `T?` to `U?`), or none.
        let nullable_return = returns
            .as_deref()
            .and_then(|r| r.strip_suffix('?'))
            .and_then(super::binder::cs_type)
            .filter(|u| !matches!(u, CsType::String | CsType::Null));
        if let (Some(u), Some(spelt)) = (nullable_return, returns.as_deref()) {
            let held = if answer.is_null() {
                None
            } else {
                let v = super::primitive::convert(&answer.value, u).map_err(|e| MemoryError(e.message()))?;
                Some(match &v {
                    CsValue::Decimal(d) => self.decimal_value(d)?,
                    other => super::binder::cs_value_to_stack_public(other)
                        .ok_or_else(|| MemoryError(format!("this lambda answered a '{}', which the interpreter's stack does not hold", other.ty().name())))?,
                })
            };
            let ty = super::binder::inferred_type_public(spelt, self.modules)
                .ok_or_else(|| MemoryError(format!("the type '{spelt}' this lambda returns is not loaded")))?;
            return self.nullable_value(&ty, held);
        }
        // A `T?` answer to a delegate that returns anything else: an `object` or an interface
        // would box it, which a lambda's answer does not get here (as for a struct, recorded);
        // the binder has already refused a return it does not convert to (CS0029/CS0266).
        if answer.lifted {
            return Err(MemoryError(format!(
                "this lambda answers a '{}' where its delegate returns '{}', and boxing a lambda's answer is not built",
                answer.type_name(),
                returns.as_deref().unwrap_or("a type that could not be read")
            )));
        }
        let value = answer.value;
        // A decimal answer goes back as the struct the delegate's `decimal` return is,
        // the layout the program's own decimals have (`prices.Select(p => p * 2)`).
        if let CsValue::Decimal(d) = &value {
            return self.decimal_value(d);
        }
        super::binder::cs_value_to_stack_public(&value).ok_or_else(|| {
            MemoryError(format!(
                "this lambda answered a '{}', which the interpreter's stack does not hold",
                value.ty().name()
            ))
        })
    }

    fn delegate_threw(&mut self) -> Option<String> {
        self.lambda_threw.take()
    }

    /// Which body a `callvirt` reaches: the most derived override of the named method.
    ///
    /// Walked by name and signature over the receiver's runtime hierarchy. A `newslot`
    /// method of a *derived* type that merely shadows the base one (C#'s `new`) is not an
    /// override and must not be picked up, which is why `mdNewSlot` stops the walk from
    /// claiming it.
    fn virtual_target(&mut self, method: MethodId, receiver: Ref, inst: &Instantiation) -> R<(MethodId, Instantiation)> {
        let Some(value) = self.value_of(receiver).cloned() else { return Ok((method, inst.clone())) };
        let peeled = values::peel(&value)?;
        self.override_on_type(method, &peeled.ty, inst, true)
    }

    fn is_value_type(&mut self, ty: TypeId) -> R<bool> {
        let ty = self.type_at(ty)?;
        let mut et = 0u32;
        com_call!(ty, GetType, &mut et)?;
        Ok(!matches!(
            et,
            ELEMENT_TYPE_CLASS | ELEMENT_TYPE_OBJECT | ELEMENT_TYPE_STRING | ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_ARRAY | ELEMENT_TYPE_VAR_LOCAL
        ))
    }

    fn virtual_target_of_type(&mut self, method: MethodId, ty: TypeId, inst: &Instantiation) -> R<(MethodId, Instantiation)> {
        let ty = self.class_bearing(ty)?;
        self.override_on_type(method, &ty, inst, true)
    }

    /// III.2.1: what a value type itself provides for a `constrained.` call -- its own
    /// chain only, not `System.ValueType`'s or `System.Enum`'s overrides, which it reaches
    /// only boxed. `None` where the method is virtual and the type does not implement it.
    fn constrained_target(&mut self, method: MethodId, ty: TypeId, inst: &Instantiation) -> R<Option<(MethodId, Instantiation)>> {
        let (module, token) = self.method_module(method)?;
        if module.metadata.method_props(token)?.attrs & MD_VIRTUAL == 0 {
            return Ok(Some((method, inst.clone())));
        }
        let ty = self.class_bearing(ty)?;
        let found = self.override_on_type(method, &ty, inst, false)?;
        Ok((found.0 != method).then_some(found))
    }

    fn same_type(&mut self, a: TypeId, b: TypeId) -> R<bool> {
        if a == b {
            return Ok(true);
        }
        let (a, b) = (self.type_at(a)?, self.type_at(b)?);
        Ok(type_identity(&a, self.modules)? == type_identity(&b, self.modules)?)
    }

    /// A program `RuntimeType`'s type: its `m_handle` is the type handle the runtime keeps
    /// one `RuntimeType` for (`RuntimeType.CoreCLR.cs`), and `ICorDebugProcess5::
    /// GetTypeForTypeID` maps a handle back to a type (`token1` is the handle, as `GetTypeID`
    /// makes it; a value type comes back as its boxed form, which `type_identity` treats as
    /// the type). Refused -- `None` -- for anything but a `RuntimeType`, a null handle, and a
    /// handle with CoreCLR's type-descriptor tag (bit 1: a pointer, a byref, a function
    /// pointer, a generic parameter), which is not a `MethodTable` and maps to nothing here.
    fn type_object(&mut self, obj: Ref) -> R<Option<TypeId>> {
        let Some(runtime_type) = self.runtime_type()? else { return Ok(None) };
        let ty = self.type_of(obj)?;
        if !self.same_type(ty, runtime_type)? {
            return Ok(None);
        }
        let value = self.handle(obj)?;
        let Ok(field) = values::member(&value, "m_handle", self.modules, self.frame) else { return Ok(None) };
        // An `IntPtr`: a native int, or the struct holding one where the runtime types the
        // field by its class.
        let handle = match self.to_stack(&field)? {
            Value::NativeInt(h) | Value::I64(h) => h,
            Value::Struct { fields, .. } => match fields.as_slice() {
                [(_, Value::NativeInt(h) | Value::I64(h))] => *h,
                _ => return Ok(None),
            },
            _ => return Ok(None),
        };
        if handle == 0 || handle & 2 != 0 {
            return Ok(None);
        }
        let process = self.process()?.cast::<ICorDebugProcess5>()?;
        let id = COR_TYPEID { token1: handle as u64, token2: 0 };
        match com_get!(process, GetTypeForTypeID => ICorDebugType, id) {
            Ok(named) => Ok(Some(self.intern_type(named))),
            Err(_) => Ok(None),
        }
    }

    fn runtime_type(&mut self) -> R<Option<TypeId>> {
        match super::instantiate::named_type("System.RuntimeType", self.modules) {
            Ok(ty) => Ok(Some(self.intern_type(ty))),
            Err(_) => Ok(None),
        }
    }

    fn takes_this_by_reference(&mut self, method: MethodId) -> R<bool> {
        let (module, token) = self.method_module(method)?;
        let class = module.metadata.method_props(token)?.class;
        Ok(super::instantiate::is_value_type(module, class))
    }

    fn default_of(&mut self, ty: TypeId) -> R<Value> {
        let ty = self.type_at(ty)?;
        self.zero_of(&ty)
    }

    fn nullable_of(&mut self, ty: TypeId) -> R<Option<TypeId>> {
        let ty = self.type_at(ty)?;
        let mut et = 0u32;
        com_call!(ty, GetType, &mut et)?;
        if et != ELEMENT_TYPE_VALUETYPE {
            return Ok(None);
        }
        let Ok(class) = com_get!(ty, GetClass => ICorDebugClass) else { return Ok(None) };
        let Ok((module, token)) = self.modules.for_class(&class) else { return Ok(None) };
        if module.metadata.type_def_full_name(token).ok().as_deref() != Some("System.Nullable`1") {
            return Ok(None);
        }
        let args = types::type_parameters(&ty)?;
        Ok(args.into_iter().next().map(|t| self.intern_type(t)))
    }

    fn unbox(&mut self, obj: Ref) -> R<Value> {
        let read = self.unbox_unchecked(obj)?;
        self.verified(read, 0xb0 << 56, Some(obj), |_| "a value boxed in the program".to_string())
    }

    fn constructed_value_type(&mut self, ctor: MethodId, inst: &Instantiation) -> R<Option<TypeId>> {
        let (module, token) = self.method_module(ctor)?;
        let props = module.metadata.method_props(token)?;
        if !super::instantiate::is_value_type(module, props.class) {
            return Ok(None);
        }
        let class = com_get!(module.raw, GetClassFromToken => ICorDebugClass, props.class)?;
        let (class_inst, _) = self.instantiation_types(inst)?;
        let built = super::instantiate::instantiate(&class, &class_inst, self.modules)?;
        Ok(Some(self.intern_type(built)))
    }

    /// `EVALUATOR.md` §8 question 8, stage 1: the object a class constructor would allocate,
    /// laid out from metadata so the interpreter can build it in its own heap.
    ///
    /// Every instance field of the type **and of every base below `System.Object`**, at its
    /// zero, under the id a `ldfld` in any of those types' bodies resolves to -- the same
    /// deduped id [`Self::intern_field`] hands a `FieldDef` or a `MemberRef`, which is what
    /// lets the constructor chain write the fields a later getter reads.
    ///
    /// Declined, so the `newobj` keeps its old refusal, where metadata is not the whole
    /// shape: a `string` (its characters are not a field), a delegate (its target and method
    /// are bound by the runtime from an `ldftn`; [`Memory::delegate_type`] makes one in the
    /// interpreter's own representation instead), and anything
    /// abstract or an interface, which valid IL never constructs.
    fn object_layout(&mut self, ctor: MethodId, inst: &Instantiation) -> R<Option<(TypeId, Vec<(FieldId, Value)>)>> {
        let (module, token) = self.method_module(ctor)?;
        let props = module.metadata.method_props(token)?;
        if props.name != ".ctor" {
            return Ok(None);
        }
        let td = props.class;
        let type_props = module.metadata.type_def_props(td)?;
        const TD_ABSTRACT: u32 = 0x0000_0080;
        if type_props.flags & (tdInterface | TD_ABSTRACT) != 0 {
            return Ok(None);
        }
        let full = module.metadata.type_def_full_name(td)?;
        if full == "System.String" || derives_from_delegate(module, td) {
            return Ok(None);
        }
        let class = com_get!(module.raw, GetClassFromToken => ICorDebugClass, td)?;
        let (class_inst, _) = self.instantiation_types(inst)?;
        let ty = super::instantiate::instantiate(&class, &class_inst, self.modules)?;
        let mut fields = Vec::new();
        for (level, level_class, module_idx, level_td) in values::hierarchy(&ty, self.modules)? {
            let Some(level_module) = self.modules.get(module_idx) else { continue };
            let level_inst = types::type_parameters(&level)?;
            for fd in level_module.metadata.enum_fields(level_td).unwrap_or_default() {
                let Ok(field) = level_module.metadata.field_props(fd) else { continue };
                if field.attrs & fdStatic != 0 || field.attrs & fdLiteral != 0 {
                    continue;
                }
                let zero = match self.field_type(level_module, &field.signature, &level_inst)? {
                    Some(t) => self.zero_of(&t)?,
                    None => Value::Obj(Ref::NULL),
                };
                let id = self.intern_field(module_idx, level_class.clone(), None, fd);
                fields.push((id, zero));
            }
        }
        Ok(Some((self.intern_type(ty), fields)))
    }

    /// A delegate type's constructor (2026-10-31): `Func<T, bool>::.ctor(object, native int)`,
    /// whose body the runtime provides. The type is the instantiated delegate, so `GetType()`
    /// and `isinst` on the delegate the interpreter makes answer as for the program's.
    fn delegate_type(&mut self, ctor: MethodId, inst: &Instantiation) -> R<Option<TypeId>> {
        let (module, token) = self.method_module(ctor)?;
        let props = module.metadata.method_props(token)?;
        if props.name != ".ctor" || !derives_from_delegate(module, props.class) {
            return Ok(None);
        }
        let class = com_get!(module.raw, GetClassFromToken => ICorDebugClass, props.class)?;
        let (class_inst, _) = self.instantiation_types(inst)?;
        let ty = super::instantiate::instantiate(&class, &class_inst, self.modules)?;
        Ok(Some(self.intern_type(ty)))
    }

    /// `T[]` for `newarr T`, built by the app domain the way a `T[]` in an expression is.
    fn array_type(&mut self, element: TypeId) -> R<Option<TypeId>> {
        let element = self.type_at(element)?;
        let Some((_, module)) = self.modules.iter().next() else { return Ok(None) };
        let array = super::instantiate::composite(module, ELEMENT_TYPE_SZARRAY, 1, &element)?;
        Ok(Some(self.intern_type(array)))
    }

    /// `RuntimeHelpers.InitializeArray` into an array the interpreter built: the field's
    /// constant bytes, read from **the assembly file** ([`crate::pe`] says why the file) and
    /// decoded as `length` elements of `element`.
    fn initialize_array(&mut self, method: MethodId, field: FieldId, element: TypeId, length: usize) -> R<Option<Vec<Value>>> {
        let (module, token) = self.method_module(method)?;
        let props = module.metadata.method_props(token)?;
        if props.name != "InitializeArray"
            || module.metadata.type_def_full_name(props.class).ok().as_deref() != Some("System.Runtime.CompilerServices.RuntimeHelpers")
        {
            return Ok(None);
        }
        let slot = self.field_at(field)?;
        let (class, field_token) = (slot.class.clone(), slot.token);
        let (owner, _) = self.modules.for_class(&class)?;
        let Some(rva) = owner.metadata.field_rva(field_token) else {
            return err("the array initialiser's field has no data in the image (no FieldRVA row)");
        };
        let element_ty = self.type_at(element)?;
        let mut et = 0u32;
        com_call!(element_ty, GetType, &mut et)?;
        // A primitive built through `GetParameterizedType` reports VALUETYPE, not its own
        // element type -- the trap `zero_of` documents -- so `char` arrives as 0x11 here.
        if et == ELEMENT_TYPE_VALUETYPE {
            if let Ok(class) = com_get!(element_ty, GetClass => ICorDebugClass) {
                if let Ok((m, td)) = self.modules.for_class(&class) {
                    if let Some(pet) = m.metadata.type_def_full_name(td).ok().and_then(|n| types::primitive_element_type(&n)) {
                        et = pet;
                    }
                }
            }
        }
        let width = match et {
            ELEMENT_TYPE_BOOLEAN | ELEMENT_TYPE_I1 | ELEMENT_TYPE_U1 => 1,
            ELEMENT_TYPE_CHAR | ELEMENT_TYPE_I2 | ELEMENT_TYPE_U2 => 2,
            ELEMENT_TYPE_I4 | ELEMENT_TYPE_U4 | ELEMENT_TYPE_R4 => 4,
            ELEMENT_TYPE_I8 | ELEMENT_TYPE_U8 | ELEMENT_TYPE_R8 => 8,
            other => return err(format!("an array initialiser of element type 0x{other:x} is not decoded")),
        };
        let bytes = owner.image().and_then(|image| image.read(rva, width * length)).map_err(MemoryError)?;
        let mut out = Vec::with_capacity(length);
        for chunk in bytes.chunks_exact(width) {
            let mut b = [0u8; 8];
            b[..width].copy_from_slice(chunk);
            let u = u64::from_le_bytes(b);
            out.push(match et {
                ELEMENT_TYPE_BOOLEAN | ELEMENT_TYPE_U1 | ELEMENT_TYPE_CHAR | ELEMENT_TYPE_U2 | ELEMENT_TYPE_U4 => Value::I32(u as u32 as i32),
                ELEMENT_TYPE_I1 => Value::I32(i32::from(u as u8 as i8)),
                ELEMENT_TYPE_I2 => Value::I32(i32::from(u as u16 as i16)),
                ELEMENT_TYPE_I4 => Value::I32(u as u32 as i32),
                ELEMENT_TYPE_R4 => Value::F(f64::from(f32::from_bits(u as u32))),
                ELEMENT_TYPE_R8 => Value::F(f64::from_bits(u)),
                _ => Value::I64(u as i64),
            });
        }
        Ok(Some(out))
    }

    /// `System.String._stringLength` or `_firstChar` of a string this evaluation built --
    /// `read_field`'s answer for a debuggee string, from the characters we hold instead.
    fn string_field(&mut self, text: &str, field: FieldId) -> R<Option<Value>> {
        let slot = self.field_at(field)?;
        let (class, token) = (slot.class.clone(), slot.token);
        Ok(self.string_internal(&class, token).map(|f| f.of(text)))
    }

    fn describe_field(&mut self, field: FieldId) -> String {
        let Ok(slot) = self.field_at(field) else { return format!("field {}", field.0) };
        let (class, token) = (slot.class.clone(), slot.token);
        match self.modules.for_class(&class) {
            Ok((module, td)) => {
                let owner = module.metadata.type_def_full_name(td).unwrap_or_else(|_| "an unnamed type".into());
                let name = module.metadata.field_props(token).map(|f| f.name).unwrap_or_else(|_| format!("field 0x{token:08x}"));
                format!("{}.{name}", types::strip_arity(&owner))
            }
            Err(_) => format!("field 0x{token:08x}"),
        }
    }

    fn describe_type(&mut self, ty: TypeId) -> String {
        match self.type_at(ty) {
            Ok(t) => types::type_name(&t, self.modules).unwrap_or_else(|_| format!("type {}", ty.0)),
            Err(_) => format!("type {}", ty.0),
        }
    }

    fn type_size(&mut self, ty: TypeId) -> R<Option<u32>> {
        let ty = self.type_at(ty)?;
        let mut et = 0u32;
        com_call!(ty, GetType, &mut et)?;
        Ok(match et {
            ELEMENT_TYPE_BOOLEAN | ELEMENT_TYPE_I1 | ELEMENT_TYPE_U1 => Some(1),
            ELEMENT_TYPE_CHAR | ELEMENT_TYPE_I2 | ELEMENT_TYPE_U2 => Some(2),
            ELEMENT_TYPE_I4 | ELEMENT_TYPE_U4 | ELEMENT_TYPE_R4 => Some(4),
            ELEMENT_TYPE_I8 | ELEMENT_TYPE_U8 | ELEMENT_TYPE_R8 => Some(8),
            ELEMENT_TYPE_I | ELEMENT_TYPE_U | ELEMENT_TYPE_PTR | ELEMENT_TYPE_FNPTR => Some(8),
            // A primitive typed by its class (`System.Char`, as a generic argument this
            // engine built arrives) or an enum: the size of the one number it is. Was "the
            // size of 'char' is not known" (`sizeof(T)` under `Span<char>`, 2026-11-13).
            ELEMENT_TYPE_VALUETYPE => match self.primitive_of_type(&ty).or_else(|| self.enum_underlying_of_type(&ty)) {
                Some(ELEMENT_TYPE_BOOLEAN | ELEMENT_TYPE_I1 | ELEMENT_TYPE_U1) => Some(1),
                Some(ELEMENT_TYPE_CHAR | ELEMENT_TYPE_I2 | ELEMENT_TYPE_U2) => Some(2),
                Some(ELEMENT_TYPE_I4 | ELEMENT_TYPE_U4 | ELEMENT_TYPE_R4) => Some(4),
                Some(ELEMENT_TYPE_I8 | ELEMENT_TYPE_U8 | ELEMENT_TYPE_R8 | ELEMENT_TYPE_I | ELEMENT_TYPE_U) => Some(8),
                _ => None,
            },
            _ => None,
        })
    }

    /// A type that is one number in memory, as the `ldind`/`stind` width that reads it:
    /// the primitives, a pointer, and an enum as its underlying type.
    fn scalar(&mut self, ty: TypeId) -> R<Option<cil::opcode::ConvTo>> {
        use cil::opcode::ConvTo;
        let ty = self.type_at(ty)?;
        let mut et = 0u32;
        com_call!(ty, GetType, &mut et)?;
        if et == ELEMENT_TYPE_VALUETYPE {
            // A primitive this engine typed by its class (`System.Char`), or an enum.
            et = match self.primitive_of_type(&ty).or_else(|| self.enum_underlying_of_type(&ty)) {
                Some(underlying) => underlying,
                None => return Ok(None),
            };
        }
        Ok(match et {
            ELEMENT_TYPE_BOOLEAN | ELEMENT_TYPE_U1 => Some(ConvTo::U1),
            ELEMENT_TYPE_I1 => Some(ConvTo::I1),
            ELEMENT_TYPE_CHAR | ELEMENT_TYPE_U2 => Some(ConvTo::U2),
            ELEMENT_TYPE_I2 => Some(ConvTo::I2),
            ELEMENT_TYPE_I4 => Some(ConvTo::I4),
            ELEMENT_TYPE_U4 => Some(ConvTo::U4),
            ELEMENT_TYPE_I8 => Some(ConvTo::I8),
            ELEMENT_TYPE_U8 => Some(ConvTo::U8),
            ELEMENT_TYPE_R4 => Some(ConvTo::R4),
            ELEMENT_TYPE_R8 => Some(ConvTo::R8),
            ELEMENT_TYPE_I => Some(ConvTo::I),
            ELEMENT_TYPE_U | ELEMENT_TYPE_PTR | ELEMENT_TYPE_FNPTR => Some(ConvTo::U),
            _ => None,
        })
    }

    fn first_char_field(&mut self, field: FieldId) -> R<bool> {
        let slot = self.field_at(field)?;
        let (class, token) = (slot.class.clone(), slot.token);
        Ok(self.string_internal(&class, token) == Some(StringField::FirstChar))
    }

    /// The characters of a string the program holds, for a pointer moved along them. A text
    /// that did not survive being read as UTF-16 (an unpaired surrogate reads as U+FFFD) is
    /// not the program's characters, and is not given.
    fn string_characters(&mut self, obj: Ref, field: FieldId) -> R<Option<String>> {
        if obj.is_null() || !self.first_char_field(field)? {
            return Ok(None);
        }
        let live = self.handle(obj)?;
        let Some(text) = values::string_text(&live)?.filter(|text| !text.contains('\u{fffd}')) else { return Ok(None) };
        // A read of the program's memory like any other: checked against the same read in
        // an earlier round of this request's replay, so a string a made call has since
        // written (CoreLib fills the strings it allocates) is not read at the wrong moment.
        match self.verified(Value::Str(text), 0xc5 << 56, Some(obj), |_| "the characters of a string the program holds".to_string())? {
            Value::Str(text) => Ok(Some(text)),
            _ => Ok(None),
        }
    }

    fn address_of(&mut self, ptr: &cil::value::ManagedPtr) -> R<Option<u64>> {
        let address = self.address_of_inner(ptr)?;
        // Kept with the object it points into, so a call made in the debuggee with this
        // address among its arguments can pin that object (`made_in_debuggee`).
        if let (Some(address), Some(owner)) = (address, ptr_owner(ptr)) {
            self.addressed.push((address, owner));
        }
        Ok(address)
    }

    fn read_memory(&mut self, address: u64, size: usize) -> R<Vec<u8>> {
        let process = self.process()?;
        let mut buf = vec![0u8; size];
        let mut read = 0usize;
        com_call!(process, ReadMemory, address, size as u32, buf.as_mut_ptr(), &mut read)?;
        buf.truncate(read);
        Ok(buf)
    }

    fn write_static(&mut self, _ty: TypeId, _field: FieldId, _value: Value) -> R<()> {
        err("an evaluation does not write to the debuggee; the interpreter reached a static field store")
    }
}

/// The refusal for an evaluation that reached `Debugger.NotifyOfCrossThreadDependency`
/// (interpreted) or raised its notification (made in the program, `session.rs`).
pub(crate) const CROSS_THREAD: &str = "the function evaluation requires all threads to run: it reached 'System.Diagnostics.Debugger.NotifyOfCrossThreadDependency', where the program waits on another thread, and every other thread is stopped while it is evaluated";

/// How a refusal says the call it was reached from could not be made in its place (step 3).
const NOT_IN_ITS_PLACE: &str = "cannot be made in the program in its place";

/// One argument of a call to be made in the debuggee, as planned before anything is made:
/// a value the program holds, a null, or a primitive's bytes at the parameter's type --
/// and since step 5 a string the interpretation built, which the request makes in the
/// program first (`String`, or `Made` once the pool has it).
enum Planned {
    Object(Ref),
    Null,
    Primitive { et: u32, bytes: Vec<u8> },
    String(String),
    Made { text: String, handle: ComPtr<ICorDebugHandleValue> },
    /// A struct copy the interpretation holds, to be boxed in the program first (step 5).
    Box(Value),
    /// The same, once the request has boxed it.
    Boxed { key: String, handle: ComPtr<ICorDebugHandleValue> },
}

impl Planned {
    /// What has to be made in the program before a call with this argument can be: a
    /// string, or a box of a struct copy (step 5).
    fn prerequisite(&self) -> Option<Prerequisite> {
        match self {
            Planned::String(text) => Some(Prerequisite::String(text.clone())),
            Planned::Box(value) => Some(Prerequisite::Box(value.clone())),
            _ => None,
        }
    }
}

/// Something a call needs made in the program before it can be made itself (step 5).
#[derive(Clone)]
enum Prerequisite {
    String(String),
    Box(Value),
}

/// What recording a planned call came to: the call, or first a string or a box it takes,
/// to be made in a round of its own (step 5).
enum Recorded {
    Call(crate::funceval::Call),
    String(String),
    Box(crate::funceval::BoxSpec),
}

/// How a struct copy stands for a call (step 5).
enum BoxPlan {
    /// Boxed by this request already.
    Ready { key: String, handle: ComPtr<ICorDebugHandleValue> },
    /// A string one of its fields holds has to be made first.
    String(String),
    /// To be boxed.
    Make,
}

impl DebuggeeMemory<'_> {
    /// Take a frame that needs a string or a box made first (step 5): this round makes it,
    /// and the next records the frame with it. The frame is named, so an offer says which
    /// call the expansion makes.
    fn take_with(&mut self, frame: String, needs: Prerequisite) -> R<()> {
        match needs {
            Prerequisite::String(text) => {
                crate::session::trace(|| format!("FuncEval escalation: '{frame}' takes a string this evaluation built, {text:?}, which is made in the program first"));
                crate::funceval::want_string(&text);
            }
            Prerequisite::Box(value) => {
                let spec = self.box_spec(&value)?;
                crate::session::trace(|| format!("FuncEval escalation: '{frame}' takes a copy of a struct, {}, which is boxed in the program first", spec.key));
                crate::funceval::want_box(spec);
            }
        }
        crate::funceval::wanted(&frame);
        self.settled = true;
        Ok(())
    }

    /// The exception an interpretation threw, made in the program (`EVALUATOR.md` section 8
    /// question 4; the user's decision (g) of 2026-10-31: "build the object"), so the throw's
    /// answer opens to a real exception as Visual Studio's does. **Only where a call into the
    /// program is allowed** -- the request's rounds make what they record
    /// (`funceval::makes_calls`: `always`, or `onRequest` on the user's request); under `never`,
    /// under an offer, in a breakpoint condition or a logpoint, nothing is made and the throw
    /// keeps no object, as before. Made through the request's replay like every other thing
    /// it makes, one a round, so this answers `None` on the rounds before it is made:
    ///
    /// - **An exception the interpreted code constructed and threw** (`throw new
    ///   InvalidOperationException("getter refused")`, `cil::LastThrow::Built`): allocated
    ///   without a constructor and given exactly the fields the interpreted constructor wrote
    ///   (the struct-box path, `funceval::BoxSpec`, whose allocation of a class is the object),
    ///   strings made first. No constructor is run again in the program, so the object is the
    ///   one the interpretation built, field for field -- the message, the `HResult`, a
    ///   parameter name -- where calling `.ctor(string)` would have read a parameter name as
    ///   a message for half the framework's argument exceptions. Refused (no object) where a
    ///   field holds something only the interpretation has: an object it built, a lambda.
    /// - **An exception the interpreter raised in the runtime's place** with the runtime's
    ///   fixed text (a null dereference, a division by zero, an index past an array's end, a
    ///   checked overflow, `MinValue / -1`): the type's parameterless constructor, made in the
    ///   program, whose message is the runtime's own for that raise (CoreLib 10.0.13, `Strings.resx`:
    ///   `Arg_NullReferenceException`, `Arg_DivideByZero`, `Arg_IndexOutOfRangeException`,
    ///   `Arg_OverflowException`). Not for one whose runtime text depends on the values (an
    ///   `InvalidCastException` names both types; the parameterless one says "Specified cast is
    ///   not valid."): a made object would say something the program would not. (`MinValue /
    ///   -1` raised ECMA's `ArithmeticException` until 2026-10-31; it raises the runtime's
    ///   `OverflowException` now, and is made like the others.)
    /// - **A lambda body's throw**, carried across the delegate by its type alone
    ///   (`cil::LastThrow::Carried`): its message is not known, so nothing is made.
    ///
    /// What the made object cannot have is the throw's stack trace: it was never thrown in the
    /// program, so `StackTrace` reads null where Visual Studio's func-eval would show the frames
    /// the getter ran.
    ///
    /// `funcEvalMakeExceptions: false` (2026-11-01; default true) makes none, ever: no call
    /// and no allocation is made for one, and the throw keeps no object, as under `never`.
    pub(crate) fn exception_in_program(&mut self, interpreter: &cil::Interpreter, type_name: &str) -> Option<ComPtr<ICorDebugValue>> {
        if !crate::funceval::makes_calls() || !crate::funceval::replaying() || !crate::settings::preferences(|p| p.make_exceptions) {
            return None;
        }
        match interpreter.last_throw(type_name) {
            Some(cil::LastThrow::Built { exception, .. }) => self.built_exception(interpreter, exception),
            Some(cil::LastThrow::Carried { .. }) => None,
            None if RUNTIME_TEXT.contains(&type_name) => self.default_exception(type_name),
            None => None,
        }
    }

    /// [`exception_in_program`](Self::exception_in_program) for an exception object the
    /// interpretation built: its class allocated and its fields written, through the request's
    /// box pool.
    fn built_exception(&mut self, interpreter: &cil::Interpreter, exception: &Value) -> Option<ComPtr<ICorDebugValue>> {
        let fields = interpreter.built_fields(exception)?.to_vec();
        let ty = self.type_at(interpreter.built_type(exception)?).ok()?;
        let name = types::type_name(&ty, self.modules).ok()?;
        let mut missing = None;
        let mut parts = Vec::with_capacity(fields.len());
        for (field, value) in &fields {
            let token = self.field_at(*field).ok()?.token;
            match self.struct_key(value, &mut missing) {
                Ok(Ok(part)) => parts.push(format!("{token:#x}={part}")),
                _ => return None,
            }
        }
        // Keyed apart from a struct's box: the same type and fields are the same exception.
        let key = format!("thrown {name} {{ {} }}", parts.join(", "));
        if let Some(text) = missing {
            crate::funceval::want_string(&text);
            return None;
        }
        if let Some(handle) = crate::funceval::made_box(&key) {
            return handle.cast::<ICorDebugValue>().ok();
        }
        let class = com_get!(ty, GetClass => ICorDebugClass).ok()?;
        let type_args = types::type_parameters(&ty).ok()?;
        let fields = self.field_writes(&fields).ok()?;
        crate::funceval::want_box(crate::funceval::BoxSpec { key, class, type_args, fields });
        None
    }

    /// [`exception_in_program`](Self::exception_in_program) for an exception the interpreter
    /// raised in the runtime's place: `new T()` made in the program.
    fn default_exception(&mut self, type_name: &str) -> Option<ComPtr<ICorDebugValue>> {
        let (module_idx, module, td) = self.modules.find_type(type_name)?;
        let ctor = module.metadata.enum_methods(td).ok()?.into_iter().find(|md| {
            module.metadata.method_props(*md).is_ok_and(|p| p.name == ".ctor" && p.attrs & MD_STATIC == 0 && types::method_arg_count(&p.signature) == Some(1))
        })?;
        let function = module.function(ctor).ok()?;
        let name = format!("{type_name}..ctor");
        let key = (module_idx, ctor);
        let call = || {
            Ok(crate::funceval::Call {
                key,
                name: name.clone(),
                function: function.clone(),
                type_args: Vec::new(),
                args: Vec::new(),
                pins: Vec::new(),
                escalation: None,
                new_object: true,
            })
        };
        match crate::funceval::engine_call(key, 0, &name, call) {
            crate::funceval::EngineCall::Made(crate::funceval::Answer::Object(handle)) => handle.cast::<ICorDebugValue>().ok(),
            _ => None,
        }
    }

    /// Whether a struct copy can be boxed in the program for a call, and how it stands: its
    /// fields must be numbers, nulls, objects the program holds, strings (made first) or
    /// struct copies of the same kind -- anything the interpretation alone made, or a
    /// struct still in place, has nothing a box could hold.
    fn plan_box(&mut self, value: &Value) -> R<std::result::Result<BoxPlan, String>> {
        let mut missing = None;
        let key = match self.struct_key(value, &mut missing)? {
            Ok(key) => key,
            Err(why) => return Ok(Err(why)),
        };
        if let Some(text) = missing {
            return Ok(Ok(BoxPlan::String(text)));
        }
        Ok(Ok(match crate::funceval::made_box(&key) {
            Some(handle) => BoxPlan::Ready { key, handle },
            None => BoxPlan::Make,
        }))
    }

    /// A struct copy's identity: its type and every field's value, an object by its address
    /// now. `missing` is set to the first string field the request has not made yet.
    fn struct_key(&mut self, value: &Value, missing: &mut Option<String>) -> R<std::result::Result<String, String>> {
        Ok(Ok(match value {
            Value::Struct { ty, fields } => {
                let t = self.type_at(*ty)?;
                let name = types::type_name(&t, self.modules).unwrap_or_else(|_| "?".into());
                let mut parts = Vec::with_capacity(fields.len());
                for (field, v) in fields {
                    let token = self.field_at(*field)?.token;
                    match self.struct_key(v, missing)? {
                        Ok(part) => parts.push(format!("{token:#x}={part}")),
                        Err(why) => return Ok(Err(why)),
                    }
                }
                format!("{name} {{ {} }}", parts.join(", "))
            }
            Value::I32(i) => format!("{i}"),
            Value::I64(i) => format!("{i}L"),
            Value::NativeInt(i) => format!("{i}n"),
            Value::F(f) => format!("{f:?}"),
            Value::Obj(r) if r.is_null() => "null".into(),
            Value::Obj(r) => match reference_address(&self.handle(*r)?) {
                Some(address) => format!("@{address:#x}"),
                None => return Ok(Err("a field of it is a struct in place, which a box cannot hold".into())),
            },
            Value::Str(text) => {
                if missing.is_none() && crate::funceval::made_string(text).is_none() {
                    *missing = Some(text.clone());
                }
                format!("{text:?}")
            }
            Value::Built(_) => return Ok(Err("a field of it is an object this evaluation built, which exists nowhere in the program".into())),
            Value::Lambda(_) => return Ok(Err("a field of it is a lambda written in the expression".into())),
            Value::Function(_) => return Ok(Err("a field of it is a function pointer from this evaluation's ldftn".into())),
            Value::ByRef(_) => return Ok(Err("a field of it is a managed pointer the evaluation holds".into())),
            Value::TypeHandle(_) | Value::FieldHandle(_) => return Ok(Err("a field of it is a runtime handle the evaluation holds".into())),
        }))
    }

    /// The box to make for a struct copy: its class, its type arguments and its fields, an
    /// object field by a strong handle (the box is made by a `Continue`, which neuters
    /// everything else).
    fn box_spec(&mut self, value: &Value) -> R<crate::funceval::BoxSpec> {
        let Value::Struct { ty, fields } = value else { return err("only a struct copy is boxed") };
        let t = self.type_at(*ty)?;
        let class = com_get!(t, GetClass => ICorDebugClass)?;
        let type_args = types::type_parameters(&t)?;
        let mut missing = None;
        let key = match self.struct_key(value, &mut missing)? {
            Ok(key) => key,
            Err(why) => return err(why),
        };
        let fields = self.field_writes(fields)?;
        Ok(crate::funceval::BoxSpec { key, class, type_args, fields })
    }

    fn field_writes(&mut self, fields: &[(FieldId, Value)]) -> R<Vec<crate::funceval::FieldWrite>> {
        use crate::funceval::{BoxField, FieldWrite};
        let mut out = Vec::with_capacity(fields.len());
        for (field, v) in fields {
            let slot = self.field_at(*field)?;
            let (class, token) = (slot.class.clone(), slot.token);
            let value = match v {
                Value::I32(_) | Value::I64(_) | Value::NativeInt(_) | Value::F(_) => BoxField::Number(v.clone()),
                Value::Obj(r) if r.is_null() => BoxField::Null,
                Value::Obj(r) => BoxField::Object(strong_handle(&self.handle(*r)?, HANDLE_STRONG)?),
                Value::Str(text) => BoxField::Pooled(crate::funceval::made_string(text).ok_or_else(|| MemoryError(format!("the string {text:?} has not been made in the program")))?),
                Value::Struct { fields: inner, .. } => BoxField::Struct(self.field_writes(inner)?),
                _ => return err("a field of the struct copy cannot be written into a box"),
            };
            out.push(FieldWrite { class, token, value });
        }
        Ok(out)
    }

    /// `EVALUATOR.md` section 8 question 10: a call the interpreter cannot make itself -- a
    /// JIT placeholder, a method with no IL body -- made in the debuggee instead, by
    /// replay. `Ok(None)` means "not made": no replay is open (`never`, a breakpoint
    /// condition, a value being rendered), or this run has recorded the call for the
    /// session to make and the caller refuses with its own sentence, which the session
    /// replaces. A call that cannot be made at all is refused here, by name and reason.
    fn made_in_debuggee(&mut self, method: MethodId, inst: &Instantiation, args: &[Value], refusal: &str) -> R<Option<Made>> {
        if !crate::funceval::replaying() {
            return Ok(None);
        }
        let name = self.method_name(method);
        let planned = match self.plan_call(method, inst, args, &name)? {
            Ok(planned) => planned,
            Err(why) => return err(format!("{refusal}; it is not run in the program instead: {why}")),
        };
        if let Some(why) = self.struct_return(method, inst, &name)? {
            return err(format!("{refusal}; it is not run in the program instead: {why}"));
        }
        // A box is handed only to a method with an IL body (an escalated frame, a
        // presentation, a setter). Measured 2026-10-20 on 10.0.13: the FCall
        // `RuntimeMethodHandle.GetMethodTable(RuntimeMethodHandleInternal)` made with the
        // copy boxed answered `MethodTable*`s of 0 and of the heap's own words, though the
        // box read back equal and a managed callee given the same box (a one-`IntPtr` struct)
        // answers it exactly; a call made with what it answered took the program down.
        // Refused here, the frame that called it is made in its place with the box instead.
        if let Some(i) = planned.iter().position(|p| matches!(p, Planned::Box(_) | Planned::Boxed { .. })) {
            let has_this = types_param_count(self.modules, method).is_some_and(|n| args.len() > n);
            let what = if has_this && i == 0 { "its receiver".to_string() } else { format!("its argument {}", if has_this { i } else { i + 1 }) };
            return err(format!(
                "{refusal}; it is not run in the program instead: {what} is a copy of a struct the evaluation holds, and a box of one is handed only to a method with an IL body"
            ));
        }
        let (module_idx, token) = unpack(method);
        match crate::funceval::next_call((module_idx, token), args.len(), &name) {
            crate::funceval::Next::Memo(answer) => self.answered(answer, refusal, method).map(Some),
            crate::funceval::Next::Mismatch(why) => {
                self.settled = true;
                err(format!("{refusal}; {why}"))
            }
            crate::funceval::Next::Unmade { first } => {
                if first {
                    match self.recorded(method, inst, planned, name)? {
                        Recorded::Call(call) => crate::funceval::record(call),
                        Recorded::String(text) => crate::funceval::want_string(&text),
                        Recorded::Box(spec) => crate::funceval::want_box(spec),
                    }
                }
                // This call is the one the evaluation needs (named either way): no enclosing
                // frame is offered in its place.
                self.settled = true;
                Ok(None)
            }
        }
    }

    /// After a stale read, why this frame (entered at `mark`, taking `args`) may not be made
    /// whole in the read's place; `None` when it may, or when no read went stale.
    ///
    /// **Decision 2a(ii-b), 2026-11-01: on a stale read, make the frame that took the
    /// collection whole in the program** -- `Enumerable.Last(headers)` as one call, which is
    /// what a debugger that makes calls does. A frame made whole runs *from its start*
    /// against the program as this evaluation's calls have left it, and those calls were
    /// made inside it (the enumerator's `MoveNext`s). So it is let through only where the
    /// state they advanced is not what it will run against:
    ///
    /// * **the object whose read went stale was first handed to this run by a call made in
    ///   the program inside the frame** (the frame was entered at or before that call's
    ///   ordinal): made whole, the frame makes that call again and gets an enumerator of its
    ///   own (Kestrel's `GetEnumeratorFast`, a writing `GetEnumerator`). An object the run
    ///   read out of the program -- the ticker `Countdown.GetEnumerator` returns from a field
    ///   -- is the one a whole frame would get again, advanced: `Max()` over it would answer
    ///   what is left, not the collection's maximum (measured, below in `EVALUATOR.md`);
    /// * **the frame does not take that object** (or a pointer into it): `get_Current` on the
    ///   advanced enumerator would answer the advanced state.
    ///
    /// The frame must also be one escalation can make at all ([`Self::plan_escalation`]): a
    /// lambda the expression wrote, an iterator the interpretation built, an `out` argument
    /// all stay refused.
    fn stale_bars(&self, args: &[Value], mark: u64) -> Option<String> {
        let (object, from) = self.stale?;
        let Some(made_at) = from else {
            return Some("the object whose read went stale was read out of the program rather than made by a call inside this frame, so made whole the frame would run against what this evaluation's calls left in it".into());
        };
        if (mark & 0xffff_ffff) as usize > made_at {
            return Some("the call that made the object whose read went stale was made before this frame was entered, so made whole the frame would run against what this evaluation's calls left in it".into());
        }
        let takes = args.iter().any(|a| match a {
            Value::Obj(r) => *r == object,
            Value::ByRef(ptr) => ptr_owner(ptr) == Some(object),
            _ => false,
        });
        takes.then(|| "it takes the object whose read went stale, and made whole would answer from the state this evaluation's calls advanced it to".into())
    }

    /// Whether an interpreted frame can be made whole in the program (section 8 question 10,
    /// step 3), and its arguments if so. **Eligible**: its receiver and every argument are
    /// the program's own values -- an object the program holds (or one an earlier call made
    /// in the program returned), null, or a primitive -- and what it returns can be held
    /// across the next `Continue`. Everything [`Self::plan_call`] refuses makes a frame
    /// ineligible, and for the same reasons: an object, a string, a struct copy, a lambda,
    /// a runtime handle or a managed pointer the *interpreter* made exists nowhere in the
    /// program (a struct receiver arrives as such a pointer), and a frame of `Monitor` or
    /// `Lock` would leave a lock taken alone. Two more for a whole frame: a struct return
    /// no answer can be held as ([`Self::struct_return`]: a ref struct, a hardware vector;
    /// since 2026-11-02 any other struct is held, in the box the runtime makes for it), and a
    /// constructor of a value type (only a class's `newobj` is made).
    fn plan_escalation(&mut self, shape: Shape, method: MethodId, inst: &Instantiation, args: &[Value], name: &str) -> R<std::result::Result<Vec<Planned>, String>> {
        let planned = match self.plan_call(method, inst, args, name)? {
            Ok(planned) => planned,
            Err(why) => return Ok(Err(why)),
        };
        // A struct the program holds in place -- a local, a field -- arrives as a live
        // value with no address of its own: no strong handle holds it, so since step 5 it is
        // passed as the live value in the round that recorded it (`CallArg::InPlace`), and a
        // replay knows it by its home and its bytes. Anything else without a reference
        // address is not a value this can pass.
        for (i, plan) in planned.iter().enumerate() {
            if let Planned::Object(r) = plan {
                let value = self.handle(*r)?;
                if reference_address(&value).is_none() && in_place_struct(&value).is_none() {
                    let what = if i == 0 && args.len() > types_param_count(self.modules, method).unwrap_or(args.len()) { "its receiver".to_string() } else { format!("its argument {}", i + 1) };
                    return Ok(Err(format!("{what} is a struct the program holds in place, which no handle holds across the call")));
                }
            }
        }
        if shape == Shape::Call {
            if let Some(why) = self.struct_return(method, inst, name)? {
                return Ok(Err(why));
            }
        }
        Ok(Ok(planned))
    }

    /// Why a call cannot be made because of what it returns: a struct (not an enum, not a
    /// primitive in a struct's clothing) that no answer can be held as. Both a leaf call and
    /// an escalated frame ask this.
    ///
    /// **A struct a method with an IL body returns is held (2026-11-02).** The runtime boxes
    /// a value-type result itself and hands it back behind a strong handle of its own
    /// (`funceval.cpp` `UnpackFuncEvalResult`: "saving a boxed VC return value", then a strong
    /// handle on the box; `CordbEval::GetResult` answers that handle, as for an object), so
    /// `session::kept_answer` keeps it as it keeps an object. The box is the copy: made by the
    /// runtime for this evaluation alone, reachable from nothing in the program, never
    /// written; every reference in it is held by it, and so by the handle, and is read again
    /// after each `Continue` -- the replay reads the box (`to_stack`, as an enum's answer
    /// already was) into the interpreter's own struct copy each round, so no reference it
    /// hands the run is one a call made since could have moved. The handle goes when the
    /// request ends, with the memo's other answers. Still refused:
    ///
    /// * a struct **a method with no IL body** returns -- an FCall, a QCall, a P/Invoke:
    ///   measured 2026-10-20 on 10.0.13, `RuntimeMethodHandle.GetStubIfNeededInternal` (an
    ///   FCall returning a `RuntimeMethodHandleInternal`) kept that way read back a field of
    ///   native garbage, and the next call made with it took the program down;
    /// * a **ref struct** (`[IsByRefLike]`: `Span<T>`, `ReadOnlySpan<T>`, a `ref` field's
    ///   home), which the runtime cannot box -- a byref inside a heap object is a pointer no
    ///   GC reports -- and which may point into the frame the call ran on, gone when it
    ///   returned;
    /// * a **hardware vector** (`System.Runtime.Intrinsics`, `System.Numerics.Vector*`),
    ///   returned in vector registers: how a func-eval copies one out is not measured here;
    /// * a struct that **holds nothing but unmanaged pointers** -- the runtime's own handles,
    ///   `TypeHandle` (`void* m_asTAddr`): an address into the runtime, which the
    ///   interpreter neither reads through (the `MethodTable*` wall) nor can hand to the
    ///   FCalls that take one (`String.FastAllocateString(MethodTable*, int)` is refused by
    ///   name). Measured 2026-11-02: without this, `TypeHandle.TypeHandleOf<string>()` inside
    ///   `String.FastAllocateString(int)` was made whole, bought nothing, and under
    ///   `onRequest` a listing's `ValueTuple` row offered it (`<not evaluated: this needs a
    ///   call to '..TypeHandleOf' ..>`) where it had shown `{System.ValueTuple<int, string>}`
    ///   (5 rows in difftest's `generics` and `nodeviews`).
    fn struct_return(&mut self, method: MethodId, inst: &Instantiation, name: &str) -> R<Option<String>> {
        let (module_idx, token) = unpack(method);
        let modules = self.modules;
        let module = modules.get(module_idx).ok_or_else(|| MemoryError(format!("module {module_idx} is not loaded")))?;
        let props = module.metadata.method_props(token)?;
        let Some((ret, _)) = types::method_sig_shapes(&module.metadata, &props.signature) else { return Ok(None) };
        // The struct's class, where it can be named: what says whether it is a ref struct.
        let mut class = None;
        let value_type = match ret.et {
            ELEMENT_TYPE_VALUETYPE => {
                class = ret.token.and_then(|t| super::instantiate::class_of_token(module, t, modules).ok()).map(|(_, c)| c);
                true
            }
            ELEMENT_TYPE_VAR | ELEMENT_TYPE_MVAR => {
                let ids = if ret.et == ELEMENT_TYPE_VAR { &inst.class } else { &inst.method };
                match ret.index.and_then(|n| ids.get(n as usize)) {
                    Some(id) => {
                        let ty = self.type_at(*id)?;
                        let mut et = 0u32;
                        com_call!(ty, GetType, &mut et)?;
                        class = com_get!(ty, GetClass => ICorDebugClass).ok();
                        // `T` = `int` as this engine spells it (`System.Int32`, a value type
                        // `GetParameterizedType` was given -- `types::primitive_element_type`)
                        // is the primitive: `Enumerable.Last<int>` returns an `int`, which a
                        // func-eval's answer holds as one (2026-11-02, the first whole frame
                        // returning a `T` a stale read made).
                        et == ELEMENT_TYPE_VALUETYPE && self.primitive_of_type(&ty).is_none()
                    }
                    None => true,
                }
            }
            _ => false,
        };
        if !value_type || self.primitive_parameter(module, ret, inst)?.is_some() {
            return Ok(None);
        }
        if props.rva == 0 {
            return Ok(Some(format!("'{name}' returns a struct, which a func-eval's answer cannot be held as")));
        }
        let Some((owner, td)) = class.as_ref().and_then(|c| modules.for_class(c).ok()) else {
            return Ok(Some(format!("'{name}' returns a struct whose type could not be read, which a func-eval's answer is not held as")));
        };
        let type_name = owner.metadata.type_def_full_name(td).unwrap_or_default();
        let by_ref_like = owner.metadata.custom_attribute(td, "System.Runtime.CompilerServices.IsByRefLikeAttribute").is_some();
        let vector = type_name.starts_with("System.Runtime.Intrinsics.") || matches!(type_name.as_str(), "System.Numerics.Vector`1" | "System.Numerics.Vector2" | "System.Numerics.Vector3" | "System.Numerics.Vector4");
        let addresses = only_unmanaged_pointers(owner, td);
        if !by_ref_like && !vector && !addresses {
            return Ok(None);
        }
        // The type as C# spells it at this call (`System.ReadOnlySpan<int>`).
        let (class_args, method_args) = self.instantiation_types(inst)?;
        let named = |ts: &[ComPtr<ICorDebugType>]| ts.iter().map(|t| types::type_name(t, modules).unwrap_or_else(|_| "?".into())).collect::<Vec<_>>();
        let shown = types::method_return_type_name(&module.metadata, &props.signature, &named(&class_args), &named(&method_args));
        Ok(Some(if by_ref_like {
            format!("'{name}' returns '{shown}', a ref struct, which cannot outlive the call: it may point into the frame the call ran on, and the runtime cannot box one to hand it back")
        } else if addresses {
            format!("'{name}' returns '{shown}', which holds nothing but unmanaged pointers into the runtime, and the evaluation can neither read through one nor hand one on")
        } else {
            format!("'{name}' returns '{shown}', a hardware vector, and how a func-eval copies one out of the vector registers is not measured")
        }))
    }

    /// Whether `args` are the arguments an escalated frame was made with: the same
    /// instantiation by name, the same primitives, and the same objects -- compared by the
    /// address each has *now*, since the call made in between may have moved them.
    fn same_call(&mut self, inst: &Instantiation, args: &[Value], names: &[String], held: &[crate::funceval::CallArg]) -> R<bool> {
        if self.instantiation_names(inst)? != names || args.len() != held.len() {
            return Ok(false);
        }
        for (arg, kept) in args.iter().zip(held) {
            let same = match (arg, kept) {
                (Value::Obj(r), crate::funceval::CallArg::Null) => r.is_null(),
                (Value::Obj(r), crate::funceval::CallArg::Object(handle)) if !r.is_null() => {
                    let mine = reference_address(&self.handle(*r)?);
                    let theirs = reference_address(&handle.cast::<ICorDebugValue>()?);
                    mine.is_some() && mine == theirs
                }
                // A struct in place is the same struct when it is at the same home with the
                // same bytes: a call that changed it is not the call the memo answered.
                (Value::Obj(r), crate::funceval::CallArg::InPlace { address, bytes, .. }) if !r.is_null() => {
                    in_place_struct(&self.handle(*r)?).is_some_and(|(a, b)| a == *address && b == *bytes)
                }
                (Value::Str(text), crate::funceval::CallArg::Made { text: made, .. }) => text == made,
                (copy @ Value::Struct { .. }, crate::funceval::CallArg::Boxed { key, .. }) => matches!(self.struct_key(copy, &mut None)?, Ok(k) if k == *key),
                // A struct in place that was boxed because the callee takes an object: the
                // same when a copy of it now has the box's key.
                (Value::Obj(r), crate::funceval::CallArg::Boxed { key, .. }) if !r.is_null() && self.in_place(*r)? => {
                    let live = self.handle(*r)?;
                    let copy = self.to_stack(&live)?;
                    matches!(self.struct_key(&copy, &mut None)?, Ok(k) if k == *key)
                }
                (value, crate::funceval::CallArg::Primitive { et, bytes }) => primitive_bytes(*et, value).as_ref() == Some(bytes),
                _ => false,
            };
            if !same {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// An instantiation's types by name, class then method.
    fn instantiation_names(&self, inst: &Instantiation) -> R<Vec<String>> {
        let (class, method) = self.instantiation_types(inst)?;
        Ok(class.iter().chain(method.iter()).map(|t| types::type_name(t, self.modules).unwrap_or_else(|_| "?".into())).collect())
    }

    /// Whether this call can be made in the debuggee, and its arguments if so. The
    /// refusals are the design's: a call is made with what the *program* holds, and
    /// nothing the interpreter made can be handed to it.
    fn plan_call(&mut self, method: MethodId, inst: &Instantiation, args: &[Value], name: &str) -> R<std::result::Result<Vec<Planned>, String>> {
        let (module_idx, token) = unpack(method);
        let modules = self.modules;
        let module = modules.get(module_idx).ok_or_else(|| MemoryError(format!("module {module_idx} is not loaded")))?;
        let props = module.metadata.method_props(token)?;
        let owner = module.metadata.type_def_full_name(props.class).unwrap_or_default();
        // A lock taken by a call made alone stays held by this thread: the interpreted
        // body that would release it goes on in *our* process, and if anything after the
        // call is refused -- which is the common case -- nothing ever releases it, and
        // every other thread that wants the lock waits forever. Running the whole method
        // that takes and releases it is step 3's (a getter func-evaluated whole).
        if matches!(owner.as_str(), "System.Threading.Monitor" | "System.Threading.Lock") {
            return Ok(Err(format!(
                "'{name}' takes or releases a lock that the rest of the interpreted body would release or had taken, and a lock taken by a call made on its own stays held by this thread if the interpretation stops before it is released"
            )));
        }
        // An allocation primitive hands back an empty object for the interpreted body to
        // fill, and the interpreter writes nowhere in the program: made alone it buys a
        // refused store. Refused, so that escalation makes the call that fills it instead
        // (`StringBuilder.ToString`, measured on `$exception.StackTrace`, 2026-10-19).
        if owner == "System.String" && props.name == "FastAllocateString" {
            return Ok(Err(format!(
                "'{name}' allocates an empty string for the interpreted body to fill, and the interpreter does not write into the program's memory"
            )));
        }
        let Some((ret, params)) = types::method_sig_shapes(&module.metadata, &props.signature) else {
            return Err(MemoryError(format!("the signature of '{name}' could not be read")));
        };
        if ret.et == ELEMENT_TYPE_BYREF {
            return Ok(Err(format!("'{name}' returns a reference (a managed pointer), which a func-eval cannot hand back")));
        }
        let has_this = args.len() == params.len() + 1;
        if !has_this && args.len() != params.len() {
            return Err(MemoryError(format!("'{name}' takes {} argument(s) and was given {}", params.len(), args.len())));
        }
        let mut planned = Vec::with_capacity(args.len());
        for (i, arg) in args.iter().enumerate() {
            let what = if has_this && i == 0 { "its receiver".to_string() } else { format!("its argument {}", if has_this { i } else { i + 1 }) };
            let param = if has_this && i == 0 { None } else { Some(params[if has_this { i - 1 } else { i }]) };
            let plan = match arg {
                Value::Obj(r) if r.is_null() => Planned::Null,
                // A struct the program holds in place, where the callee takes an object -- an
                // `object` or class-typed parameter, or `this` of a method a reference type
                // declares (`ValueType.GetHashCode` on a struct that does not override it).
                // Passed live, the runtime reads the struct's bytes as a reference: measured
                // 2026-10-24, `myInts[1].GetHashCode()` made `RuntimeHelpers.GetMethodTable`
                // with it and the call threw NullReferenceException. C# boxes a copy there
                // (`constrained.`, III.2.1), and so does this: the copy is boxed in the
                // program, as step 5 boxes a copy the interpretation holds.
                Value::Obj(r) if self.takes_object(method, param, inst)? && self.in_place(*r)? => {
                    if !crate::settings::preferences(|p| p.box_struct_copies) {
                        return Ok(Err(format!("{what} is a struct the program holds, passed where an object is taken, and boxing a copy of it in the program is turned off (funcEvalBoxStructCopies)")));
                    }
                    let live = self.handle(*r)?;
                    let copy = self.to_stack(&live)?;
                    match self.plan_box(&copy)? {
                        Ok(BoxPlan::Ready { key, handle }) => Planned::Boxed { key, handle },
                        Ok(BoxPlan::String(text)) => Planned::String(text),
                        Ok(BoxPlan::Make) => Planned::Box(copy),
                        Err(why) => return Ok(Err(format!("{what} is a struct the program holds, passed where an object is taken, and a copy of it cannot be boxed there: {why}"))),
                    }
                }
                Value::Obj(r) => Planned::Object(*r),
                Value::I32(_) | Value::I64(_) | Value::NativeInt(_) | Value::F(_) => {
                    let Some(param) = param else {
                        return Ok(Err(format!("{what} is a value of a value type, which is passed by reference")));
                    };
                    let Some(et) = self.primitive_parameter(module, param, inst)? else {
                        return Ok(Err(format!("{what} is a number, and the parameter it is passed to is not one of the primitive types a func-eval argument is made of")));
                    };
                    match primitive_bytes(et, arg) {
                        Some(bytes) => Planned::Primitive { et, bytes },
                        None => return Ok(Err(format!("{what} does not fit the parameter's type"))),
                    }
                }
                Value::ByRef(_) => {
                    return Ok(Err(format!("{what} is a managed pointer the evaluation holds, which cannot be handed to the program")));
                }
                // Step 5: made in the program for the call (an allocation, nothing the program
                // holds is written), at the parameter a string can be passed to.
                Value::Str(text) => {
                    if param.is_some_and(|p| !matches!(p.et, ELEMENT_TYPE_STRING | ELEMENT_TYPE_OBJECT | ELEMENT_TYPE_CLASS | ELEMENT_TYPE_VAR | ELEMENT_TYPE_MVAR)) {
                        return Ok(Err(format!("{what} is a string this evaluation built, and the parameter it is passed to does not take a string")));
                    }
                    match crate::funceval::made_string(text) {
                        Some(handle) => Planned::Made { text: text.clone(), handle },
                        None => Planned::String(text.clone()),
                    }
                }
                Value::Built(_) => {
                    return Ok(Err(format!("{what} is an object this evaluation built (section 8 question 8), which exists nowhere in the program")));
                }
                // Step 5: boxed in the program first (the runtime unboxes it for a struct
                // parameter or a value class's `this`), where its fields are values a box can
                // hold.
                Value::Struct { .. } => {
                    if param.is_some_and(|p| !matches!(p.et, ELEMENT_TYPE_VALUETYPE | ELEMENT_TYPE_OBJECT | ELEMENT_TYPE_CLASS | ELEMENT_TYPE_VAR | ELEMENT_TYPE_MVAR)) {
                        return Ok(Err(format!("{what} is a copy of a struct the evaluation holds, and the parameter it is passed to does not take one")));
                    }
                    // `funcEvalBoxStructCopies: false` (2026-11-01, question 3; default true):
                    // nothing is boxed in the program for a copy, and the call is refused.
                    if !crate::settings::preferences(|p| p.box_struct_copies) {
                        return Ok(Err(format!("{what} is a copy of a struct the evaluation holds, not a value in the program, and boxing it there is turned off (funcEvalBoxStructCopies)")));
                    }
                    match self.plan_box(arg)? {
                        Ok(BoxPlan::Ready { key, handle }) => Planned::Boxed { key, handle },
                        Ok(BoxPlan::String(text)) => Planned::String(text),
                        Ok(BoxPlan::Make) => Planned::Box(arg.clone()),
                        Err(why) => return Ok(Err(format!("{what} is a copy of a struct the evaluation holds, not a value in the program, and it cannot be boxed there: {why}"))),
                    }
                }
                Value::Lambda(_) => {
                    return Ok(Err(format!("{what} is a lambda written in the expression, which has no delegate in the program")));
                }
                Value::Function(_) => {
                    return Ok(Err(format!("{what} is a function pointer from this evaluation's ldftn, which the program has no entry point for")));
                }
                Value::TypeHandle(_) | Value::FieldHandle(_) => {
                    return Ok(Err(format!("{what} is a runtime handle the evaluation holds, not a value in the program")));
                }
            };
            planned.push(plan);
        }
        Ok(Ok(planned))
    }

    /// Whether a value is a struct the program holds in place, not a reference.
    fn in_place(&mut self, r: Ref) -> R<bool> {
        let value = self.handle(r)?;
        Ok(reference_address(&value).is_none() && in_place_struct(&value).is_some())
    }

    /// Whether an argument is taken as an object: `this` of a method a reference type
    /// declares (`System.Enum` is one, though it extends `ValueType`), or a parameter of
    /// type `object`, a class or an interface, or a generic parameter this call makes one.
    fn takes_object(&mut self, method: MethodId, param: Option<types::SigShape>, inst: &Instantiation) -> R<bool> {
        let Some(param) = param else {
            let (module, token) = self.method_module(method)?;
            let class = module.metadata.method_props(token)?.class;
            let enum_itself = module.metadata.type_def_full_name(class).is_ok_and(|n| n == "System.Enum");
            return Ok(enum_itself || !super::instantiate::is_value_type(module, class));
        };
        Ok(match param.et {
            ELEMENT_TYPE_OBJECT | ELEMENT_TYPE_CLASS => true,
            ELEMENT_TYPE_VAR | ELEMENT_TYPE_MVAR => {
                let ids = if param.et == ELEMENT_TYPE_VAR { &inst.class } else { &inst.method };
                let Some(id) = param.index.and_then(|n| ids.get(n as usize)) else { return Ok(false) };
                let ty = self.type_at(*id)?;
                let mut et = 0u32;
                com_call!(ty, GetType, &mut et)?;
                matches!(et, ELEMENT_TYPE_CLASS | ELEMENT_TYPE_OBJECT | ELEMENT_TYPE_STRING | ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_ARRAY)
            }
            _ => false,
        })
    }

    /// The primitive element type a parameter takes a number as: the primitive itself, an
    /// enum's underlying type (funceval normalises an enum parameter to it,
    /// `MetaSig::NextArgNormalized`), a pointer as a native int, and a generic parameter
    /// as what this call's instantiation makes it.
    fn primitive_parameter(&mut self, module: &Module, param: types::SigShape, inst: &Instantiation) -> R<Option<u32>> {
        let et = match param.et {
            ELEMENT_TYPE_VAR | ELEMENT_TYPE_MVAR => {
                let ids = if param.et == ELEMENT_TYPE_VAR { &inst.class } else { &inst.method };
                let Some(id) = param.index.and_then(|n| ids.get(n as usize)) else { return Ok(None) };
                let ty = self.type_at(*id)?;
                let mut et = 0u32;
                com_call!(ty, GetType, &mut et)?;
                if et == ELEMENT_TYPE_VALUETYPE {
                    return Ok(self.enum_underlying_of_type(&ty));
                }
                et
            }
            ELEMENT_TYPE_VALUETYPE => {
                let Some(token) = param.token else { return Ok(None) };
                let Ok((_, class)) = super::instantiate::class_of_token(module, token, self.modules) else { return Ok(None) };
                return Ok(self.enum_underlying(&class));
            }
            ELEMENT_TYPE_PTR | ELEMENT_TYPE_FNPTR => ELEMENT_TYPE_I,
            et => et,
        };
        Ok(types::is_primitive(et).then_some(et).filter(|et| *et != ELEMENT_TYPE_STRING && *et != ELEMENT_TYPE_OBJECT))
    }

    /// The primitive a value type is, by its class's name (`System.Int32`): what a type this
    /// engine built for `int` is typed as (`types::primitive_element_type`).
    fn primitive_of_type(&self, ty: &ComPtr<ICorDebugType>) -> Option<u32> {
        let class = com_get!(ty, GetClass => ICorDebugClass).ok()?;
        let (module, td) = self.modules.for_class(&class).ok()?;
        types::primitive_element_type(&module.metadata.type_def_full_name(td).ok()?)
    }

    fn enum_underlying_of_type(&self, ty: &ComPtr<ICorDebugType>) -> Option<u32> {
        let class = com_get!(ty, GetClass => ICorDebugClass).ok()?;
        self.enum_underlying(&class)
    }

    /// An enum's underlying primitive: the element type of its one instance field,
    /// `value__` (II.14.3).
    fn enum_underlying(&self, class: &ComPtr<ICorDebugClass>) -> Option<u32> {
        let (module, td) = self.modules.for_class(class).ok()?;
        let fields = module.metadata.enum_fields(td).ok()?;
        fields.into_iter().find_map(|fd| {
            let f = module.metadata.field_props(fd).ok()?;
            (f.name == "value__" && f.attrs & fdStatic == 0).then(|| f.signature.get(1).copied().map(u32::from)).flatten()
        })
    }

    /// The call as the session will make it: the function, its type arguments, and every
    /// argument converted to something that survives a `Continue` -- a strong handle on an
    /// object, the bytes of a primitive -- plus a pinned handle on every object this
    /// evaluation took an address inside, when a pointer is among the arguments.
    ///
    /// Step 5: a struct the program holds in place is passed as the live value
    /// (`CallArg::InPlace`), and a string the interpretation built as the object the
    /// request made for it -- or, where none is made yet, that string is what this round
    /// asks for instead of the call (`Recorded::String`), and the call is recorded in the
    /// next round with it.
    fn recorded(&mut self, method: MethodId, inst: &Instantiation, planned: Vec<Planned>, name: String) -> R<Recorded> {
        match planned.iter().find_map(Planned::prerequisite) {
            Some(Prerequisite::String(text)) => return Ok(Recorded::String(text)),
            Some(Prerequisite::Box(value)) => return Ok(Recorded::Box(self.box_spec(&value)?)),
            None => {}
        }
        let (module_idx, token) = unpack(method);
        let (module, _) = self.method_module(method)?;
        let function = module.function(token)?;
        let (class, method_args) = self.instantiation_types(inst)?;
        let type_args: Vec<ComPtr<ICorDebugType>> = class.into_iter().chain(method_args).collect();
        let mut args = Vec::with_capacity(planned.len());
        let mut pointer = false;
        for plan in planned {
            args.push(match plan {
                Planned::Null => crate::funceval::CallArg::Null,
                Planned::Primitive { et, bytes } => {
                    pointer |= matches!(et, ELEMENT_TYPE_I | ELEMENT_TYPE_U);
                    crate::funceval::CallArg::Primitive { et, bytes }
                }
                Planned::Object(r) => {
                    let value = self.handle(r)?;
                    match in_place_struct(&value) {
                        Some((address, bytes)) if reference_address(&value).is_none() => crate::funceval::CallArg::InPlace { value, address, bytes },
                        _ => crate::funceval::CallArg::Object(strong_handle(&value, HANDLE_STRONG)?),
                    }
                }
                Planned::Made { text, handle } => crate::funceval::CallArg::Made { text, handle },
                Planned::Boxed { key, handle } => crate::funceval::CallArg::Boxed { key, handle },
                Planned::String(_) | Planned::Box(_) => unreachable!("what is still to be made is asked for above"),
            });
        }
        let mut pins = Vec::new();
        if pointer {
            let mut seen: Vec<Ref> = Vec::new();
            for (_, owner) in self.addressed.clone() {
                if seen.contains(&owner) {
                    continue;
                }
                seen.push(owner);
                let value = self.handle(owner)?;
                pins.push(strong_handle(&value, HANDLE_PINNED)?);
            }
        }
        Ok(Recorded::Call(crate::funceval::Call { key: (module_idx, token), name, function, type_args, args, pins, escalation: None, new_object: false }))
    }

    /// A memo entry, as the interpreted caller sees it.
    fn answered(&mut self, answer: crate::funceval::Answer, refusal: &str, method: MethodId) -> R<Made> {
        // An object this answer hands the run for the first time is the call's own (an
        // enumerator `GetEnumeratorFast` made): kept with the call's ordinal, for a stale read
        // to ask (`stale_bars`). One the run had already met keeps no such mark.
        let known = self.handles.len();
        let made = self.answered_value(answer, refusal, method)?;
        if let Made::Returned(Some(Value::Obj(r))) = &made {
            if !r.is_null() && r.0 as usize > known {
                if let Some(ordinal) = crate::funceval::last_ordinal() {
                    self.from_call.entry(*r).or_insert(ordinal);
                }
            }
        }
        Ok(made)
    }

    /// [`Self::answered`] before it notes which call an object came from.
    fn answered_value(&mut self, answer: crate::funceval::Answer, refusal: &str, method: MethodId) -> R<Made> {
        use crate::funceval::Answer;
        Ok(match answer {
            Answer::Void => Made::Returned(None),
            Answer::Null => Made::Returned(Some(Value::Obj(Ref::NULL))),
            Answer::Object(handle) => {
                let value = handle.cast::<ICorDebugValue>()?;
                // A reference to a box -- an `object` return holding an `int`, what
                // `Array.InternalGetValue` hands `GetValue` -- stays the reference it is
                // (2026-10-26): read through it, it was the `int` itself, and the caller's
                // `object` return had nothing left to say what it held ("it returns a
                // 'object', which is not rendered yet"). Only for a call *declared* to return
                // `object`: a value type's result comes back as a handle to a box of it too
                // (an enum, a struct), and that is the value, read as before -- keeping it a
                // reference broke `Exception.StackTrace`'s `and` over a made enum.
                if self.returns_object(method) && reference_to_box(&value) {
                    return Ok(Made::Returned(Some(Value::Obj(self.intern(&value)))));
                }
                Made::Returned(Some(self.to_stack(&value)?))
            }
            Answer::Primitive { et, bytes } => Made::Returned(Some(stack_primitive(et, &bytes).ok_or_else(|| MemoryError(format!("{refusal}; it ran in the program and returned a value of element type 0x{et:x}, which the interpreter does not hold")))?)),
            Answer::Threw { exception, type_name } => {
                let value = exception.cast::<ICorDebugValue>()?;
                Made::Threw { exception: self.intern(&value), type_name }
            }
            Answer::Failed(why) => {
                self.settled = true;
                return err(why);
            }
        })
    }

    fn address_of_inner(&mut self, ptr: &cil::value::ManagedPtr) -> R<Option<u64>> {
        use cil::value::ManagedPtr;
        let value = match ptr {
            ManagedPtr::Field { obj, field } => {
                let object = self.handle(*obj)?;
                let slot = self.field_at(*field)?;
                let (class, token) = (slot.class.clone(), slot.token);
                let peeled = values::peel(&object)?;
                if peeled.is_null {
                    return Ok(None);
                }
                // A string's characters are not a field ICorDebug will hand over, but
                // where they start is the runtime's to say: `GetArrayLayout` answers a
                // string as an array of `char` and gives the offset of its first element
                // (dacdbiimpl.cpp). Every span over a live string -- `AsSpan`,
                // `GetRawStringData`, the ordinal compare under `StartsWith(string)` --
                // starts from this address.
                if self.string_internal(&class, token) == Some(StringField::FirstChar) {
                    return self.first_char_address(&object);
                }
                let object = peeled.value.cast::<ICorDebugObjectValue>()?;
                match com_get!(object, GetFieldValue => ICorDebugValue, class.as_raw(), token) {
                    Ok(read) => read,
                    Err(e) => return Err(MemoryError(format!("taking the address: {}: {e}", self.describe_field_read(&class, token, &peeled.ty)))),
                }
            }
            ManagedPtr::Element { array, index } => {
                let value = self.handle(*array)?;
                values::array_element_at(&value, &[*index], self.modules)?
            }
            // A pointer into our own frames, temporaries or copies has no address the
            // debuggee could dereference: it is a value we hold, not a location it has.
            _ => return Ok(None),
        };
        let mut address = 0u64;
        if com_call!(value, GetAddress, &mut address).is_err() || address == 0 {
            return Ok(None);
        }
        Ok(Some(address))
    }

    /// Whether a type is an interface (II.23.1.15 `tdInterface`).
    ///
    /// Only a `TypeDef` can say, so a type with no class behind it -- a primitive, an
    /// array, a generic parameter -- answers false, which is correct for all three.
    fn is_interface(&mut self, ty: &ComPtr<ICorDebugType>) -> R<bool> {
        let Ok(class) = com_get!(ty, GetClass => ICorDebugClass) else { return Ok(false) };
        let Ok((module, token)) = self.modules.for_class(&class) else { return Ok(false) };
        let Ok(props) = module.metadata.type_def_props(token) else { return Ok(false) };
        Ok(props.flags & tdInterface != 0)
    }

    /// The address of a live string's first character: the object's address and the
    /// offset the runtime gives for a string's first element. `None` where either is not
    /// to be had, which the interpreter refuses by name.
    fn first_char_address(&mut self, string: &ComPtr<ICorDebugValue>) -> R<Option<u64>> {
        let Some(object) = reference_address(string) else { return Ok(None) };
        let process = self.process()?.cast::<ICorDebugProcess5>()?;
        let mut id = COR_TYPEID { token1: 0, token2: 0 };
        com_call!(process, GetTypeID, object, &mut id)?;
        let mut layout = COR_ARRAY_LAYOUT {
            componentID: COR_TYPEID { token1: 0, token2: 0 },
            componentType: 0,
            firstElementOffset: 0,
            elementSize: 0,
            countOffset: 0,
            rankSize: 0,
            numRanks: 0,
            rankOffset: 0,
        };
        com_call!(process, GetArrayLayout, id, &mut layout)?;
        if layout.componentType != ELEMENT_TYPE_CHAR || layout.elementSize != 2 {
            return Ok(None);
        }
        Ok(Some(object + u64::from(layout.firstElementOffset)))
    }

    /// The debuggee process, from any loaded module.
    fn process(&mut self) -> R<ComPtr<ICorDebugProcess>> {
        if let Some(p) = &self.process {
            return Ok(p.clone());
        }
        let (_, module) = self.modules.iter().next().ok_or_else(|| MemoryError("no module is loaded".into()))?;
        let process = com_get!(module.raw, GetProcess => ICorDebugProcess)?;
        self.process = Some(process.clone());
        Ok(process)
    }

    /// A value type's copy: every instance field, in metadata order, read to a stack value
    /// and keyed by the same id a `ldfld` in the getter's body will resolve to.
    fn read_struct(&mut self, value: &ComPtr<ICorDebugValue>, ty: &ComPtr<ICorDebugType>) -> R<Value> {
        let class = com_get!(ty, GetClass => ICorDebugClass)?;
        let (module, td) = self.modules.for_class(&class)?;
        let module_idx = self.module_index(module)?;
        let object = value.cast::<ICorDebugObjectValue>()?;
        let type_id = self.intern_type(ty.clone());
        let mut fields = Vec::new();
        for fd in module.metadata.enum_fields(td).unwrap_or_default() {
            let Ok(props) = module.metadata.field_props(fd) else { continue };
            if props.attrs & fdStatic != 0 || props.attrs & fdLiteral != 0 {
                continue;
            }
            let read = com_get!(object, GetFieldValue => ICorDebugValue, class.as_raw(), fd)?;
            let field = self.intern_field(module_idx, class.clone(), None, fd);
            let stacked = self.to_stack(&read)?;
            fields.push((field, stacked));
        }
        Ok(Value::Struct { ty: type_id, fields })
    }

    fn module_index(&self, module: &Module) -> R<usize> {
        self.modules
            .iter()
            .find(|(_, m)| std::ptr::eq(*m, module))
            .map(|(i, _)| i)
            .ok_or_else(|| MemoryError("the declaring module is not registered".into()))
    }

    /// A field of a struct copy by its metadata name, for the handful of BCL structs whose
    /// value this engine spells itself: `System.Decimal` and `System.Nullable<T>`.
    fn struct_field_named<'v>(&self, fields: &'v [(FieldId, Value)], name: &str) -> Option<&'v Value> {
        for (fid, value) in fields {
            let Ok(slot) = self.field_at(*fid) else { continue };
            let Ok((module, _)) = self.modules.for_class(&slot.class) else { continue };
            if module.metadata.field_props(slot.token).ok().map(|f| f.name).as_deref() == Some(name) {
                return Some(value);
            }
        }
        None
    }

    /// A struct copy the interpretation holds, for showing (`values::StructCopy`): every
    /// instance field by name, a number at the field's declared type (an enum by name), an
    /// object the program holds as its live value, a string, a decimal or a nullable as the
    /// value it spells, and a struct field as a copy of its own. `None` for anything that is
    /// not a struct copy.
    pub fn struct_copy(&mut self, value: &Value) -> R<Option<values::StructCopy>> {
        let Value::Struct { ty, fields } = value else { return Ok(None) };
        let t = self.type_at(*ty)?;
        let type_name = types::type_name(&t, self.modules).unwrap_or_else(|_| "?".into());
        let generics: Vec<String> = types::type_parameters(&t)?.iter().map(|a| types::type_name(a, self.modules).unwrap_or_else(|_| "?".into())).collect();
        let mut out = Vec::with_capacity(fields.len());
        for (field, v) in fields {
            let slot = self.field_at(*field)?;
            let (class, token) = (slot.class.clone(), slot.token);
            let (module, _) = self.modules.for_class(&class)?;
            let props = module.metadata.field_props(token)?;
            let sig = props.signature.get(1..).unwrap_or_default().to_vec();
            let declared = types::type_name_from_sig(&module.metadata, &sig, &generics, &[]);
            let enum_of = self.enum_of_field_sig(module, &sig);
            // An auto-property's backing field under the property's name, as the value
            // layer shows a live struct's (`values::display_field_name`).
            out.push((values::display_field_name(&props.name), self.copy_field(v, &declared, enum_of)?));
        }
        let held = self.hold(value);
        let is_nullable = com_get!(t, GetClass => ICorDebugClass)
            .ok()
            .and_then(|class| self.modules.for_class(&class).ok().and_then(|(module, td)| module.metadata.type_def_full_name(td).ok()))
            .is_some_and(|full| full == "System.Nullable`1");
        let nullable = if is_nullable { self.nullable_is_null(value) } else { None };
        let mut copy = values::StructCopy { type_name, fields: out, display: None, ty: t.clone(), held, nullable: nullable.is_some() };
        // A `Nullable<T>` shows as what it holds, or `null` (2026-10-26; it was `{12}`, its
        // `ToString()` in braces, and `{int?}` under `never`): the text a live one has.
        match nullable {
            Some(true) => copy.display = Some("null".into()),
            Some(false) => copy.display = copy.field_text("value", false, self.modules),
            None => {}
        }
        if nullable.is_some() {
            return Ok(Some(copy));
        }
        // Its `[DebuggerDisplay]`, where every fragment names one of its fields; a fragment
        // that needs anything more leaves the type in braces (a copy runs no code).
        if let Some((_, Some(spec))) = crate::display::lookup(&t, self.modules) {
            copy.display = crate::display::render_with(&spec, |expr, nq| copy.field_text(expr, nq, self.modules));
            if let Some(renamed) = spec.type_name {
                copy.type_name = renamed;
            }
        }
        Ok(Some(copy))
    }

    /// A struct copy as [`values::Held`]: the struct this interpretation holds, its ids
    /// (type, fields, objects) replaced by what they stand for, so another interpretation at
    /// this stop can take it back with [`Self::import`]. `Err` names the first part that
    /// exists only in this interpretation.
    fn hold(&self, value: &Value) -> std::result::Result<values::Held, String> {
        let Value::Struct { ty, fields } = value else { return Err("it is not a struct".into()) };
        let ty = self.type_at(*ty).map_err(|e| e.to_string())?;
        let mut out = Vec::with_capacity(fields.len());
        for (field, v) in fields {
            let slot = self.field_at(*field).map_err(|e| e.to_string())?;
            let (module, _) = self.modules.for_class(&slot.class).map_err(|e| e.to_string())?;
            let module_idx = self.module_index(module).map_err(|e| e.to_string())?;
            let value = match v {
                Value::I32(_) | Value::I64(_) | Value::NativeInt(_) | Value::F(_) => values::HeldValue::Number(v.clone()),
                Value::Obj(r) if r.is_null() => values::HeldValue::Null,
                Value::Obj(r) => match self.value_of(*r) {
                    Some(live) => values::HeldValue::Object(live.clone()),
                    None => return Err("a field holds a value the program does not hold".into()),
                },
                Value::Str(text) => values::HeldValue::Str(text.clone()),
                Value::Struct { .. } => values::HeldValue::Struct(self.hold(v)?),
                Value::TypeHandle(t) => values::HeldValue::Type(self.type_at(*t).map_err(|e| e.to_string())?),
                Value::Built(_) => return Err("a field holds an object this evaluation built, which exists nowhere in the program".into()),
                Value::Lambda(_) => return Err("a field holds a lambda written in the expression".into()),
                Value::Function(_) => return Err("a field holds a function pointer from this evaluation's ldftn".into()),
                Value::ByRef(_) => return Err("a field holds a managed pointer the evaluation holds".into()),
                Value::FieldHandle(_) => return Err("a field holds a runtime handle the evaluation holds".into()),
            };
            out.push(values::HeldField { module_idx, class: slot.class.clone(), token: slot.token, value });
        }
        Ok(values::Held { ty, fields: out })
    }

    /// A struct copy another interpretation held ([`Self::hold`]), as this one's own
    /// `Value::Struct`: its type and fields interned here, under the ids a `ldfld` in this
    /// interpretation resolves to (`intern_field` keys an instance field by its token), and
    /// its objects by address (`intern`), so it is the same struct to every body that reads it.
    pub fn import(&mut self, held: &values::Held) -> R<Value> {
        let ty = self.intern_type(held.ty.clone());
        let mut fields = Vec::with_capacity(held.fields.len());
        for f in &held.fields {
            let id = self.intern_field(f.module_idx, f.class.clone(), None, f.token);
            let value = match &f.value {
                values::HeldValue::Number(n) => n.clone(),
                values::HeldValue::Null => Value::Obj(Ref::NULL),
                values::HeldValue::Str(text) => Value::Str(text.clone()),
                values::HeldValue::Object(live) => Value::Obj(self.intern(live)),
                values::HeldValue::Struct(inner) => self.import(inner)?,
                values::HeldValue::Type(t) => Value::TypeHandle(self.intern_type(t.clone())),
            };
            fields.push((id, value));
        }
        Ok(Value::Struct { ty, fields })
    }

    /// One field of a struct copy, at the type the field declares.
    fn copy_field(&mut self, v: &Value, declared: &str, enum_of: Option<(usize, u32, u32)>) -> R<values::CopyField> {
        use values::CopyField;
        let shown = |cs: &super::primitive::CsValue| match super::synthetic(cs) {
            crate::Error::Synthetic { value, type_name } => CopyField::Computed { value, type_name },
            other => CopyField::Unavailable(other.to_string()),
        };
        Ok(match v {
            Value::Obj(r) if r.is_null() => CopyField::Computed { value: "null".into(), type_name: declared.to_string() },
            Value::Obj(r) => match self.value_of(*r) {
                Some(live) => CopyField::Live(live.clone()),
                None => CopyField::Unavailable("the value is not one the program holds".into()),
            },
            Value::Str(text) => shown(&super::primitive::CsValue::String(text.clone())),
            Value::I32(_) | Value::I64(_) | Value::NativeInt(_) | Value::F(_) => {
                if let Some((module_idx, td, et)) = enum_of {
                    let module = self.modules.get(module_idx).ok_or_else(|| MemoryError(format!("module {module_idx} is not loaded")))?;
                    let width = match et {
                        ELEMENT_TYPE_I1 | ELEMENT_TYPE_U1 | ELEMENT_TYPE_BOOLEAN => 1,
                        ELEMENT_TYPE_I2 | ELEMENT_TYPE_U2 | ELEMENT_TYPE_CHAR => 2,
                        ELEMENT_TYPE_I8 | ELEMENT_TYPE_U8 => 8,
                        _ => 4,
                    };
                    let raw = v.as_i64().unwrap_or(0).to_le_bytes()[..width].to_vec();
                    let text = values::enum_text_of(&raw, module, td)?;
                    return Ok(CopyField::Computed { value: text, type_name: declared.to_string() });
                }
                match super::getter::narrow(v, declared) {
                    Some(cs) => shown(&cs),
                    None => CopyField::Unavailable(format!("a field of type '{declared}' is not rendered yet")),
                }
            }
            Value::Struct { fields, .. } => {
                if let Some(d) = self.decimal_of(v) {
                    shown(&super::primitive::CsValue::Decimal(d))
                } else if self.nullable_is_null(v) == Some(true) {
                    CopyField::Computed { value: "null".into(), type_name: declared.to_string() }
                } else if self.nullable_is_null(v) == Some(false) {
                    let inner = self.struct_field_named(fields, "value").cloned();
                    let inner_name = declared.trim_end_matches('?').to_string();
                    match inner {
                        Some(inner) => self.copy_field(&inner, &inner_name, None)?,
                        None => CopyField::Unavailable("a nullable's value could not be read".into()),
                    }
                } else {
                    match self.struct_copy(v)? {
                        Some(copy) => CopyField::Copy(copy),
                        None => CopyField::Unavailable("not a struct".into()),
                    }
                }
            }
            Value::Built(_) => CopyField::Unavailable("an object this evaluation built, which exists nowhere in the program".into()),
            Value::Lambda(_) => CopyField::Unavailable("a lambda written in the expression".into()),
            Value::Function(_) => CopyField::Unavailable("a function pointer from this evaluation's ldftn".into()),
            Value::ByRef(_) => CopyField::Unavailable("a managed pointer the evaluation holds".into()),
            Value::TypeHandle(_) | Value::FieldHandle(_) => CopyField::Unavailable("a runtime handle the evaluation holds".into()),
        })
    }

    /// The enum a field signature names (`VALUETYPE` and a `TypeDefOrRef` coded index), as
    /// its module, `TypeDef` and underlying element type; `None` for anything else.
    fn enum_of_field_sig(&self, module: &crate::module::Module, sig: &[u8]) -> Option<(usize, u32, u32)> {
        if u32::from(*sig.first()?) != ELEMENT_TYPE_VALUETYPE {
            return None;
        }
        // II.23.2: a compressed unsigned integer.
        let b = sig.get(1..)?;
        let coded = match b[0] {
            x if x & 0x80 == 0 => u32::from(x),
            x if x & 0xC0 == 0x80 => (u32::from(x & 0x3F) << 8) | u32::from(*b.get(1)?),
            x => (u32::from(x & 0x1F) << 24) | (u32::from(*b.get(1)?) << 16) | (u32::from(*b.get(2)?) << 8) | u32::from(*b.get(3)?),
        };
        let table = match coded & 3 {
            0 => 0x02,
            1 => 0x01,
            _ => return None,
        };
        let token = (table << 24) | (coded >> 2);
        let (_, class) = super::instantiate::class_of_token(module, token, self.modules).ok()?;
        let (owner, td) = self.modules.for_class(&class).ok()?;
        let et = values::enum_underlying(owner, td)?;
        Some((self.module_index(owner).ok()?, td, et))
    }

    /// The `Decimal` a struct copy of `System.Decimal` holds, from its `_flags`, `_hi32`
    /// and `_lo64` fields -- the layout the debuggee has. `None` when the value is not a
    /// decimal at all, which is how the callers below decline a value they cannot spell.
    pub fn decimal_of(&self, value: &Value) -> Option<super::decimal::Decimal> {
        let Value::Struct { fields, .. } = value else { return None };
        let flags = self.struct_field_named(fields, "_flags")?.as_i64()? as u32;
        let hi = self.struct_field_named(fields, "_hi32")?.as_i64()? as u32;
        let lo = self.struct_field_named(fields, "_lo64")?.as_i64()? as u64;
        // Guard against a same-named field on some other struct: a decimal has exactly
        // these three and nothing else instance-side.
        if fields.len() != 3 {
            return None;
        }
        Some(super::decimal::Decimal::from_bits(flags, hi, lo))
    }

    /// A `System.Decimal` struct copy from a `Decimal`, so a decimal argument or an
    /// intrinsic result can go on the interpreter's stack as the value the debuggee's own
    /// `decimal` fields spell.
    pub fn decimal_value(&mut self, d: &super::decimal::Decimal) -> R<Value> {
        let ty = super::instantiate::named_type("System.Decimal", self.modules)?;
        let class = com_get!(ty, GetClass => ICorDebugClass)?;
        let (module, td) = self.modules.for_class(&class)?;
        let module_idx = self.module_index(module)?;
        let (flags, hi, lo) = d.to_bits();
        // The tokens of the three instance fields, so the ids match what a `ldfld` in a
        // `d.ToString()`-shaped read of the result would resolve to.
        let mut tokens: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
        for fd in module.metadata.enum_fields(td).unwrap_or_default() {
            let Ok(f) = module.metadata.field_props(fd) else { continue };
            if f.attrs & fdStatic == 0 && f.attrs & fdLiteral == 0 {
                tokens.insert(f.name, fd);
            }
        }
        let type_id = self.intern_type(ty.clone());
        let mut fields = Vec::new();
        for (name, value) in [("_flags", Value::I32(flags as i32)), ("_hi32", Value::I32(hi as i32)), ("_lo64", Value::I64(lo as i64))] {
            let Some(&tok) = tokens.get(name) else {
                return err("System.Decimal's fields are not the layout this engine expects");
            };
            let field = self.intern_field(module_idx, class.clone(), None, tok);
            fields.push((field, value));
        }
        Ok(Value::Struct { ty: type_id, fields })
    }

    /// A `System.Nullable<T>` struct for the interpreter's stack, from the value it holds (as
    /// the stack holds a `T`) or none: a `T?` the evaluation computed, passed on to a parameter
    /// declared `T?` (2026-10-26). `ty` is the constructed `Nullable<T>`. The field ids are
    /// the ones a `ldfld` in the callee resolves to, as [`Self::decimal_value`]'s are.
    pub(super) fn nullable_value(&mut self, ty: &ComPtr<ICorDebugType>, value: Option<Value>) -> R<Value> {
        let class = com_get!(ty, GetClass => ICorDebugClass)?;
        let (module, td) = self.modules.for_class(&class)?;
        if module.metadata.type_def_full_name(td).ok().as_deref() != Some("System.Nullable`1") {
            return err("a nullable argument's type is not System.Nullable`1");
        }
        let module_idx = self.module_index(module)?;
        let mut tokens: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
        for fd in module.metadata.enum_fields(td).unwrap_or_default() {
            let Ok(f) = module.metadata.field_props(fd) else { continue };
            if f.attrs & fdStatic == 0 && f.attrs & fdLiteral == 0 {
                tokens.insert(f.name, fd);
            }
        }
        let (Some(&has_token), Some(&value_token)) = (tokens.get("hasValue"), tokens.get("value")) else {
            return err("System.Nullable`1's fields are not the layout this engine expects");
        };
        let inner = types::type_parameters(ty)?
            .into_iter()
            .next()
            .ok_or_else(|| MemoryError("a Nullable<T> with no type argument".into()))?;
        let has_value = value.is_some();
        let held = match value {
            Some(v) => v,
            None => self.zero_of(&inner)?,
        };
        let type_id = self.intern_type(ty.clone());
        let has_field = self.intern_field(module_idx, class.clone(), None, has_token);
        let value_field = self.intern_field(module_idx, class, None, value_token);
        Ok(Value::Struct { ty: type_id, fields: vec![(has_field, Value::I32(i32::from(has_value))), (value_field, held)] })
    }

    /// Whether a value is a `System.Nullable<T>` with no value. `None` when it is not a
    /// nullable struct at all.
    pub fn nullable_is_null(&self, value: &Value) -> Option<bool> {
        let Value::Struct { fields, .. } = value else { return None };
        let has = self.struct_field_named(fields, "hasValue")?;
        Some(!has.is_truthy())
    }

    /// A type id for a live type, for a value the binder builds into the interpreter's heap.
    pub(super) fn type_id(&mut self, ty: &ComPtr<ICorDebugType>) -> TypeId {
        self.intern_type(ty.clone())
    }

    /// The zero of a type as the interpreter's stack holds it: an element of `new T[n]`.
    pub(super) fn zero_value(&mut self, ty: &ComPtr<ICorDebugType>) -> R<Value> {
        self.zero_of(ty)
    }

    /// `x is T` on a value whose runtime type is `from` (C# §12.12.12): a reference, boxing or
    /// unboxing conversion from `from` to `to` exists. Every non-null value is an `object`; a
    /// primitive is tested as its framework struct, so `5 is IComparable` reaches `Int32`'s
    /// interfaces. An interface walk that cannot complete refuses (`is_assignable`), never
    /// answers `false` on a guess.
    pub(super) fn is_instance_of(&mut self, from: &ComPtr<ICorDebugType>, to: &ComPtr<ICorDebugType>) -> R<bool> {
        let target = types::type_name(to, self.modules)?;
        if target == "object" {
            return Ok(true);
        }
        // `System.ValueType` and `System.Enum` are bases `values::hierarchy` does not list (it
        // walks what declares fields): every value type boxes to the first; the second is
        // refused rather than answered from a walk that cannot see it.
        let mut et = 0u32;
        com_call!(from, GetType, &mut et)?;
        let value_type = et == ELEMENT_TYPE_VALUETYPE || (types::is_primitive(et) && et != ELEMENT_TYPE_STRING);
        if target == "System.ValueType" {
            return Ok(value_type);
        }
        if target == "System.Enum" {
            return err("a test against System.Enum is not answered here: the hierarchy walk does not list it");
        }
        // A vector's `IList<T>` family is the runtime's, not `System.Array`'s, so the walk
        // below never sees it: `int[]` is an `IList<int>` (I.8.7.1; found 2026-10-25 by a
        // cast, which this answered `false` and so CS0030). Array covariance (`IList<U>` for a
        // base `U` of the element) is not modelled here either.
        if let Some(element) = sz_array_element(from) {
            let element = types::type_name(&element, self.modules)?;
            if sz_array_interface_names(&element).contains(&target) {
                return Ok(true);
            }
        }
        let from = self.class_type_of(from)?;
        let to = self.class_type_of(to)?;
        let (f, t) = (self.intern_type(from), self.intern_type(to));
        cil::Memory::is_assignable(self, f, t)
    }

    /// `default(S)` for a struct `S`: its zero ([`DebuggeeMemory::zero_of`]) as a copy the
    /// evaluation holds -- shown read-only with its fields, as every struct copy is (the user's
    /// 2026-10-24 decision). `None` where the zero is not a struct this can show.
    pub(super) fn zeroed_copy_of(&mut self, ty: &ComPtr<ICorDebugType>) -> R<Option<values::StructCopy>> {
        let zero = self.zero_of(ty)?;
        self.struct_copy(&zero)
    }

    /// The zero of a type, built from metadata alone: a primitive's zero, null for a
    /// reference, and for a struct a copy with every instance field at its own zero.
    fn zero_of(&mut self, ty: &ComPtr<ICorDebugType>) -> R<Value> {
        self.depth.set(self.depth.get() + 1);
        if self.depth.get() > 200 {
            self.depth.set(self.depth.get() - 1);
            return err("the value nests deeper than the interpreter follows");
        }
        let out = self.zero_of_inner(ty);
        self.depth.set(self.depth.get().saturating_sub(1));
        out
    }

    fn zero_of_inner(&mut self, ty: &ComPtr<ICorDebugType>) -> R<Value> {
        let mut et = 0u32;
        com_call!(ty, GetType, &mut et)?;
        Ok(match et {
            ELEMENT_TYPE_BOOLEAN | ELEMENT_TYPE_CHAR | ELEMENT_TYPE_I1 | ELEMENT_TYPE_U1
            | ELEMENT_TYPE_I2 | ELEMENT_TYPE_U2 | ELEMENT_TYPE_I4 | ELEMENT_TYPE_U4 => Value::I32(0),
            ELEMENT_TYPE_I8 | ELEMENT_TYPE_U8 => Value::I64(0),
            ELEMENT_TYPE_I | ELEMENT_TYPE_U | ELEMENT_TYPE_PTR | ELEMENT_TYPE_FNPTR => Value::NativeInt(0),
            ELEMENT_TYPE_R4 | ELEMENT_TYPE_R8 => Value::F(0.0),
            ELEMENT_TYPE_VALUETYPE => {
                // A struct built from metadata: its instance fields at their own zeros,
                // decoded under its own instantiation so `Nullable<int>`'s `value` is an
                // `int`'s zero and not an open `!0`'s.
                let class = com_get!(ty, GetClass => ICorDebugClass)?;
                let (module, td) = self.modules.for_class(&class)?;
                // **A primitive wears value-type clothing here.** `System.Int32` built
                // through `GetParameterizedType` -- the only way the API spells `int` as a
                // type argument -- reports `ELEMENT_TYPE_VALUETYPE`, not `I4`. Reading it as
                // a struct enumerates its own `m_value`, whose type is `System.Int32` again,
                // which enumerates *its* `m_value`: the recursion the value-walk guard was
                // added to survive. `primitive_element_type` is the same lookup `to_stack`
                // makes through `stack_element_type`, seen from the zero side, and it turns
                // an enum's `value__` (an `int`) into a real primitive zero rather than a
                // fresh loop.
                let full = module.metadata.type_def_full_name(td)?;
                if let Some(pet) = types::primitive_element_type(&full) {
                    return self.zero_of_primitive(pet);
                }
                // An enum's zero is its *underlying* zero, not a struct wrapping one.
                // `values::stack_element_type` puts a live enum on the stack as its
                // underlying integer, so a `{value__: 0}` here could never compare equal to
                // one: `default(E) == e` was false for every `e`, including `E`'s own zero.
                if let Some(underlying) = values::enum_underlying(module, td) {
                    return self.zero_of_primitive(underlying);
                }
                let module_idx = self.module_index(module)?;
                let (class_inst, _) = (types::type_parameters(ty)?, ());
                let type_id = self.intern_type(ty.clone());
                let mut fields = Vec::new();
                for fd in module.metadata.enum_fields(td).unwrap_or_default() {
                    let Ok(props) = module.metadata.field_props(fd) else { continue };
                    if props.attrs & fdStatic != 0 || props.attrs & fdLiteral != 0 {
                        continue;
                    }
                    let field_ty = self.field_type(module, &props.signature, &class_inst)?;
                    let zero = match field_ty {
                        Some(t) => self.zero_of(&t)?,
                        None => Value::Obj(Ref::NULL),
                    };
                    let field = self.intern_field(module_idx, class.clone(), None, fd);
                    fields.push((field, zero));
                }
                Value::Struct { ty: type_id, fields }
            }
            _ => Value::Obj(Ref::NULL),
        })
    }

    /// The zero of a primitive by its element type -- the CLR stack shape, which is what
    /// the interpreter holds (III.1.1: everything narrower than 4 bytes is `I32`).
    fn zero_of_primitive(&self, et: u32) -> R<Value> {
        Ok(match et {
            ELEMENT_TYPE_I8 | ELEMENT_TYPE_U8 => Value::I64(0),
            ELEMENT_TYPE_I | ELEMENT_TYPE_U => Value::NativeInt(0),
            ELEMENT_TYPE_R4 | ELEMENT_TYPE_R8 => Value::F(0.0),
            _ => Value::I32(0),
        })
    }

    /// A field's declared type as an `ICorDebugType`, under the declaring type's
    /// instantiation, or `None` when it is a reference (whose zero is null and needs no
    /// type built).
    fn field_type(&self, module: &Module, signature: &[u8], class_inst: &[ComPtr<ICorDebugType>]) -> R<Option<ComPtr<ICorDebugType>>> {
        // A field signature is FIELD (0x06) then the type (II.23.2.4).
        let et = *signature.get(1).unwrap_or(&0);
        let value_shape = matches!(
            u32::from(et),
            ELEMENT_TYPE_VALUETYPE | ELEMENT_TYPE_GENERICINST | ELEMENT_TYPE_VAR_LOCAL
        ) || types::is_primitive(u32::from(et));
        if !value_shape {
            return Ok(None);
        }
        let mut pos = 1usize;
        match super::instantiate::type_from_sig(module, signature, &mut pos, class_inst, &[], self.modules) {
            Ok(t) => Ok(Some(t)),
            Err(_) => Ok(None),
        }
    }

    /// A type the override walk can follow. A primitive `ICorDebugType` has no class to
    /// walk, so `Int32.ToString()` and the rest are looked up on the boxed spelling: the
    /// class the runtime uses for that primitive. `hierarchy` needs a class-bearing type,
    /// and `GetParameterizedType` does not answer for a bare `I4`, so the walk is done by
    /// name from the keyword.
    fn class_bearing(&mut self, ty: TypeId) -> R<ComPtr<ICorDebugType>> {
        let ty = self.type_at(ty)?;
        let mut et = 0u32;
        com_call!(ty, GetType, &mut et)?;
        if let Some(keyword) = types::keyword(et) {
            if let Some(full) = super::instantiate::framework_name(keyword) {
                if let Ok(boxed) = super::instantiate::named_type(full, self.modules) {
                    return Ok(boxed);
                }
            }
        }
        Ok(ty)
    }

    /// `System.ValueType` and `System.Enum` below a value type's own chain, appended to
    /// it: `values::hierarchy` stops short of them (a listing does not show their members),
    /// and dispatch on a boxed value reaches their overrides.
    fn value_type_bases(&self, ty: &ComPtr<ICorDebugType>, chain: &mut Vec<(ComPtr<ICorDebugType>, ComPtr<ICorDebugClass>, usize, u32)>) -> R<()> {
        let mut current = match chain.last() {
            Some((last, ..)) => com_get!(last, GetBase => ICorDebugType).ok(),
            None => Some(ty.clone()),
        };
        while let Some(t) = current {
            let Ok(class) = com_get!(t, GetClass => ICorDebugClass) else { break };
            let Ok((module, td)) = self.modules.for_class(&class) else { break };
            let full = module.metadata.type_def_full_name(td).unwrap_or_default();
            if !matches!(full.as_str(), "System.ValueType" | "System.Enum") {
                break;
            }
            let module_idx = self.module_index(module)?;
            chain.push((t.clone(), class, module_idx, td));
            current = com_get!(t, GetBase => ICorDebugType).ok();
        }
        Ok(())
    }

    /// The most-derived override of `method` on `ty`, and the instantiation it runs under.
    /// Shared by `virtual_target` (a receiver's runtime type) and `virtual_target_of_type`
    /// (a value type named by `constrained.`).
    ///
    /// `value_type_bases`: whether `System.ValueType` and `System.Enum` are walked too. A
    /// boxed value dispatches to their overrides (`ValueType.Equals`/`GetHashCode`,
    /// `Enum.ToString`), as every receiver does; a `constrained.` call asks what the value
    /// type provides itself, without them (III.2.1). Until 2026-10-20 the walk stopped below
    /// them, so a boxed struct or enum ran `Object`'s body.
    fn override_on_type(&mut self, method: MethodId, ty: &ComPtr<ICorDebugType>, inst: &Instantiation, value_type_bases: bool) -> R<(MethodId, Instantiation)> {
        let (module, token) = self.method_module(method)?;
        let declared = module.metadata.method_props(token)?;
        // Only a virtual method dispatches. C# emits `callvirt` for every instance call
        // for the null check, so most of what arrives here is not virtual at all, and
        // walking the hierarchy for those would be both wasted and a chance to be wrong.
        if declared.attrs & MD_VIRTUAL == 0 {
            return Ok((method, inst.clone()));
        }
        // An interface method is not in the receiver's class chain at all, so the walk
        // below would run to `System.Object` and find nothing. It dispatches through the
        // interface table instead, which is a different question and a different match.
        const TD_INTERFACE: u32 = 0x0000_0020;
        let declaring = module.metadata.type_def_props(declared.class)?;
        if declaring.flags & TD_INTERFACE != 0 {
            return self.interface_target(method, &declared, ty, inst);
        }
        // **The slot, followed from the declaration down** (II.10.3), not the name looked
        // up from the receiver: `hierarchy` is most-derived first, so the walk runs it in
        // reverse from just below the type that declared the method (nothing at or above it
        // can override it; a method of `System.Object` is not in the chain, so the whole
        // chain is walked). At each level an override of the slot takes it -- `virtual`
        // and not `newslot`, the same name and signature, or a `MethodImpl` naming the
        // current holder of the slot (C# 9's covariant return is one: `newslot` with
        // `.override`, under a signature of its own) -- and a `virtual newslot` method of
        // the same name and signature *hides* it: it starts a slot of its own, which is what
        // a `new virtual` there and every override below it occupy, so the walk stops.
        //
        // `mdNewSlot` is 0x0100. This read 0x0020 -- `mdFinal` -- until 2026-10-20, so a
        // `sealed override` was skipped as if it were a hiding method and the base body ran
        // instead (`RuntimeMethodInfo.IsCollectible` reached `MemberInfo`'s `=> true` through
        // `RuntimeType`'s `sealed override`, and answered `true` for a method that is not
        // collectible), and a `new virtual` was taken as an override.
        let mut chain = values::hierarchy(ty, self.modules)?;
        if value_type_bases {
            self.value_type_bases(ty, &mut chain)?;
        }
        let top = chain
            .iter()
            .position(|(_, _, module_idx, td)| *module_idx == unpack(method).0 && *td == declared.class)
            .unwrap_or(chain.len());
        let mut found = (method, inst.clone());
        // Who holds the slot so far, by full name (a `MethodImpl` names the method it
        // overrides by its owner), and the signature an override of it carries.
        let mut holders = vec![module.metadata.type_def_full_name(declared.class).unwrap_or_default()];
        let mut signature = declared.signature.clone();
        // **The same signature under each side's own type arguments** (2026-11-13). A class
        // that derives from a *closed* generic base overrides `M(ReadOnlySpan<T>)` as
        // `M(ReadOnlySpan<char>)`: never the same signature bytes, always the same slot
        // (the runtime compares signatures under the base's instantiation, II.10.3.4 with
        // I.8.10.4's substitution). Compared by bytes alone the override was missed and
        // the *base's* body ran -- `SearchValues<T>.IndexOfAnyExcept`, whose base body is
        // `throw new UnreachableException()`, under `"abc".LastIndexOf("l")`, reported as a
        // throw the program never makes. So where the bytes differ, the parameters are
        // rendered -- the slot holder's under the arguments its type has in the receiver's
        // hierarchy, the candidate's under its own -- as the interface walk below renders
        // them. `holder` is the slot holder's module and those arguments' names.
        let method_names = self.type_names(&inst.method)?;
        let owner_names = |memory: &Self, level: &ComPtr<ICorDebugType>| -> R<Vec<String>> {
            let mut names = Vec::new();
            for argument in types::type_parameters(level)? {
                names.push(types::type_name(&argument, memory.modules)?);
            }
            Ok(names)
        };
        let mut holder = (unpack(method).0, match chain.get(top) {
            Some((level, ..)) => owner_names(self, level)?,
            None => Vec::new(),
        });
        for (level_ty, _, module_idx, td) in chain[..top].iter().rev() {
            let Some(candidate) = self.modules.get(*module_idx) else { continue };
            let explicit = candidate
                .metadata
                .enum_method_impls(*td)
                .unwrap_or_default()
                .into_iter()
                .find(|(_, decl)| overridden_by_impl(candidate, *decl, &declared.name, &holders))
                .map(|(body, _)| body);
            let mut taken = explicit;
            let mut hidden = false;
            if taken.is_none() {
                let mut level_names: Option<Vec<String>> = None;
                for md in candidate.metadata.enum_methods(*td).unwrap_or_default() {
                    let Ok(props) = candidate.metadata.method_props(md) else { continue };
                    if props.name != declared.name || props.attrs & MD_VIRTUAL == 0 {
                        continue;
                    }
                    if props.signature != signature {
                        let same_shape = types::method_generic_arity(&props.signature) == types::method_generic_arity(&signature)
                            && types::method_arg_count(&props.signature) == types::method_arg_count(&signature);
                        let Some(held) = self.modules.get(holder.0) else { continue };
                        if !same_shape {
                            continue;
                        }
                        if level_names.is_none() {
                            level_names = Some(owner_names(self, level_ty)?);
                        }
                        let wanted = types::method_param_types(&held.metadata, &signature, &holder.1, &method_names);
                        let offered = types::method_param_types(&candidate.metadata, &props.signature, level_names.as_deref().unwrap_or_default(), &method_names);
                        if wanted != offered {
                            continue;
                        }
                    }
                    if props.attrs & MD_NEWSLOT != 0 {
                        hidden = true;
                    } else {
                        taken = Some(md);
                    }
                    break;
                }
            }
            if let Some(md) = taken {
                // The override runs under the type that declares it, which the receiver's
                // hierarchy hands over already instantiated: `Box<int>.ToString()` reads
                // `Box<T>.Value` at `int`'s offset because of this line, and nothing else.
                let class_args = types::type_parameters(level_ty)?;
                let class: Vec<TypeId> = class_args.into_iter().map(|t| self.intern_type(t)).collect();
                found = (method_id(*module_idx, md), Instantiation { class, method: inst.method.clone() });
                holders.push(candidate.metadata.type_def_full_name(*td).unwrap_or_default());
                if let Ok(props) = candidate.metadata.method_props(md) {
                    signature = props.signature;
                    holder = (*module_idx, owner_names(self, level_ty)?);
                }
            }
            if hidden {
                break;
            }
        }
        Ok(found)
    }

    /// The implementation of an *interface* method that a receiver's type runs.
    ///
    /// Two things make this a different question from the class walk above. The declaring
    /// type is not in the receiver's chain at all, so there is nothing to walk *to*; and an
    /// implicit implementation is `newslot` -- C# marks every one of them so -- which that
    /// walk skips by design, because there `newslot` means shadowing. The match is by name
    /// and by parameters **rendered under the instantiation**: `IComparable<int>::
    /// CompareTo(!0)` and `Int32::CompareTo(int32)` are never the same signature bytes and
    /// are always the same method.
    fn interface_target(
        &mut self,
        method: MethodId,
        declared: &crate::metadata::MethodProps,
        ty: &ComPtr<ICorDebugType>,
        inst: &Instantiation,
    ) -> R<(MethodId, Instantiation)> {
        let (module, _) = self.method_module(method)?;
        let iface_full = module.metadata.type_def_full_name(declared.class).unwrap_or_default();
        // A vector's `IList<T>` family is dispatched by the runtime itself: no type
        // declares those interfaces, and the interface stub dispatcher special-cases an
        // array receiver to `System.SZArrayHelper`, whose generic methods it matches *by
        // name alone* and instantiates at the interface's argument (Array.CoreCLR.cs,
        // "READ THIS BEFORE YOU WORK ON THIS CLASS"). The same mapping, made here, at the
        // element type; `IList<U>` for a base `U` of the element is array covariance and
        // is not modelled, so it falls through to the class walk and its truthful refusal.
        if let Some(element) = sz_array_element(ty) {
            if SZ_ARRAY_INTERFACES.contains(&iface_full.as_str()) {
                if let Some((idx, helper, td)) = self.modules.find_type("System.SZArrayHelper") {
                    for md in helper.metadata.enum_methods(td).unwrap_or_default() {
                        let Ok(props) = helper.metadata.method_props(md) else { continue };
                        if props.name != declared.name {
                            continue;
                        }
                        let element = self.intern_type(element);
                        return Ok((method_id(idx, md), Instantiation { class: Vec::new(), method: vec![element] }));
                    }
                }
            }
        }
        let class_names = self.type_names(&inst.class)?;
        let method_names = self.type_names(&inst.method)?;
        let wanted = types::method_param_types(&module.metadata, &declared.signature, &class_names, &method_names);
        // The interface as a *name*, which is how an `InterfaceImpl` row is compared:
        // `System.IComparable`1` under `[int]` is `System.IComparable<int>`, and that is
        // what the row on `System.Int32` renders to as well.
        let iface_name = types::apply_generic_args(&iface_full, &class_names);
        // A string has no class chain: `values::hierarchy` walks `GetBase` from a CLASS or
        // VALUETYPE, and a string's element type is neither, so the walk comes back empty
        // and every interface on `System.String` is missed -- `IComparable<string>
        // ::CompareTo`, which is what `SortedList<string, V>` dispatches on every lookup.
        // Its interfaces are its framework class's, the mapping `virtual_target_of_type`
        // already makes for a primitive.
        let receiver = self.class_type_of(ty)?;
        let ty = &receiver;

        // Two passes, because C# maps an interface method on the type that *declares* the
        // interface. The first pass takes only a type whose own rows name it, which is what
        // keeps a `new` method on a derived class -- same name, same parameters, its own
        // slot -- from being mistaken for the implementation. The second is the plain
        // most-derived match, for the types whose rows this cannot render.
        // A `static abstract` (or `static virtual`) member -- C# 11's static interface members,
        // what generic math and LINQ's `IMinMaxCalc<T>.Compare` are made of -- is implemented
        // implicitly by a plain *static* method of the same name and parameters, which is not
        // `virtual` at all (II.12.2, and the runtime's static-virtual resolution). Matched as
        // an instance member's implementation is, the walk skipped `MaxCalc<int>.Compare`,
        // `Double.IsNaN` and `Decimal.op_Addition`, and the call was refused on the interface
        // method's missing body (2026-10-26). An explicit implementation is a `MethodImpl`
        // row either way, which the walk already reads.
        let static_member = declared.attrs & MD_STATIC != 0;
        for declares_it in [true, false] {
            if let Some(found) = self.implementation_on(ty, &declared.name, &wanted, inst, &iface_full, &iface_name, declares_it, static_member)? {
                return Ok(found);
            }
        }
        // Nothing found: the caller gets the interface method back and refuses on its
        // missing body, which is a truthful refusal rather than a guess.
        Ok((method, inst.clone()))
    }

    /// One pass of the interface search. With `declares_it`, only a type whose own
    /// `InterfaceImpl` rows name the interface is considered -- and what it finds is then
    /// put through the ordinary override walk, because a derived class may override the
    /// implementing method without re-declaring the interface, and that override is what
    /// runs.
    #[allow(clippy::too_many_arguments)]
    fn implementation_on(
        &mut self,
        ty: &ComPtr<ICorDebugType>,
        name: &str,
        wanted: &[String],
        inst: &Instantiation,
        iface_full: &str,
        iface_name: &str,
        declares_it: bool,
        static_member: bool,
    ) -> R<Option<(MethodId, Instantiation)>> {
        // The method's own arguments, as names, for rendering a candidate's `!!0`. A
        // generic interface method keeps them; a plain one has none.
        let method_names = self.type_names(&inst.method)?;
        for (found_ty, _, module_idx, td) in values::hierarchy(ty, self.modules)? {
            let Some(candidate) = self.modules.get(module_idx) else { continue };
            // The implementing type's own arguments name what its methods' `!0` means:
            // `GenericEqualityComparer<string>::GetHashCode(!0)` is `GetHashCode(string)`,
            // which is what the interface method renders to as well.
            let args = types::type_parameters(&found_ty)?;
            let mut owner_names = Vec::with_capacity(args.len());
            for a in &args {
                owner_names.push(types::type_name(a, self.modules)?);
            }
            if declares_it && !self.declares_interface(module_idx, td, &owner_names, iface_name)? {
                continue;
            }

            // An explicit implementation first: `void IFoo.Bar()` carries a name the
            // interface does not have, and only the `MethodImpl` table connects the two.
            let mut found = candidate
                .metadata
                .enum_method_impls(td)
                .unwrap_or_default()
                .into_iter()
                .find(|(body, decl)| explicit_impl_matches(candidate, *body, *decl, iface_full, name))
                .map(|(body, _)| body);

            if found.is_none() {
                for md in candidate.metadata.enum_methods(td).unwrap_or_default() {
                    let Ok(props) = candidate.metadata.method_props(md) else { continue };
                    // An instance member is implemented by a virtual method; a static one by a
                    // static method, which is never virtual.
                    let implements = if static_member { props.attrs & MD_STATIC != 0 } else { props.attrs & MD_VIRTUAL != 0 };
                    if props.name != name || !implements {
                        continue;
                    }
                    if types::method_param_types(&candidate.metadata, &props.signature, &owner_names, &method_names) != wanted {
                        continue;
                    }
                    found = Some(md);
                    break;
                }
            }

            if let Some(md) = found {
                let class: Vec<TypeId> = args.into_iter().map(|t| self.intern_type(t)).collect();
                let inst = Instantiation { class, method: inst.method.clone() };
                // The implementation the map names, then the override of it that the
                // receiver's own type declares. Without this second step a derived class
                // that overrides an implementing method without re-declaring the interface
                // would run the base's body.
                return self.override_on_type(method_id(module_idx, md), ty, &inst, true).map(Some);
            }
        }
        Ok(None)
    }

    /// Whether `from` implements the interface named `target`, and whether the walk that
    /// answered was complete. See [`DebuggeeMemory::is_assignable`] for why the second
    /// half is not a detail.
    fn implements(&mut self, from: &ComPtr<ICorDebugType>, target: &str) -> R<(bool, bool)> {
        // A vector implements `IList<T>` and its four relatives without any row saying
        // so (ECMA-335 I.8.7.1); they are answered here from the element type. It also
        // implements `IList<U>` for every `U` an element could be assigned to -- array
        // covariance -- which is not modelled, so a generic target of that family that
        // is not the element's own is an *incomplete* answer rather than a false one:
        // `words is IEnumerable<object>` refuses instead of taking the wrong branch.
        if let Some(element) = sz_array_element(from) {
            let element_name = types::type_name(&element, self.modules)?;
            if sz_array_interface_names(&element_name).iter().any(|n| n == target) {
                return Ok((true, true));
            }
            if SZ_ARRAY_INTERFACES.iter().any(|full| target.starts_with(&format!("{}<", types::strip_arity(full)))) {
                return Ok((false, false));
            }
        }
        // A primitive or a string has no class to walk, and its interfaces are its
        // framework class's: `5 is IComparable` is true, and answering it from an empty
        // hierarchy would say false.
        let walked = self.class_type_of(from)?;

        let mut complete = true;
        // Each interface still to look into, by name, with the arguments it was named under
        // where the row that named it carried them (`IEnumerable<int>`), else `None`.
        let mut pending: Vec<(String, Option<Vec<String>>)> = Vec::new();
        let chain = values::hierarchy(&walked, self.modules)?;
        if chain.is_empty() {
            return Ok((false, false));
        }
        for (ty, _, module_idx, td) in chain {
            let args = types::type_parameters(&ty)?;
            let mut names = Vec::with_capacity(args.len());
            for a in &args {
                names.push(types::type_name(a, self.modules)?);
            }
            match self.interfaces_of(module_idx, td, &names, target, &mut pending) {
                Ok((true, _)) => return Ok((true, true)),
                Ok((false, whole)) => complete &= whole,
                Err(_) => complete = false,
            }
        }
        // An interface extends other interfaces through `InterfaceImpl` rows of its own, so
        // the walk goes on into each one named. They are followed by *name*, because a row
        // may name a type in another module and a name is the vocabulary both sides share.
        let mut seen: Vec<(String, Option<Vec<String>>)> = Vec::new();
        while let Some((full, args)) = pending.pop() {
            if seen.iter().any(|(f, a)| *f == full && *a == args) {
                continue;
            }
            seen.push((full.clone(), args.clone()));
            let Some((idx, module, td)) = self.modules.find_type(&full) else {
                complete = false;
                continue;
            };
            // A generic base interface named with its arguments (2026-10-24): its own rows
            // render under them, so the walk through it is as complete as through a class.
            // `ListWhereIterator<int> is ICollection<int>` -- `Enumerable.Count`'s first
            // question of an iterator the evaluation built -- is a `false` that has to be
            // proven through `IEnumerable<int>`, `IEnumerator<int>` and their bases, and
            // refused as incomplete before this.
            if let Some(args) = &args {
                match self.interfaces_of(idx, td, args, target, &mut pending) {
                    Ok((true, _)) => return Ok((true, true)),
                    Ok((false, whole)) => complete &= whole,
                    Err(_) => complete = false,
                }
                continue;
            }
            // A generic base interface's arguments are not carried by its name. That is
            // only a hole when the target is generic too; for a non-generic target its rows
            // render the same under any instantiation, so walking it with no arguments is
            // sound (a row that needs them renders as a placeholder and cannot match).
            let generic = !module.metadata.generic_param_names(td).map(|p| p.is_empty()).unwrap_or(false);
            if generic && target.contains('<') {
                complete = false;
                continue;
            }
            match self.interfaces_of(idx, td, &[], target, &mut pending) {
                Ok((true, _)) => return Ok((true, true)),
                Ok((false, whole)) => complete &= whole,
                Err(_) => complete = false,
            }
        }
        Ok((false, complete))
    }

    /// The `InterfaceImpl` rows of one type: whether any names `target`, whether every row
    /// could be followed, and the names of the ones to look into next.
    fn interfaces_of(
        &mut self,
        module_idx: usize,
        td: u32,
        class_names: &[String],
        target: &str,
        pending: &mut Vec<(String, Option<Vec<String>>)>,
    ) -> R<(bool, bool)> {
        let module = self
            .modules
            .get(module_idx)
            .ok_or_else(|| MemoryError(format!("module {module_idx} is not loaded")))?;
        let mut complete = true;
        for ii in module.metadata.enum_interface_impls(td)? {
            let (_, token) = module.metadata.interface_impl_props(ii)?;
            let (rendered, full) = match token >> 24 {
                // A TypeDef or TypeRef row names a non-generic interface: a generic one is
                // always a TypeSpec, because the arguments have to live somewhere.
                0x02 => {
                    let full = module.metadata.type_def_full_name(token)?;
                    (types::strip_arity(&full).to_string(), Some(full))
                }
                0x01 => {
                    let full = module.metadata.type_ref_full_name(token)?;
                    (types::strip_arity(&full).to_string(), Some(full))
                }
                0x1B => {
                    let blob = module.metadata.type_spec_sig(token)?;
                    let rendered = types::type_name_from_sig(&module.metadata, &blob, class_names, &[]);
                    if rendered == target {
                        return Ok((true, true));
                    }
                    // A generic interface's *own* base rows cannot be rendered without its
                    // arguments, which this row does not carry over. When the target is not
                    // generic that does not matter -- a non-generic base interface's name is
                    // the same under every instantiation -- so the row can still be followed.
                    // `System.Int32` carries a dozen of these, and marking every one a hole
                    // is why no primitive ever completed.
                    //
                    // When the target *is* generic, the row is followed under the arguments it
                    // was rendered with, provided they are all concrete: `class_names` were a
                    // closed instantiation's, so `IEnumerable<!0>` rendered as
                    // `IEnumerable<int>` and its own rows render under `int`.
                    let full = generic_type_token(&blob).and_then(|t| token_full_name(module, t));
                    let closed = !class_names.is_empty() || module.metadata.generic_param_names(td).map(|p| p.is_empty()).unwrap_or(false);
                    let args = rendered_arguments(&rendered).filter(|_| closed);
                    match (full, args) {
                        (Some(full), _) if !target.contains('<') => pending.push((full, None)),
                        (Some(full), Some(args)) => pending.push((full, Some(args))),
                        _ => complete = false,
                    }
                    continue;
                }
                _ => {
                    complete = false;
                    continue;
                }
            };
            if rendered == target {
                return Ok((true, true));
            }
            match full {
                Some(full) => pending.push((full, None)),
                // A generic interface's own bases are named under *its* arguments, which
                // this row does not carry over; not following it is a hole in the walk and
                // is reported as one.
                None => complete = false,
            }
        }
        Ok((false, complete))
    }
    /// The class-bearing spelling of a type: a primitive or a string mapped to its
    /// framework class, anything else unchanged. `values::hierarchy` needs one -- a bare
    /// `I4` or a `STRING` has no class to walk, and an empty chain reads as "implements
    /// nothing", which is a wrong answer rather than a missing one.
    fn class_type_of(&mut self, ty: &ComPtr<ICorDebugType>) -> R<ComPtr<ICorDebugType>> {
        let mut et = 0u32;
        com_call!(ty, GetType, &mut et)?;
        // An array has no class of its own either: `ICorDebugType::GetClass` does not
        // answer for an `SZARRAY`, and the chain the runtime gives every array is
        // `System.Array`'s -- which is where `IList`, `ICollection`, `IEnumerable` and the
        // explicit implementations behind them are declared. The generic five a vector
        // also carries are the runtime's, not metadata's; see [`sz_array_interface_names`].
        if matches!(et, ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_ARRAY) {
            return Ok(super::instantiate::named_type("System.Array", self.modules).unwrap_or_else(|_| ty.clone()));
        }
        let Some(keyword) = types::keyword(et) else { return Ok(ty.clone()) };
        Ok(super::instantiate::framework_name(keyword)
            .and_then(|full| super::instantiate::named_type(full, self.modules).ok())
            .unwrap_or_else(|| ty.clone()))
    }

    /// Whether a type's own `InterfaceImpl` rows name this interface, rendered under the
    /// type's own arguments.
    fn declares_interface(&mut self, module_idx: usize, td: u32, class_names: &[String], iface_name: &str) -> R<bool> {
        let mut pending = Vec::new();
        Ok(self.interfaces_of(module_idx, td, class_names, iface_name, &mut pending)?.0)
    }

    /// The C# names of a list of type handles -- the one vocabulary a signature comparison
    /// across two modules can be made in. See [`rendered_params`].
    fn type_names(&self, ids: &[TypeId]) -> R<Vec<String>> {
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            let ty = self.type_at(*id)?;
            out.push(types::type_name(&ty, self.modules)?);
        }
        Ok(out)
    }
}

/// The generic interfaces the runtime provides on every vector (`T[]`) without an
/// `InterfaceImpl` row anywhere: ECMA-335 I.8.7.1, and `Array.CoreCLR.cs`'s comment on
/// `SZArrayHelper`, which is the class the runtime dispatches them to. Metadata names, as
/// `Modules::find_type` and an `InterfaceImpl` row spell them.
pub(crate) const SZ_ARRAY_INTERFACES: [&str; 5] = [
    "System.Collections.Generic.IList`1",
    "System.Collections.Generic.ICollection`1",
    "System.Collections.Generic.IEnumerable`1",
    "System.Collections.Generic.IReadOnlyList`1",
    "System.Collections.Generic.IReadOnlyCollection`1",
];

/// The element type of a vector, and `None` for a type that is not one. A
/// multi-dimensional array (`ELEMENT_TYPE_ARRAY`) is deliberately not one: the runtime
/// gives it `System.Array`'s interfaces and none of the generic five.
pub(crate) fn sz_array_element(ty: &ComPtr<ICorDebugType>) -> Option<ComPtr<ICorDebugType>> {
    let mut et = 0u32;
    com_call!(ty, GetType, &mut et).ok()?;
    if et != ELEMENT_TYPE_SZARRAY {
        return None;
    }
    com_get!(ty, GetFirstTypeParameter => ICorDebugType).ok()
}

/// Whether a type is an array of either shape, a vector or a multi-dimensional one.
pub(crate) fn is_array(ty: &ComPtr<ICorDebugType>) -> bool {
    let mut et = 0u32;
    com_call!(ty, GetType, &mut et).is_ok() && matches!(et, ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_ARRAY)
}

/// [`SZ_ARRAY_INTERFACES`] rendered at one element type -- `IEnumerable<string>` for a
/// `string[]` -- in the one vocabulary the binder and the interface walk compare names in.
pub(crate) fn sz_array_interface_names(element: &str) -> Vec<String> {
    SZ_ARRAY_INTERFACES.iter().map(|full| types::apply_generic_args(full, &[element.to_string()])).collect()
}

/// The `TypeDefOrRef` token a `GENERICINST` TypeSpec blob names: `IEquatable<!0>` names
/// `IEquatable`1`. II.23.2.14 for the blob, II.24.2.6 for the coded index -- two tag bits
/// choosing the table, the rest the row.
fn generic_type_token(blob: &[u8]) -> Option<u32> {
    const ELEMENT_TYPE_GENERICINST: u8 = 0x15;
    if blob.first().copied()? != ELEMENT_TYPE_GENERICINST {
        return None;
    }
    // The kind byte (CLASS or VALUETYPE) sits between the prefix and the token.
    let mut pos = 2usize;
    let coded = types::compressed_at(blob, &mut pos)?;
    let table = match coded & 3 {
        0 => 0x02u32, // TypeDef
        1 => 0x01,    // TypeRef
        _ => return None,
    };
    Some((table << 24) | (coded >> 2))
}

/// A TypeDef or TypeRef token's full metadata name, the form `Modules::find_type` takes.
fn token_full_name(module: &Module, token: u32) -> Option<String> {
    match token >> 24 {
        0x02 => module.metadata.type_def_full_name(token).ok(),
        0x01 => module.metadata.type_ref_full_name(token).ok(),
        _ => None,
    }
}

/// The exception type, when a body is `[Intrinsic]` and can only end by throwing a new
/// exception ([`cil::opcode::throws_unconditionally`]) -- the shape CoreLib gives a method
/// whose real body the runtime supplies. `Unsafe.AsPointer` throws
/// `PlatformNotSupportedException`, `RuntimeHelpers.IsBitwiseEquatable<T>`
/// `InvalidOperationException`, and others `NotSupportedException` or
/// `UnreachableException`; the exception varies and the shape does not. An intrinsic whose
/// whole body unconditionally throws can only be a placeholder. `Unsafe.Add` and its
/// relatives put `typeof(T).ToString();` first, which an exact `newobj; throw` match missed
/// until 2026-09-24 (the IL half's doc has the measurement).
///
/// Both halves are required: without the attribute the same IL is a method that really
/// throws, and running it is the right answer.
fn jit_placeholder(module: &Module, method: u32, il: &[u8]) -> Option<String> {
    let ctor = cil::opcode::throws_unconditionally(il)?.0;
    module.metadata.custom_attribute(method, "System.Runtime.CompilerServices.IntrinsicAttribute")?;
    let owner = match ctor >> 24 {
        0x06 => module.metadata.method_props(ctor).ok().and_then(|p| module.metadata.type_def_full_name(p.class).ok()),
        0x0a => module.metadata.member_ref_props(ctor).ok().and_then(|p| token_full_name(module, p.parent)),
        _ => None,
    };
    Some(owner.unwrap_or_else(|| "an exception".to_string()))
}

/// Whether a type is a delegate: its base chain reaches `System.MulticastDelegate`.
///
/// C# gives every delegate that exact base, and the CLR reserves it — II.14.6 says a
/// delegate is a class deriving from `System.Delegate` with a runtime-provided `Invoke`,
/// and no other type may. So the walk is short by construction, and the bound is there to
/// make it terminate on malformed metadata rather than because a real chain is long.
///
/// The base is checked **by name before by table**: `Predicate<T>` and
/// `System.MulticastDelegate` are both in CoreLib and the base is a `TypeDef` there, while
/// a delegate the debuggee declares reaches the same name through a `TypeRef`. Following a
/// `TypeRef` into another module is not needed and is not done: if the name is not one of
/// the two, nothing above it can be either.
fn derives_from_delegate(module: &Module, td: u32) -> bool {
    let mut td = td;
    for _ in 0..4 {
        let Ok(props) = module.metadata.type_def_props(td) else { return false };
        let extends = props.extends;
        if extends & 0x00ff_ffff == 0 {
            return false;
        }
        match token_full_name(module, extends).as_deref() {
            Some("System.MulticastDelegate") | Some("System.Delegate") => return true,
            Some(_) if extends >> 24 == 0x02 => td = extends,
            _ => return false,
        }
    }
    false
}

/// Whether a `MethodImpl` row is the explicit implementation of `name` on `iface_full`.
/// A type's identity as the runtime keeps it -- one `RuntimeType` per type -- spelt as a
/// key: a class or struct by its module and `TypeDef` with its arguments' keys (whether it
/// was built as `CLASS` or `VALUETYPE` does not change which type it is, and a primitive
/// built as its framework struct is the primitive), an array or pointer by its element's
/// key and rank, anything else by its element type.
fn type_identity(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> R<String> {
    let mut et = 0u32;
    com_call!(ty, GetType, &mut et)?;
    match et {
        ELEMENT_TYPE_CLASS | ELEMENT_TYPE_VALUETYPE => {
            let class = com_get!(ty, GetClass => ICorDebugClass)?;
            let (module, td) = modules.for_class(&class)?;
            let full = module.metadata.type_def_full_name(td)?;
            if let Some(primitive) = types::primitive_element_type(&full) {
                return Ok(format!("e{primitive:x}"));
            }
            let index = modules.iter().find(|(_, m)| std::ptr::eq(*m, module)).map(|(i, _)| i).unwrap_or(usize::MAX);
            let mut key = format!("t{index}:{td:x}");
            for arg in types::type_parameters(ty)? {
                key.push('<');
                key.push_str(&type_identity(&arg, modules)?);
                key.push('>');
            }
            Ok(key)
        }
        ELEMENT_TYPE_ARRAY | ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_PTR | ELEMENT_TYPE_BYREF | ELEMENT_TYPE_FNPTR => {
            let mut rank = 0u32;
            let _ = com_call!(ty, GetRank, &mut rank);
            let element = match com_get!(ty, GetFirstTypeParameter => ICorDebugType) {
                Ok(element) => type_identity(&element, modules)?,
                Err(_) => String::new(),
            };
            Ok(format!("e{et:x}r{rank}[{element}]"))
        }
        _ => Ok(format!("e{et:x}")),
    }
}

/// `mdVirtual` and `mdNewSlot` (corhdr.h `CorMethodAttr`; `mdFinal` is 0x0020).
const MD_STATIC: u32 = 0x0010;

/// The exceptions the interpreter raises in the runtime's place whose runtime text is the
/// type's own default message, so `new T()` made in the program is the exception the program
/// would have raised ([`DebuggeeMemory::exception_in_program`]).
const RUNTIME_TEXT: [&str; 4] = ["System.NullReferenceException", "System.DivideByZeroException", "System.IndexOutOfRangeException", "System.OverflowException"];
const MD_VIRTUAL: u32 = 0x0040;
const MD_NEWSLOT: u32 = 0x0100;

/// Whether a `MethodImpl` row's declaration (a `MethodDef` or a `MemberRef`) names the
/// method `name` of one of `holders` -- an explicit override of a class's virtual method,
/// which is how C# 9 emits a covariant return. A `TypeSpec` parent (a generic base) is not
/// named here, and such an override is not found this way.
fn overridden_by_impl(module: &Module, decl: u32, name: &str, holders: &[String]) -> bool {
    const MDT_TYPE_REF: u32 = 0x0100_0000;
    const MDT_TYPE_DEF: u32 = 0x0200_0000;
    const MDT_METHOD_DEF: u32 = 0x0600_0000;
    const MDT_MEMBER_REF: u32 = 0x0A00_0000;
    let (owner, decl_name) = match decl & 0xFF00_0000 {
        MDT_METHOD_DEF => match module.metadata.method_props(decl) {
            Ok(p) => (module.metadata.type_def_full_name(p.class).ok(), p.name),
            Err(_) => return false,
        },
        MDT_MEMBER_REF => match module.metadata.member_ref_props(decl) {
            Ok(p) => {
                let owner = match p.parent & 0xFF00_0000 {
                    MDT_TYPE_DEF => module.metadata.type_def_full_name(p.parent).ok(),
                    MDT_TYPE_REF => module.metadata.type_ref_full_name(p.parent).ok(),
                    _ => None,
                };
                (owner, p.name)
            }
            Err(_) => return false,
        },
        _ => return false,
    };
    decl_name == name && owner.is_some_and(|o| holders.iter().any(|h| *h == o))
}

fn explicit_impl_matches(module: &Module, body: u32, decl: u32, iface_full: &str, name: &str) -> bool {
    const MDT_TYPE_REF: u32 = 0x0100_0000;
    const MDT_TYPE_DEF: u32 = 0x0200_0000;
    const MDT_METHOD_DEF: u32 = 0x0600_0000;
    const MDT_MEMBER_REF: u32 = 0x0A00_0000;
    let (owner, decl_name) = match decl & 0xFF00_0000 {
        MDT_METHOD_DEF => match module.metadata.method_props(decl) {
            Ok(p) => (module.metadata.type_def_full_name(p.class).ok(), p.name),
            Err(_) => return false,
        },
        MDT_MEMBER_REF => match module.metadata.member_ref_props(decl) {
            Ok(p) => {
                let owner = match p.parent & 0xFF00_0000 {
                    MDT_TYPE_DEF => module.metadata.type_def_full_name(p.parent).ok(),
                    MDT_TYPE_REF => module.metadata.type_ref_full_name(p.parent).ok(),
                    // A `TypeSpec` parent is the generic case, and naming it would need the
                    // blob decoded under an instantiation this has none of. The body's own
                    // name carries the interface, which is enough to pair the row.
                    _ => None,
                };
                (owner, p.name)
            }
            Err(_) => return false,
        },
        _ => return false,
    };
    if decl_name != name {
        return false;
    }
    match owner {
        Some(owner) => types::strip_arity(&owner) == types::strip_arity(iface_full),
        // C# names the body `Namespace.IFace<T>.Method`, so the body says which interface
        // it is even where the declaration's parent cannot be named here.
        None => match module.metadata.method_props(body) {
            Ok(p) => p.name.starts_with(types::strip_arity(iface_full)) && p.name.ends_with(&format!(".{name}")),
            Err(_) => false,
        },
    }
}

/// How many parameters a method declares, `this` not counted.
fn types_param_count(modules: &Modules, method: MethodId) -> Option<usize> {
    let (module_idx, token) = unpack(method);
    let module = modules.get(module_idx)?;
    let props = module.metadata.method_props(token).ok()?;
    types::method_sig_shapes(&module.metadata, &props.signature).map(|(_, params)| params.len())
}

/// A value an escalated frame may take: the program's own object or null, or a number.
fn program_value(value: &Value) -> bool {
    matches!(value, Value::Obj(_) | Value::I32(_) | Value::I64(_) | Value::NativeInt(_) | Value::F(_))
}

/// The debuggee object a managed pointer points into, where it points into one.
fn ptr_owner(ptr: &cil::value::ManagedPtr) -> Option<Ref> {
    use cil::value::ManagedPtr;
    match ptr {
        ManagedPtr::Field { obj, .. } | ManagedPtr::Unboxed { obj } => Some(*obj),
        ManagedPtr::Element { array, .. } => Some(*array),
        ManagedPtr::FieldOf { base, .. } => ptr_owner(base),
        _ => None,
    }
}

/// A handle of `kind` on the object a value is or refers to.
pub(crate) fn strong_handle(value: &ComPtr<ICorDebugValue>, kind: CorDebugHandleType) -> R<ComPtr<ICorDebugHandleValue>> {
    let peeled = values::peel(value)?;
    let heap = peeled
        .value
        .cast::<ICorDebugHeapValue2>()
        .or_else(|_| value.cast::<ICorDebugReferenceValue>().and_then(|r| com_get!(r, Dereference => ICorDebugValue)).and_then(|v| v.cast::<ICorDebugHeapValue2>()))
        .map_err(|e| MemoryError(format!("a handle could not be made on an argument: {e}")))?;
    Ok(com_get!(heap, CreateHandle => ICorDebugHandleValue, kind)?)
}

/// A stack value's bytes at a primitive element type, little-endian at the type's width.
fn primitive_bytes(et: u32, value: &Value) -> Option<Vec<u8>> {
    let int = |v: &Value| -> Option<i64> {
        match v {
            Value::I32(i) => Some(i64::from(*i)),
            Value::I64(i) | Value::NativeInt(i) => Some(*i),
            _ => None,
        }
    };
    Some(match et {
        ELEMENT_TYPE_BOOLEAN | ELEMENT_TYPE_I1 | ELEMENT_TYPE_U1 => vec![int(value)? as u8],
        ELEMENT_TYPE_CHAR | ELEMENT_TYPE_I2 | ELEMENT_TYPE_U2 => (int(value)? as u16).to_le_bytes().to_vec(),
        ELEMENT_TYPE_I4 | ELEMENT_TYPE_U4 => (int(value)? as u32).to_le_bytes().to_vec(),
        ELEMENT_TYPE_I8 | ELEMENT_TYPE_U8 | ELEMENT_TYPE_I | ELEMENT_TYPE_U => int(value)?.to_le_bytes().to_vec(),
        ELEMENT_TYPE_R4 => match value {
            Value::F(f) => (*f as f32).to_le_bytes().to_vec(),
            _ => return None,
        },
        ELEMENT_TYPE_R8 => match value {
            Value::F(f) => f.to_le_bytes().to_vec(),
            _ => return None,
        },
        _ => return None,
    })
}

/// A primitive's bytes as the evaluation stack holds it (III.1.1): narrower than four
/// bytes widens to `I32` by the type's own sign.
fn stack_primitive(et: u32, bytes: &[u8]) -> Option<Value> {
    Some(match et {
        ELEMENT_TYPE_BOOLEAN | ELEMENT_TYPE_I1 | ELEMENT_TYPE_I2 | ELEMENT_TYPE_I4 => Value::I32(values::le_i64(bytes) as i32),
        ELEMENT_TYPE_CHAR | ELEMENT_TYPE_U1 | ELEMENT_TYPE_U2 | ELEMENT_TYPE_U4 => Value::I32(values::le_u64(bytes) as u32 as i32),
        ELEMENT_TYPE_I8 | ELEMENT_TYPE_U8 => Value::I64(values::le_i64(bytes)),
        ELEMENT_TYPE_I | ELEMENT_TYPE_U | ELEMENT_TYPE_PTR | ELEMENT_TYPE_FNPTR => Value::NativeInt(values::le_i64(bytes)),
        ELEMENT_TYPE_R4 => Value::F(f64::from(f32::from_le_bytes(bytes.get(..4)?.try_into().ok()?))),
        ELEMENT_TYPE_R8 => Value::F(f64::from_le_bytes(bytes.get(..8)?.try_into().ok()?)),
        _ => return None,
    })
}

/// Whether a struct's instance fields are all unmanaged pointers (`void*`, `MethodTable*`, a
/// function pointer), at least one: the runtime's own handles (`TypeHandle`), an address and
/// nothing else ([`DebuggeeMemory::struct_return`]).
fn only_unmanaged_pointers(module: &Module, td: u32) -> bool {
    let Ok(fields) = module.metadata.enum_fields(td) else { return false };
    let mut any = false;
    for fd in fields {
        let Ok(f) = module.metadata.field_props(fd) else { return false };
        if f.attrs & fdStatic != 0 {
            continue;
        }
        // A field signature: `FIELD` (0x06), custom modifiers, then the type (II.23.2.4).
        let mut pos = 1;
        while matches!(f.signature.get(pos).map(|b| u32::from(*b)), Some(ELEMENT_TYPE_CMOD_REQD | ELEMENT_TYPE_CMOD_OPT)) {
            pos += 1;
            if types::compressed_at(&f.signature, &mut pos).is_none() {
                return false;
            }
        }
        if !matches!(f.signature.get(pos).map(|b| u32::from(*b)), Some(ELEMENT_TYPE_PTR | ELEMENT_TYPE_FNPTR)) {
            return false;
        }
        any = true;
    }
    any
}

/// A struct the program holds in place (step 5): a live value-type value's home -- its
/// address, 0 where it is in a register -- and its bytes, which together are what a replay
/// knows it by. `None` for anything that is not a struct.
pub(crate) fn in_place_struct(value: &ComPtr<ICorDebugValue>) -> Option<(u64, Vec<u8>)> {
    let mut et = 0u32;
    com_call!(value, GetType, &mut et).ok()?;
    if et != ELEMENT_TYPE_VALUETYPE {
        return None;
    }
    let mut address = 0u64;
    let _ = com_call!(value, GetAddress, &mut address);
    let bytes = values::read_generic(value).ok()?;
    Some((address, bytes))
}

/// Whether `value` is a non-null reference to a boxed value type, as opposed to the value
/// type itself or a reference to an object.
fn reference_to_box(value: &ComPtr<ICorDebugValue>) -> bool {
    if !matches!(values::element_type(value), Ok(ELEMENT_TYPE_CLASS | ELEMENT_TYPE_OBJECT)) || values::is_null_reference(value) {
        return false;
    }
    let Ok(reference) = value.cast::<ICorDebugReferenceValue>() else { return false };
    com_get!(reference, Dereference => ICorDebugValue).is_ok_and(|target| target.cast::<ICorDebugBoxValue>().is_ok())
}

/// The address a reference value points at, or `None` for a value that is not a
/// reference (a struct, a primitive) and so has no identity to compare.
fn reference_address(value: &ComPtr<ICorDebugValue>) -> Option<u64> {
    let mut address = 0u64;
    if let Ok(reference) = value.cast::<ICorDebugReferenceValue>() {
        com_call!(reference, GetValue, &mut address).ok()?;
        return (address != 0).then_some(address);
    }
    // Already dereferenced -- an expansion hands a property getter its receiver as the
    // object value, not the reference to it -- so the identity is the object's own
    // address, which is the same number the reference above would have held. Only a
    // heap object has one worth comparing; a struct or a primitive is not a reference
    // and two of them are never the same object.
    let mut et = 0u32;
    com_call!(value, GetType, &mut et).ok()?;
    if !matches!(et, ELEMENT_TYPE_CLASS | ELEMENT_TYPE_OBJECT | ELEMENT_TYPE_STRING | ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_ARRAY) {
        return None;
    }
    com_call!(value, GetAddress, &mut address).ok()?;
    (address != 0).then_some(address)
}

/// A signature's parameter types as C# names, which is the one vocabulary two modules
/// share. See [`DebuggeeMemory::member_ref`] for why bytes will not do.
fn rendered_params(metadata: &crate::metadata::Metadata, signature: &[u8]) -> Vec<String> {
    types::method_param_types(metadata, signature, &[], &[])
}

/// The `ICorDebugType` of a class with no generic arguments.
///
/// `ICorDebugClass2::GetParameterizedType` needs to be told whether the type is a class or
/// a value type, and metadata's `tdClass` flag does not distinguish the two (a struct is a
/// `tdClass` that extends `System.ValueType`), so what it extends decides
/// ([`super::instantiate::is_value_type`], as `instantiate` decides it). A *generic* class
/// has arguments this cannot supply and answers `None` rather than a type instantiated over
/// nothing -- §8 question 2: an instantiation is required, never defaulted.
///
/// **The runtime does not check the element type it is told.** This used to try `CLASS`
/// first and `VALUETYPE` only if that failed, and `CLASS` never fails: measured 2026-10-20,
/// `MethodBase.InvokerArgFlags` (an enum) and `RuntimeFieldHandleInternal` (a struct), named
/// by a `TypeDef` token, came back as `ELEMENT_TYPE_CLASS`. So every value type an IL body
/// named by a `TypeDef` or `TypeRef` -- `newarr`, `box`, `initobj`, `constrained.`, a
/// field's owner -- was a class to the interpreter: `new InvokerArgFlags[n]` was an array of
/// null references, and `invokerFlags[i] |= ...` refused as "or on an object reference and
/// a 32-bit integer".
fn parameterized_type(class: &ComPtr<ICorDebugClass>, modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    let class2 = class.cast::<ICorDebugClass2>().ok()?;
    let (module, td) = modules.for_class(class).ok()?;
    if !module.metadata.generic_param_names(td).unwrap_or_default().is_empty() {
        return None;
    }
    let et = if super::instantiate::is_value_type(module, td) { ELEMENT_TYPE_VALUETYPE } else { ELEMENT_TYPE_CLASS };
    com_get!(class2, GetParameterizedType => ICorDebugType, et, 0, std::ptr::null_mut()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_fields_come_from_the_text_in_utf16_units() {
        assert_eq!(StringField::named("_stringLength"), Some(StringField::Length));
        assert_eq!(StringField::named("_firstChar"), Some(StringField::FirstChar));
        assert_eq!(StringField::named("m_value"), None);
        assert_eq!(StringField::Length.of("Bo"), Value::I32(2));
        assert_eq!(StringField::FirstChar.of("Bo"), Value::I32('B' as i32));
        // The empty string's first character is its terminator.
        assert_eq!(StringField::FirstChar.of(""), Value::I32(0));
        assert_eq!(StringField::Length.of(""), Value::I32(0));
        // Outside the BMP: two code units, and the first is the high surrogate.
        assert_eq!(StringField::Length.of("😀"), Value::I32(2));
        assert_eq!(StringField::FirstChar.of("😀"), Value::I32(0xD83D));
    }
}

/// The type arguments of a rendered constructed name, outermost level only and
/// bracket-aware: `IEnumerable<KeyValuePair<string, int>>` gives one, `KeyValuePair<string,
/// int>`. `None` for a name with no arguments.
fn rendered_arguments(name: &str) -> Option<Vec<String>> {
    let open = name.find('<')?;
    let inner = name.strip_suffix('>')?.get(open + 1..)?;
    let mut args = Vec::new();
    let (mut depth, mut start) = (0usize, 0usize);
    for (i, c) in inner.char_indices() {
        match c {
            '<' | '(' => depth += 1,
            '>' | ')' => depth = depth.checked_sub(1)?,
            ',' if depth == 0 => {
                args.push(inner[start..i].trim().to_string());
                start = i + 1;
            }
            _ => {}
        }
    }
    args.push(inner[start..].trim().to_string());
    Some(args)
}

/// [`DebuggeeMemory::zeroed_copy_of`] in a memory of its own, for `default(S)`.
pub(super) fn zeroed_copy(ty: &ComPtr<ICorDebugType>, modules: &Modules, frame: &crate::frames::FrameInfo) -> std::result::Result<Option<values::StructCopy>, String> {
    let mut memory = DebuggeeMemory::new(modules, Some(&frame.frame));
    memory.zeroed_copy_of(ty).map_err(|e| e.0)
}

/// An instruction-set class of `System.Runtime.Intrinsics` (`X86.Sse2`, `X86.Popcnt.X64`,
/// `Arm.AdvSimd.Arm64`, `Wasm.PackedSimd`, ...): one whose `IsSupported` the JIT answers.
fn is_isa_class(owner: &str) -> bool {
    ["System.Runtime.Intrinsics.X86.", "System.Runtime.Intrinsics.Arm.", "System.Runtime.Intrinsics.Wasm.", "System.Runtime.Intrinsics.LoongArch.", "System.Runtime.Intrinsics.RISCV."]
        .iter()
        .any(|ns| owner.starts_with(ns))
}
