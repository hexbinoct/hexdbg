//! An in-process [`Memory`] for tests.
//!
//! Opcode semantics are ECMA-335's, not the engine's, and testing them through a real
//! debuggee would mean a process, a runtime and a stop for every assertion. The arena is
//! plain `Vec`s: objects are field maps, arrays are element lists, tokens resolve through
//! a table the test fills in. It is also the honest place to check that the interpreter
//! asks for what it should — a test can watch `call_out` and assert it was never reached.

use std::collections::HashMap;
use std::fmt;

use crate::memory::{Body, Delegate, FieldId, Memory, MethodId, Resolved, Token, TypeId};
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
    next: u64,
    /// Every `call_out` the interpreter asked for. A test asserts on this: the interpreter
    /// exists so that these do not happen.
    pub call_outs: Vec<(MethodId, Vec<Value>)>,
    /// What `call_out` should answer, in order. Empty means it refuses.
    pub call_out_results: Vec<Value>,
    pub delegate_invocations: Vec<(Delegate, Vec<Value>)>,
    pub delegate_results: Vec<Value>,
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
        self.objects
            .get_mut(&obj)
            .ok_or_else(|| ArenaError(format!("no object at {:#x}", obj.0)))?
            .fields
            .insert(field, value);
        Ok(())
    }

    fn read_element(&mut self, array: Ref, index: &[u32]) -> Result<Value, ArenaError> {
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

    fn call_out(&mut self, method: MethodId, args: &[Value]) -> Result<Value, ArenaError> {
        self.call_outs.push((method, args.to_vec()));
        if self.call_out_results.is_empty() {
            return Err(ArenaError(format!("no func-eval result staged for method {}", method.0)));
        }
        Ok(self.call_out_results.remove(0))
    }

    fn invoke_delegate(&mut self, d: &Delegate, args: &[Value]) -> Result<Value, ArenaError> {
        self.delegate_invocations.push((d.clone(), args.to_vec()));
        if self.delegate_results.is_empty() {
            return Err(ArenaError("no delegate result staged".into()));
        }
        Ok(self.delegate_results.remove(0))
    }
}
