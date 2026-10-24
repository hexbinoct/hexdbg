//! Building the `ICorDebugType` an instantiation is made of.
//!
//! `EVALUATOR.md` §8 question 2 names three sources for a generic instantiation and this
//! file is where each of them becomes a live type: the type arguments a user *wrote*
//! (`test2<MY>(my)`, `TestGeneric<int, string>.static_i1`), the arguments a metadata
//! signature blob names (`TestGeneric`2<!0, !1>` in a `TypeSpec`, `retu<!!0>` in a
//! `MethodSpec`), and the arguments a stopped frame is running under. The fourth — a
//! receiver's own `ICorDebugType` — needs nothing built, because the runtime already
//! substituted them; `types::type_parameters` reads them straight off.
//!
//! **A primitive is built the way netcoredbg builds one, and that is measured rather than
//! assumed.** `ICorDebugClass2::GetParameterizedType` is documented for `ELEMENT_TYPE_CLASS`
//! and `ELEMENT_TYPE_VALUETYPE` only, so `int` is `System.Int32`'s class instantiated over
//! nothing as a value type, and the runtime's own debugger side (`rsclass.cpp`,
//! `CordbClass::GetParameterizedType`) says the client is trusted to pick the element
//! type; the left side then canonicalises it. netcoredbg's `FindType` does exactly this,
//! and its answer for `TestGeneric<int, string>.static_i1` is `345`, which is the number
//! in the program.
//!
//! **Nothing here loads a type into the debuggee.** A type nobody has loaded has no
//! `ICorDebugClass`, so a name that resolves in metadata and fails to instantiate is
//! reported as not loaded rather than forced.

use csharp_expr::ast::{TypeRef, TypeRefKind};
use icordebug::*;

use crate::frames::FrameInfo;
use crate::module::{Module, Modules};
use crate::types;
use crate::{Error, Result};

/// The framework type a C# keyword names, the inverse of [`types::canonical_keyword`].
pub fn framework_name(keyword: &str) -> Option<&'static str> {
    Some(match keyword {
        "bool" => "System.Boolean",
        "char" => "System.Char",
        "sbyte" => "System.SByte",
        "byte" => "System.Byte",
        "short" => "System.Int16",
        "ushort" => "System.UInt16",
        "int" => "System.Int32",
        "uint" => "System.UInt32",
        "long" => "System.Int64",
        "ulong" => "System.UInt64",
        "float" => "System.Single",
        "double" => "System.Double",
        "string" => "System.String",
        "object" => "System.Object",
        "nint" => "System.IntPtr",
        "nuint" => "System.UIntPtr",
        "decimal" => "System.Decimal",
        "void" => "System.Void",
        _ => return None,
    })
}

/// Whether a type is a value type, read from what it extends: `System.ValueType` or
/// `System.Enum`. `GetParameterizedType` has to be told, and metadata's `tdClass` flag does
/// not say — a struct is a `tdClass` that extends `ValueType`.
pub(crate) fn is_value_type(module: &Module, td: u32) -> bool {
    let Ok(props) = module.metadata.type_def_props(td) else { return false };
    let base = match props.extends >> 24 {
        0x01 => module.metadata.type_ref_full_name(props.extends).unwrap_or_default(),
        0x02 => module.metadata.type_def_full_name(props.extends).unwrap_or_default(),
        _ => return false,
    };
    matches!(base.as_str(), "System.ValueType" | "System.Enum")
}

