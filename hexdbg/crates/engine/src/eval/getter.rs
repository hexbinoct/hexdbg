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
    /// The declaring type's arguments, live, for a getter declared by a generic type.
    /// Empty for every other, which is most of them.
    class_inst: Vec<ComPtr<ICorDebugType>>,
}

/// The property this type (or a base of it in the same module) declares under `name`.
///
/// The search walks `extends`, because C# finds an inherited property through a derived
/// type — `test_static_child.static_i_p_parent` in the corpus is exactly that, and it is
/// one of the eight expressions M2's evaluator class is measured on.
///
/// `inst` is the type's own arguments and applies to the first class only: a base named
/// by a TypeDef in the same module is non-generic by construction, because a generic base
/// is spelt as a TypeSpec, at which the walk stops as it did at M2.
fn find_on_class(class: &ComPtr<ICorDebugClass>, name: &str, modules: &Modules, inst: &[ComPtr<ICorDebugType>]) -> Option<Found> {
    let mut class = class.clone();
    let mut inst = inst;
    loop {
        let (module, td) = modules.for_class(&class).ok()?;
        let module_idx = modules.iter().find(|(_, m)| std::ptr::eq(*m, module)).map(|(i, _)| i)?;
        if let Some(found) = find_on_type_def(module, module_idx, td, name, inst) {
            return Some(found);
        }
        let props = module.metadata.type_def_props(td).ok()?;
        if props.extends >> 24 != 0x02 || props.extends & 0x00ff_ffff == 0 {
            return None;
        }
        class = com_get!(module.raw, GetClassFromToken => ICorDebugClass, props.extends).ok()?;
        inst = &[];
    }
}

fn find_on_type_def(module: &Module, module_idx: usize, td: u32, name: &str, inst: &[ComPtr<ICorDebugType>]) -> Option<Found> {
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
        // confidently, which is the one failure mode worse than refusing. The receiver's
        // own `ICorDebugType` arguments are that instantiation (M3b); a caller that has
        // none for a generic type still walks away.
        if module.metadata.generic_param_names(td).unwrap_or_default().len() != inst.len() {
            return None;
        }
        return Some(Found { module_idx, property, getter, is_static, class_inst: inst.to_vec() });
    }
    None
}

/// A static property of a class, read by interpreting its getter. `None` when the class
/// declares no such property, so the caller keeps its own "no such name" message.
pub fn read_static(
    class: &ComPtr<ICorDebugClass>,
    name: &str,
    modules: &Modules,
    frame: Option<&ComPtr<ICorDebugFrame>>,
) -> Option<Result<ComPtr<ICorDebugValue>>> {
    let found = find_on_class(class, name, modules, &[])?;
    if !found.is_static {
        return None;
    }
    Some(run(&found, modules, frame, None, Asked::ByName))
}

/// A static property of an *instantiated* type, `TestGeneric<int, string>.static_p_i1`:
/// the type's arguments are the getter's instantiation.
pub fn read_static_of_type(
    ty: &ComPtr<ICorDebugType>,
    name: &str,
    modules: &Modules,
    frame: Option<&ComPtr<ICorDebugFrame>>,
) -> Option<Result<ComPtr<ICorDebugValue>>> {
    let class = com_get!(ty, GetClass => ICorDebugClass).ok()?;
    let inst = types::type_parameters(ty).ok()?;
    let found = find_on_class(&class, name, modules, &inst)?;
    if !found.is_static {
        return None;
    }
    Some(run(&found, modules, frame, None, Asked::ByName))
}

/// An instance property of a value, read by interpreting its getter.
pub fn read_instance(
    value: &ComPtr<ICorDebugValue>,
    name: &str,
    modules: &Modules,
    frame: Option<&ComPtr<ICorDebugFrame>>,
) -> Option<Result<ComPtr<ICorDebugValue>>> {
    let peeled = values::peel(value).ok()?;
    let class = com_get!(peeled.ty, GetClass => ICorDebugClass).ok()?;
    let inst = types::type_parameters(&peeled.ty).ok()?;
    let found = find_on_class(&class, name, modules, &inst)?;
    if found.is_static {
        // A static property named through an instance is not C#, and the existing message
        // is better than pretending it worked.
        return None;
    }
    if peeled.is_null {
        return Some(Err(Error::Message(values::NULL_REFERENCE.into())));
    }
    Some(run(&found, modules, frame, Some(value.clone()), Asked::ByName))
}

/// Interpret the getter and render what it left on the stack.
/// Where the answer is going, which is the only thing that decides how a refusal is worded.
///
/// **An expression names the property; a row already is the property.** `'X.P' is not
/// evaluated: ...` is exactly right in a watch window, where the user typed `X.P` and the
/// message has to say which of several things failed. Repeated in a variables tree it is a
/// wall of text in the value column of a row already labelled `P` -- which is how the first
/// version of this read, at 130 characters a row across eleven rows of one exception.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    /// From an expression the user wrote. The message names the property.
    ByName,
    /// As a row on an expansion. The row's own name is the subject, so the message is only
    /// the reason.
    AsRow,
}

