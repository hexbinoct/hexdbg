//! The values on the evaluation stack.
//!
//! ECMA-335 III.1.1 is deliberate about this: the stack holds a *narrower* set of types
//! than the CLR's type system — int32, int64, native int, F, O (an object reference), &
//! (a managed pointer) — and `ldc.i4` followed by `add` is int32 arithmetic whatever the
//! source types were. Keeping that distinction is what makes the interpreter's arithmetic
//! match the CLR's rather than match C#'s, which is a different set of rules applied by
//! the binder before any IL is reached.

/// A reference to something in the debuggee. Opaque on purpose: the interpreter never
/// dereferences one itself, it hands it back to [`crate::Memory`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Ref(pub u64);

impl Ref {
    pub const NULL: Ref = Ref(0);

    pub fn is_null(self) -> bool {
        self == Ref::NULL
    }
}

/// The generic arguments a body runs under. A generic method body is meaningless without
/// one: `EVALUATOR.md` §8 question 2 is about where it comes from when the arguments were
/// inferred rather than written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Instantiation {
    /// The type's generic arguments, outermost type first.
    pub class: Vec<crate::memory::TypeId>,
    /// The method's own generic arguments.
    pub method: Vec<crate::memory::TypeId>,
}

impl Instantiation {
    pub fn is_empty(&self) -> bool {
        self.class.is_empty() && self.method.is_empty()
    }
}