/// A class instantiated over `args` — none for a non-generic class.
///
/// The arity is checked rather than trusted: a generic class over the wrong number of
/// arguments is the instantiation §8 question 2 refuses to run under, and the runtime
/// would build it without complaint.
pub fn instantiate(
    class: &ComPtr<ICorDebugClass>,
    args: &[ComPtr<ICorDebugType>],
    modules: &Modules,
) -> Result<ComPtr<ICorDebugType>> {
    let (module, td) = modules.for_class(class)?;
    let arity = module.metadata.generic_param_names(td).unwrap_or_default().len();
    if arity != args.len() {
        let name = types::strip_arity(&module.metadata.type_def_full_name(td)?).to_string();
        return Err(Error::Message(if arity == 0 {
            format!("The non-generic type '{name}' cannot be used with type arguments")
        } else {
            format!("Using the generic type '{name}' requires {arity} type arguments")
        }));
    }
    let et = if is_value_type(module, td) { ELEMENT_TYPE_VALUETYPE } else { ELEMENT_TYPE_CLASS };
    let class2 = class.cast::<ICorDebugClass2>()?;
    let mut raw: Vec<*mut std::ffi::c_void> = args.iter().map(|a| a.as_raw()).collect();
    let ptr = if raw.is_empty() { std::ptr::null_mut() } else { raw.as_mut_ptr() };
    Ok(com_get!(class2, GetParameterizedType => ICorDebugType, et, raw.len() as u32, ptr)?)
}

/// A type by its metadata full name (`System.Int32`, `VSCodeTestGeneric.Program.MY`),
/// instantiated over nothing.
pub fn named_type(full_name: &str, modules: &Modules) -> Result<ComPtr<ICorDebugType>> {
    let Some((_, module, td)) = modules.find_type(full_name) else {
        return Err(Error::Message(format!("the type '{full_name}' is not loaded in the debuggee")));
    };
    let class = com_get!(module.raw, GetClassFromToken => ICorDebugClass, td)?;
    instantiate(&class, &[], modules)
}

/// The class a TypeDef or TypeRef token names, and the module that declares it.
pub fn class_of_token(module: &Module, token: u32, modules: &Modules) -> Result<(usize, ComPtr<ICorDebugClass>)> {
    match token >> 24 {
        0x02 => {
            let (idx, _) = modules.for_raw(&module.raw)?;
            Ok((idx, com_get!(module.raw, GetClassFromToken => ICorDebugClass, token)?))
        }
        0x01 => {
            let name = module.metadata.type_ref_full_name(token)?;
            let Some((idx, owner, td)) = modules.find_type(&name) else {
                return Err(Error::Message(format!("the type '{name}' is not loaded in the debuggee")));
            };
            Ok((idx, com_get!(owner.raw, GetClassFromToken => ICorDebugClass, td)?))
        }
        other => Err(Error::Unsupported(format!(
            "a type named by a token in table 0x{other:02x} is not resolved"
        ))),
    }
}

/// The app domain a module lives in, for the array and pointer constructors.
fn app_domain(module: &Module) -> Result<ComPtr<ICorDebugAppDomain2>> {
    let assembly = com_get!(module.raw, GetAssembly => ICorDebugAssembly)?;
    let domain = com_get!(assembly, GetAppDomain => ICorDebugAppDomain)?;
    Ok(domain.cast::<ICorDebugAppDomain2>()?)
}

/// `T[]`, `T[,]`, `T*`, `ref T`: the composite types the app domain builds.
pub(crate) fn composite(module: &Module, element_type: u32, rank: u32, inner: &ComPtr<ICorDebugType>) -> Result<ComPtr<ICorDebugType>> {
    let domain = app_domain(module)?;
    Ok(com_get!(domain, GetArrayOrPointerType => ICorDebugType, element_type, rank, inner.as_raw())?)
}

// ------------------------------------------------------------ from an expression

