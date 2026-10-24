//! `nameof(...)` and `default(T)`: two expressions that name something rather than read it
//! (`EVALUATOR.md` section 8, "Built 2026-10-24 ... nameof and default").
//!
//! **Neither evaluates anything.** `nameof(x)` is a constant string that is the last
//! identifier of `x` (C# §12.8.23), and `x` is *bound* -- it has to name a local, a member, a
//! type or a namespace -- but never evaluated: `nameof(obj.Prop)` on a null `obj` is
//! `"Prop"`, and no getter runs. So this walks declarations (a local's type, a field's
//! declared type, a getter's return type, a type's members), exactly as the null-conditional
//! walk types a chain it does not evaluate, and reads no value but a local's to learn its
//! type. `default(T)` is the zero of `T` (§9.3): a primitive's zero, a null of a reference
//! type or a `T?`, and for a struct a zeroed copy the evaluation holds, shown as the user's
//! 2026-10-24 decision shows every struct copy -- read-only, with its fields.

use csharp_expr::ast::{Expr, ExprKind, TypeRef};
use icordebug::*;

use super::primitive::{self, CsType, CsValue};
use super::{binder, instantiate, TypePrefix};
use crate::frames::{self, FrameInfo};
use crate::module::Modules;
use crate::types;
use crate::values;
use crate::{Error, Result};

/// C#'s CS8081, verbatim.
const NO_NAME: &str = "Expression does not have a name.";

/// What a name in `nameof` binds to, for the member after it.
enum Named {
    /// A value, by the type it is read as: a local's (the value's own type), a field's or a
    /// property's declared type.
    Value(ComPtr<ICorDebugType>),
    /// A type: its members are the static ones and the nested types.
    Type(ComPtr<ICorDebugType>),
    /// A namespace, by its full name.
    Namespace(String),
}

/// `nameof(inner)`: the name, or C#'s refusal for an `inner` that names nothing.
pub(super) fn name_of(inner: &Expr, source: &str, frame: &FrameInfo, modules: &Modules) -> Result<String> {
    match &inner.kind {
        ExprKind::Ident { name, type_args } => {
            if !type_args.is_empty() {
                return generic_name(inner, source);
            }
            // A method group is a name too: `nameof(Calc1)`.
            if named(inner, frame, modules).is_ok() || method_in_scope(name, frame, modules) {
                return Ok(name.clone());
            }
            Err(not_in_context(name))
        }
        ExprKind::Member { receiver, name, type_args, null_conditional: false } => {
            if !type_args.is_empty() {
                return generic_name(inner, source);
            }
            if let Some(chain) = dotted(inner) {
                if is_type(&chain, frame, modules) || is_namespace(&chain.join("."), modules) {
                    return Ok(name.clone());
                }
            }
            match named(receiver, frame, modules)? {
                Named::Value(ty) => {
                    if has_member(&ty, name, false, modules) {
                        return Ok(name.clone());
                    }
                    let shown = types::type_name(&ty, modules).unwrap_or_default();
                    Err(Error::Message(format!(
                        "'{shown}' does not contain a definition for '{name}' and no accessible extension method '{name}' accepting a first argument of type '{shown}' could be found"
                    )))
                }
                Named::Type(ty) => {
                    if has_member(&ty, name, true, modules) {
                        return Ok(name.clone());
                    }
                    let shown = types::type_name(&ty, modules).unwrap_or_default();
                    Err(Error::Message(format!("'{shown}' does not contain a definition for '{name}'")))
                }
                Named::Namespace(ns) => Err(not_loaded(&ns, name)),
            }
        }
        _ => Err(Error::Message(NO_NAME.to_string())),
    }
}

/// `nameof(List<int>)` and its kind: a generic name, which C# allows for a type. Not built:
/// refused by name rather than answered without checking the type exists.
fn generic_name(inner: &Expr, source: &str) -> Result<String> {
    let text = inner.span.slice(source).unwrap_or_default();
    Err(Error::Unsupported(format!("'nameof({text})' is not evaluated: a name with type arguments is not looked up here")))
}

/// A member of a namespace that no loaded module declares. C# would say CS0234 when nothing
/// declares it, and answer the name when an assembly the program has not loaded yet does
/// (`nameof(System.Console)` at a stop before `System.Console` loads); a debugger sees only
/// the loaded modules and cannot tell the two apart, so it says what it can see.
fn not_loaded(ns: &str, name: &str) -> Error {
    Error::Unsupported(format!(
        "'{ns}.{name}' is not evaluated: no module the program has loaded declares a type or namespace '{ns}.{name}', and an assembly it has not loaded may"
    ))
}

