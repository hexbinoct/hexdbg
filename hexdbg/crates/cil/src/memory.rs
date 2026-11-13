//! The trait between the interpreter and whatever holds the memory.
//!
//! Two implementations are planned and one exists: the engine's, over `ICorDebug`, where a
//! read is a `values.rs` call and [`Memory::call_out`] is `ICorDebugEval`; and [`crate::Arena`],
//! in this crate, where everything is an in-process `Vec` so opcode semantics can be tested
//! without a debuggee, a runtime or a process.
//!
//! **This trait is the thing that will move** during M0–M5 (`EVALUATOR.md` §7), which is
//! why `csharp-expr` and `cil` start as workspace crates rather than as their own repos.

use crate::value::{Instantiation, ManagedPtr, Ref, Value};

/// A metadata token as the module holds it (`0x0A000123`). The interpreter does not
/// decode these; it hands them to [`Memory::resolve`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Token(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TypeId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FieldId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MethodId(pub u64);

/// A method body, as ECMA-335 II.25.4 lays it out.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Body {
    pub il: Vec<u8>,
    pub max_stack: u16,
    /// One entry per local, in slot order.
    pub locals: Vec<TypeId>,
    /// `.locals init`: the CLR zeroes the locals. When false, reading an unwritten local
    /// is undefined, and the interpreter refuses rather than inventing a zero.
    pub init_locals: bool,
    pub exception_regions: Vec<ExceptionRegion>,
    /// The arguments the body expects, `this` included where the method is an instance
    /// method, so `ldarg.0` has a type.
    pub arguments: Vec<TypeId>,
    /// `Some(reason)` where the IL is a placeholder the runtime replaces when it compiles the
    /// method -- CoreLib's `[Intrinsic]` bodies that only throw -- so it must never run.
    ///
    /// Carried on the body rather than returned as an error from [`Memory::method_body`]
    /// because the refusal has to come **after** [`Memory::intrinsic`] is asked: a handful
    /// of placeholders (`Unsafe.IsNullRef`, `Unsafe.As<T>(object)`) have answers that are a
    /// pure function of a value in hand, and an error from `method_body` would stop the call
    /// before anything could answer them. Everything the intrinsic declines is refused here,
    /// with this sentence, before a single instruction of the throwing body runs.
    pub placeholder: Option<String>,
    /// Whether the memory a `localloc` in this body hands out is zeroed (III.3.47: only
    /// where the method's header carries `CorILMethod_InitLocals`). Read from the header in
    /// the image, and **kept apart from [`Body::init_locals`]** on purpose: that one answers
    /// for an unwritten *local*, which valid C# never reads, and is `true` wherever the
    /// header was not consulted; this one decides whether a read of `stackalloc` memory
    /// before any write is a zero or is refused, and CoreLib -- compiled with
    /// `[module: SkipLocalsInit]` -- is exactly where it is `false`.
    pub zeroes_localloc: bool,
}