/// A value as the evaluation stack holds it.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// int8/16/32, bool and char all widen to this on the stack (III.1.1.1).
    I32(i32),
    I64(i64),
    /// `native int`: pointer-sized, and not the same type as I64 even where it is the same
    /// width, because `conv.i` and `add` treat them differently.
    ///
    /// **A null managed pointer is a `NativeInt(0)`**, because that is literally what the
    /// IL that makes one does: `Unsafe.NullRef<T>()` is `ldc.i4.0; conv.u; ret`. A
    /// [`Value::ByRef`] is never null, so the two never need telling apart.
    NativeInt(i64),
    /// F: the CLR's floating point stack type. Both `float` and `double` live here, and
    /// the *storage* type is recovered when the value is stored, not while it is on the
    /// stack (III.1.1.1, and the reason `double d = 310.1f` holds the float's value).
    F(f64),
    /// O: an object reference, or null.
    Obj(Ref),
    /// A `System.String` that **does not exist in the debuggee**: the text of an `ldstr`,
    /// or the result of an intrinsic that built one.
    ///
    /// The CLR's stack type for this is O, and on a real stack it would be a reference to
    /// an interned string object. We keep the characters instead, because materialising a
    /// `System.String` in the debuggee is an allocation and [`crate::Memory`] does not
    /// allocate. Everything that follows from that is deliberate: a `Str` cannot be
    /// stored into a field, cannot be compared by reference, and is never handed back as
    /// a live value — it is rendered, as `EVALUATOR.md` calls a synthetic.
    Str(String),
    /// A value type held by value: **a copy, and ours.** `EVALUATOR.md` §8 question 1 is
    /// that a getter run against a struct runs against this copy, so a mutating getter
    /// mutates our fields and the debuggee never sees it.
    ///
    /// The copy is a field map rather than the struct's bytes, and that is a decision with
    /// a reason: `initobj` on a `Nullable<T>` local needs the zero of a type that has no
    /// live instance anywhere, and ICorDebug hands out neither a size nor a layout for a
    /// bare type — only an instance has those. A field map needs only metadata, which is
    /// what [`crate::Memory::default_of`] builds one from, and reading a field of it is a
    /// lookup rather than an offset. Fields are in metadata order, instance fields only,
    /// and every field is present from the moment the value exists, so a lookup that
    /// misses is a bug rather than an unwritten field.
    ///
    /// A primitive is *not* one of these even though `System.Int32` is a struct: it is an
    /// [`Value::I32`], and `ldfld m_value` on one is the value itself.
    Struct { ty: crate::memory::TypeId, fields: Vec<(crate::memory::FieldId, Value)> },
    /// A lambda written in the expression being evaluated, **which has no delegate object
    /// in the debuggee**: the index into the evaluator's own table, as
    /// [`crate::Delegate::Expression`] carries it.
    ///
    /// The same licence as [`Value::Str`], and for the same reason:
    /// materialising a real `Predicate<T>` would mean allocating in the debuggee, and both
    /// oracles that manage this expression do it by compiling an assembly and loading it
    /// into the program under inspection. So this has no identity, cannot be stored into a
    /// field, and is never handed back as a live value — it exists to be *called*, which
    /// [`crate::Memory::invoke_delegate`] does by evaluating the AST.
    ///
    /// A delegate that *does* exist in the debuggee is an ordinary [`Value::Obj`] and needs
    /// no variant; the call site turns whichever it has into a [`crate::Delegate`].
    Lambda(u32),
    /// The `RuntimeTypeHandle` an `ldtoken` pushed, or the `System.Type` that
    /// `Type.GetTypeFromHandle` made of it. `typeof(TKey).IsValueType` is how CoreLib's
    /// collections pick a code path, and a `System.Type` is an object we can name but
    /// never materialise; the answers about it are pure functions of the type.
    TypeHandle(crate::memory::TypeId),
    /// The `RuntimeFieldHandle` an `ldtoken` of a field pushed. C# emits one for every array
    /// initialiser of constants -- `new char[] {' ', '.'}` is `newarr`, `dup`, `ldtoken
    /// <PrivateImplementationDetails>::field`, `call RuntimeHelpers.InitializeArray` -- and the
    /// field's data is constant bytes in the image, so the handle is only ever *read from*.
    FieldHandle(crate::memory::FieldId),
    /// &: a managed pointer to a field, an element, a local or an argument.
    ByRef(ManagedPtr),
    /// An object or array **this evaluation allocated in its own heap**, by index into
    /// [`crate::Interpreter`]'s table: what `newobj` on a class and `newarr` make
    /// (`EVALUATOR.md` §8 question 8, stage 1).
    ///
    /// A variant of its own and not a range of [`Ref`], on purpose: `Obj` means *the
    /// debuggee*, and every site that assumed so has to be made to decide what it does
    /// with one of these rather than silently hand it to [`crate::Memory`]. Unlike
    /// [`Value::Str`] this one **has identity** -- two `Built` are the same object exactly
    /// when the index is the same -- because a constructor writes its fields through `this`
    /// and a caller reads them through another copy of the reference.
    ///
    /// **A box this evaluation makes is one of these too**, and that is §8 question 8's
    /// point about boxes: a box has reference identity in the CLR, and a mutable struct in
    /// a box -- an enumerator, most often -- is mutated through `unbox` or a method call and
    /// read through another copy of the reference. The old value-semantics `Value::Boxed`
    /// deep-cloned on `dup` and silently reset such a struct.
    ///
    /// It is an *intermediate*: nothing built here is ever handed back as a result, and a
    /// store of one into the debuggee is refused like every other store there.
    Built(u32),
    /// What `ldftn` and `ldvirtftn` push: the method a delegate made by interpreted code will
    /// call, under the instantiation the token named (after dispatch, for `ldvirtftn`). The
    /// CLR's stack type is native int, an entry point; this interpreter has none to give, and
    /// the only thing C# does with one is hand it to a delegate's constructor, which builds the
    /// delegate in this evaluation's heap ([`crate::Interpreter`], 2026-10-31). Anything else
    /// -- `calli`, arithmetic, a comparison, a store into the program -- is refused.
    Function(Box<FunctionPointer>),
}

/// The method and instantiation a [`Value::Function`] names.
#[derive(Debug, Clone, PartialEq)]
pub struct FunctionPointer {
    pub method: crate::memory::MethodId,
    pub instantiation: Instantiation,
}