fn not_in_context(name: &str) -> Error {
    Error::Message(format!("The name '{name}' does not exist in the current context"))
}

/// What an expression inside `nameof` names, typed from declarations and never evaluated.
fn named(expr: &Expr, frame: &FrameInfo, modules: &Modules) -> Result<Named> {
    match &expr.kind {
        ExprKind::This => {
            let locals = frames::locals(frame, modules)?;
            match locals.iter().find(|(n, _)| n == "this") {
                Some((_, v)) => Ok(Named::Value(values::peel(v)?.ty)),
                None => Err(Error::Message("Keyword 'this' is not valid in a static property, static method, or static field initializer".into())),
            }
        }
        ExprKind::Ident { name, type_args } if type_args.is_empty() => {
            let locals = frames::locals(frame, modules)?;
            if let Some((_, v)) = locals.iter().find(|(n, _)| n == name) {
                return Ok(Named::Value(values::peel(v)?.ty));
            }
            // A field or property of the frame's class or one enclosing it, instance or static.
            for ty in binder::enclosing_types_of(frame, modules) {
                if let Some(member) = binder::declared_member_type(&ty, name, modules) {
                    return Ok(Named::Value(member));
                }
            }
            let chain = vec![name.clone()];
            if let Some(ty) = type_of_chain(&chain, frame, modules) {
                return Ok(Named::Type(ty));
            }
            if is_namespace(name, modules) {
                return Ok(Named::Namespace(name.clone()));
            }
            Err(not_in_context(name))
        }
        ExprKind::Member { receiver, name, type_args, null_conditional: false } if type_args.is_empty() => {
            if let Some(chain) = dotted(expr) {
                if let Some(ty) = type_of_chain(&chain, frame, modules) {
                    return Ok(Named::Type(ty));
                }
                let full = chain.join(".");
                if is_namespace(&full, modules) {
                    return Ok(Named::Namespace(full));
                }
            }
            match named(receiver, frame, modules)? {
                Named::Value(ty) | Named::Type(ty) => match binder::declared_member_type(&ty, name, modules) {
                    Some(member) => Ok(Named::Value(member)),
                    None => {
                        let shown = types::type_name(&ty, modules).unwrap_or_default();
                        Err(Error::Message(format!("'{shown}' does not contain a definition for '{name}'")))
                    }
                },
                Named::Namespace(ns) => Err(not_loaded(&ns, name)),
            }
        }
        ExprKind::Paren(_) => Err(Error::Message(NO_NAME.to_string())),
        _ => Err(Error::Unsupported(format!(
            "'{}' is not bound here: only names, members and `this` are, which is what `nameof` takes",
            describe(expr)
        ))),
    }
}

fn describe(expr: &Expr) -> &'static str {
    match &expr.kind {
        ExprKind::Invoke { .. } => "a call",
        ExprKind::Index { .. } => "an index",
        _ => "this expression",
    }
}

/// `A.B.C` as its names.
fn dotted(expr: &Expr) -> Option<Vec<String>> {
    match &expr.kind {
        ExprKind::Ident { name, type_args } if type_args.is_empty() => Some(vec![name.clone()]),
        ExprKind::Member { receiver, name, type_args, null_conditional: false } if type_args.is_empty() => {
            let mut names = dotted(receiver)?;
            names.push(name.clone());
            Some(names)
        }
        _ => None,
    }
}

/// The type a dotted chain names on its own, by C#'s lookup ([`super::type_prefix`], asked
/// with one segment more so the whole chain is the type and nothing is left for a member).
fn type_of_chain(chain: &[String], frame: &FrameInfo, modules: &Modules) -> Option<ComPtr<ICorDebugType>> {
    let mut asked = chain.to_vec();
    asked.push(String::new());
    match super::type_prefix(&asked, frame, modules).ok()? {
        TypePrefix::Found { module, td, next } if next == chain.len() => {
            let module_ref = modules.get(module)?;
            // A generic type named without its arguments is not a type a member can be read
            // from (`nameof(List.Count)` is CS0305); the type itself still has a name.
            if !module_ref.metadata.generic_param_names(td).map(|p| p.is_empty()).unwrap_or(false) {
                return None;
            }
            let class = com_get!(module_ref.raw, GetClassFromToken => ICorDebugClass, td).ok()?;
            instantiate::instantiate(&class, &[], modules).ok()
        }
        _ => None,
    }
}