fn run(
    found: &Found,
    modules: &Modules,
    frame: Option<&ComPtr<ICorDebugFrame>>,
    receiver: Option<ComPtr<ICorDebugValue>>,
    asked: Asked,
) -> Result<ComPtr<ICorDebugValue>> {
    let module = modules.get(found.module_idx).ok_or_else(|| Error::State("module went away".into()))?;
    let props = module.metadata.method_props(found.getter)?;
    let qualified = match module.metadata.type_def_full_name(props.class) {
        Ok(ty) => format!("{ty}.{}", found.property.name),
        Err(_) => found.property.name.clone(),
    };
    // `"'X.P' is not evaluated: "` in a watch window, nothing in a row.
    let lead = match asked {
        Asked::ByName => format!("'{qualified}' is not evaluated: "),
        Asked::AsRow => String::new(),
    };

    let mut memory = DebuggeeMemory::new(modules, frame);
    let arguments = match &receiver {
        Some(value) => vec![Value::Obj(memory.intern(value))],
        None => Vec::new(),
    };
    let method = super::memory::method_id(found.module_idx, found.getter);
    // The receiver's type arguments, which is §8 question 2's first source and the whole
    // of what a getter declared by a generic type needs: `get_p_i1` on
    // `TestGeneric<int, string>` reads `<p_i1>k__BackingField` through a TypeSpec that
    // says `!0`, and this is what `!0` means.
    let instantiation = memory.instantiation(&found.class_inst, &[]);

    let mut interpreter = Interpreter::new(Budget::default());
    let outcome = interpreter.run(&mut memory, method, instantiation, arguments);

    let value = match outcome {
        Ok(Some(value)) => value,
        Ok(None) => {
            return Err(Error::Message(format!("{lead}the getter returned no value")));
        }
        // A refusal and a throw are different answers (§8 question 4), and both are
        // different from "the evaluator has not been built that far". Each keeps its own
        // sentence, qualified with what was being read, because a message that says only
        // that something failed is the failure difftest/README.md records as the worst one.
        Err(ExecError::Thrown { type_name, .. }) => {
            let what = type_name.unwrap_or_else(|| "an exception".into());
            return Err(Error::Message(format!("{lead}the getter threw {what}")));
        }
        Err(ExecError::Budget(what)) => {
            return Err(Error::Message(format!("{lead}the getter ran out of {what}")));
        }
        // Everything else -- an opcode we have not built, a rule we keep, a token we do not
        // resolve -- is about the *getter's body*, so the sentence names the property and
        // then lets the interpreter's own sentence stand. The wording matters more than it
        // looks: this is what a user sees in a watch window when a property cannot be read,
        // and the first version of it printed a Rust `Debug` of the decoded instruction.
        Err(other) => {
            return Err(Error::Unsupported(format!("{lead}{other}")));
        }
    };
    // A getter that returns an object it allocated -- `Dictionary.Keys` builds its
    // `KeyCollection` on first read -- hands back something the program does not have.
    let value = interpreter.box_contents(&value).unwrap_or(value);
    if let Some(ty) = interpreter.built_type(&value) {
        return Err(Error::Unsupported(format!("{lead}{}", super::built_result(&mut memory, ty))));
    }

    // The *declared* return type, not the stack type. `byte`, `bool` and `char` all arrive
    // as `I32` because that is what III.1.1 puts on the stack, and only the signature says
    // which of them this was. A `T` is read at what `T` is on this receiver.
    let type_generics: Vec<String> = if found.class_inst.is_empty() {
        module.metadata.generic_param_names(props.class).unwrap_or_default()
    } else {
        found.class_inst.iter().map(|t| types::type_name(t, modules).unwrap_or_else(|_| "?".to_string())).collect()
    };
    let declared = types::method_return_type_name(&module.metadata, &props.signature, &type_generics, &[]);

    match value {
        // A reference: hand back the live handle, so it expands like any other value and a
        // client sees no difference between a property and a field.
        Value::Obj(r) => match memory.value_of(r) {
            Some(live) => Ok(live.clone()),
            None => Err(Error::Synthetic { value: "null".into(), type_name: declared }),
        },
        // A string the interpreter built rather than one the debuggee holds: `Person.Full`
        // is `$"{First} {Last}"`, whose getter ends at `String.Concat`, and M3's intrinsic
        // answers that in our process. There is no `ICorDebugValue` for it and there must
        // not be -- making one is an allocation -- so it is rendered as a synthetic, the
        // same path `array.Length` takes.
        Value::Str(text) => Err(super::synthetic(&super::primitive::CsValue::String(text))),
        other => {
            if let Some(cs) = narrow(&other, &declared) {
                return Err(super::synthetic(&cs));
            }
            // A struct the interpreter computed: the two BCL structs this engine spells
            // itself, and no other -- a general value type has children, which a synthetic
            // cannot carry, so `Min`/`Max`/`ValueRef` stay a listed gap.
            if let Some(d) = memory.decimal_of(&other) {
                return Err(super::synthetic(&super::primitive::CsValue::Decimal(d)));
            }
            if memory.nullable_is_null(&other) == Some(true) {
                return Err(Error::Synthetic { value: "null".into(), type_name: declared });
            }
            Err(Error::Unsupported(format!(
                "{lead}its value is of type '{declared}', which is not rendered yet"
            )))
        }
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


// ------------------------------------------------------- properties on an expansion

/// A property that belongs on a type's expansion, found once so the count walk and the
/// read walk cannot disagree about which rows exist.
pub struct Listed {
    found: Found,
    pub name: String,
    pub is_static: bool,
    /// The type that declares it, for the one case where the name alone is ambiguous.
    pub declaring: String,
}

/// The properties one type declares that should appear as rows when a value of it is
/// expanded, in metadata order.
///
/// **`shown_fields` is what stops every auto-property appearing twice**, and the dedup has
/// to go this way round rather than the other. An auto-property's backing field *is* its
/// storage: `values.rs` already lists `<Amount>k__BackingField` under the name `Amount`,
/// and that row is a live `ICorDebugValue` -- it expands, and `setVariable` can write
/// through it. A row computed by running `get_Amount` is a synthetic that can do neither.
/// So where both exist the field wins and the property is not listed at all.
///
/// This is also the one visible place hexdbg and netcoredbg differ in *shape* rather than
/// in content. netcoredbg hides the backing fields and lists the properties; we keep the
/// fields and list only the properties that have none. Same members, same values, and the
/// order differs for a type that mixes them.
///
/// `ty` is the instantiated type whose rows these are; its arguments are what a getter
/// declared by a generic type runs under, and a generic type's properties are listed only
/// because they are in hand.
pub fn listed_on(
    module: &Module,
    module_idx: usize,
    td: u32,
    ty: &ComPtr<ICorDebugType>,
    shown_fields: &[String],
    want_static: bool,
) -> Vec<Listed> {
    let mut out = Vec::new();
    let inst = types::type_parameters(ty).unwrap_or_default();
    let declaring = module.metadata.type_def_full_name(td).unwrap_or_default();
    for pd in module.metadata.enum_properties(td).unwrap_or_default() {
        let Ok(property) = module.metadata.property_props(pd) else { continue };
        let name = property.name.clone();
        if shown_fields.iter().any(|f| *f == name) {
            continue;
        }
        // `[DebuggerBrowsable(Never)]` on the property hides the row. This has to be asked
        // here and not only on the field: a `Never` *auto*-property is hidden by its
        // backing field not being listed, which is exactly what leaves its name out of
        // `shown_fields` -- so without this check the property walk hands back the member
        // the field walk just hid.
        if crate::browsable::for_property(module, pd) == Some(crate::browsable::Browsable::Never) {
            continue;
        }
        let Some(found) = find_on_type_def(module, module_idx, td, &name, &inst) else { continue };
        if found.is_static != want_static {
            continue;
        }
        out.push(Listed { name, is_static: found.is_static, declaring: declaring.clone(), found });
    }
    out
}

/// Whether the value's type (or a base of it in the same module) declares a property of
/// this name, and if so whether it has a setter.
///
/// For a *write*: a getter must never stand in for a field as an assignment target, because
/// the live value it returns is whatever field it happened to read, and writing through it
/// would change that field under the property's name. So a write resolves the field only,
/// and asks this to say what it is refusing.
pub fn property_kind(value: &ComPtr<ICorDebugValue>, name: &str, modules: &Modules) -> Option<bool> {
    let peeled = values::peel(value).ok()?;
    let mut class = com_get!(peeled.ty, GetClass => ICorDebugClass).ok()?;
    loop {
        let (module, td) = modules.for_class(&class).ok()?;
        for pd in module.metadata.enum_properties(td).ok()? {
            let Ok(property) = module.metadata.property_props(pd) else { continue };
            if property.name == name {
                return Some(property.setter.is_some());
            }
        }
        let props = module.metadata.type_def_props(td).ok()?;
        if props.extends >> 24 != 0x02 || props.extends & 0x00ff_ffff == 0 {
            return None;
        }
        class = com_get!(module.raw, GetClassFromToken => ICorDebugClass, props.extends).ok()?;
    }
}

/// Read a listed property. `receiver` is `None` for a static one.
///
/// A failure is returned rather than swallowed: a property that cannot be read without a
/// func-eval is **listed and refused**, never omitted and never quietly func-evaled to
/// fill the row. Omitting it would hide a member the type really has; func-evaling it is
/// what makes netcoredbg's own expansion of `System.Exception` allocate a
/// `ListDictionaryInternal` for `Data` and cache a string into `_source` -- the debuggee
/// changed by being looked at, which is netcoredbg#238 and 309 recorded entries.
pub fn read_listed(
    listed: &Listed,
    modules: &Modules,
    frame: Option<&ComPtr<ICorDebugFrame>>,
    receiver: Option<ComPtr<ICorDebugValue>>,
) -> Result<ComPtr<ICorDebugValue>> {
    run(&listed.found, modules, frame, receiver, Asked::AsRow)
}