/// A managed pointer, `&`.
///
/// **A pointer into a frame carries which frame**, and that is not bookkeeping. A
/// `ldloca` hands out a pointer to slot 3 of *this* frame; passing it to a callee and
/// dereferencing it there would read slot 3 of the *callee's* frame and answer
/// confidently with an unrelated value. The frame's serial number is what lets the
/// interpreter find the right frame from any depth, which is how a struct getter's `this`
/// — a pointer into its caller's locals — reads and writes the caller's copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagedPtr {
    Field { obj: Ref, field: crate::memory::FieldId },
    Element { array: Ref, index: u32 },
    Local { frame: u32, slot: u16 },
    Argument { frame: u32, slot: u16 },
    /// A value type a `newobj` is constructing, held by the frame that issued it until
    /// the constructor returns.
    Temp { frame: u32, slot: u16 },
    /// A value the caller of the whole interpretation pinned before running anything —
    /// a struct receiver handed to a getter — addressable from every frame.
    Pinned(u32),
    /// A static field, from `ldsflda`.
    Static { ty: crate::memory::TypeId, field: crate::memory::FieldId },
    /// A field of a struct that is itself reached through a pointer: `ldflda` on a `&`.
    /// Following it reads the struct through `base` and then the field; storing through
    /// it rewrites the field and stores the struct back through `base`, which is how a
    /// write through `ref entry.value` reaches the copy it was taken from and nothing else.
    FieldOf { base: Box<ManagedPtr>, field: crate::memory::FieldId },
    /// The value inside a boxed object in the debuggee, from `unbox`.
    Unboxed { obj: Ref },
    /// A field of an object this evaluation built ([`Value::Built`]).
    BuiltField { obj: u32, field: crate::memory::FieldId },
    /// An element of an array this evaluation built.
    BuiltElement { array: u32, index: u32 },
    /// The value inside a box this evaluation made, from `unbox` or a call on a boxed
    /// struct: a pointer *into* the box, so a write through it is seen by every holder of
    /// the box.
    BuiltBox { obj: u32 },
    /// A byte of a block `localloc` made (`stackalloc` in C#), by the block's index in
    /// [`crate::Interpreter`]'s table and a byte offset into it -- `0..=len`, one past the
    /// end included because `buffer + length` is how every loop over such a block names its
    /// end. **It carries no address**: the block exists only in this evaluation, so the
    /// pointer can be moved within its block, compared with another pointer into the same
    /// block, and read or written at a width the instruction names; anything that would
    /// need a number for it -- a conversion to an integer, an offset that leaves the block,
    /// an ordering against a pointer to something else -- is refused. The CLR's stack type
    /// for what `localloc` pushes is native int; it is one of these instead, as
    /// [`Value::Function`] stands for an entry point. The block dies with the frame that made
    /// it, and a pointer that outlives that frame is not followed.
    Stack { block: u32, offset: u32 },
    /// A UTF-16 code unit of a string, by the string's index in [`crate::Interpreter`]'s
    /// table of texts and the unit's index -- `0..=len`, where `len` is the terminating NUL
    /// every CLR string carries. What `ldflda String::_firstChar` gives for a string this
    /// evaluation holds as characters ([`Value::Str`]), and what `Unsafe.Add` makes of the
    /// same pointer into a string the program holds once it is moved off the first
    /// character: `span[i]` over a string, and `String.get_Chars`. Read-only: a string is
    /// immutable, and a store through one is refused.
    StrChar { text: u32, index: u32 },
}

/// The stack type, for the checks the interpreter does before an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueKind {
    I32,
    I64,
    NativeInt,
    F,
    Obj,
    Str,
    Struct,
    Lambda,
    TypeHandle,
    FieldHandle,
    ByRef,
    Built,
    Function,
}

impl ValueKind {
    /// What this is, for a message a person reads.
    ///
    /// The derived `Debug` spells these `I32`, `Obj`, `ByRef` and `Str`, which are Rust's
    /// names for our own enum and mean nothing to someone reading a watch window. M2a
    /// recorded the same defect from the other end — a `Debug` of a decoded instruction
    /// reached a user, and `Instr::mnemonic` exists because of it — and M3's `Value::Str`
    /// put a second one in reach: "reading a field of a Str on the stack".
    pub fn describe(self) -> &'static str {
        match self {
            ValueKind::I32 => "a 32-bit integer",
            ValueKind::I64 => "a 64-bit integer",
            ValueKind::NativeInt => "a native-sized integer",
            ValueKind::F => "a floating-point number",
            ValueKind::Obj => "an object reference",
            // The one that needs saying rather than naming: it is a string, but not one the
            // debuggee has, so it has no fields to read and no identity to compare.
            ValueKind::Str => "a string this evaluation built rather than one the debuggee holds",
            ValueKind::Struct => "a value type held by value",
            ValueKind::Lambda => "a lambda from this expression rather than a delegate the debuggee holds",
            ValueKind::TypeHandle => "a type handle",
            ValueKind::FieldHandle => "a field handle",
            ValueKind::ByRef => "a managed pointer",
            ValueKind::Built => "an object this evaluation built rather than one the debuggee holds",
            ValueKind::Function => "a function pointer from ldftn, which only a delegate's constructor takes",
        }
    }
}

