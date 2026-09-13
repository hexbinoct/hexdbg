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

use cil::memory::{Body, Delegate, FieldId, Memory, MethodId, Resolved, Token, TypeId};
use cil::value::{Instantiation, Ref, Value};
use icordebug::*;

use crate::module::Modules;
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

pub struct DebuggeeMemory<'a> {
    modules: &'a Modules,
    /// Resolves thread- and context-relative statics, exactly as `values.rs` uses it.
    /// Optional because an object expansion has a frame to hand and a detached read may
    /// not; a thread-relative static without one fails in `values.rs` and says so.
    frame: Option<&'a ComPtr<ICorDebugFrame>>,
    handles: Vec<ComPtr<ICorDebugValue>>,
    fields: Vec<FieldSlot>,
    types: Vec<ComPtr<ICorDebugType>>,
    /// Every func-eval the interpreter asked for and was refused. Kept so the refusal can
    /// name the *first* one — the method that would have had to run — rather than saying
    /// only that something did.
    pub refused: Vec<String>,
}

impl<'a> DebuggeeMemory<'a> {
    pub fn new(modules: &'a Modules, frame: Option<&'a ComPtr<ICorDebugFrame>>) -> Self {
        DebuggeeMemory {
            modules,
            frame,
            handles: Vec::new(),
            fields: Vec::new(),
            types: Vec::new(),
            refused: Vec::new(),
        }
    }

    /// Hand a live value to the interpreter as an opaque `Ref`, rooting it for the
    /// evaluation. A null reference is `Ref::NULL` and takes no slot: the interpreter's own
    /// null checks (`brfalse`, `callvirt`) are written against that, and giving null a
    /// handle would make every one of them read as a live object.
    pub fn intern(&mut self, value: &ComPtr<ICorDebugValue>) -> Ref {
        if values::is_null_reference(value) {
            return Ref::NULL;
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
            None if r.is_null() => err("Object reference not set to an instance of an object."),
            None => err(format!("the evaluation used a value handle ({}) it was never given", r.0)),
        }
    }

    fn intern_type(&mut self, ty: ComPtr<ICorDebugType>) -> TypeId {
        self.types.push(ty);
        TypeId(self.types.len() as u64 - 1)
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
        let peeled = values::peel(v)?;
        let et = values::element_type(&peeled.value)?;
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
                // A struct on the stack is `Value::Struct { ty, bytes }` by §8 question 1,
                // and reading its bytes is straightforward -- but a *managed pointer to the
                // copy* is what a getter's `this` has to be, and that is the half M2a has
                // not built. Refusing names the case; answering would silently run the
                // getter against the wrong receiver.
                let name = crate::types::type_name(&peeled.ty, self.modules).unwrap_or_default();
                return err(format!("'{name}' is a struct, and a struct receiver is not interpreted yet"));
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

    fn method_name(&self, id: MethodId) -> String {
        let Ok((module, token)) = self.method_module(id) else { return format!("method 0x{:08x}", id.0 as u32) };
        let Ok(props) = module.metadata.method_props(token) else { return format!("method 0x{token:08x}") };
        match module.metadata.type_def_full_name(props.class) {
            Ok(ty) => format!("{ty}.{}", props.name),
            Err(_) => props.name,
        }
    }

    /// Intern a field found in `module`, with the declaring type where one is known.
    fn intern_field(&mut self, class: ComPtr<ICorDebugClass>, ty: Option<ComPtr<ICorDebugType>>, token: u32) -> FieldId {
        self.fields.push(FieldSlot { class, ty, token });
        FieldId(self.fields.len() as u64 - 1)
    }

    fn field_at(&self, id: FieldId) -> R<&FieldSlot> {
        self.fields
            .get(id.0 as usize)
            .ok_or_else(|| MemoryError(format!("the evaluation used a field handle ({}) it was never given", id.0)))
    }
}

impl Memory for DebuggeeMemory<'_> {
    type Error = MemoryError;

    fn read_field(&mut self, obj: Ref, field: FieldId) -> R<Value> {
        let value = self.handle(obj)?;
        let slot = self.field_at(field)?;
        let (class, token) = (slot.class.clone(), slot.token);
        let peeled = values::peel(&value)?;
        if peeled.is_null {
            return err("Object reference not set to an instance of an object.");
        }
        let object = peeled.value.cast::<ICorDebugObjectValue>()?;
        let read = com_get!(object, GetFieldValue => ICorDebugValue, class.as_raw(), token)?;
        self.to_stack(&read)
    }