/// The JIT placeholders `EVALUATOR.md` §8 admitted (2026-09-24): `[Intrinsic]` CoreLib
/// methods whose IL only throws, answered because each is a pure question about a value
/// the interpreter already holds. Every other placeholder stays refused (`Body::placeholder`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JitIntrinsic {
    /// `Unsafe.IsNullRef<T>(ref readonly T)`: a managed pointer is null only as the
    /// `NativeInt(0)` that `Unsafe.NullRef<T>()` makes (`AsRef<T>((void*)0)`); every
    /// [`crate::value::ManagedPtr`] was made by an address-of on something that exists.
    IsNullRef,
    /// `Unsafe.As<T>(object)`: the same reference, unchecked. The JIT emits nothing for it.
    /// Not `As<TFrom, TTo>(ref TFrom)`, which reinterprets storage.
    AsObject,
    /// `Object.GetType()` on an object **this evaluation built** ([`crate::Value::Built`]):
    /// the type it was built as, as the type handle `typeof` makes, so `source.GetType() ==
    /// typeof(T[])` -- `Enumerable.TryGetSpan`, the first question `Sum`/`Max`/`Min`/`Average`
    /// ask -- compares the two by identity. Not a JIT placeholder itself (its IL is real), but
    /// it reaches one, `RuntimeHelpers.GetMethodTable`, which nothing can make in the program
    /// for an object the program does not have. Decided by the user 2026-10-25 (`EVALUATOR.md`
    /// section 8, the LINQ intermediates entry): a fourth intrinsic family, *type identity of
    /// a value the interpretation holds*, and nothing wider -- `GetType()` on a program object
    /// is the program's own answer and is not answered here.
    BuiltType,
    /// `MemoryMarshal.GetArrayDataReference<T>(T[])` (built 2026-10-24, admitted by the user
    /// 2026-10-31 under the 2026-09-24 line, `EVALUATOR.md` section 8): the JIT expands it
    /// to a null check and the address of element 0 with no range check (`importercalls.cpp`, `NI_System_Runtime_InteropService_MemoryMarshal_
    /// GetArrayDataReference`: `gtNewArrayIndexAddr(array, 0)` without `GTF_INX_RNGCHK`) --
    /// `ldelema` at index 0, which the interpreter already represents as
    /// [`crate::value::ManagedPtr::Element`]. A null array throws `NullReferenceException`,
    /// as the expansion's null check does. On an empty array the pointer is "where element
    /// 0 would have been", which CoreLib's own contract says is never dereferenced; reading
    /// or writing through it is refused, not thrown. Not the non-generic
    /// `GetArrayDataReference(Array)`, which has a body (`RawData`, `GetMethodTable`).
    ArrayDataReference,
    /// `Unsafe.Add<T>(ref T, int | nint | nuint)`: the JIT's `source + offset * sizeof(T)`
    /// (`NI_SRCS_UNSAFE_Add`). Answered only where the result is again a pointer the
    /// interpreter represents: an element pointer moved by whole elements (a `ref T` into a
    /// `T[]` -- or, by array covariance, into an array whose elements are `T`'s size, a
    /// `string[]` as `object[]`, an `int[]` as `uint[]` -- so `sizeof(T)` is the element
    /// size and the sum is an index), and any pointer moved by zero, which is itself. A
    /// byte offset, a pointer into anything but an array, and `Add<T>(void*, int)` stay
    /// refused: those need an address, and our heap has none.
    AddElements,
    /// `Unsafe.IsAddressLessThan<T>(ref T, ref T)` (admitted by the user 2026-10-31, the
    /// second round, under the 2026-09-24 line, as `Add` was): answered **only for two element
    /// pointers into the same array** -- [`crate::value::ManagedPtr::Element`] or
    /// `BuiltElement`, the interpreter's own representation of a `ref` into an array element
    /// -- as the comparison of their indices, which is what the addresses' order is for
    /// elements of one array (one past the last included: `Add` makes that pointer and LINQ's
    /// loops end on it). Two arrays, a field, a local, a string's characters: refused with the
    /// placeholder's sentence, since their order is an address question and our heap has none.
    /// `Enumerable.FillIncrementing`'s `while (Unsafe.IsAddressLessThan(ref pos, ref end))`
    /// is the first one met, by every sort after `OrderBy(..)`.
    AddressLessThan,
    /// `Vector.IsHardwareAccelerated` and `Vector64/128/256/512.IsHardwareAccelerated`
    /// (asked for by the user 2026-11-01, "can't we fix it", `EVALUATOR.md` section 8):
    /// answered **`false`, and only when the code asking is the runtime's own**
    /// ([`Memory::runtime_code`]). Each getter's IL calls itself; the JIT answers it for the
    /// hardware, and answers `false` under `DOTNET_EnableHWIntrinsic=0`, a supported
    /// configuration -- so every accelerated branch in the shared framework has a scalar
    /// branch that must give the same answer, and the interpreter takes that one: the
    /// program's own IL, nothing reimplemented. The accelerated branches are made of
    /// placeholders the interpreter refuses (`Vector<T>.Indices` reaches `Unsafe.SkipInit`).
    /// Measured cause: `Enumerable.FillIncrementing`, which every `OrderBy(..)` reaches,
    /// takes the vector branch when the list has `Vector<int>.Count` elements -- 4 on arm64,
    /// 8 on x64 with AVX2 -- so a 5-element sort answered on linux-x64 and was refused on
    /// the Mac. Asked from anywhere else (the user's expression, the user's method) it is
    /// not answered here: there the value is observable, and the program's answer stands.
    NotHardwareAccelerated,
}

/// What a call the implementation made for the interpreter ([`Memory::call_out`],
/// [`Memory::placeholder_call`]) came back with.
#[derive(Debug, Clone, PartialEq)]
pub enum Made {
    /// It returned; `None` for a `void` method.
    Returned(Option<Value>),
    /// It threw this object, which the interpreter throws on at the call, so a `finally`
    /// in the interpreted caller runs and a `catch` is refused by the catch rule exactly as
    /// for an exception the interpreted code raised itself.
    Threw { exception: Ref, type_name: String },
}

