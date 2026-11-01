//! An in-process [`Memory`] for tests.
//!
//! Opcode semantics are ECMA-335's, not the engine's, and testing them through a real
//! debuggee would mean a process, a runtime and a stop for every assertion. The arena is
//! plain `Vec`s: objects are field maps, arrays are element lists, tokens resolve through
//! a table the test fills in. It is also the honest place to check that the interpreter
//! asks for what it should — a test can watch `call_out` and assert it was never reached.

use std::collections::HashMap;
use std::fmt;

use crate::memory::{Body, Delegate, Entered, FieldId, JitIntrinsic, Made, Memory, MethodId, Resolved, Shape, Token, TypeId};
use crate::value::{Instantiation, Ref, Value};

#[derive(Debug, Default)]
pub struct Arena {
    objects: HashMap<Ref, Object>,
    arrays: HashMap<Ref, Vec<Value>>,
    statics: HashMap<FieldId, Value>,
    bodies: HashMap<MethodId, Body>,
    tokens: HashMap<Token, Resolved>,
    types: HashMap<Ref, TypeId>,
    assignable: Vec<(TypeId, TypeId)>,
    /// The zero of each type a test declares, for `initobj` and `newobj` on a struct; a
    /// type with no entry is a reference type.
    defaults: HashMap<TypeId, Value>,
    /// The value type each constructor a test declares builds.
    value_ctors: HashMap<MethodId, TypeId>,
    /// The class each constructor a test declares builds, with its fields at their zeros.
    class_ctors: HashMap<MethodId, (TypeId, Vec<(FieldId, Value)>)>,
    /// Element type -> the array type `newarr` makes of it.
    array_types: HashMap<TypeId, TypeId>,
    /// Which field stands for `System.String._stringLength`, for `string_field`.
    pub string_length: Option<FieldId>,
    /// The method that stands for `RuntimeHelpers.InitializeArray`, and the element values
    /// each initialiser field spells, for `initialize_array`.
    pub initialize_array: Option<MethodId>,
    pub array_data: HashMap<FieldId, Vec<Value>>,
    /// Which methods stand for the admitted JIT placeholders, for `jit_intrinsic`.
    pub jit_intrinsics: HashMap<MethodId, JitIntrinsic>,
    /// Which methods count as the runtime's own code, for `runtime_code`.
    pub runtime_methods: std::collections::HashSet<MethodId>,
    /// Boxed values by reference, for `unbox.any`.
    boxed: HashMap<Ref, Value>,
    /// `Nullable<T>` -> `T`, for the one boxing whose answer depends on the value.
    nullable: HashMap<TypeId, TypeId>,
    /// Raw memory a test lays out, for `ldind` through an unmanaged pointer.
    memory: Vec<(u64, Vec<u8>)>,
    next: u64,
    /// Every `call_out` the interpreter asked for. A test asserts on this: the interpreter
    /// exists so that these do not happen.
    pub call_outs: Vec<(MethodId, Vec<Value>)>,
    /// Every element read, with the whole index vector. The arena's own arrays are flat and
    /// read by the first index, so this is how a test sees that a rank-2 `Get` took both
    /// indices off the stack and in which order.
    pub elements_read: Vec<(Ref, Vec<u32>)>,
    /// What `call_out` should answer, in order. Empty means it refuses.
    pub call_out_results: Vec<Value>,
    pub delegate_invocations: Vec<(Delegate, Vec<Value>)>,
    pub delegate_results: Vec<Value>,
    /// Every placeholder the interpreter offered to `placeholder_call`, and what to answer,
    /// in order. Empty means "not made", and the interpreter refuses as it always has.
    pub placeholder_calls: Vec<(MethodId, Vec<Value>)>,
    pub placeholder_results: Vec<Made>,
    /// Escalation (`EVALUATOR.md` section 8 question 10, step 3), the engine's rules in
    /// miniature: the methods whose frames the arena would make in the program, every frame
    /// the interpreter offered (with the store it reports, if any), the frames taken (one a
    /// run, as the engine's one call a round), and the answers a later run's frames get at
    /// their entry. `escalatable` empty means escalation is off, as under `never`.
    pub escalatable: Vec<MethodId>,
    pub offered: Vec<(Shape, MethodId, Vec<Value>, Option<String>)>,
    pub escalated: Vec<MethodId>,
    pub frame_answers: HashMap<MethodId, Made>,
    /// Refuse every store into an object, as the engine refuses every store into the
    /// program.
    pub read_only: bool,
    /// The type each program `Type` object names, for `type_object`.
    pub type_objects: HashMap<Ref, TypeId>,
    /// The delegate type each delegate constructor a test declares makes, for
    /// `delegate_type`.
    pub delegate_ctors: HashMap<MethodId, TypeId>,
    /// `(declared method, receiver type) -> override`, for `virtual_target_of_type`: a test
    /// that watches dispatch on an object the interpretation built stages the override here.
    pub overrides: HashMap<(MethodId, TypeId), MethodId>,
}

