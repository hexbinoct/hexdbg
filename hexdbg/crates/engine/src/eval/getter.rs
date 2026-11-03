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

use std::collections::HashMap;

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

/// The property a live type (or any base of it) declares under `name`, walking the runtime's
/// own type chain (`ICorDebugType::GetBase`, [`values::hierarchy`]) with each level's own
/// arguments -- so a base in another assembly (a TypeRef, which [`find_on_class`]'s metadata
/// walk stops at) and a generic base (a TypeSpec) are searched like any other, as the field
/// walk always searched them. Found 2026-11-01 on Jellyfin: every `ControllerBase` property
/// (`Request`, `HttpContext`, `ModelState`) was refused inside a controller. Every lookup that
/// has the receiver's type asks this; [`find_on_class`] stays for a class named without one (a
/// static through a type name). `hierarchy` walks a class or a struct; a string or a
/// primitive (`ELEMENT_TYPE_STRING`, `I4`, ...) is its class's, found as before -- the first
/// version of this missed `String.Length` on a string a getter returned.
fn find_on_type(ty: &ComPtr<ICorDebugType>, name: &str, modules: &Modules) -> Option<Found> {
    let mut et = 0u32;
    com_call!(ty, GetType, &mut et).ok()?;
    if et != ELEMENT_TYPE_CLASS && et != ELEMENT_TYPE_VALUETYPE {
        let class = com_get!(ty, GetClass => ICorDebugClass).ok()?;
        return find_on_class(&class, name, modules, &types::type_parameters(ty).ok()?);
    }
    for (t, _, module_idx, td) in values::hierarchy(ty, modules).ok()? {
        let module = modules.get(module_idx)?;
        let inst = types::type_parameters(&t).ok()?;
        if let Some(found) = find_on_type_def(module, module_idx, td, name, &inst) {
            return Some(found);
        }
    }
    None
}

fn find_on_type_def(module: &Module, module_idx: usize, td: u32, name: &str, inst: &[ComPtr<ICorDebugType>]) -> Option<Found> {
    for pd in module.metadata.enum_properties(td).ok()? {
        let Ok(property) = module.metadata.property_props(pd) else { continue };
        if property.name != name {
            continue;
        }
        return found_from(module, module_idx, td, property, inst);
    }
    None
}

/// The first property of `td` named as `property` is, as [`find_on_type_def`] answers for it.
fn found_from(module: &Module, module_idx: usize, td: u32, property: PropertyProps, inst: &[ComPtr<ICorDebugType>]) -> Option<Found> {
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
    Some(Found { module_idx, property, getter, is_static, class_inst: inst.to_vec() })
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
    let found = find_on_type(ty, name, modules)?;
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
    // An array's properties are `System.Array`'s (`Rank`, `LongLength`, `IsFixedSize`, ...):
    // the array type has no class of its own to ask (2026-10-25).
    let found = if super::memory::is_array(&peeled.ty) {
        let array = super::binder::class_type_public(&peeled.ty, modules).ok()?;
        find_on_class(&com_get!(array, GetClass => ICorDebugClass).ok()?, name, modules, &[])?
    } else {
        find_on_type(&peeled.ty, name, modules)?
    };
    if found.is_static {
        // A static property named through an instance is not C#, and the existing message
        // is better than pretending it worked.
        return None;
    }
    if peeled.is_null {
        return Some(Err(Error::null_reference()));
    }
    Some(run(&found, modules, frame, Some(value.clone()), Asked::ByName))
}

/// A row an expansion listed, read again by its name (`Session::resolve`): [`read_instance`],
/// and where that walks away -- its walk stops at a generic base, which a TypeSpec names --
/// the property found as the listing found it, level by level through the type hierarchy
/// with each level's own arguments (`listed_on` over `values::hierarchy`). Without this a
/// row the listing showed could not be expanded: `SortedSet<T>.Min` under a `TreeSet<T>`
/// answered "does not contain a field named 'Min'" (found 2026-10-24, when that row became a
/// struct copy that expands).
pub fn read_row(value: &ComPtr<ICorDebugValue>, name: &str, modules: &Modules, frame: Option<&ComPtr<ICorDebugFrame>>) -> Option<Result<ComPtr<ICorDebugValue>>> {
    if let Some(read) = read_instance(value, name, modules, frame) {
        return Some(read);
    }
    let peeled = values::peel(value).ok()?;
    for (t, _, module_idx, td) in values::hierarchy(&peeled.ty, modules).ok()? {
        let module = modules.get(module_idx)?;
        let inst = types::type_parameters(&t).ok()?;
        let Some(found) = find_on_type_def(module, module_idx, td, name, &inst) else { continue };
        if found.is_static {
            return None;
        }
        if peeled.is_null {
            return Some(Err(Error::null_reference()));
        }
        return Some(run(&found, modules, frame, Some(value.clone()), Asked::ByName));
    }
    None
}