/// How an interpreted frame was entered, for [`Memory::enter_frame`] and
/// [`Memory::escalate`]: a call, or a `newobj` on a class constructor (whose arguments, as
/// handed to those two, do **not** include the object under construction -- that object is
/// the interpreter's, and the call that would stand in for the frame is the allocation
/// itself, made in the program).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Call,
    NewObject,
}

/// What [`Memory::enter_frame`] says about a frame about to be interpreted.
#[derive(Debug, Clone, PartialEq)]
pub enum Entered {
    /// Interpret it. `Some(mark)` when the implementation may later be asked to
    /// [`Memory::escalate`] this frame, with the mark handed back; `None` when it never
    /// will (no call can be made for this evaluation), and the interpreter keeps nothing.
    Interpret(Option<u64>),
    /// Do not: an earlier run escalated this very call, and this is what it answered.
    Made(Made),
}

/// A try/handler pair: one clause of a method body's exception table (II.25.4.6), as
/// [`crate::header::exception_regions`] reads it.
///
/// The interpreter runs `finally` and `fault` handlers, on a `leave` and while an exception
/// unwinds, and runs no `catch` or filter: an exception thrown where one of those would see
/// it is refused (`Interpreter::run_top` says why).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExceptionRegion {
    pub kind: HandlerKind,
    pub try_offset: u32,
    pub try_length: u32,
    pub handler_offset: u32,
    pub handler_length: u32,
    /// The caught type for `catch`, the filter's IL offset for `filter`.
    pub class_token: Option<Token>,
    pub filter_offset: Option<u32>,
}

impl ExceptionRegion {
    /// Whether the protected block covers the instruction at `ip`.
    pub fn try_contains(&self, ip: u32) -> bool {
        ip >= self.try_offset && ip - self.try_offset < self.try_length
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandlerKind {
    Catch,
    Filter,
    Finally,
    Fault,
}

/// What a metadata token turned out to name.
#[derive(Debug, Clone, PartialEq)]
pub enum Resolved {
    Type(TypeId),
    /// An instance field. The id is canonical: the same field reached through a
    /// `FieldDef`, a `MemberRef` and a struct copy is the same [`FieldId`], which is what
    /// lets a copy's field map be looked up by whatever token a body used to name it.
    Field(FieldId),
    /// A static field, with the type whose storage holds it -- a generic type's statics
    /// are per instantiation, so the field alone does not say which storage. A `ldfld`
    /// through an object of a static field is legal IL and reads the same storage.
    Static(TypeId, FieldId),
    Method(MethodId),
    /// A method together with the instantiation its body must run under: a `MethodSpec`
    /// (`retu<int>`), or a member of a generic instantiation (`TestGeneric<int,
    /// string>::test1`). Kept apart from [`Resolved::Method`] rather than folded into it
    /// because the instantiation is *not* the caller's — `EVALUATOR.md` §8 question 2 is
    /// that a body run under the wrong one reads the wrong field offsets and answers
    /// confidently, and a token that says which one it wants is the only safe source.
    Instantiated(MethodId, Instantiation),
    /// A `ldstr` token: the string is handed over already read, because materialising a
    /// `System.String` in the debuggee is an allocation and the interpreter does not
    /// allocate.
    String(String),
    /// One of the pseudo-methods a multi-dimensional array type carries -- `Get`, `Set`,
    /// `Address` (II.14.2). The runtime provides them; there is no IL and no
    /// [`MethodId`] that could name one, so the token resolves to the operation itself
    /// and the interpreter performs it. `int[,]::Get(int32, int32)` is what C# emits for
    /// `ints2dim[i, j]`, so every rank-2 indexer body in the corpus reaches this.
    ArrayAccessor { op: ArrayOp, rank: usize },
    /// `Invoke` on a delegate type, which is the same shape of answer as
    /// [`Resolved::ArrayAccessor`]: the runtime provides the method, there is no IL to
    /// enter, and the token resolves to the operation rather than to a body. Deciding
    /// that a token *is* one is the implementation's job, because it is the side that can
    /// see whether the declaring type descends from `System.MulticastDelegate`; `cil`
    /// only performs it.
    ///
    /// `arguments` counts the receiver, the way [`Body::arguments`] does, so
    /// `Predicate<T>::Invoke(T)` is 2. `returns_value` is false for an `Action`, whose
    /// call pushes nothing.
    DelegateInvoke { arguments: usize, returns_value: bool },
}

/// Which array pseudo-method (II.14.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrayOp {
    Get,
    Set,
    Address,
}

/// A delegate the interpreter received and cannot itself run — most often a lambda from
/// the user's own expression, which is an AST rather than IL. `invoke_delegate` hands it
/// back to the AST evaluator, which is how `list.Where(x => x.Id > 5)` works at M5.
#[derive(Debug, Clone, PartialEq)]
pub enum Delegate {
    /// A real delegate object in the debuggee.
    Object(Ref),
    /// A lambda from the expression being evaluated, identified by index into the
    /// evaluator's own table. `cil` knows nothing about its shape, on purpose.
    Expression(u32),
}

/// Everything the interpreter cannot do for itself.
///
/// Every method returns `Result` with the implementation's own error type, so the engine
/// can carry an HRESULT and the arena can carry a sentence, and neither has to pretend to
/// be the other.
pub trait Memory {
    type Error: std::fmt::Display;