#[derive(Debug, Default)]
struct Object {
    fields: HashMap<FieldId, Value>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ArenaError(pub String);

impl fmt::Display for ArenaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Arena {
    pub fn new() -> Arena {
        Arena { next: 1, ..Arena::default() }
    }

    fn fresh(&mut self) -> Ref {
        self.next += 1;
        Ref(self.next * 8)
    }

    /// An object with the given fields.
    pub fn object(&mut self, fields: &[(FieldId, Value)]) -> Ref {
        let r = self.fresh();
        self.objects.insert(r, Object { fields: fields.iter().cloned().collect() });
        r
    }

    pub fn array(&mut self, elements: Vec<Value>) -> Ref {
        let r = self.fresh();
        self.arrays.insert(r, elements);
        r
    }

    pub fn set_type(&mut self, obj: Ref, ty: TypeId) {
        self.types.insert(obj, ty);
    }

    pub fn set_assignable(&mut self, from: TypeId, to: TypeId) {
        self.assignable.push((from, to));
    }

    pub fn set_static(&mut self, field: FieldId, value: Value) {
        self.statics.insert(field, value);
    }

    pub fn define(&mut self, method: MethodId, body: Body) {
        self.bodies.insert(method, body);
    }

    /// Declare a value type by its zero: what `initobj` writes and what `default_of`
    /// answers. A struct's zero is a `Value::Struct` with its fields at theirs.
    pub fn define_value_type(&mut self, ty: TypeId, zero: Value) {
        self.defaults.insert(ty, zero);
    }

    /// Declare `ty` to be `Nullable<inner>`, and give it the zero a nullable has: two
    /// fields, `hasValue` then `value`, in metadata order. The interpreter builds and reads
    /// nullables through that shape and never through field tokens of its own.
    pub fn define_nullable(&mut self, ty: TypeId, inner: TypeId, has_value: FieldId, value: FieldId) {
        self.nullable.insert(ty, inner);
        self.defaults.insert(
            ty,
            Value::Struct { ty, fields: vec![(has_value, Value::I32(0)), (value, Value::I32(0))] },
        );
    }

    /// Declare that `ctor` constructs the value type `ty`.
    pub fn define_value_ctor(&mut self, ctor: MethodId, ty: TypeId) {
        self.value_ctors.insert(ctor, ty);
    }

    /// Declare that `ctor` constructs the class `ty`, whose instance fields -- inherited
    /// ones included -- start at the zeros given.
    pub fn define_class_ctor(&mut self, ctor: MethodId, ty: TypeId, fields: Vec<(FieldId, Value)>) {
        self.class_ctors.insert(ctor, (ty, fields));
    }

    /// Declare the array type `newarr` makes of `element`.
    pub fn define_array_type(&mut self, element: TypeId, array: TypeId) {
        self.array_types.insert(element, array);
    }

    /// A boxed value in the arena's heap.
    pub fn boxed(&mut self, ty: TypeId, value: Value) -> Ref {
        let r = self.fresh();
        self.types.insert(r, ty);
        self.boxed.insert(r, value);
        r
    }

    /// Lay out bytes at an address, for a test of `ldind`.
    pub fn place_memory(&mut self, address: u64, bytes: Vec<u8>) {
        self.memory.push((address, bytes));
    }

    pub fn map_token(&mut self, token: Token, resolved: Resolved) {
        self.tokens.insert(token, resolved);
    }

    pub fn field_of(&self, obj: Ref, field: FieldId) -> Option<&Value> {
        self.objects.get(&obj).and_then(|o| o.fields.get(&field))
    }
}

impl Memory for Arena {
    type Error = ArenaError;

    fn read_field(&mut self, obj: Ref, field: FieldId) -> Result<Value, ArenaError> {
        self.objects
            .get(&obj)
            .ok_or_else(|| ArenaError(format!("no object at {:#x}", obj.0)))?
            .fields
            .get(&field)
            .cloned()
            .ok_or_else(|| ArenaError(format!("object {:#x} has no field {}", obj.0, field.0)))
    }