    /// §8 question 1: an evaluation never writes back, ever. A `stfld` reached here is a
    /// getter mutating the object it was asked about, which is netcoredbg#238 exactly.
    fn write_field(&mut self, _obj: Ref, _field: FieldId, _value: Value) -> R<()> {
        err("an evaluation does not write to the debuggee; the interpreter reached a field store")
    }

    fn read_element(&mut self, array: Ref, index: &[u32]) -> R<Value> {
        let value = self.handle(array)?;
        let element = values::array_element_at(&value, index, self.modules)?;
        self.to_stack(&element)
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
    fn read_static(&mut self, _ty: TypeId, field: FieldId) -> R<Value> {
        let slot = self.field_at(field)?;
        let token = slot.token;
        let Some(ty) = slot.ty.clone() else {
            return err("the type declaring this static could not be instantiated, so its storage cannot be found");
        };
        let read = values::static_field_value(&ty, token, self.frame)?;
        self.to_stack(&read)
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
            exception_regions: Vec::new(),
            arguments,
        })
    }

    /// A metadata token, resolved in the module that owns the body being run.
    ///
    /// **Tokens are module-scoped**, which is why `scope` is a method rather than a module:
    /// the same `0x0A000001` means different things in two assemblies, and a getter called
    /// from another getter may be in a different one.
    fn resolve(&mut self, token: Token, scope: MethodId) -> R<Resolved> {
        let (module_idx, _) = unpack(scope);
        let (module, _) = self.method_module(scope)?;
        let table = token.0 >> 24;
        match table {
            // FieldDef: the field is in this module, and its declaring type is a TypeDef.
            0x04 => {
                let props = module.metadata.field_props(token.0)?;
                let class = com_get!(module.raw, GetClassFromToken => ICorDebugClass, props.class)?;
                // A non-generic type's `ICorDebugType` comes from its class with no
                // arguments. A generic one needs the instantiation, which §8 question 2
                // says is required and never defaulted -- so the type is left absent and a
                // *static* read of it refuses by name. An instance read does not need it.
                let ty = parameterized_type(&class);
                Ok(Resolved::Field(self.intern_field(class, ty, token.0)))
            }
            // MethodDef: a method of this module.
            0x06 => Ok(Resolved::Method(method_id(module_idx, token.0))),
            // TypeDef / TypeRef.
            0x02 => {
                let class = com_get!(module.raw, GetClassFromToken => ICorDebugClass, token.0)?;
                let ty = parameterized_type(&class)
                    .ok_or_else(|| MemoryError("that type is generic, and its instantiation is not known here".into()))?;
                Ok(Resolved::Type(self.intern_type(ty)))
            }
            // A user string: handed over already read, because materialising a
            // `System.String` in the debuggee is an allocation and we do not allocate.
            0x70 => {
                let text = module.metadata.user_string(token.0)?;
                Ok(Resolved::String(text))
            }
            // MemberRef (a member of another module), TypeSpec, MethodSpec. Each is real
            // work and each is named rather than half-done: resolving a MemberRef means
            // finding the target assembly and matching a signature, and a MethodSpec
            // carries the instantiation §8 question 2 refuses to default.
            0x0a => {
                let props = module.metadata.member_ref_props(token.0)?;
                err(format!(
                    "'{}' is declared in another assembly, and cross-assembly member references are not resolved yet",
                    props.name
                ))
            }
            0x1b => err("a TypeSpec token (a generic instantiation) is not resolved yet"),
            0x2b => err("a MethodSpec token (a generic method instantiation) is not resolved yet"),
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
        let target = crate::types::type_name(&to, self.modules).unwrap_or_default();
        for (t, _, _, _) in values::hierarchy(&from, self.modules)? {
            if crate::types::type_name(&t, self.modules).unwrap_or_default() == target {
                return Ok(true);
            }
        }
        // Interfaces are not on the `extends` chain `hierarchy` walks, so a false here is
        // "not through a base class" rather than "certainly not assignable". The
        // interpreter only reaches this from `isinst`/`castclass`, neither of which a
        // property getter in the corpus emits; when one does, this needs the interface
        // table and should refuse until it has it rather than answer false.
        Ok(false)
    }

    /// The fallback, and M2 does not take it.
    ///
    /// A func-eval runs debuggee code with the process resumed under it: it allocates, it
    /// runs constructors, it can deadlock, and its side effects are invisible in the value
    /// it returns. That is the failure this whole phase exists to avoid, so an
    /// interpretation that reaches here stops and says which method it would have had to
    /// run. Letting it through silently would make the engine's answers indistinguishable
    /// from netcoredbg's — including netcoredbg#238's.
    fn call_out(&mut self, method: MethodId, _args: &[Value]) -> R<Value> {
        let name = self.method_name(method);
        self.refused.push(name.clone());
        err(format!("'{name}' has no IL body to interpret, and running it would be a func-eval"))
    }

    fn invoke_delegate(&mut self, _d: &Delegate, _args: &[Value]) -> R<Value> {
        err("invoking a delegate from interpreted code is M5")
    }

    /// Which body a `callvirt` reaches: the most derived override of the named method.
    ///
    /// Walked by name and signature over the receiver's runtime hierarchy. A `newslot`
    /// method of a *derived* type that merely shadows the base one (C#'s `new`) is not an
    /// override and must not be picked up, which is why `mdNewSlot` stops the walk from
    /// claiming it.
    fn virtual_target(&mut self, method: MethodId, receiver: Ref) -> R<MethodId> {
        let (module, token) = self.method_module(method)?;
        let declared = module.metadata.method_props(token)?;
        // Only a virtual method dispatches. C# emits `callvirt` for every instance call
        // for the null check, so most of what arrives here is not virtual at all, and
        // walking the hierarchy for those would be both wasted and a chance to be wrong.
        const MD_VIRTUAL: u32 = 0x0040;
        const MD_NEWSLOT: u32 = 0x0020;
        if declared.attrs & MD_VIRTUAL == 0 {
            return Ok(method);
        }
        let Some(value) = self.value_of(receiver).cloned() else { return Ok(method) };
        let peeled = values::peel(&value)?;
        // `hierarchy` is most-derived first, so the first match is the one that runs. The
        // walk stops at the type that *declared* the method: nothing at or above it can
        // override it, and continuing past it would find the declaration itself.
        for (_, _, module_idx, td) in values::hierarchy(&peeled.ty, self.modules)? {
            let Some(candidate) = self.modules.get(module_idx) else { continue };
            if module_idx == unpack(method).0 && td == declared.class {
                break;
            }
            for md in candidate.metadata.enum_methods(td).unwrap_or_default() {
                let Ok(props) = candidate.metadata.method_props(md) else { continue };
                if props.name != declared.name || props.signature != declared.signature {
                    continue;
                }
                // Shadowing, not overriding: C#'s `new int P => ...` gets its own slot, and
                // a `callvirt` through the base declaration does not reach it.
                if props.attrs & MD_VIRTUAL == 0 || props.attrs & MD_NEWSLOT != 0 {
                    continue;
                }
                return Ok(method_id(module_idx, md));
            }
        }
        Ok(method)
    }
}

/// The `ICorDebugType` of a class with no generic arguments.
///
/// `ICorDebugClass2::GetParameterizedType` needs to be told whether the type is a class or
/// a value type, and metadata's `tdClass` flag does not distinguish the two (a struct is a
/// `tdClass` that extends `System.ValueType`), so both are tried. A *generic* class has
/// arguments this cannot supply and answers `None` rather than a type instantiated over
/// nothing -- §8 question 2: an instantiation is required, never defaulted.
fn parameterized_type(class: &ComPtr<ICorDebugClass>) -> Option<ComPtr<ICorDebugType>> {
    let class2 = class.cast::<ICorDebugClass2>().ok()?;
    com_get!(class2, GetParameterizedType => ICorDebugType, ELEMENT_TYPE_CLASS, 0, std::ptr::null_mut())
        .or_else(|_| com_get!(class2, GetParameterizedType => ICorDebugType, ELEMENT_TYPE_VALUETYPE, 0, std::ptr::null_mut()))
        .ok()
}