    fn read_field(&mut self, obj: Ref, field: FieldId) -> Result<Value, Self::Error>;
    fn write_field(&mut self, obj: Ref, field: FieldId, value: Value) -> Result<(), Self::Error>;

    /// `index` has one entry per dimension, so `grid[1, 2]` is one call rather than two.
    fn read_element(&mut self, array: Ref, index: &[u32]) -> Result<Value, Self::Error>;
    fn write_element(&mut self, array: Ref, index: &[u32], value: Value)
        -> Result<(), Self::Error>;
    fn array_length(&mut self, array: Ref) -> Result<u32, Self::Error>;

    /// Reading a static of a type whose `.cctor` has not run must not run it
    /// (`EVALUATOR.md` §8 question 3); the implementation says what it saw instead.
    fn read_static(&mut self, ty: TypeId, field: FieldId) -> Result<Value, Self::Error>;
    /// `stsfld`. An evaluation never writes to the debuggee, so the engine refuses; the
    /// arena allows it so a body that stores a static can be tested for what else it does.
    fn write_static(&mut self, _ty: TypeId, _field: FieldId, _value: Value) -> Result<(), Self::Error>;

    /// The IL of a method, under an instantiation.
    ///
    /// **An empty [`Body::il`] means the method has no IL body here** — a native method, an
    /// internal call, a P/Invoke — and the interpreter routes that call to
    /// [`Memory::call_out`] rather than refusing on its own. `arguments` must still be
    /// right in that case, because it is what says how many values the call takes off the
    /// stack.
    fn method_body(&mut self, method: MethodId, inst: &Instantiation)
        -> Result<Body, Self::Error>;

    /// Which body a `callvirt` on this receiver actually reaches, and the instantiation
    /// it runs under.
    ///
    /// Only the implementation can answer it: the token names a declaration and the
    /// receiver's *runtime* type names the override, and the interpreter deliberately
    /// cannot see either. An implementation with one body per [`MethodId`] answers with
    /// the method it was given; one over a real runtime has to walk the hierarchy, and
    /// returning the base declaration where an override exists would run the wrong code
    /// and report the answer as though it were the right one.
    ///
    /// The instantiation comes back with the method because an override declared by a
    /// generic type (`Box<T>.ToString()`) runs under the *receiver's* type arguments,
    /// which the token that named `Object.ToString()` never carried. `inst` is the
    /// caller's, so a generic virtual method keeps its own method arguments.
    fn virtual_target(
        &mut self,
        method: MethodId,
        receiver: Ref,
        inst: &Instantiation,
    ) -> Result<(MethodId, Instantiation), Self::Error>;

    /// The override of `method` that a value of type `ty` runs, for a `constrained.` call
    /// on a value type: `constrained. int32 callvirt Object::ToString()` reaches
    /// `Int32.ToString()`, and `constrained. !0 callvirt IEquatable<!0>::Equals(!0)` on an
    /// `int` reaches `Int32.Equals(int)`. Answering with the declaration means the base
    /// `Object.ToString` runs -- an intrinsic that names the type -- which is right only
    /// where nothing overrides it. The default is that answer, for an implementation with
    /// one body per method.
    fn virtual_target_of_type(
        &mut self,
        method: MethodId,
        _ty: TypeId,
        inst: &Instantiation,
    ) -> Result<(MethodId, Instantiation), Self::Error> {
        Ok((method, inst.clone()))
    }