/// A type as the user wrote it in the expression: `int`, `MY`, `List<string>`, `int[]`.
///
/// A name is looked up the way `eval::type_prefix` looks one up for a static member — a
/// type nested in the frame's class or one enclosing it, then the frame's namespace and
/// its parents, then fully qualified — with a generic segment looked up under its arity
/// suffix, which is how metadata spells `TestGeneric<int, string>`: `TestGeneric`2`.
pub fn type_from_ast(ty: &TypeRef, frame: &FrameInfo, modules: &Modules) -> Result<ComPtr<ICorDebugType>> {
    let mut built = match &ty.kind {
        TypeRefKind::Predefined(keyword) => {
            let name = framework_name(keyword.text()).ok_or_else(|| {
                Error::Message(format!("'{}' is not a type", keyword.text()))
            })?;
            named_type(name, modules)?
        }
        TypeRefKind::Named(parts) => {
            let names: Vec<String> = parts
                .iter()
                .map(|p| if p.type_args.is_empty() { p.name.clone() } else { format!("{}`{}", p.name, p.type_args.len()) })
                .collect();
            let (module_idx, td) = resolve_type_name(&names, frame, modules)?;
            let module = modules.get(module_idx).ok_or_else(|| Error::State("module went away".into()))?;
            let class = com_get!(module.raw, GetClassFromToken => ICorDebugClass, td)?;
            let mut args = Vec::new();
            for part in parts {
                for arg in &part.type_args {
                    args.push(type_from_ast(arg, frame, modules)?);
                }
            }
            instantiate(&class, &args, modules)?
        }
        TypeRefKind::Tuple(_) => {
            return Err(Error::Unsupported("a tuple type is not built as a type argument yet".into()))
        }
        TypeRefKind::Inferred => {
            return Err(Error::Message("'var' is not valid as a type argument".into()))
        }
    };
    let Some(module_idx) = frame.module else {
        return Err(Error::State("the frame has no module".into()));
    };
    let module = modules.get(module_idx).ok_or_else(|| Error::State("module went away".into()))?;
    if ty.nullable {
        let nullable = modules
            .find_type("System.Nullable`1")
            .ok_or_else(|| Error::Message("the type 'System.Nullable`1' is not loaded in the debuggee".into()))?;
        let class = com_get!(nullable.1.raw, GetClassFromToken => ICorDebugClass, nullable.2)?;
        built = instantiate(&class, &[built], modules)?;
    }
    // `int[][,]` is a jagged array of two-dimensional arrays: the ranks are outermost
    // first, so the innermost element type is built first, from the end.
    for rank in ty.array_ranks.iter().rev() {
        built = if *rank <= 1 {
            composite(module, ELEMENT_TYPE_SZARRAY, 1, &built)?
        } else {
            composite(module, ELEMENT_TYPE_ARRAY, u32::from(*rank), &built)?
        };
    }
    for _ in 0..ty.pointer_depth {
        built = composite(module, ELEMENT_TYPE_PTR, 0, &built)?;
    }
    Ok(built)
}

/// The TypeDef a dotted name resolves to, in C#'s lookup order (see `eval::type_prefix`),
/// requiring the *whole* name to be a type. Segments carry their arity suffix already.
pub fn resolve_type_name(names: &[String], frame: &FrameInfo, modules: &Modules) -> Result<(usize, u32)> {
    if frame.module.is_none() {
        return Err(Error::State("the frame has no module".into()));
    }
    // `type_prefix` leaves the last segment for a member, so a name is offered to it with
    // a placeholder member appended and accepted only when every real segment was used.
    let mut chain: Vec<String> = names.to_vec();
    chain.push(String::new());
    match super::type_prefix(&chain, frame, modules)? {
        super::TypePrefix::Found { module, td, next } if next == names.len() => return Ok((module, td)),
        super::TypePrefix::Ambiguous(sentence) => return Err(Error::Message(sentence)),
        super::TypePrefix::Found { .. } | super::TypePrefix::None | super::TypePrefix::WholeChainIsAType(_) => {}
    }
    // Fully qualified, in any loaded module: `System.Collections.Generic.List`1`.
    let joined = names.join(".");
    if let Some((idx, _, td)) = modules.find_type(&joined) {
        return Ok((idx, td));
    }
    Err(Error::Message(format!(
        "The type or namespace name '{}' could not be found",
        types::strip_arity(names.last().map(String::as_str).unwrap_or_default())
    )))
}

