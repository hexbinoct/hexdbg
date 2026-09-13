//! Reading a property by running its getter, with no func-eval.
//!
//! This is M2, and it is the first debuggee IL this engine has ever run. The rule the whole
//! phase is built on shows up here in one line: the getter's body is interpreted against
//! [`DebuggeeMemory`], so reading `Exception.Source` cannot mutate the exception — which is
//! netcoredbg#238, a bug we filed against an oracle that reads properties by func-eval.
//!
//! **Only a getter, and only a parameterless one.** The accessor comes out of the Property
//! table rather than off the name `get_X` (see `Metadata::property_props`), a setter is
//! never run, and a property that takes arguments is an indexer and belongs to M4. The
//! narrowness is the point: "run the IL that answers this read" is a very different licence
//! from "run whatever method the user named".
//!
//! **A struct receiver: the §8 question 1 guarantee holds, but not yet by the mechanism
//! §8 question 1 describes.** That answer is that a struct on the evaluation stack is a
//! *copy* we hold, so a mutating getter mutates our bytes and the debuggee never sees it.
//! What is built today is narrower and reaches the same place: `this` is a handle to the
//! live value, and [`DebuggeeMemory::write_field`] refuses every store unconditionally, so
//! a getter that would mutate its receiver stops with a sentence instead of succeeding.
//! Refusing is a worse answer than the copy and a much better one than writing. The copy
//! arrives when the interpreter can carry `Value::Struct`, which it needs anyway for M3.
//!
//! **A finalizer is not a hazard here, by construction.** `test_static_class1_t` in the
//! corpus plants one that throws if it is ever called — the trap netcoredbg springs when it
//! forces a `.cctor` with `NewParameterizedObjectNoConstructor`. We allocate nothing, so
//! nothing is ever finalized, and the trap is unreachable rather than avoided.

use cil::{Budget, ExecError, Interpreter, Value};
use icordebug::*;

use super::memory::DebuggeeMemory;
use crate::frames::FrameInfo;
use crate::metadata::PropertyProps;
use crate::module::{Module, Modules};
use crate::types;
use crate::values;
use crate::{Error, Result};

/// A property found on a type: which module declares it, its accessors, and the getter's
/// own metadata.
struct Found {
    module_idx: usize,
    property: PropertyProps,
    getter: u32,
    /// The getter's own attributes, read once where it was found: `is_static` decides both
    /// whether a receiver is pushed and whether the caller asked for the right kind.
    is_static: bool,
}

/// The property this type (or a base of it in the same module) declares under `name`.
///
/// The search walks `extends`, because C# finds an inherited property through a derived
/// type — `test_static_child.static_i_p_parent` in the corpus is exactly that, and it is
/// one of the eight expressions M2's evaluator class is measured on.
fn find_on_class(class: &ComPtr<ICorDebugClass>, name: &str, modules: &Modules) -> Option<Found> {
    let mut class = class.clone();
    loop {
        let (module, td) = modules.for_class(&class).ok()?;
        let module_idx = modules.iter().find(|(_, m)| std::ptr::eq(*m, module)).map(|(i, _)| i)?;
        if let Some(found) = find_on_type_def(module, module_idx, td, name) {
            return Some(found);
        }
        let props = module.metadata.type_def_props(td).ok()?;
        if props.extends >> 24 != 0x02 || props.extends & 0x00ff_ffff == 0 {
            return None;
        }
        class = com_get!(module.raw, GetClassFromToken => ICorDebugClass, props.extends).ok()?;
    }
}

fn find_on_type_def(module: &Module, module_idx: usize, td: u32, name: &str) -> Option<Found> {
    for pd in module.metadata.enum_properties(td).ok()? {
        let Ok(property) = module.metadata.property_props(pd) else { continue };
        if property.name != name {
            continue;
        }
        let getter = property.getter?;
        let props = module.metadata.method_props(getter).ok()?;
        const MD_STATIC: u32 = 0x0010;
        let is_static = props.attrs & MD_STATIC != 0;
        // A property that takes arguments is an indexer, and an indexer is M4: it needs
        // argument binding and overload resolution that do not exist yet. Walking away
        // leaves the existing `get_Item` refusal in place, which is the message that
        // scenario's entries are fingerprinted on.
        if types::method_arg_count(&props.signature)? != usize::from(!is_static) {
            return None;
        }
        // §8 question 2: an instantiation is *required*, never defaulted. A generic type's
        // getter run under no instantiation reads the wrong field offsets and answers
        // confidently, which is the one failure mode worse than refusing. Binding the
        // receiver's `ICorDebugType` arguments into `cil::Instantiation` is M3's work.
        if !module.metadata.generic_param_names(td).unwrap_or_default().is_empty() {
            return None;
        }
        return Some(Found { module_idx, property, getter, is_static });
    }
    None
}

/// A static property of a class, read by interpreting its getter. `None` when the class
/// declares no such property, so the caller keeps its own "no such name" message.
pub fn read_static(
    class: &ComPtr<ICorDebugClass>,
    name: &str,
    modules: &Modules,
    frame: &FrameInfo,
) -> Option<Result<ComPtr<ICorDebugValue>>> {
    let found = find_on_class(class, name, modules)?;
    if !found.is_static {
        return None;
    }
    Some(run(&found, modules, frame, None))
}