    /// `constrained. T callvirt M` on a value type `T` (ECMA-335 III.2.1): the method `T`
    /// itself provides for `M` -- its own override, its implementation of an interface
    /// method, or `M` itself where `M` is not virtual -- or `None` where `T` does not
    /// implement a virtual `M` (a struct that does not override `Equals`). Then the
    /// interpreter does what III.2.1 says: dereferences the pointer, boxes the value, and
    /// makes the `callvirt` on the box, which reaches `ValueType.Equals` or `Object`'s. The
    /// default answers as [`Memory::virtual_target_of_type`] does, always "provided".
    fn constrained_target(
        &mut self,
        method: MethodId,
        ty: TypeId,
        inst: &Instantiation,
    ) -> Result<Option<(MethodId, Instantiation)>, Self::Error> {
        self.virtual_target_of_type(method, ty, inst).map(Some)
    }

    /// Whether `method` is declared by a value type, so that its `this` is a managed
    /// pointer to the value (I.8.9.7) rather than an object reference: a box the
    /// interpreter dispatched an override on is then passed as a pointer into it. The
    /// methods of `System.ValueType`, `System.Enum` and `System.Object` take the box
    /// itself. The default is `true`, which is what the interpreter assumed before this was
    /// asked.
    fn takes_this_by_reference(&mut self, _method: MethodId) -> Result<bool, Self::Error> {
        Ok(true)
    }

    /// Tokens are module-scoped, so the scope says which module's tables to read.
    ///
    /// `inst` is the instantiation of the body the token appears in: a `TypeSpec` or
    /// `MethodSpec` blob names its arguments as `!0` and `!!0`, which mean nothing
    /// without it.
    fn resolve(&mut self, token: Token, scope: MethodId, inst: &Instantiation) -> Result<Resolved, Self::Error>;

    /// The runtime type of an object, for `callvirt`, `isinst` and `castclass`.
    fn type_of(&mut self, obj: Ref) -> Result<TypeId, Self::Error>;
    fn is_assignable(&mut self, from: TypeId, to: TypeId) -> Result<bool, Self::Error>;

    /// Whether two type handles name one type: the identity `ceq` asks of two `Type`
    /// objects (`typeof(A) == typeof(B)`; `Type.op_Equality` starts with
    /// `ReferenceEquals`), since the runtime has one `RuntimeType` per type. Two ids may
    /// stand for one type -- an implementation need not intern them -- so only it can say.
    /// The default answers by id.
    fn same_type(&mut self, a: TypeId, b: TypeId) -> Result<bool, Self::Error> {
        Ok(a == b)
    }

    /// The type a `System.Type` object the program holds names, so that it can be compared
    /// with a type handle the evaluation holds (`source.GetType() == typeof(TSource[])` in
    /// LINQ's `TryGetSpan`, `array.GetType() != typeof(T[])` in `Span<T>`'s constructor):
    /// the runtime has one `RuntimeType` per type, so the object *is* the handle's object
    /// exactly when they name one type. `None` where it is not known -- not a `RuntimeType`,
    /// or a handle the implementation cannot map back -- and the comparison stays refused.
    fn type_object(&mut self, obj: Ref) -> Result<Option<TypeId>, Self::Error> {
        let _ = obj;
        Ok(None)
    }

    /// The type of the object a type handle stands for -- `System.RuntimeType`, the class of
    /// every `Type` the runtime hands out -- for a type test on one (`left is RuntimeType`
    /// in `Type.op_Equality`). `None` where the implementation has no such type; the test
    /// is then refused.
    fn runtime_type(&mut self) -> Result<Option<TypeId>, Self::Error> {
        Ok(None)
    }

    /// Whether the type is a value type -- a struct, an enum, a primitive. `constrained.`
    /// asks it to decide whether `this` is the pointer or what the pointer reaches, `box`
    /// to decide whether there is anything to box, and `typeof(T).IsValueType` asks it
    /// outright.
    fn is_value_type(&mut self, ty: TypeId) -> Result<bool, Self::Error>;

    /// The zero of a type: what `initobj` writes, what a `newobj` of a value type starts
    /// from, and what `default(T)` is. Zero of each kind for a primitive, null for a
    /// reference, and for a struct a [`Value::Struct`] with every instance field at its
    /// own zero -- built from metadata alone, which is the reason the copy is a field
    /// map (see [`Value::Struct`]).
    fn default_of(&mut self, ty: TypeId) -> Result<Value, Self::Error>;

    /// `T` where `ty` is `Nullable<T>`, else `None`. `box` on a `Nullable<T>` is the one
    /// boxing whose result depends on the value (III.4.1: no value boxes to null), so the
    /// interpreter has to know which structs those are.
    fn nullable_of(&mut self, _ty: TypeId) -> Result<Option<TypeId>, Self::Error> {
        Ok(None)
    }