    fn write_field(&mut self, obj: Ref, field: FieldId, value: Value) -> Result<(), ArenaError> {
        if self.read_only {
            return Err(ArenaError("an evaluation does not write to the debuggee; the interpreter reached a field store".into()));
        }
        self.objects
            .get_mut(&obj)
            .ok_or_else(|| ArenaError(format!("no object at {:#x}", obj.0)))?
            .fields
            .insert(field, value);
        Ok(())
    }

    fn read_element(&mut self, array: Ref, index: &[u32]) -> Result<Value, ArenaError> {
        self.elements_read.push((array, index.to_vec()));
        let elements = self
            .arrays
            .get(&array)
            .ok_or_else(|| ArenaError(format!("no array at {:#x}", array.0)))?;
        let i = *index.first().ok_or_else(|| ArenaError("no index given".into()))? as usize;
        elements
            .get(i)
            .cloned()
            .ok_or_else(|| ArenaError(format!("index {i} is outside the bounds of the array")))
    }

    fn write_element(&mut self, array: Ref, index: &[u32], value: Value) -> Result<(), ArenaError> {
        let elements = self
            .arrays
            .get_mut(&array)
            .ok_or_else(|| ArenaError(format!("no array at {:#x}", array.0)))?;
        let i = *index.first().ok_or_else(|| ArenaError("no index given".into()))? as usize;
        if i >= elements.len() {
            return Err(ArenaError(format!("index {i} is outside the bounds of the array")));
        }
        elements[i] = value;
        Ok(())
    }

    fn array_length(&mut self, array: Ref) -> Result<u32, ArenaError> {
        self.arrays
            .get(&array)
            .map(|e| e.len() as u32)
            .ok_or_else(|| ArenaError(format!("no array at {:#x}", array.0)))
    }

    fn read_static(&mut self, _ty: TypeId, field: FieldId) -> Result<Value, ArenaError> {
        self.statics
            .get(&field)
            .cloned()
            .ok_or_else(|| ArenaError(format!("no static field {}", field.0)))
    }

    fn write_static(&mut self, _ty: TypeId, field: FieldId, value: Value) -> Result<(), ArenaError> {
        self.statics.insert(field, value);
        Ok(())
    }

    fn method_body(&mut self, method: MethodId, _inst: &Instantiation) -> Result<Body, ArenaError> {
        self.bodies
            .get(&method)
            .cloned()
            .ok_or_else(|| ArenaError(format!("no body for method {}", method.0)))
    }

    fn resolve(&mut self, token: Token, _scope: MethodId, _inst: &Instantiation) -> Result<Resolved, ArenaError> {
        self.tokens
            .get(&token)
            .cloned()
            .ok_or_else(|| ArenaError(format!("token {:#010x} is not mapped", token.0)))
    }

    /// The arena holds one body per `MethodId`, so a `callvirt` reaches the method the
    /// token named. A test that wants to watch dispatch stages the override under its own
    /// id and maps the token to it.
    fn virtual_target(&mut self, method: MethodId, _receiver: Ref, inst: &Instantiation) -> Result<(MethodId, Instantiation), ArenaError> {
        Ok((method, inst.clone()))
    }

    fn type_of(&mut self, obj: Ref) -> Result<TypeId, ArenaError> {
        self.types
            .get(&obj)
            .copied()
            .ok_or_else(|| ArenaError(format!("no type recorded for {:#x}", obj.0)))
    }

    fn is_assignable(&mut self, from: TypeId, to: TypeId) -> Result<bool, ArenaError> {
        Ok(from == to || self.assignable.contains(&(from, to)))
    }

    fn type_object(&mut self, obj: Ref) -> Result<Option<TypeId>, ArenaError> {
        Ok(self.type_objects.get(&obj).copied())
    }

    fn is_value_type(&mut self, ty: TypeId) -> Result<bool, ArenaError> {
        Ok(self.defaults.contains_key(&ty))
    }

    fn default_of(&mut self, ty: TypeId) -> Result<Value, ArenaError> {
        Ok(self.defaults.get(&ty).cloned().unwrap_or(Value::Obj(Ref::NULL)))
    }

    fn unbox(&mut self, obj: Ref) -> Result<Value, ArenaError> {
        self.boxed
            .get(&obj)
            .cloned()
            .ok_or_else(|| ArenaError(format!("{:#x} is not a boxed value", obj.0)))
    }

    fn nullable_of(&mut self, ty: TypeId) -> Result<Option<TypeId>, ArenaError> {
        Ok(self.nullable.get(&ty).copied())
    }

    fn constructed_value_type(&mut self, ctor: MethodId, _inst: &Instantiation) -> Result<Option<TypeId>, ArenaError> {
        Ok(self.value_ctors.get(&ctor).copied())
    }