/// An instance property of a value, read by interpreting its getter.
pub fn read_instance(
    value: &ComPtr<ICorDebugValue>,
    name: &str,
    modules: &Modules,
    frame: &FrameInfo,
) -> Option<Result<ComPtr<ICorDebugValue>>> {
    let peeled = values::peel(value).ok()?;
    let class = com_get!(peeled.ty, GetClass => ICorDebugClass).ok()?;
    let found = find_on_class(&class, name, modules)?;
    if found.is_static {
        // A static property named through an instance is not C#, and the existing message
        // is better than pretending it worked.
        return None;
    }
    if peeled.is_null {
        return Some(Err(Error::Message(
            "Object reference not set to an instance of an object.".into(),
        )));
    }
    Some(run(&found, modules, frame, Some(value.clone())))
}

/// Interpret the getter and render what it left on the stack.
fn run(
    found: &Found,
    modules: &Modules,
    frame: &FrameInfo,
    receiver: Option<ComPtr<ICorDebugValue>>,
) -> Result<ComPtr<ICorDebugValue>> {
    let module = modules.get(found.module_idx).ok_or_else(|| Error::State("module went away".into()))?;
    let props = module.metadata.method_props(found.getter)?;
    let qualified = match module.metadata.type_def_full_name(props.class) {
        Ok(ty) => format!("{ty}.{}", found.property.name),
        Err(_) => found.property.name.clone(),
    };

    let mut memory = DebuggeeMemory::new(modules, frame);
    let arguments = match &receiver {
        Some(value) => vec![Value::Obj(memory.intern(value))],
        None => Vec::new(),
    };
    let method = super::memory::method_id(found.module_idx, found.getter);

    let mut interpreter = Interpreter::new(Budget::default());
    let outcome = interpreter.run(&mut memory, method, Default::default(), arguments);

    let value = match outcome {
        Ok(Some(value)) => value,
        Ok(None) => {
            return Err(Error::Message(format!("'{qualified}' returned no value")));
        }
        // A refusal and a throw are different answers (§8 question 4), and both are
        // different from "the evaluator has not been built that far". Each keeps its own
        // sentence, qualified with what was being read, because a message that says only
        // that something failed is the failure difftest/README.md records as the worst one.
        Err(ExecError::Thrown { type_name, .. }) => {
            let what = type_name.unwrap_or_else(|| "an exception".into());
            return Err(Error::Message(format!("'{qualified}' threw {what}")));
        }
        Err(ExecError::Budget(what)) => {
            return Err(Error::Message(format!("reading '{qualified}' ran out of {what}")));
        }
        // Everything else -- an opcode we have not built, a rule we keep, a token we do not
        // resolve -- is about the *getter's body*, so the sentence names the property and
        // then lets the interpreter's own sentence stand. The wording matters more than it
        // looks: this is what a user sees in a watch window when a property cannot be read,
        // and the first version of it printed a Rust `Debug` of the decoded instruction.
        Err(other) => {
            return Err(Error::Unsupported(format!("'{qualified}' is not evaluated: {other}")));
        }
    };

    // The *declared* return type, not the stack type. `byte`, `bool` and `char` all arrive
    // as `I32` because that is what III.1.1 puts on the stack, and only the signature says
    // which of them this was.
    let type_generics = module.metadata.generic_param_names(props.class).unwrap_or_default();
    let declared = types::method_return_type_name(&module.metadata, &props.signature, &type_generics, &[]);

    match value {
        // A reference: hand back the live handle, so it expands like any other value and a
        // client sees no difference between a property and a field.
        Value::Obj(r) => match memory.value_of(r) {
            Some(live) => Ok(live.clone()),
            None => Err(Error::Synthetic { value: "null".into(), type_name: declared }),
        },
        other => match narrow(&other, &declared) {
            Some(cs) => Err(super::synthetic(&cs)),
            None => Err(Error::Unsupported(format!(
                "'{qualified}' answered a value of type '{declared}', which is not rendered yet"
            ))),
        },
    }
}

/// A stack value read back at the type the property declares.
///
/// The rendering then goes through `eval::synthetic`, the same path every other computed
/// value takes, so a property's `3` and a field's `3` cannot drift apart — difftest
/// fingerprints its entries on the exact text, and two renderers that agree today are two
/// renderers that disagree after the next edit.
fn narrow(value: &Value, declared: &str) -> Option<super::primitive::CsValue> {
    use super::primitive::CsValue;
    let i = value.as_i64();
    let f = value.as_f64();
    Some(match declared {
        "bool" => CsValue::Bool(i? != 0),
        "char" => CsValue::Char(i? as u16),
        "sbyte" => CsValue::SByte(i? as i8),
        "byte" => CsValue::Byte(i? as u8),
        "short" => CsValue::Short(i? as i16),
        "ushort" => CsValue::UShort(i? as u16),
        "int" => CsValue::Int(i? as i32),
        "uint" => CsValue::UInt(i? as u32),
        "long" => CsValue::Long(i?),
        "ulong" => CsValue::ULong(i? as u64),
        "nint" | "nuint" => CsValue::Long(i?),
        "float" => CsValue::Float(f? as f32),
        "double" => CsValue::Double(f?),
        _ => return None,
    })
}