    /// The value inside a boxed object in the debuggee, for `unbox.any` and a read through
    /// the pointer `unbox` makes.
    fn unbox(&mut self, obj: Ref) -> Result<Value, Self::Error>;

    /// The value type a constructor builds, when it builds one: `newobj` on a struct's
    /// `.ctor` is not an allocation but a zeroed copy on the stack with the constructor
    /// run against it, and only metadata knows which constructors those are. `None` for a
    /// class constructor, which is the allocation the interpreter refuses.
    fn constructed_value_type(&mut self, _ctor: MethodId, _inst: &Instantiation) -> Result<Option<TypeId>, Self::Error> {
        Ok(None)
    }

    /// The object a `newobj` on a *class* constructor would allocate: its type, and every
    /// instance field it has -- declared and inherited -- at its zero, keyed by the same
    /// [`FieldId`] a `ldfld` in the constructor's body resolves to.
    ///
    /// `EVALUATOR.md` §8 question 8, stage 1: the interpreter builds the object in **its
    /// own** heap, never the debuggee's. `None` is the implementation declining a type it
    /// cannot lay out as a field map -- a string, an array, a delegate, a type the runtime
    /// gives a shape metadata does not describe -- and the `newobj` stays refused.
    fn object_layout(&mut self, _ctor: MethodId, _inst: &Instantiation) -> Result<Option<(TypeId, Vec<(FieldId, Value)>)>, Self::Error> {
        Ok(None)
    }

    /// The delegate type a `newobj` on `ctor` makes, when `ctor` is a delegate's constructor
    /// (`Func<T, bool>::.ctor(object, native int)`): the runtime provides its body, and C#
    /// calls it only with an object and an `ldftn` (or `ldvirtftn`). The interpreter then makes
    /// the delegate **in its own heap** over the method that function pointer names, and
    /// invokes it by interpreting that method (2026-10-31). `None` for any other constructor;
    /// only the implementation can see the base chain.
    fn delegate_type(&mut self, _ctor: MethodId, _inst: &Instantiation) -> Result<Option<TypeId>, Self::Error> {
        Ok(None)
    }

    /// The type of a single-dimensional, zero-based array of `element`, for `newarr` --
    /// what `isinst`, `castclass` and a dispatch on the new array ask about. `None` is the
    /// implementation declining, and the `newarr` stays refused.
    fn array_type(&mut self, _element: TypeId) -> Result<Option<TypeId>, Self::Error> {
        Ok(None)
    }

    /// A type's name, for a message a person reads and for `typeof(A) == typeof(B)`.
    fn describe_type(&mut self, ty: TypeId) -> String {
        format!("type {}", ty.0)
    }

    /// `RuntimeHelpers.InitializeArray(array, fieldHandle)` for an array this evaluation
    /// built: the element values the field's constant data spells, `length` of them, each as
    /// the stack holds an element of `element`. `None` means `method` is not
    /// `InitializeArray`, and the call goes on as any other.
    ///
    /// The runtime implements the method natively -- a `memcpy` from the field's RVA -- so
    /// there is no IL to interpret; but the bytes are constant data in the image, which makes
    /// the answer a pure function of the field and the element type, and the array written is
    /// ours. Only the implementation can read the image and decode an element type.
    fn initialize_array(
        &mut self,
        _method: MethodId,
        _field: FieldId,
        _element: TypeId,
        _length: usize,
    ) -> Result<Option<Vec<Value>>, Self::Error> {
        Ok(None)
    }

    /// A field of a string this evaluation holds as characters ([`Value::Str`]), where the
    /// implementation can say what the field is from the text alone. `None` refuses.
    ///
    /// `System.String._stringLength` is the one that matters: `String.Length` is
    /// `ldarg.0; ldfld _stringLength; ret`, so without this every getter that measures a
    /// string it built -- `Exception.StackTrace` building its text, for one -- stops at
    /// its first `Length`. The engine answers the same field for a debuggee string (item 10
    /// of `NEXT.md`), in UTF-16 code units; this is that fact for a string we hold.
    fn string_field(&mut self, _text: &str, _field: FieldId) -> Result<Option<Value>, Self::Error> {
        Ok(None)
    }

    /// A field's name, for a message a person reads: `'System.String._stringLength'`.
    ///
    /// A refusal about a field that does not say which field is the shape item 12 of
    /// `NEXT.md` had to undo twice -- the diagnosis took a throwaway patch each time.
    fn describe_field(&mut self, field: FieldId) -> String {
        format!("field {}", field.0)
    }