// ------------------------------------------------------------ from a signature

/// A type in a metadata signature blob (II.23.2.12), decoded against the instantiation
/// the blob is read under: `!0` is `class_inst[0]`, `!!0` is `method_inst[0]`.
///
/// `pos` advances past the type, so a caller reading a `MethodSpec`'s argument list can
/// call this once per argument.
pub fn type_from_sig(
    module: &Module,
    blob: &[u8],
    pos: &mut usize,
    class_inst: &[ComPtr<ICorDebugType>],
    method_inst: &[ComPtr<ICorDebugType>],
    modules: &Modules,
) -> Result<ComPtr<ICorDebugType>> {
    let et = u32::from(*blob.get(*pos).ok_or_else(|| Error::Message("the signature ended inside a type".into()))?);
    *pos += 1;
    if let Some(keyword) = types::keyword(et) {
        let name = framework_name(keyword)
            .ok_or_else(|| Error::Unsupported(format!("'{keyword}' has no framework type to instantiate")))?;
        return named_type(name, modules);
    }
    match et {
        ELEMENT_TYPE_CLASS | ELEMENT_TYPE_VALUETYPE => {
            let token = coded_token(blob, pos)?;
            let class = class_from_coded(module, token, class_inst, method_inst, modules)?;
            instantiate(&class, &[], modules)
        }
        ELEMENT_TYPE_GENERICINST => {
            *pos += 1; // CLASS or VALUETYPE, which `instantiate` decides for itself
            let token = coded_token(blob, pos)?;
            let class = class_from_coded(module, token, class_inst, method_inst, modules)?;
            let count = types::compressed_at(blob, pos).ok_or_else(|| Error::Message("a generic instantiation has no argument count".into()))?;
            let mut args = Vec::with_capacity(count as usize);
            for _ in 0..count {
                args.push(type_from_sig(module, blob, pos, class_inst, method_inst, modules)?);
            }
            instantiate(&class, &args, modules)
        }
        ELEMENT_TYPE_VAR => {
            let n = types::compressed_at(blob, pos).unwrap_or(0) as usize;
            class_inst.get(n).cloned().ok_or_else(|| {
                Error::Unsupported(format!("the type argument !{n} is not known in this instantiation"))
            })
        }
        ELEMENT_TYPE_MVAR => {
            let n = types::compressed_at(blob, pos).unwrap_or(0) as usize;
            method_inst.get(n).cloned().ok_or_else(|| {
                Error::Unsupported(format!("the method type argument !!{n} is not known in this instantiation"))
            })
        }
        ELEMENT_TYPE_SZARRAY => {
            let inner = type_from_sig(module, blob, pos, class_inst, method_inst, modules)?;
            composite(module, ELEMENT_TYPE_SZARRAY, 1, &inner)
        }
        ELEMENT_TYPE_ARRAY => {
            let inner = type_from_sig(module, blob, pos, class_inst, method_inst, modules)?;
            let rank = types::compressed_at(blob, pos).unwrap_or(1);
            let sizes = types::compressed_at(blob, pos).unwrap_or(0);
            for _ in 0..sizes {
                types::compressed_at(blob, pos);
            }
            let lower = types::compressed_at(blob, pos).unwrap_or(0);
            for _ in 0..lower {
                types::compressed_at(blob, pos);
            }
            composite(module, ELEMENT_TYPE_ARRAY, rank, &inner)
        }
        ELEMENT_TYPE_BYREF | ELEMENT_TYPE_PTR => {
            let inner = type_from_sig(module, blob, pos, class_inst, method_inst, modules)?;
            composite(module, et, 0, &inner)
        }
        ELEMENT_TYPE_CMOD_REQD | ELEMENT_TYPE_CMOD_OPT => {
            coded_token(blob, pos)?;
            type_from_sig(module, blob, pos, class_inst, method_inst, modules)
        }
        ELEMENT_TYPE_PINNED => type_from_sig(module, blob, pos, class_inst, method_inst, modules),
        other => Err(Error::Unsupported(format!("a type of element type 0x{other:x} is not instantiated"))),
    }
}