    fn object_layout(&mut self, ctor: MethodId, _inst: &Instantiation) -> Result<Option<(TypeId, Vec<(FieldId, Value)>)>, ArenaError> {
        Ok(self.class_ctors.get(&ctor).cloned())
    }

    fn delegate_type(&mut self, ctor: MethodId, _inst: &Instantiation) -> Result<Option<TypeId>, ArenaError> {
        Ok(self.delegate_ctors.get(&ctor).copied())
    }

    fn virtual_target_of_type(&mut self, method: MethodId, ty: TypeId, inst: &Instantiation) -> Result<(MethodId, Instantiation), ArenaError> {
        Ok((self.overrides.get(&(method, ty)).copied().unwrap_or(method), inst.clone()))
    }

    fn array_type(&mut self, element: TypeId) -> Result<Option<TypeId>, ArenaError> {
        Ok(self.array_types.get(&element).copied())
    }

    fn initialize_array(&mut self, method: MethodId, field: FieldId, _element: TypeId, _length: usize) -> Result<Option<Vec<Value>>, ArenaError> {
        if Some(method) != self.initialize_array {
            return Ok(None);
        }
        self.array_data
            .get(&field)
            .cloned()
            .map(Some)
            .ok_or_else(|| ArenaError(format!("no initialiser data for field {}", field.0)))
    }

    fn jit_intrinsic(&mut self, method: MethodId) -> Result<Option<JitIntrinsic>, ArenaError> {
        Ok(self.jit_intrinsics.get(&method).copied())
    }

    fn runtime_code(&mut self, method: MethodId) -> Result<bool, ArenaError> {
        Ok(self.runtime_methods.contains(&method))
    }

    /// The arena's string length field is whichever `FieldId` a test declares.
    fn string_field(&mut self, text: &str, field: FieldId) -> Result<Option<Value>, ArenaError> {
        Ok((Some(field) == self.string_length).then(|| Value::I32(text.encode_utf16().count() as i32)))
    }

    fn read_memory(&mut self, address: u64, size: usize) -> Result<Vec<u8>, ArenaError> {
        for (base, bytes) in &self.memory {
            if address >= *base && address + size as u64 <= *base + bytes.len() as u64 {
                let start = (address - base) as usize;
                return Ok(bytes[start..start + size].to_vec());
            }
        }
        Err(ArenaError(format!("no memory at {address:#x}")))
    }

    fn call_out(&mut self, method: MethodId, _instantiation: &Instantiation, args: &[Value]) -> Result<Made, ArenaError> {
        self.call_outs.push((method, args.to_vec()));
        if self.call_out_results.is_empty() {
            return Err(ArenaError(format!("no func-eval result staged for method {}", method.0)));
        }
        Ok(Made::Returned(Some(self.call_out_results.remove(0))))
    }

    fn placeholder_call(&mut self, method: MethodId, _instantiation: &Instantiation, args: &[Value], _refusal: &str) -> Result<Option<Made>, ArenaError> {
        self.placeholder_calls.push((method, args.to_vec()));
        if self.placeholder_results.is_empty() {
            return Ok(None);
        }
        Ok(Some(self.placeholder_results.remove(0)))
    }

    fn enter_frame(&mut self, _shape: Shape, method: MethodId, _instantiation: &Instantiation, _args: &[Value]) -> Result<Entered, ArenaError> {
        if let Some(made) = self.frame_answers.get(&method) {
            return Ok(Entered::Made(made.clone()));
        }
        Ok(Entered::Interpret((!self.escalatable.is_empty()).then_some(0)))
    }

    fn escalate(
        &mut self,
        shape: Shape,
        method: MethodId,
        _instantiation: &Instantiation,
        args: &[Value],
        _mark: u64,
        _refusal: &str,
        wrote: Option<&str>,
        _outermost: bool,
    ) -> Result<(), ArenaError> {
        self.offered.push((shape, method, args.to_vec(), wrote.map(str::to_string)));
        if !self.escalatable.contains(&method) {
            return Ok(());
        }
        if let Some(store) = wrote {
            return Err(ArenaError(format!("method {} writes to the program ({store})", method.0)));
        }
        if self.escalated.is_empty() {
            self.escalated.push(method);
        }
        Ok(())
    }

    fn invoke_delegate(&mut self, d: &Delegate, args: &[Value]) -> Result<Value, ArenaError> {
        self.delegate_invocations.push((d.clone(), args.to_vec()));
        if self.delegate_results.is_empty() {
            return Err(ArenaError("no delegate result staged".into()));
        }
        Ok(self.delegate_results.remove(0))
    }
}