    /// The size in bytes of a value of this type, for `sizeof`. `None` where the
    /// implementation cannot say, which the interpreter refuses rather than guesses.
    fn type_size(&mut self, _ty: TypeId) -> Result<Option<u32>, Self::Error> {
        Ok(None)
    }

    /// How a value of `ty` lies in memory, where it is one number: `bool` and `byte` as
    /// [`crate::opcode::ConvTo::U1`], `char` as `U2`, an enum as its underlying type, a
    /// pointer as `U`. `None` for everything else -- a struct, a reference -- whose bytes the
    /// interpreter does not know. What `ldobj`/`stobj`/`initobj` through a pointer into a
    /// `localloc` block read and write, and what says how wide an element of an array is
    /// when a pointer into it is moved by bytes.
    fn scalar(&mut self, _ty: TypeId) -> Result<Option<crate::opcode::ConvTo>, Self::Error> {
        Ok(None)
    }

    /// Whether `field` is `System.String._firstChar`: `ldflda` of it on a string the
    /// evaluation holds as characters ([`Value::Str`]) is a pointer to the first of them
    /// ([`ManagedPtr::StrChar`]), which is how a span over the string begins.
    fn first_char_field(&mut self, _field: FieldId) -> Result<bool, Self::Error> {
        Ok(false)
    }

    /// The text of the string `obj`, where `field` is its `_firstChar`: a pointer to that
    /// field moved by `Unsafe.Add` is a pointer to another of the string's characters, and
    /// which one it reads is in the text. `None` where `obj` is not a string or `field` not
    /// that field, and the move stays refused.
    fn string_characters(&mut self, _obj: Ref, _field: FieldId) -> Result<Option<String>, Self::Error> {
        Ok(None)
    }

    /// The address in the debuggee that a managed pointer refers to, for `conv.u` on a
    /// `&` -- which is what `fixed (char* p = &s._firstChar)` compiles to, and what every
    /// unsafe walk over a string's characters starts with. `None` for a pointer into the
    /// interpreter's own frames or copies, which have no address the debuggee could see.
    fn address_of(&mut self, _ptr: &ManagedPtr) -> Result<Option<u64>, Self::Error> {
        Ok(None)
    }

    /// `size` bytes of the debuggee's memory at `address`, for `ldind` through an
    /// unmanaged pointer. A read, never a write: `stind` through one is refused.
    fn read_memory(&mut self, address: u64, size: usize) -> Result<Vec<u8>, Self::Error>;

    /// A method's name, for a message a person reads.
    ///
    /// The interpreter holds a [`MethodId`] and nothing else; only the implementation can
    /// turn one into something a reader recognises. It matters where a refusal is about a
    /// method the user did *not* name: `error.GetType()` fails inside
    /// `RuntimeHelpers.GetMethodTable`, and a message that says "this method" leaves the
    /// reader believing it was `GetType`.
    fn describe(&mut self, method: MethodId) -> String {
        format!("method {:#010x}", method.0)
    }

    /// An answer this implementation can compute **without running the method at all**.
    ///
    /// `Some(value)` short-circuits the call; `None` means "not one of mine, run the IL".
    /// It is asked *before* [`Memory::method_body`], which is the whole point: the two
    /// methods that forced this to exist — `System.String::Concat` and
    /// `System.Int32::ToString` — both have perfectly good IL in CoreLib, so a hook hung
    /// off [`Memory::call_out`] would never fire for either. Interpreting their bodies
    /// ends at an allocation and at an internal call respectively, which is to say at a
    /// func-eval, which gives up the argument this whole phase is built on.
    ///
    /// **It lives on the trait rather than in the interpreter** because recognising
    /// `System.String::Concat` is a metadata question, and `cil` deliberately cannot see
    /// metadata. [`crate::Arena`] answers `None` to everything, so an arena test that
    /// passes is a test of the opcodes and not of somebody's shortcut.
    ///
    /// **The rule for what may be one, so the list cannot grow into a re-implementation of
    /// CoreLib:** the result must be a pure function of values already in hand, fixed by
    /// the language or by a documented BCL contract. Formatting an `int`, concatenating
    /// strings, and `Object.ToString()` naming the runtime type all qualify. Anything that
    /// reads mutable program state does not.
    fn intrinsic(&mut self, _method: MethodId, _args: &[Value]) -> Result<Option<Value>, Self::Error> {
        Ok(None)
    }