impl Value {
    pub fn kind(&self) -> ValueKind {
        match self {
            Value::I32(_) => ValueKind::I32,
            Value::I64(_) => ValueKind::I64,
            Value::NativeInt(_) => ValueKind::NativeInt,
            Value::F(_) => ValueKind::F,
            Value::Obj(_) => ValueKind::Obj,
            Value::Str(_) => ValueKind::Str,
            Value::Struct { .. } => ValueKind::Struct,
            Value::Lambda(_) => ValueKind::Lambda,
            Value::TypeHandle(_) => ValueKind::TypeHandle,
            Value::FieldHandle(_) => ValueKind::FieldHandle,
            Value::ByRef(_) => ValueKind::ByRef,
            Value::Built(_) => ValueKind::Built,
            Value::Function(_) => ValueKind::Function,
        }
    }

    pub fn as_i32(&self) -> Option<i32> {
        match self {
            Value::I32(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::I64(v) | Value::NativeInt(v) => Some(*v),
            Value::I32(v) => Some(*v as i64),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::F(v) => Some(*v),
            _ => None,
        }
    }

    /// The text of a string this interpreter is holding. `None` for a debuggee string:
    /// reading one of those is a [`crate::Memory`] call, because only the implementation
    /// can see the characters.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_ref(&self) -> Option<Ref> {
        match self {
            Value::Obj(r) => Some(*r),
            _ => None,
        }
    }

    /// A field of a struct held by value, by the canonical id the implementation gave it.
    pub fn struct_field(&self, field: crate::memory::FieldId) -> Option<&Value> {
        match self {
            Value::Struct { fields, .. } => fields.iter().find(|(f, _)| *f == field).map(|(_, v)| v),
            _ => None,
        }
    }

    /// Replace a field of a struct held by value. `false` when this is not a struct or has
    /// no such field, which the caller reports rather than inventing a field.
    pub fn set_struct_field(&mut self, field: crate::memory::FieldId, value: Value) -> bool {
        match self {
            Value::Struct { fields, .. } => match fields.iter_mut().find(|(f, _)| *f == field) {
                Some(slot) => {
                    slot.1 = value;
                    true
                }
                None => false,
            },
            _ => false,
        }
    }

    /// `brtrue`/`brfalse` truth: zero, null and a null managed pointer are false.
    pub fn is_truthy(&self) -> bool {
        match self {
            Value::I32(v) => *v != 0,
            Value::I64(v) | Value::NativeInt(v) => *v != 0,
            Value::F(v) => *v != 0.0,
            Value::Obj(r) => !r.is_null(),
            // A synthetic string is a live reference as far as the program is concerned:
            // `s != null` on a string we built has to be true, or `_message ?? <build>`
            // takes the wrong branch on the way back out. A synthetic box likewise: it is
            // the `box !T; brtrue` null check that made it exist.
            Value::Str(_) => true,
            Value::Struct { .. } => true,
            // The same again, and it is load-bearing rather than cosmetic: every one of
            // `List<T>.Find`, `FindIndex` and `TrueForAll` opens with
            // `if (match == null) ThrowHelper...`, so a lambda that read as false here would
            // be refused by CoreLib's own guard before the loop it was passed to ever ran.
            Value::Lambda(_) => true,
            Value::TypeHandle(_) | Value::FieldHandle(_) => true,
            Value::ByRef(_) => true,
            // An allocation is never null.
            Value::Built(_) => true,
            // `ldftn` never pushes a null entry point.
            Value::Function(_) => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{FieldId, TypeId};

    #[test]
    fn null_is_falsy_and_a_reference_is_not() {
        assert!(!Value::Obj(Ref::NULL).is_truthy());
        assert!(Value::Obj(Ref(0x1000)).is_truthy());
    }

    #[test]
    fn an_i32_widens_when_asked_for_i64_but_a_float_does_not() {
        assert_eq!(Value::I32(-5).as_i64(), Some(-5));
        assert_eq!(Value::F(1.0).as_i64(), None);
    }

    #[test]
    fn a_struct_field_is_replaced_in_place_and_an_unknown_one_is_reported() {
        let mut s = Value::Struct { ty: TypeId(1), fields: vec![(FieldId(1), Value::I32(0)), (FieldId(2), Value::I32(5))] };
        assert!(s.set_struct_field(FieldId(1), Value::I32(9)));
        assert_eq!(s.struct_field(FieldId(1)), Some(&Value::I32(9)));
        assert_eq!(s.struct_field(FieldId(2)), Some(&Value::I32(5)));
        assert!(!s.set_struct_field(FieldId(3), Value::I32(1)));
        assert!(!Value::I32(1).set_struct_field(FieldId(1), Value::I32(1)));
    }
}