fn is_type(chain: &[String], frame: &FrameInfo, modules: &Modules) -> bool {
    let mut asked = chain.to_vec();
    asked.push(String::new());
    matches!(super::type_prefix(&asked, frame, modules), Ok(TypePrefix::Found { next, .. }) if next == chain.len())
}

/// Whether `full` is a namespace some loaded module declares a type in. Fully qualified only:
/// a namespace named relative to the frame's own is not looked for.
fn is_namespace(full: &str, modules: &Modules) -> bool {
    let prefix = format!("{full}.");
    modules.iter().any(|(_, module)| {
        module.metadata.enum_type_defs().unwrap_or_default().into_iter().any(|td| {
            module.metadata.type_def_full_name(td).map(|n| n.starts_with(&prefix)).unwrap_or(false)
        })
    })
}

/// Whether a method of this name is in scope as a bare name: the frame's class or one
/// enclosing it, up their hierarchies.
fn method_in_scope(name: &str, frame: &FrameInfo, modules: &Modules) -> bool {
    binder::enclosing_types_of(frame, modules).iter().any(|ty| has_member(ty, name, false, modules))
}

/// Whether `ty` (or a base of it) declares a member of this name: a field, a property, a
/// method, or -- through a type -- a nested type. Instance and static alike: C# looks a name
/// up first and checks how it is reached after, and `nameof` asks only the first.
fn has_member(ty: &ComPtr<ICorDebugType>, name: &str, nested_too: bool, modules: &Modules) -> bool {
    if binder::declared_member_type(ty, name, modules).is_some() {
        return true;
    }
    let Ok(classed) = binder::class_type_public(ty, modules) else { return false };
    let Ok(chain) = values::hierarchy(&classed, modules) else { return false };
    chain.iter().any(|(_, _, module_idx, td)| {
        let Some(module) = modules.get(*module_idx) else { return false };
        module.metadata.has_method(*td, name)
            || module.metadata.find_property(*td, name).is_some()
            || (nested_too && module.metadata.find_type_def(name, *td).is_some())
    })
}

// =========================================================================================
// default(T)
// =========================================================================================

/// The zero of a C# primitive (§9.3): `false`, `'\0'`, `0` at the type, a null `string`.
pub(super) fn zero_of(ty: CsType) -> Option<CsValue> {
    Some(match ty {
        CsType::Bool => CsValue::Bool(false),
        CsType::String | CsType::Null => CsValue::Null,
        CsType::Decimal => CsValue::Decimal(super::decimal::Decimal::ZERO),
        other => primitive::cast(other, &CsValue::Int(0)).ok()?,
    })
}

/// `default(T)` for a `T` that is not a C# primitive: a null of a reference type or of a
/// `T?`, the zero of an enum, or a zeroed copy of a struct the evaluation holds. Answered as
/// the marker errors every computed answer is.
pub(super) fn default_of_type(ty: &TypeRef, quoted: &str, frame: &FrameInfo, modules: &Modules) -> Error {
    let built = match instantiate::type_from_ast(ty, frame, modules) {
        Ok(t) => t,
        Err(e) => return e,
    };
    let name = match types::type_name(&built, modules) {
        Ok(n) => n,
        Err(e) => return e,
    };
    if ty.nullable && !name.ends_with('?') {
        return Error::Synthetic { value: "null".into(), type_name: format!("{name}?") };
    }
    let mut et = 0u32;
    if let Err(e) = com_call!(built, GetType, &mut et) {
        return e.into();
    }
    if et != ELEMENT_TYPE_VALUETYPE {
        return Error::Synthetic { value: "null".into(), type_name: name };
    }
    if name.ends_with('?') {
        return Error::Synthetic { value: "null".into(), type_name: name };
    }
    match super::memory::zeroed_copy(&built, modules, frame) {
        Ok(Some(copy)) => Error::Copy(copy),
        Ok(None) => Error::Unsupported(format!("'{quoted}' is not evaluated: the zero of a '{name}' is not rendered yet")),
        Err(e) => Error::Unsupported(format!("'{quoted}' is not evaluated: {e}")),
    }
}