/// TypeDefOrRefOrSpecEncoded → token (II.23.2.8).
fn coded_token(blob: &[u8], pos: &mut usize) -> Result<u32> {
    let v = types::compressed_at(blob, pos).ok_or_else(|| Error::Message("the signature ended inside a token".into()))?;
    let table = match v & 3 {
        0 => 0x02,
        1 => 0x01,
        2 => 0x1B,
        _ => return Err(Error::Message("a coded token has an invalid tag".into())),
    };
    Ok((table << 24) | (v >> 2))
}

/// The class behind a coded token. A TypeSpec here (`class Foo : Bar<int>`, spelled as a
/// GENERICINST inside another) is resolved as a type and its class taken.
fn class_from_coded(
    module: &Module,
    token: u32,
    class_inst: &[ComPtr<ICorDebugType>],
    method_inst: &[ComPtr<ICorDebugType>],
    modules: &Modules,
) -> Result<ComPtr<ICorDebugClass>> {
    if token >> 24 == 0x1B {
        let ty = type_from_typespec(module, token, class_inst, method_inst, modules)?;
        return Ok(com_get!(ty, GetClass => ICorDebugClass)?);
    }
    class_of_token(module, token, modules).map(|(_, c)| c)
}

/// A `TypeSpec` token's type, under the instantiation of the body it appears in.
pub fn type_from_typespec(
    module: &Module,
    token: u32,
    class_inst: &[ComPtr<ICorDebugType>],
    method_inst: &[ComPtr<ICorDebugType>],
    modules: &Modules,
) -> Result<ComPtr<ICorDebugType>> {
    let blob = module.metadata.type_spec_sig(token)?;
    let mut pos = 0usize;
    type_from_sig(module, &blob, &mut pos, class_inst, method_inst, modules)
}

// ------------------------------------------------------------ from a frame

/// The type arguments a stopped frame runs under: the declaring class's, then the
/// method's own. `ICorDebugILFrame2::EnumerateTypeParameters` hands back both in one
/// list, and the class's arity says where to cut. A display's scope runs under its type's
/// arguments and has no method of its own.
pub fn frame_type_parameters(
    frame: &FrameInfo,
    modules: &Modules,
) -> Result<(Vec<ComPtr<ICorDebugType>>, Vec<ComPtr<ICorDebugType>>)> {
    if let Some(scope) = &frame.scope {
        return Ok((types::type_parameters(&scope.ty)?, Vec::new()));
    }
    // An awaiting caller runs under its state machine type's arguments, all of them the
    // class's: as a live `MoveNext` frame does.
    if let Some(machine) = &frame.logical {
        return Ok((types::type_parameters(&crate::values::peel(machine)?.ty)?, Vec::new()));
    }
    let (Some(il), Some(module_idx)) = (&frame.il_frame, frame.module) else {
        return Ok((Vec::new(), Vec::new()));
    };
    let Ok(il2) = il.cast::<ICorDebugILFrame2>() else { return Ok((Vec::new(), Vec::new())) };
    let module = modules.get(module_idx).ok_or_else(|| Error::State("module went away".into()))?;
    let props = module.metadata.method_props(frame.method_token)?;
    let class_arity = module.metadata.generic_param_names(props.class).unwrap_or_default().len();
    let e = com_get!(il2, EnumerateTypeParameters => ICorDebugTypeEnum)?;
    let mut all = types::enum_next::<ICorDebugTypeEnum, ICorDebugType>(&e, |e, n, out, got| unsafe {
        (e.vtbl().Next)(e.as_raw(), n, out, got)
    })?;
    if all.len() < class_arity {
        return Ok((all, Vec::new()));
    }
    let method = all.split_off(class_arity);
    Ok((all, method))
}