    /// Whether `method` is one of the JIT placeholders the interpreter answers itself
    /// ([`JitIntrinsic`]). The implementation only *names* the method -- recognising
    /// `Unsafe.IsNullRef` is a metadata question -- and the interpreter computes the answer
    /// from the arguments as they are, because both questions are about its own values:
    /// [`Memory::intrinsic`] is handed the arguments with pointers followed and boxes
    /// opened, which is exactly what these two must not see.
    fn jit_intrinsic(&mut self, _method: MethodId) -> Result<Option<JitIntrinsic>, Self::Error> {
        Ok(None)
    }

    /// Whether `method` belongs to the runtime's own assemblies (the shared framework), whose
    /// accelerated branches are written to answer as their scalar ones do
    /// ([`JitIntrinsic::NotHardwareAccelerated`]). No by default: nothing is assumed of code
    /// the implementation cannot place.
    fn runtime_code(&mut self, _method: MethodId) -> Result<bool, Self::Error> {
        Ok(false)
    }

    /// The fallback: a real func-eval. A method with no IL to interpret -- an internal
    /// call, an FCall, a P/Invoke -- arrives here, and the implementation decides whether to
    /// allow it. `instantiation` is the call's, after dispatch, so a generic method can be
    /// run at the instantiation the interpreted code meant.
    fn call_out(&mut self, method: MethodId, instantiation: &Instantiation, args: &[Value]) -> Result<Made, Self::Error>;

    /// A JIT placeholder (`Body::placeholder`, or a body that calls itself unchanged),
    /// offered to the implementation before the interpreter refuses it: `EVALUATOR.md`
    /// section 8 question 10's first consumer runs the placeholder *itself* in the debuggee,
    /// where the JIT has compiled what the IL only stands in for. `Ok(None)` is "not made",
    /// and the interpreter refuses with the placeholder's own sentence, exactly as before.
    fn placeholder_call(&mut self, _method: MethodId, _instantiation: &Instantiation, _args: &[Value], _refusal: &str) -> Result<Option<Made>, Self::Error> {
        Ok(None)
    }

    /// Whether `obj` is an object this evaluation had made in the program (an escalated
    /// `newobj`), which nothing the program holds can reach: a store into it is not a write
    /// to the program's state (see [`Memory::escalate`]'s `wrote`).
    fn made_by_this_evaluation(&mut self, _obj: Ref) -> bool {
        false
    }

    /// Asked before every interpreted frame is pushed (`EVALUATOR.md` section 8 question
    /// 10, step 3: escalation). The default interprets and never escalates.
    fn enter_frame(&mut self, _shape: Shape, _method: MethodId, _instantiation: &Instantiation, _args: &[Value]) -> Result<Entered, Self::Error> {
        Ok(Entered::Interpret(None))
    }

    /// A frame entered with a mark ([`Entered::Interpret`]) ended in `refusal` -- a rule or
    /// unfinished work somewhere at or below it, never a throw -- and the interpreter offers
    /// the *whole frame* to the implementation as the call to make in the program instead.
    /// It is offered innermost first, so the first frame the implementation takes is the
    /// nearest enclosing one it can make. `wrote` is set when the refusal is a store into
    /// the program's own memory: running the frame in the program makes that store, which
    /// the implementation decides by its own rule (hexdbg's engine: the setting's, decided
    /// 2026-10-20) and names in what it offers. `outermost` is set for the frame the interpretation started in,
    /// the last one offered, so a refusal no frame could take can say why the last could not.
    ///
    /// `Ok(())` leaves the refusal as it is (the frame is not taken, or it was recorded to
    /// be made between runs); `Err` replaces it, and the interpreter offers no outer frame.
    #[allow(clippy::too_many_arguments)]
    fn escalate(
        &mut self,
        _shape: Shape,
        _method: MethodId,
        _instantiation: &Instantiation,
        _args: &[Value],
        _mark: u64,
        _refusal: &str,
        _wrote: Option<&str>,
        _outermost: bool,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Back into the AST evaluator, for a lambda the interpreter was handed.
    fn invoke_delegate(&mut self, d: &Delegate, args: &[Value]) -> Result<Value, Self::Error>;

    /// Whether the failure [`Memory::invoke_delegate`] just returned was the lambda's body
    /// *throwing* (`m => m.Value > 4` over a null `int?` is the runtime's
    /// InvalidOperationException), and of which type: the interpreter then raises it as the
    /// program would, rather than failing. Taken once; `None` for any other failure.
    fn delegate_threw(&mut self) -> Option<String> {
        None
    }
}