/// Whether [`read_instance`] reads this name on this value: an instance property, found as
/// that finds one. A display's scope asks it to read a simple name as `this.Name`.
pub fn has_instance_property(value: &ComPtr<ICorDebugValue>, name: &str, modules: &Modules) -> bool {
    let Ok(peeled) = values::peel(value) else { return false };
    find_on_type(&peeled.ty, name, modules).is_some_and(|found| !found.is_static)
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
    let this = match &receiver {
        Some(v) => This::Live(v),
        None => This::None,
    };
    run_on(found, modules, frame, this, &lead)
}

fn run_on(found: &Found, modules: &Modules, frame: Option<&ComPtr<ICorDebugFrame>>, this: This<'_>, lead: &str) -> Result<ComPtr<ICorDebugValue>> {
    match interpret_on(found.module_idx, found.getter, &found.class_inst, this, modules, frame, lead, "getter")? {
        Got::Live(value) => Ok(value),
        Got::Computed { value, type_name, .. } => Err(Error::Synthetic { value, type_name }),
    }
}

/// What an interpreted method runs against: nothing (a static), a value the program holds,
/// or a struct copy the evaluation holds (`values::StructCopy`, 2026-10-24) -- taken back
/// into the interpretation as the `cil::Value::Struct` it was, so a getter, a `ToString` or a
/// call runs against the copy exactly as it would against the struct it was copied from.
#[derive(Clone, Copy)]
pub enum This<'a> {
    None,
    Live(&'a ComPtr<ICorDebugValue>),
    Copy(&'a values::Held),
}

/// A copy's member by name, as a member of a live value is read: its field first, then an
/// instance property of its type, whose getter is interpreted against the copy (2026-10-24;
/// until then only the fields). The answer comes back as every read's does: a live value,
/// or the computed markers (`Error::Synthetic`, `Error::Copy`).
pub(crate) fn copy_member(copy: &values::StructCopy, name: &str, modules: &Modules, frame: Option<&ComPtr<ICorDebugFrame>>) -> Result<ComPtr<ICorDebugValue>> {
    // A `Nullable<T>` copy's two properties are its two fields, as CoreLib's getters read them
    // (`Nullable.cs`): `HasValue` is `hasValue`, and `Value` is `value` -- or, with no value,
    // the runtime's InvalidOperationException, which interpreting `get_Value` would reach only
    // through `ThrowHelper`'s resource lookup (2026-10-31; `((int?)null).Value`).
    if copy.nullable {
        let has_value = match copy.field("hasValue") {
            Err(Error::Synthetic { value, .. }) => Some(value == "true"),
            _ => None,
        };
        match (name, has_value) {
            ("HasValue", Some(has)) => return Err(Error::Synthetic { value: has.to_string(), type_name: "bool".into() }),
            ("Value", Some(false)) => return Err(Error::no_value()),
            ("Value", Some(true)) => return copy.field("value"),
            _ => {}
        }
    }
    let no_field = match copy.field(name) {
        Err(Error::Message(m)) if !copy.fields.iter().any(|(n, _)| n == name) => Error::Message(m),
        other => return other,
    };
    let Some(found) = copy_property(copy, name, modules) else {
        // A static field of its type, as a live value's member walk reads one: a row of the
        // copy's `Static members` node, read again.
        return values::static_named(&copy.ty, name, modules, frame).unwrap_or(Err(no_field));
    };
    let held = copy.held.as_ref().map_err(|why| Error::Unsupported(format!("'{}.{name}' is not evaluated: the copy cannot be read back: {why}", copy.type_name)))?;
    let module = modules.get(found.module_idx).ok_or_else(|| Error::State("module went away".into()))?;
    let props = module.metadata.method_props(found.getter)?;
    let qualified = module.metadata.type_def_full_name(props.class).map(|ty| format!("{ty}.{}", found.property.name)).unwrap_or_else(|_| found.property.name.clone());
    run_on(&found, modules, frame, This::Copy(held), &format!("'{qualified}' is not evaluated: "))
}

/// The instance property `name` of a copy's type, found as [`read_instance`] finds one.
fn copy_property(copy: &values::StructCopy, name: &str, modules: &Modules) -> Option<Found> {
    find_on_type(&copy.ty, name, modules).filter(|f| !f.is_static)
}

/// What an interpreted method answered: a value the program holds, or one this evaluation
/// computed -- its rendering and type (the fields `Error::Synthetic` carries), and for a
/// string, the text itself (a `DebuggerDisplay` fragment under `,nq` and a `ToString`
/// result want it unquoted).
pub(crate) enum Got {
    Live(ComPtr<ICorDebugValue>),
    Computed { value: String, type_name: String, text: Option<String> },
}

/// Interpret one parameterless method -- a getter, a `ToString` override, a method a
/// `[DebuggerDisplay]` names -- on `receiver` (none for a static), and hand back what it
/// left on the stack. `lead` starts every refusal; `what` names the method's kind in them
/// ("the getter threw ...").
#[allow(clippy::too_many_arguments)]
pub(crate) fn interpret(
    module_idx: usize,
    token: u32,
    class_inst: &[ComPtr<ICorDebugType>],
    receiver: Option<ComPtr<ICorDebugValue>>,
    modules: &Modules,
    frame: Option<&ComPtr<ICorDebugFrame>>,
    lead: &str,
    what: &str,
) -> Result<Got> {
    let this = match &receiver {
        Some(v) => This::Live(v),
        None => This::None,
    };
    interpret_on(module_idx, token, class_inst, this, modules, frame, lead, what)
}

/// [`interpret`] against any receiver [`This`] names: a struct copy is taken back into the
/// interpretation (`DebuggeeMemory::import`) and handed to a method its type declares as the
/// `&` a value type's `this` is, pinned for the whole interpretation (`Interpreter::pin`, what
/// the interpreter keeps for exactly this); to one a reference type declares, as the value,
/// which the `callvirt` boxes in the interpreter's heap.
#[allow(clippy::too_many_arguments)]
pub(crate) fn interpret_on(
    module_idx: usize,
    token: u32,
    class_inst: &[ComPtr<ICorDebugType>],
    receiver: This<'_>,
    modules: &Modules,
    frame: Option<&ComPtr<ICorDebugFrame>>,
    lead: &str,
    what: &str,
) -> Result<Got> {
    let module = modules.get(module_idx).ok_or_else(|| Error::State("module went away".into()))?;
    let props = module.metadata.method_props(token)?;
    let mut memory = DebuggeeMemory::new(modules, frame);
    let method = super::memory::method_id(module_idx, token);
    let mut interpreter = Interpreter::new(Budget::default());
    let arguments = match receiver {
        This::Live(value) => vec![Value::Obj(memory.intern(value))],
        This::Copy(held) => vec![copy_receiver(&mut memory, &mut interpreter, method, held).map_err(|e| Error::Unsupported(format!("{lead}{e}")))?],
        This::None => Vec::new(),
    };
    // The receiver's type arguments, which is §8 question 2's first source and the whole
    // of what a getter declared by a generic type needs: `get_p_i1` on
    // `TestGeneric<int, string>` reads `<p_i1>k__BackingField` through a TypeSpec that
    // says `!0`, and this is what `!0` means.
    let instantiation = memory.instantiation(class_inst, &[]);

    // `invoke`, as a `callvirt` does it, not `run`: a property read through a value is a
    // virtual call (C# emits `callvirt`, and the runtime's func-eval dispatches a virtual
    // method on its `this` -- funceval.cpp, `GetCallTarget(&objRef, ...)`, which is what
    // both oracles' rows show). Run as `run` runs it, a listing's base-class row --
    // `ReturnType (System.Reflection.MethodInfo)` on a `RuntimeMethodInfo` -- ran the base
    // body: `throw NotImplemented.ByDesign` for a `virtual`, and "ran past the end of the
    // method body" for an `abstract` (`MethodBase.Attributes`), whose body is empty.
    let outcome = interpreter.invoke(&mut memory, method, instantiation, arguments, !matches!(receiver, This::None));

    let value = match outcome {
        Ok(Some(value)) => value,
        Ok(None) => {
            return Err(Error::Message(format!("{lead}the {what} returned no value")));
        }
        // A refusal and a throw are different answers (§8 question 4), and both are
        // different from "the evaluator has not been built that far". Each keeps its own
        // sentence, qualified with what was being read, because a message that says only
        // that something failed is the failure difftest/README.md records as the worst one.
        // A throw is typed (`Error::Thrown`) so the surface, not this sentence, decides how
        // it is presented; the sentence is what it reads as inline.
        Err(ExecError::Thrown { exception, type_name }) => {
            let thrown = type_name.clone().unwrap_or_else(|| "an exception".into());
            return Err(super::interpreter_threw(&mut memory, &interpreter, exception, type_name, format!("{lead}the {what} threw {thrown}"), modules));
        }
        Err(ExecError::Budget(budget)) => {
            return Err(Error::Message(format!("{lead}the {what} ran out of {budget}")));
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
    // A box is read at the type it holds, not at the `object` the signature declares
    // (2026-10-25): `IEnumerator.Current` hands back the element boxed.
    let boxed_as = match interpreter.box_contents(&value) {
        Some(_) => interpreter.built_type(&value).map(|ty| {
            use cil::Memory;
            memory.describe_type(ty)
        }),
        None => None,
    };
    let value = interpreter.box_contents(&value).unwrap_or(value);
    if let Some(ty) = interpreter.built_type(&value) {
        return Err(Error::Unsupported(format!("{lead}{}", super::built_result(&mut memory, ty))));
    }

    // The *declared* return type, not the stack type. `byte`, `bool` and `char` all arrive
    // as `I32` because that is what III.1.1 puts on the stack, and only the signature says
    // which of them this was. A `T` is read at what `T` is on this receiver.
    let type_generics: Vec<String> = if class_inst.is_empty() {
        module.metadata.generic_param_names(props.class).unwrap_or_default()
    } else {
        class_inst.iter().map(|t| types::type_name(t, modules).unwrap_or_else(|_| "?".to_string())).collect()
    };
    let declared = boxed_as.unwrap_or_else(|| types::method_return_type_name(&module.metadata, &props.signature, &type_generics, &[]));

    match value {
        // A reference: hand back the live handle, so it expands like any other value and a
        // client sees no difference between a property and a field.
        Value::Obj(r) => match memory.value_of(r) {
            Some(live) => Ok(Got::Live(live.clone())),
            None => Ok(Got::Computed { value: "null".into(), type_name: declared, text: None }),
        },
        // A string the interpreter built rather than one the debuggee holds: `Person.Full`
        // is `$"{First} {Last}"`, whose getter ends at `String.Concat`, and M3's intrinsic
        // answers that in our process. There is no `ICorDebugValue` for it and there must
        // not be -- making one is an allocation -- so it is rendered as a synthetic, the
        // same path `array.Length` takes.
        Value::Str(text) => Ok(computed(&super::primitive::CsValue::String(text.clone()), Some(text))),
        other => {
            if let Some(cs) = narrow(&other, &declared) {
                return Ok(computed(&cs, None));
            }
            // A struct the interpreter computed: the two BCL structs this engine spells
            // itself, and no other -- a general value type has children, which a synthetic
            // cannot carry, so `Min`/`Max`/`ValueRef` stay a listed gap.
            if let Some(d) = memory.decimal_of(&other) {
                return Ok(computed(&super::primitive::CsValue::Decimal(d), None));
            }
            if memory.nullable_is_null(&other) == Some(true) {
                return Ok(Got::Computed { value: "null".into(), type_name: declared, text: None });
            }
            // An enum: by name, as the value layer shows a field of that enum (2026-10-24;
            // until then `BindingFlags`, `MemberTypes`, ... were "not rendered yet").
            if let Some(text) = enum_return_text(module, &props.signature, &other, modules) {
                return Ok(Got::Computed { value: text, type_name: declared, text: None });
            }
            // Any other struct: the copy the interpreter holds, shown read-only with its
            // fields (`values::StructCopy`).
            if let Some(copy) = memory.struct_copy(&other).map_err(|e| Error::Unsupported(format!("{lead}{e}")))? {
                return Err(Error::Copy(copy));
            }
            Err(Error::Unsupported(format!(
                "{lead}its value is of type '{declared}', which is not rendered yet"
            )))
        }
    }
}

/// A struct copy as the receiver of `method`: the `&` to it, pinned, where the method takes
/// `this` by reference (one its own type declares); the value itself otherwise, which a
/// `callvirt` boxes. The binder hands a copy to a call it binds the same way.
pub(crate) fn copy_receiver(memory: &mut DebuggeeMemory<'_>, interpreter: &mut Interpreter, method: cil::MethodId, held: &values::Held) -> std::result::Result<Value, String> {
    use cil::Memory as _;
    let value = memory.import(held).map_err(|e| e.to_string())?;
    if memory.takes_this_by_reference(method).map_err(|e| e.to_string())? {
        return Ok(Value::ByRef(interpreter.pin(value)));
    }
    Ok(value)
}

/// A number a method returned at the enum its signature declares, by name; `None` where the
/// return type is not an enum named by a `TypeDef` or `TypeRef` (a generic one is not read).
pub(crate) fn enum_return_text(module: &Module, signature: &[u8], value: &Value, modules: &Modules) -> Option<String> {
    let n = value.as_i64()?;
    let (ret, _) = types::method_sig_shapes(&module.metadata, signature)?;
    if ret.et != ELEMENT_TYPE_VALUETYPE {
        return None;
    }
    let (_, class) = super::instantiate::class_of_token(module, ret.token?, modules).ok()?;
    let (owner, td) = modules.for_class(&class).ok()?;
    let width = match values::enum_underlying(owner, td)? {
        ELEMENT_TYPE_I1 | ELEMENT_TYPE_U1 | ELEMENT_TYPE_BOOLEAN => 1,
        ELEMENT_TYPE_I2 | ELEMENT_TYPE_U2 | ELEMENT_TYPE_CHAR => 2,
        ELEMENT_TYPE_I8 | ELEMENT_TYPE_U8 => 8,
        _ => 4,
    };
    values::enum_text_of(&n.to_le_bytes()[..width], owner, td).ok()
}

/// A computed value as the value layer renders a read one (`eval::synthetic`).
fn computed(value: &super::primitive::CsValue, text: Option<String>) -> Got {
    match super::synthetic(value) {
        Error::Synthetic { value, type_name } => Got::Computed { value, type_name, text },
        other => Got::Computed { value: other.to_string(), type_name: String::new(), text },
    }
}

/// A stack value read back at the type the property declares.
///
/// The rendering then goes through `eval::synthetic`, the same path every other computed
/// value takes, so a property's `3` and a field's `3` cannot drift apart — difftest
/// fingerprints its entries on the exact text, and two renderers that agree today are two
/// renderers that disagree after the next edit.
pub(crate) fn narrow(value: &Value, declared: &str) -> Option<super::primitive::CsValue> {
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

impl Listed {
    /// The property's declared type in C#'s spelling, from its getter's signature under the
    /// receiver's type arguments -- what [`run_on`] reads a returned value at. For a row
    /// whose getter throws, the first half of Visual Studio's `declared {thrown}` (the user's
    /// decision of 2026-10-31).
    pub fn declared_type_name(&self, modules: &Modules) -> Option<String> {
        let module = modules.get(self.found.module_idx)?;
        let props = module.metadata.method_props(self.found.getter).ok()?;
        let type_generics: Vec<String> = if self.found.class_inst.is_empty() {
            module.metadata.generic_param_names(props.class).unwrap_or_default()
        } else {
            self.found.class_inst.iter().map(|t| types::type_name(t, modules).unwrap_or_else(|_| "?".to_string())).collect()
        };
        Some(types::method_return_type_name(&module.metadata, &props.signature, &type_generics, &[]))
    }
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
    // The first property of each name, which is what a lookup by name finds: a second of the
    // same name (an indexer overload) answers as the first did. Asking `find_on_type_def`
    // per row instead read every property again for each one -- measured 2026-11-02 under
    // callgrind, 37% of an evaluation's instructions on an ASP.NET controller stop, from the
    // child counts of the values it described on the way.
    let mut first: HashMap<String, PropertyProps> = HashMap::new();
    for pd in module.metadata.enum_properties(td).unwrap_or_default() {
        let Ok(property) = module.metadata.property_props(pd) else { continue };
        let name = property.name.clone();
        let property = first.entry(name.clone()).or_insert(property).clone();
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
        let Some(found) = found_from(module, module_idx, td, property, &inst) else { continue };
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
    receiver: This<'_>,
) -> Result<ComPtr<ICorDebugValue>> {
    // A row's refusal is only the reason: its own name is the subject (`Asked::AsRow`).
    run_on(&listed.found, modules, frame, receiver, "")
}

// ------------------------------------------------- what a value's presentation runs

/// A parameterless instance member a `[DebuggerDisplay]` fragment names -- a property's
/// getter, or with `call` a method spelt `Name()` -- found in the value's type hierarchy,
/// generic bases included (the walk `values::has_accessor_named` makes, for the reason it
/// gives), and interpreted on the value. `None` when the type has no such member.
pub(crate) fn display_member(
    value: &ComPtr<ICorDebugValue>,
    name: &str,
    call: bool,
    modules: &Modules,
    frame: Option<&ComPtr<ICorDebugFrame>>,
) -> Option<Result<Got>> {
    let peeled = values::peel(value).ok()?;
    for (t, _, module_idx, td) in values::hierarchy(&peeled.ty, modules).ok()? {
        let module = modules.get(module_idx)?;
        let inst = types::type_parameters(&t).ok()?;
        let token = if call {
            parameterless_method(module, td, name, &inst, |_| true)
        } else {
            find_on_type_def(module, module_idx, td, name, &inst).filter(|f| !f.is_static).map(|f| f.getter)
        };
        let Some(token) = token else { continue };
        if peeled.is_null {
            return Some(Err(Error::null_reference()));
        }
        let what = if call { "method" } else { "getter" };
        return Some(interpret(module_idx, token, &inst, Some(value.clone()), modules, frame, "", what));
    }
    None
}

/// The `ToString()` a value of this type would run, when it is a **user-visible override**:
/// declared by the type or by a base below `System.Object` / `System.ValueType`, virtual and
/// not `newslot` (an override, not a method that happens to share the name), instance,
/// no parameters, returning `string`. `Object.ToString` and `ValueType.ToString` are never
/// it: they answer the type's name, which `{Ns.Type}` already shows. That is Visual
/// Studio's rule and sharpdbg's (`TypeOverridesToString`); netcoredbg calls no `ToString`.
///
/// **An exception is not rendered by its `ToString`**, which is its type, message and whole
/// stack trace on many lines: its message is shown three times already (the `Message` row,
/// `exceptionInfo`, the stop's description), and Visual Studio shows an exception's message,
/// not its `ToString`. sharpdbg shows the `ToString`.
///
/// The most derived override is the one virtual dispatch would run. Returns its module,
/// token and the declaring level's type arguments.
pub(crate) fn to_string_override(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> Option<(usize, u32, Vec<ComPtr<ICorDebugType>>)> {
    let chain = values::hierarchy(ty, modules).ok()?;
    for (_, _, module_idx, td) in &chain {
        let module = modules.get(*module_idx)?;
        if module.metadata.type_def_full_name(*td).ok()? == "System.Exception" {
            return None;
        }
    }
    for (t, _, module_idx, td) in chain {
        let module = modules.get(module_idx)?;
        let inst = types::type_parameters(&t).ok()?;
        const MD_VIRTUAL: u32 = 0x0040;
        const MD_NEW_SLOT: u32 = 0x0100;
        let overrides = |attrs: u32| attrs & MD_VIRTUAL != 0 && attrs & MD_NEW_SLOT == 0;
        if let Some(token) = parameterless_method(module, td, "ToString", &inst, overrides) {
            let props = module.metadata.method_props(token).ok()?;
            let returns_string = types::method_sig_shapes(&module.metadata, &props.signature).is_some_and(|(ret, _)| ret.et == ELEMENT_TYPE_STRING);
            return returns_string.then_some((module_idx, token, inst));
        }
    }
    None
}

/// A non-generic, parameterless instance method of this name declared by the type itself,
/// whose attributes `accept` takes. `inst` must instantiate the type (section 8 question 2:
/// never defaulted).
fn parameterless_method(module: &Module, td: u32, name: &str, inst: &[ComPtr<ICorDebugType>], accept: impl Fn(u32) -> bool) -> Option<u32> {
    if module.metadata.generic_param_names(td).unwrap_or_default().len() != inst.len() {
        return None;
    }
    const MD_STATIC: u32 = 0x0010;
    module.metadata.enum_methods(td).ok()?.into_iter().find(|md| {
        let Ok(props) = module.metadata.method_props(*md) else { return false };
        props.name == name
            && props.attrs & MD_STATIC == 0
            && accept(props.attrs)
            && types::method_generic_arity(&props.signature) == 0
            && types::method_arg_count(&props.signature) == Some(1)
    })
}

/// Whether the type declares a property of this name whose getter is public: a proxy's
/// expansion lists only those (`values::object_children`).
pub(crate) fn property_is_public(module: &Module, td: u32, name: &str) -> bool {
    const MD_MEMBER_ACCESS_MASK: u32 = 0x0007;
    const MD_PUBLIC: u32 = 0x0006;
    module.metadata.enum_properties(td).unwrap_or_default().into_iter().any(|pd| {
        module.metadata.property_props(pd).is_ok_and(|p| {
            p.name == name && p.getter.and_then(|g| module.metadata.method_props(g).ok()).is_some_and(|m| m.attrs & MD_MEMBER_ACCESS_MASK == MD_PUBLIC)
        })
    })
}

// ------------------------------------------------------------------ writes (step 5)

/// What a setter's one parameter takes, for converting the value assigned to it.
#[derive(Debug, Clone, PartialEq)]
pub enum SetterParam {
    /// A primitive -- bool, char, the integers, float, double -- or an enum, as its
    /// underlying primitive (funceval normalises an enum argument to it).
    Primitive { et: u32 },
    String,
    Object,
    /// A class, an interface or an array, by its C# name.
    Reference(String),
    /// A struct (`decimal`, a `Nullable`, a user struct), by its C# name.
    Struct(String),
}

/// A property assigned through its setter: section 8 question 10's step 5. Assigning to a
/// property runs its `set` accessor in the program, a func-eval -- the user's own write,
/// asked for by name, so it runs under `onRequest` as well as `always`.
pub struct Setter {
    /// `Ns.Type.set_Name`, for messages.
    pub name: String,
    pub function: ComPtr<ICorDebugFunction>,
    /// The declaring level's type arguments, `CallParameterizedFunction`'s first ones.
    pub type_args: Vec<ComPtr<ICorDebugType>>,
    /// The object or struct whose property it is (the struct in place, so its setter changes
    /// the program's struct); `None` for a static property.
    pub receiver: Option<ComPtr<ICorDebugValue>>,
    pub param: SetterParam,
    /// The parameter's type as C# names it, for a `cannot convert` refusal.
    pub param_name: String,
}

/// The setter an assignment to `name` on `parent` runs: a property of the value's type or of
/// a base (generic bases included, through the type hierarchy) with a `set` accessor taking
/// only the value. `None` where a field of that name answers first -- an auto-property's
/// backing field is written in place, which is all its setter would do, and what hexdbg has
/// always done -- or where the type declares no such property, so the caller keeps its own
/// sentence.
pub fn setter_of(parent: &ComPtr<ICorDebugValue>, name: &str, modules: &Modules, frame: Option<&ComPtr<ICorDebugFrame>>) -> Result<Option<Setter>> {
    if values::member(parent, name, modules, frame).is_ok() {
        return Ok(None);
    }
    let peeled = values::peel(parent)?;
    for (t, _, module_idx, td) in values::hierarchy(&peeled.ty, modules)? {
        let Some(module) = modules.get(module_idx) else { continue };
        let inst = types::type_parameters(&t)?;
        let Some((mut setter, is_static)) = setter_on_type_def(module, td, name, &inst, modules)? else { continue };
        if !is_static {
            if peeled.is_null {
                return Err(Error::null_reference());
            }
            setter.receiver = Some(peeled.value.clone());
        }
        return Ok(Some(setter));
    }
    Ok(None)
}

/// A static property's setter on a type named in the expression (`Type.Name = ...`), for a
/// type with no generic parameters (a generic type's static needs the arguments written,
/// which the binder resolves for a read and nothing resolves for a write yet).
pub fn static_setter(module_idx: usize, td: u32, name: &str, modules: &Modules) -> Result<Option<Setter>> {
    let Some(module) = modules.get(module_idx) else { return Ok(None) };
    if !module.metadata.generic_param_names(td).unwrap_or_default().is_empty() {
        return Ok(None);
    }
    Ok(setter_on_type_def(module, td, name, &[], modules)?.filter(|(_, is_static)| *is_static).map(|(setter, _)| setter))
}

/// The `set` accessor of `name` declared by this type, with whether it is static. `inst`
/// instantiates the type (section 8 question 2: never defaulted).
fn setter_on_type_def(module: &Module, td: u32, name: &str, inst: &[ComPtr<ICorDebugType>], modules: &Modules) -> Result<Option<(Setter, bool)>> {
    if module.metadata.generic_param_names(td).unwrap_or_default().len() != inst.len() {
        return Ok(None);
    }
    for pd in module.metadata.enum_properties(td)? {
        let Ok(property) = module.metadata.property_props(pd) else { continue };
        if property.name != name {
            continue;
        }
        let Some(token) = property.setter else { return Ok(None) };
        let props = module.metadata.method_props(token)?;
        const MD_STATIC: u32 = 0x0010;
        let is_static = props.attrs & MD_STATIC != 0;
        // An indexer's setter takes its indices too: not this.
        if types::method_arg_count(&props.signature) != Some(1 + usize::from(!is_static)) {
            return Ok(None);
        }
        let Some((_, params)) = types::method_sig_shapes(&module.metadata, &props.signature) else { return Ok(None) };
        let Some(shape) = params.first().copied() else { return Ok(None) };
        let inst_names: Vec<String> = inst.iter().map(|t| types::type_name(t, modules).unwrap_or_else(|_| "?".into())).collect();
        let param_name = types::method_param_types(&module.metadata, &props.signature, &inst_names, &[]).into_iter().next().unwrap_or_default();
        let param = setter_param(module, shape, &param_name, inst, modules);
        let owner = module.metadata.type_def_full_name(td)?;
        let setter = Setter { name: format!("{owner}.{}", props.name), function: module.function(token)?, type_args: inst.to_vec(), receiver: None, param, param_name };
        return Ok(Some((setter, is_static)));
    }
    Ok(None)
}

/// What a setter parameter of this signature shape takes.
pub(super) fn setter_param(module: &Module, shape: types::SigShape, name: &str, inst: &[ComPtr<ICorDebugType>], modules: &Modules) -> SetterParam {
    let of_struct = |class: Option<ComPtr<ICorDebugClass>>| -> SetterParam {
        let Some((m, td)) = class.as_ref().and_then(|c| modules.for_class(c).ok()) else { return SetterParam::Struct(name.to_string()) };
        if let Some(et) = m.metadata.type_def_full_name(td).ok().and_then(|full| types::primitive_element_type(&full)) {
            return SetterParam::Primitive { et };
        }
        match enum_underlying(m, td) {
            Some(et) => SetterParam::Primitive { et },
            None => SetterParam::Struct(name.to_string()),
        }
    };
    match shape.et {
        ELEMENT_TYPE_STRING => SetterParam::String,
        ELEMENT_TYPE_OBJECT => SetterParam::Object,
        et if types::is_primitive(et) => SetterParam::Primitive { et },
        ELEMENT_TYPE_VALUETYPE => of_struct(shape.token.and_then(|t| super::instantiate::class_of_token(module, t, modules).ok()).map(|(_, c)| c)),
        ELEMENT_TYPE_VAR => {
            let Some(t) = shape.index.and_then(|i| inst.get(i as usize)) else { return SetterParam::Struct(name.to_string()) };
            let mut et = 0u32;
            if com_call!(t, GetType, &mut et).is_err() {
                return SetterParam::Struct(name.to_string());
            }
            match et {
                ELEMENT_TYPE_STRING => SetterParam::String,
                ELEMENT_TYPE_OBJECT => SetterParam::Object,
                et if types::is_primitive(et) => SetterParam::Primitive { et },
                ELEMENT_TYPE_VALUETYPE => of_struct(com_get!(t, GetClass => ICorDebugClass).ok()),
                _ => SetterParam::Reference(name.to_string()),
            }
        }
        // A generic instantiation's shape is its generic type's kind (`types::SigShape`), so
        // `Nullable<T>` arrives above as a struct and a `List<T>` here as a reference.
        _ => SetterParam::Reference(name.to_string()),
    }
}

/// An enum's underlying primitive: the element type of its one instance field, `value__`.
fn enum_underlying(module: &Module, td: u32) -> Option<u32> {
    let props = module.metadata.type_def_props(td).ok()?;
    let base = match props.extends >> 24 {
        0x01 => module.metadata.type_ref_full_name(props.extends).ok()?,
        0x02 => module.metadata.type_def_full_name(props.extends).ok()?,
        _ => return None,
    };
    if base != "System.Enum" {
        return None;
    }
    module.metadata.enum_fields(td).ok()?.into_iter().find_map(|fd| {
        let f = module.metadata.field_props(fd).ok()?;
        (f.name == "value__" && f.attrs & fdStatic == 0).then(|| f.signature.get(1).copied().map(u32::from)).flatten()
    })
}
