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
    NativeInt(i64),
    /// F: the CLR's floating point stack type. Both `float` and `double` live here, and
    /// the *storage* type is recovered when the value is stored, not while it is on the
    /// stack (III.1.1.1, and the reason `double d = 310.1f` holds the float's value).
    F(f64),
    /// O: an object reference, or null.
    Obj(Ref),
    /// A value type held by value, with the bytes the debuggee has. `EVALUATOR.md` §8
    /// question 1 is what happens when a getter runs against one of these.
    Struct { ty: crate::memory::TypeId, bytes: Vec<u8> },
    /// &: a managed pointer to a field, an element, a local or an argument.
    ByRef(ManagedPtr),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagedPtr {
    Field { obj: Ref, field: crate::memory::FieldId },
    Element { array: Ref, index: u32 },
    Local(u16),
    Argument(u16),
}

/// The stack type, for the checks the interpreter does before an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueKind {
    I32,
    I64,
    NativeInt,
    F,
    Obj,
    Struct,
    ByRef,
}

impl Value {
    pub fn kind(&self) -> ValueKind {
        match self {
            Value::I32(_) => ValueKind::I32,
            Value::I64(_) => ValueKind::I64,
            Value::NativeInt(_) => ValueKind::NativeInt,
            Value::F(_) => ValueKind::F,
            Value::Obj(_) => ValueKind::Obj,
            Value::Struct { .. } => ValueKind::Struct,
            Value::ByRef(_) => ValueKind::ByRef,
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

    pub fn as_ref(&self) -> Option<Ref> {
        match self {
            Value::Obj(r) => Some(*r),
            _ => None,
        }
    }

    /// `brtrue`/`brfalse` truth: zero, null and a null managed pointer are false.
    pub fn is_truthy(&self) -> bool {
        match self {
            Value::I32(v) => *v != 0,
            Value::I64(v) | Value::NativeInt(v) => *v != 0,
            Value::F(v) => *v != 0.0,
            Value::Obj(r) => !r.is_null(),
            Value::Struct { .. } => true,
            Value::ByRef(_) => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