// ------------------------------------------------------------ Type.ToString()

/// A runtime type spelt the way `System.Type.ToString()` spells it, which is what
/// `Object.ToString()` returns for any object that does not override it:
/// ``VSCodeTestGeneric.Program+CHILDOFMY`1[System.Int32]`` — nesting with `+`, the arity
/// suffix kept, arguments in square brackets by their framework names, no spaces.
///
/// This is not this engine's spelling of a type (`Program.CHILDOFMY<int>`), and it is
/// deliberately not made to be: a program that calls `ToString()` on such an object gets
/// the reflection name, and answering with the debugger's rendering would be a plausible
/// wrong answer. The format is the BCL's documented one, which is what lets it inside
/// `eval::intrinsic`'s rule.
pub fn runtime_type_string(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> Result<String> {
    let mut et = 0u32;
    com_call!(ty, GetType, &mut et)?;
    if let Some(keyword) = types::keyword(et) {
        return framework_name(keyword)
            .map(str::to_string)
            .ok_or_else(|| Error::Unsupported(format!("'{keyword}' has no reflection name here")));
    }
    match et {
        ELEMENT_TYPE_SZARRAY => {
            let inner = com_get!(ty, GetFirstTypeParameter => ICorDebugType)?;
            Ok(format!("{}[]", runtime_type_string(&inner, modules)?))
        }
        ELEMENT_TYPE_ARRAY => {
            let inner = com_get!(ty, GetFirstTypeParameter => ICorDebugType)?;
            let mut rank = 0u32;
            com_call!(ty, GetRank, &mut rank)?;
            Ok(format!("{}[{}]", runtime_type_string(&inner, modules)?, ",".repeat(rank.saturating_sub(1) as usize)))
        }
        ELEMENT_TYPE_CLASS | ELEMENT_TYPE_VALUETYPE => {
            let class = com_get!(ty, GetClass => ICorDebugClass)?;
            let (module, td) = modules.for_class(&class)?;
            // Nested types join with `+`; the outermost carries the namespace.
            let mut names = vec![module.metadata.type_def_props(td)?.name];
            let mut current = td;
            while let Some(outer) = module.metadata.enclosing_type(current) {
                names.push(module.metadata.type_def_props(outer)?.name);
                current = outer;
            }
            names.reverse();
            let mut out = names.join("+");
            let args = types::type_parameters(ty)?;
            if !args.is_empty() {
                let rendered: Result<Vec<String>> = args.iter().map(|a| runtime_type_string(a, modules)).collect();
                out.push('[');
                out.push_str(&rendered?.join(","));
                out.push(']');
            }
            Ok(out)
        }
        other => Err(Error::Unsupported(format!("a type of element type 0x{other:x} has no reflection name here"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_keyword_round_trips_through_its_framework_name() {
        for keyword in ["bool", "char", "int", "string", "object", "decimal", "nint"] {
            let full = framework_name(keyword).unwrap();
            assert_eq!(types::canonical_keyword(full), Some(keyword), "{keyword}");
        }
        assert_eq!(framework_name("List"), None);
    }

    #[test]
    fn a_coded_token_decodes_its_table_from_the_low_bits() {
        // II.23.2.8: (row << 2) | tag, tag 0 = TypeDef, 1 = TypeRef, 2 = TypeSpec.
        let mut pos = 0;
        assert_eq!(coded_token(&[0x09], &mut pos).unwrap(), 0x0100_0002);
        let mut pos = 0;
        assert_eq!(coded_token(&[0x0A], &mut pos).unwrap(), 0x1B00_0002);
        let mut pos = 0;
        assert!(coded_token(&[0x0B], &mut pos).is_err());
    }
}
